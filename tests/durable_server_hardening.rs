use axiom::ast::Module;
use axiom::durable_sqlite::generate_schema_sql;
use axiom::parser::parse_module;
use axiom::server::{start_server_background, RunningServer};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

fn module(items: &str) -> Module {
    parse_module(&format!(
        "module storage\n{items}\n@client fn ui() -> u64 {{ 1 }}"
    ))
    .unwrap()
}

struct Database {
    dir: PathBuf,
    server: Option<RunningServer>,
}

impl Database {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "axiom-durable-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self { dir, server: None }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("test.db")
    }

    fn refused(&self, m: &Module) -> String {
        match start_server_background(m, &self.path(), 0, true) {
            Err(e) => e,
            Ok(srv) => {
                srv.stop();
                panic!("server unexpectedly started")
            }
        }
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        if let Some(srv) = self.server.take() {
            srv.stop();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn schema_sql_resolves_aliases_and_rejects_unsupported_columns() {
    let ddl = generate_schema_sql(&module(
        r#"
        type Name = str where self != "";
        type Id = u64;
        @server durable table T { rate: f64, name: Name, id: Id }
    "#,
    ));
    for column in [r#""rate" REAL"#, r#""name" TEXT"#, r#""id" INTEGER"#] {
        assert!(ddl.contains(column), "{ddl}");
    }
    let bad = module("@server durable table T { data: Option<u64> }");
    assert!(!generate_schema_sql(&bad)
        .to_uppercase()
        .contains("CREATE TABLE"));
}

#[cfg(not(feature = "sqlite"))]
#[test]
fn serve_requires_sqlite_feature() {
    let m = module("@server durable table T { n: u64 }");
    let err = Database::new().refused(&m);
    assert!(err.contains("--features sqlite"), "{err}");
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use axiom::durable_sqlite::SqliteStore;
    use axiom::runtime::{Interpreter, Value};
    use serde_json::{json, Value as Json};
    use std::collections::{BTreeMap, HashSet};
    use std::io::{ErrorKind, Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    impl Database {
        fn open(&self) -> SqliteStore {
            SqliteStore::open(&self.path()).unwrap()
        }

        fn start(&mut self, m: &Module) -> u16 {
            if let Some(srv) = self.server.take() {
                srv.stop();
            }
            let srv = start_server_background(m, &self.path(), 0, true).unwrap();
            let port = srv.port;
            self.server = Some(srv);
            port
        }

        // Check raw SQL keys and storage classes independently of the world's row positions.
        fn check(&self, condition: &str) {
            self.open()
                .exec(&format!(
                    "CREATE TEMP TABLE assertion (ok INTEGER NOT NULL CHECK (ok = 1));
                 INSERT INTO assertion VALUES ({condition});"
                ))
                .unwrap_or_else(|e| panic!("{condition}: {e}"));
        }
    }

    #[test]
    fn durable_values_round_trip_across_connections() {
        let m = module(
            r#"
            type Name = str where self != "";
            type Id = u64;
            @server durable table T {
                rate: f64, delta: i64, n: u64, active: bool, parent: Key<T>,
                text: str, name: Name, id: Id
            }
        "#,
        );
        let db = Database::new();
        let mut input = Interpreter::new(&m, 1);
        let row = |rate, active| {
            BTreeMap::from([
                ("rate".into(), Value::F64(rate)),
                ("delta".into(), Value::I64(-101)),
                ("n".into(), Value::U64(u64::MAX)),
                ("active".into(), Value::Bool(active)),
                ("parent".into(), Value::Key("T".into(), 1)),
                ("text".into(), Value::Str("O'Brien \"雪\"\0fin".into())),
                ("name".into(), Value::Str("Ada".into())),
                ("id".into(), Value::U64(42)),
            ])
        };
        input
            .world
            .tables
            .insert("T".into(), vec![row(0.1, true), row(2.5, false)]);
        {
            let store = db.open();
            store.ensure_schema(&m).unwrap();
            assert_eq!(store.sync_from_world(&m, &input.world).unwrap(), 2);
        }
        let mut output = Interpreter::new(&m, 2);
        assert_eq!(db.open().load_into_world(&m, &mut output.world).unwrap(), 2);
        assert_eq!(output.world.tables, input.world.tables);
    }

    // Tier 0 does not check the types of the arguments of `insert`.
    #[test]
    fn inserted_integers_are_stored_if_they_fit_the_column() {
        let mut db = Database::new();
        let port = db.start(&module(
            r#"
            @server durable table A { v: u64 }
            @server durable table L { id: u64, k: Key<A>, b: bool, f: f64, n: u64 }
            @server durable table S { s: str }
            @server durable table B { b: bool }
            @server fn link(k: Key<A>) -> u64 uses { L } { L.insert(k, 1, 1, 7, true); 0 }
            @server fn text() -> u64 uses { S } { S.insert(1); 0 }
            @server fn flag() -> u64 uses { B } { B.insert(2); 0 }
        "#,
        ));
        db.open()
            .exec("INSERT INTO A VALUES (3, 10), (5, 11)")
            .unwrap();
        assert_eq!(rpc(port, "link", json!([5]))["persisted_rows"], 1);
        // The key is the stored one, and the literal `1` in a key column is the second row.
        db.check("(SELECT id = 5 AND k = 5 AND b = 1 AND f = 7.0 AND typeof(f) = 'real' AND n = 1 FROM L)");
        for name in ["text", "flag"] {
            reply(post(port, name, r#"{"args":[]}"#), 500);
        }
        db.check("NOT EXISTS (SELECT 1 FROM S) AND NOT EXISTS (SELECT 1 FROM B)");
    }

    #[test]
    fn a_text_column_takes_only_utf_8() {
        let mut db = Database::new();
        let port = db.start(&module(
            "
            @server durable table S { s: str }
            @server fn add(a: u64, b: u64) -> u64 uses { S } {
                let mut text = StrBuf.new();
                text.push_byte(a);
                text.push_byte(b);
                S.insert(text.as_str());
                0
            }
        ",
        ));
        reply(post(port, "add", r#"{"args":[255,128]}"#), 500);
        db.check("NOT EXISTS (SELECT 1 FROM S)");
        rpc(port, "add", json!([195, 169]));
        db.check("(SELECT count(*) = 1 AND max(hex(s)) = 'C3A9' FROM S)");
    }

    #[test]
    fn unsupported_columns_prevent_creation_and_startup() {
        let db = Database::new();
        for ty in ["Point", "Color", "Option<u64>"] {
            let m = module(&format!(
                "
                struct Point {{ x: u64 }}
                enum Color {{ Red, Blue }}
                @server durable table T {{ data: {ty} }}
            "
            ));
            let err = db.open().ensure_schema(&m).unwrap_err();
            assert!(
                err.contains("data") && err.contains("unsupported"),
                "{ty}: {err}"
            );
            let err = db.refused(&m);
            assert!(err.contains("data"), "{ty}: {err}");
        }
    }

    #[test]
    fn sqlite_name_collisions_are_refused() {
        let db = Database::new();
        for items in [
            "@server durable table Users { id: u64 } @server durable table users { id: u64 }",
            "@server durable table Users { id: u64, ID: str }",
            "@server durable table Users { __KEY: u64 }",
        ] {
            let m = module(items);
            assert!(db.open().ensure_schema(&m).is_err(), "{items}");
            db.refused(&m);
        }
    }

    fn accounts(fields: &str) -> Module {
        module(&format!("@server durable table Accounts {{ {fields} }}"))
    }

    fn check_accounts(db: &Database, m: &Module) {
        let store = db.open();
        store.ensure_schema(m).unwrap();
        let mut loaded = Interpreter::new(m, 7);
        assert_eq!(store.load_into_world(m, &mut loaded.world).unwrap(), 2);
        for (row, (owner, code)) in loaded.world.tables["Accounts"]
            .iter()
            .zip([(8, "DE-77"), (9, "FR-10")])
        {
            assert_eq!(row["owner"], Value::U64(owner));
            assert_eq!(row["code"], Value::Str(code.into()));
        }
    }

    const INSERT_ACCOUNTS: &str = "INSERT INTO Accounts VALUES (0, 8, 'DE-77'), (1, 9, 'FR-10')";

    #[test]
    fn schema_changes_are_refused_without_losing_rows() {
        let db = Database::new();
        let old = accounts("owner: u64, code: str");
        db.open().ensure_schema(&old).unwrap();
        db.open().exec(INSERT_ACCOUNTS).unwrap();
        for fields in [
            "owner: u64, code: u64",
            "owner: str, code: str",
            "owner: i64, code: str",
            "owner: u64, code: str, extra: bool",
            "owner: u64",
        ] {
            let changed = accounts(fields);
            assert!(db.open().ensure_schema(&changed).is_err(), "{fields}");
            let err = db.refused(&changed);
            assert!(err.contains("Accounts"), "{fields}: {err}");
            check_accounts(&db, &old);
        }
        check_accounts(&db, &accounts("code: str, owner: u64"));
    }

    #[test]
    fn compatible_pre_metadata_database_opens() {
        let mut db = Database::new();
        db.open().exec("CREATE TABLE Accounts (__key INTEGER PRIMARY KEY, owner INTEGER NOT NULL, code TEXT NOT NULL)").unwrap();
        db.open().exec(INSERT_ACCOUNTS).unwrap();
        let m = accounts("owner: u64, code: str");
        db.start(&m);
        check_accounts(&db, &m);
    }

    const TIMEOUT: Duration = Duration::from_secs(15);

    fn connect(port: u16) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        stream.set_nodelay(true).unwrap();
        stream
    }

    fn reply(mut stream: TcpStream, status: u16) -> Json {
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let (head, body) = text
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| panic!("bad HTTP reply: {text:?}"));
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{text}");
        let json: Json = serde_json::from_str(body).unwrap();
        assert_eq!(json["ok"], status == 200, "{json}");
        if status != 200 {
            assert!(
                json["error"].as_str().is_some_and(|s| !s.is_empty()),
                "{json}"
            );
        }
        json
    }

    fn post(port: u16, name: &str, body: &str) -> TcpStream {
        let mut stream = connect(port);
        write!(
            stream,
            "POST /rpc/{name} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream
    }

    fn rpc(port: u16, name: &str, args: Json) -> Json {
        reply(post(port, name, &json!({"args": args}).to_string()), 200)
    }

    #[test]
    fn sparse_keys_survive_reads_updates_references_and_inserts() {
        let m = module(
            "
            @server durable table Accounts { balance: u64 }
            @server durable table Links { account: Key<Accounts> }
            @server fn balance(k: Key<Accounts>) -> u64 uses { Accounts } { Accounts[k].balance }
            @server fn update(k: Key<Accounts>, n: u64) -> Key<Accounts> uses { Accounts } {
                Accounts[k].balance = n;
                k
            }
            @server fn target(k: Key<Links>) -> Key<Accounts> uses { Links } { Links[k].account }
            @server fn follow(k: Key<Links>) -> u64 uses { Links, Accounts } {
                let a = Links[k].account;
                Accounts[a].balance
            }
            @server fn add(n: u64) -> Key<Accounts> uses { Accounts } { Accounts.insert(n) }
        ",
        );
        let mut db = Database::new();
        let port = db.start(&m);
        db.open()
            .exec(
                "
            INSERT INTO Accounts VALUES (0,10),(1,20),(2,30),(3,40);
            INSERT INTO Links VALUES (0,2),(1,1);
            DELETE FROM Accounts WHERE __key = 1;
        ",
            )
            .unwrap();
        for (key, balance) in [(2, 30), (3, 40)] {
            let read = rpc(port, "balance", json!([key]));
            assert_eq!(read["result"], balance);
            assert_eq!(read["persisted_rows"], 0);
        }
        let updated = rpc(port, "update", json!([2, 77]));
        assert_eq!(updated["result"], 2);
        assert_eq!(updated["persisted_rows"], 1);
        assert_eq!(rpc(port, "target", json!([0]))["result"], 2);
        assert_eq!(rpc(port, "follow", json!([0]))["result"], 77);
        assert_eq!(rpc(port, "add", json!([50]))["result"], 4);
        assert_eq!(rpc(port, "target", json!([1]))["result"], 1);
        reply(post(port, "follow", r#"{"args":[1]}"#), 400);
        db.check("(SELECT group_concat(pair) FROM
            (SELECT __key || ':' || balance AS pair FROM Accounts ORDER BY __key)) = '0:10,2:77,3:40,4:50'");
        db.check("(SELECT account FROM Links WHERE __key = 1) = 1");
    }

    const BANK: &str = "
        @server durable table Accounts { balance: u64 }
        @server fn balance(k: Key<Accounts>) -> u64 uses { Accounts } { Accounts[k].balance }
        fn main() -> u64 uses { Accounts } { Accounts.insert(500); 0 }
    ";

    #[test]
    fn outside_commit_survives_a_slow_unrelated_handler() {
        let m = module(&format!(
            r#"
            {BANK}
            @server fn report(port: u64) -> u64 uses {{ Net }} {{
                let response = sanitize(Net.http_get("127.0.0.1", port, "/ready"));
                response.len()
            }}
        "#
        ));
        let mut db = Database::new();
        let port = db.start(&m);
        // The callback arrives after the snapshot is loaded. Hold its reply until COMMIT.
        let gate = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        gate.set_nonblocking(true).unwrap();
        let body = json!({"args": [gate.local_addr().unwrap().port()]});
        let pending = post(port, "report", &body.to_string());
        let start = Instant::now();
        let mut callback = loop {
            match gate.accept() {
                Ok((socket, _)) => break socket,
                Err(e) => assert_eq!(e.kind(), ErrorKind::WouldBlock),
            }
            assert!(start.elapsed() < TIMEOUT, "handler did not connect");
            std::thread::yield_now();
        };
        callback.set_nonblocking(false).unwrap();
        callback.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            callback.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        db.open()
            .exec("UPDATE Accounts SET balance = 900 WHERE __key = 0")
            .unwrap();
        callback
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .unwrap();
        drop(callback);
        let result = reply(pending, 200);
        assert_eq!(result["result"], 2);
        assert_eq!(result["persisted_rows"], 0);
        db.check("(SELECT balance FROM Accounts WHERE __key = 0) = 900");
    }

    fn expect_pending(stream: &TcpStream) {
        stream
            .set_read_timeout(Some(Duration::from_millis(150)))
            .unwrap();
        let err = stream.peek(&mut [0]).unwrap_err();
        assert!(
            matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            "{err}"
        );
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    }

    #[test]
    fn table_handler_waits_for_writer_before_reading() {
        let mut db = Database::new();
        let port = db.start(&module(BANK));
        let writer = db.open();
        writer
            .exec("BEGIN IMMEDIATE; UPDATE Accounts SET balance = 901")
            .unwrap();
        let pending = post(port, "balance", r#"{"args":[0]}"#);
        expect_pending(&pending);
        writer.exec("COMMIT").unwrap();
        let read = reply(pending, 200);
        assert_eq!(read["result"], 901);
        assert_eq!(read["persisted_rows"], 0);
    }

    #[test]
    fn stale_world_cannot_overwrite_an_outside_commit() {
        let db = Database::new();
        let m = module(BANK);
        let store = db.open();
        store.ensure_schema(&m).unwrap();
        store.exec("INSERT INTO Accounts VALUES (0, 500)").unwrap();
        let mut interp = Interpreter::new(&m, 1);
        store.load_into_world(&m, &mut interp.world).unwrap();
        db.open().exec("UPDATE Accounts SET balance = 900").unwrap();
        assert_eq!(store.sync_from_world(&m, &interp.world).unwrap(), 0);
        db.check("(SELECT balance FROM Accounts) = 900");
        interp.world.tables.get_mut("Accounts").unwrap()[0]
            .insert("balance".into(), Value::U64(600));
        assert!(store.sync_from_world(&m, &interp.world).is_err());
        db.check("(SELECT balance FROM Accounts) = 900");
    }

    const CALC: &str = r#"
        @server fn calc(a: i64, b: u64) -> u64 {
            if a < 0 { 1000 + b } else { 2000 + b }
        }
    "#;

    #[test]
    fn http_reads_split_headers_split_bodies_and_large_bodies() {
        let mut db = Database::new();
        let port = db.start(&module(CALC));
        let body = r#"{"args":[-5,7]}"#;
        let mut stream = connect(port);
        write!(stream, "POST /rpc/calc HTTP/1.1\r\nContent-Len").unwrap();
        expect_pending(&stream);
        write!(stream, "gth: {}\r\n\r\n{body}", body.len()).unwrap();
        assert_eq!(reply(stream, 200)["result"], 1007);

        // Wait for the server to read the partial request before sending the second part.
        let mut stream = connect(port);
        let (first, rest) = body.split_at(11);
        write!(
            stream,
            "POST /rpc/calc HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n{first}",
            body.len()
        )
        .unwrap();
        const ACK: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
        let mut buffer = [0; ACK.len()];
        stream.read_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, ACK);
        stream.write_all(rest.as_bytes()).unwrap();
        assert_eq!(reply(stream, 200)["result"], 1007);

        let large = format!(r#"{{"args":[-5,{}7]}}"#, " ".repeat(20 * 1024));
        assert_eq!(reply(post(port, "calc", &large), 200)["result"], 1007);
    }

    #[test]
    fn http_rejects_bad_framing_and_keeps_serving() {
        let mut db = Database::new();
        let port = db.start(&module(CALC));
        for (headers, status) in [
            ("Transfer-Encoding: chunked", 501),
            ("Content-Length: 2\r\nContent-Length: 3", 400),
            ("Content-Length: abc", 400),
            ("Content-Length: -1", 400),
            ("Content-Length: 8388609", 413),
        ] {
            let mut stream = connect(port);
            write!(stream, "POST /rpc/calc HTTP/1.1\r\n{headers}\r\n\r\n").unwrap();
            reply(stream, status);
        }
        let mut stream = connect(port);
        let body = r#"{"args":[-5,7]}"#;
        write!(
            stream,
            "POST /rpc/calc HTTP/1.1\r\nContent-Length: 100\r\n\r\n{body}"
        )
        .unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        reply(stream, 400);
        assert_eq!(rpc(port, "calc", json!([-5, 7]))["result"], 1007);
    }

    #[test]
    fn invalid_arguments_never_reach_a_mutating_handler() {
        let mut db = Database::new();
        let port = db.start(&module(
            "
            @server durable table T { n: u64 }
            @server fn save(n: u64, i: i64, f: f64, b: bool, s: str) -> u64 uses { T } {
                T.insert(n);
                T.len()
            }
        ",
        ));
        for body in [
            r#"{"args":[1,-2,3,true]}"#,
            r#"{"args":[1,-2,3,true,"x",4]}"#,
            r#"{"args":[-1,-2,3,true,"x"]}"#,
            r#"{"args":[1.5,-2,3,true,"x"]}"#,
            r#"{"args":[18446744073709551616,-2,3,true,"x"]}"#,
            r#"{"args":[1,9223372036854775808,3,true,"x"]}"#,
            r#"{"args":[1,-9223372036854775809,3,true,"x"]}"#,
            r#"{"args":[1,-2,1e999,true,"x"]}"#,
            r#"{"args":["1",-2,3,true,"x"]}"#,
            r#"{"args":[1,null,3,true,"x"]}"#,
            r#"{"args":[1,-2,[],true,"x"]}"#,
            r#"{"args":[1,-2,3,2,"x"]}"#,
            r#"{"args":[1,-2,3,"true","x"]}"#,
            r#"{"args":[1,-2,3,true,{}]}"#,
            r#"{"args":[1,-2,3,true,"x"]"#,
        ] {
            reply(post(port, "save", body), 400);
        }
        db.check("NOT EXISTS (SELECT 1 FROM T)");
        assert_eq!(
            rpc(port, "save", json!([1, -2, 3.5, true, "x"]))["result"],
            1
        );
    }

    #[test]
    fn typed_arguments_preserve_sign_order_booleans_and_string_delimiters() {
        let mut db = Database::new();
        let port = db.start(&module(&format!(
            r#"
            {CALC}
            @server fn flag(b: bool) -> bool {{ b }}
            @server fn intact(s: str) -> bool {{ s == "before,]after" }}
        "#
        )));
        assert_eq!(rpc(port, "calc", json!([-5, 7]))["result"], 1007);
        for (arg, expected) in [
            (json!(true), true),
            (json!(false), false),
            (json!(0), false),
            (json!(1), true),
        ] {
            assert_eq!(rpc(port, "flag", json!([arg]))["result"], expected);
        }
        assert_eq!(
            rpc(port, "intact", json!(["before,]after"]))["result"],
            true
        );
    }

    #[test]
    fn faulting_main_leaves_no_bootstrap_rows() {
        let mut db = Database::new();
        let m = module(
            "
            @server durable table Accounts { balance: u64 }
            @server fn share(total: u64, people: u64) -> u64 { total / people }
            fn main() -> u64 uses { Accounts } {
                Accounts.insert(10);
                Accounts.insert(20);
                share(100, Accounts.len() - 2)
            }
        ",
        );
        let err = db.refused(&m);
        assert!(err.contains("main") && err.contains("div_by_zero"), "{err}");
        db.check("NOT EXISTS (SELECT 1 FROM sqlite_master)");

        let different = module(
            "
            @server durable table Accounts { code: str, active: bool }
            @server fn add(code: str, active: bool) -> u64 uses { Accounts } {
                Accounts.insert(code, active);
                Accounts.len()
            }
        ",
        );
        let port = db.start(&different);
        assert_eq!(rpc(port, "add", json!(["DE-77", true]))["result"], 1);
    }

    #[test]
    fn rejected_save_returns_json_and_rolls_back_prior_inserts() {
        let mut db = Database::new();
        let port = db.start(&module(
            "
            @server durable table T { n: u64 }
            @server fn save() -> u64 uses { T } {
                T.insert(1);
                T.insert(2);
                T.len()
            }
        ",
        ));
        db.open()
            .exec(
                "CREATE TRIGGER reject_second BEFORE INSERT ON T WHEN NEW.n = 2
            BEGIN SELECT RAISE(ABORT, 'save rejected'); END;",
            )
            .unwrap();
        reply(post(port, "save", r#"{"args":[]}"#), 500);
        db.check("NOT EXISTS (SELECT 1 FROM T)");
    }

    #[test]
    fn wrong_storage_class_is_neither_disclosed_nor_overwritten() {
        let mut db = Database::new();
        let port = db.start(&module(BANK));
        db.open()
            .exec("UPDATE Accounts SET balance = 'private-value'")
            .unwrap();
        let error = reply(post(port, "balance", r#"{"args":[0]}"#), 500);
        assert!(!error.to_string().contains("private-value"), "{error}");
        db.check("(SELECT balance FROM Accounts WHERE __key = 0) = 'private-value'");
    }

    #[test]
    fn live_requests_use_fresh_randomness_and_wall_time() {
        let mut db = Database::new();
        let m = module(
            "
            @server fn token() -> u64 uses { Rand } { Rand.next_u64() }
            @server fn now() -> u64 uses { Clock } { Clock.now() }
        ",
        );
        let seconds = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
        };
        let mut tokens = HashSet::new();
        for _ in 0..2 {
            let port = db.start(&m);
            for _ in 0..4 {
                let token = rpc(port, "token", json!([]))["result"].as_u64().unwrap();
                assert!(tokens.insert(token), "repeated token");
            }
            let before = seconds();
            let now = rpc(port, "now", json!([]))["result"].as_u64().unwrap();
            assert!((before - 3..=seconds() + 3).contains(&now), "{now}");
        }
    }

    fn journal_version_bytes(db: &Database) -> [u8; 2] {
        let bytes = fs::read(db.path()).unwrap();
        assert!(
            bytes.len() >= 20,
            "database file too small: {}",
            bytes.len()
        );
        [bytes[18], bytes[19]]
    }

    #[test]
    fn atomic_adoption_leaves_no_schema_table_on_row_mismatch() {
        let mut db = Database::new();
        db.open()
            .exec("CREATE TABLE T (__key INTEGER PRIMARY KEY, n INTEGER NOT NULL); INSERT INTO T VALUES (0, 2);")
            .unwrap();
        let as_bool = module("@server durable table T { n: bool }");
        assert!(db.open().ensure_schema(&as_bool).is_err());
        db.check("NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name = '__axiom_schema')");
        db.refused(&as_bool);
        db.check("NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name = '__axiom_schema')");

        let as_u64 = module(
            "
            @server durable table T { n: u64 }
            @server fn get(k: Key<T>) -> u64 uses { T } { T[k].n }
        ",
        );
        let port = db.start(&as_u64);
        assert_eq!(rpc(port, "get", json!([0]))["result"], 2);
        let mut loaded = Interpreter::new(&as_u64, 1);
        assert_eq!(
            db.open()
                .load_into_world(&as_u64, &mut loaded.world)
                .unwrap(),
            1
        );
        assert_eq!(loaded.world.tables["T"][0]["n"], Value::U64(2));
        db.check("EXISTS (SELECT 1 FROM sqlite_master WHERE name = '__axiom_schema')");
    }

    #[test]
    fn refused_module_has_no_file_or_journal_mode_side_effects() {
        let bad_struct = module(
            "
            struct Point { x: u64 }
            @server durable table T { p: Point }
        ",
        );
        let fresh = Database::new();
        fresh.refused(&bad_struct);
        assert!(
            !fresh.path().exists(),
            "refused module created a database file"
        );

        let db = Database::new();
        db.open()
            .exec("CREATE TABLE T (__key INTEGER PRIMARY KEY, n INTEGER NOT NULL); INSERT INTO T VALUES (0, 2);")
            .unwrap();
        assert_eq!(journal_version_bytes(&db), [1, 1]);

        assert!(db.open().ensure_schema(&bad_struct).is_err());
        assert_eq!(journal_version_bytes(&db), [1, 1]);

        let as_bool = module("@server durable table T { n: bool }");
        assert!(db.open().ensure_schema(&as_bool).is_err());
        assert_eq!(journal_version_bytes(&db), [1, 1]);
        db.refused(&as_bool);
        assert_eq!(journal_version_bytes(&db), [1, 1]);

        let as_u64 = module("@server durable table T { n: u64 }");
        db.open().ensure_schema(&as_u64).unwrap();
        assert_eq!(journal_version_bytes(&db), [2, 2]);
    }

    #[test]
    fn legacy_alias_text_columns_migrate_safely_and_reject_invalid_cases() {
        let aliased = module(
            "
            type Id = u64;
            type Delta = i64;
            type Flag = bool;
            type Ref = Key<A>;
            @server durable table A { v: u64 }
            @server durable table T { id: Id, delta: Delta, flag: Flag, target: Ref }
            @server fn read_id(k: Key<T>) -> u64 uses { T } { T[k].id }
            @server fn read_delta(k: Key<T>) -> i64 uses { T } { T[k].delta }
            @server fn read_flag(k: Key<T>) -> bool uses { T } { T[k].flag }
            @server fn read_ref(k: Key<T>) -> Key<A> uses { T } { T[k].target }
            @server fn follow_ref(k: Key<T>) -> u64 uses { T, A } { let a = T[k].target; A[a].v }
        ",
        );

        let setup_legacy = |db: &Database, second_id: &str| {
            db.open()
                .exec(&format!(
                    "
                    CREATE TABLE A (__key INTEGER PRIMARY KEY, v INTEGER NOT NULL);
                    INSERT INTO A VALUES (5, 99);
                    CREATE TABLE T (
                        __key INTEGER PRIMARY KEY,
                        id TEXT NOT NULL,
                        delta TEXT NOT NULL,
                        flag TEXT NOT NULL,
                        target TEXT NOT NULL
                    );
                    INSERT INTO T VALUES
                        (3, '42', '-5', '1', '5'),
                        (10, '{second_id}', '0', '0', '5');
                "
                ))
                .unwrap();
        };

        let mut db = Database::new();
        setup_legacy(&db, "-1");
        db.open()
            .exec(
                "
                CREATE TABLE Audit (k INTEGER NOT NULL);
                CREATE INDEX idx_t_id ON T(id);
                CREATE TRIGGER trg_t_insert AFTER INSERT ON T
                BEGIN INSERT INTO Audit VALUES (NEW.__key); END;
            ",
            )
            .unwrap();

        let port = db.start(&aliased);
        assert_eq!(rpc(port, "read_id", json!([3]))["result"], 42);
        assert_eq!(rpc(port, "read_id", json!([10]))["result"], u64::MAX);
        assert_eq!(rpc(port, "read_delta", json!([3]))["result"], -5);
        assert_eq!(rpc(port, "read_delta", json!([10]))["result"], 0);
        assert_eq!(rpc(port, "read_flag", json!([3]))["result"], true);
        assert_eq!(rpc(port, "read_flag", json!([10]))["result"], false);
        assert_eq!(rpc(port, "read_ref", json!([3]))["result"], 5);
        assert_eq!(rpc(port, "follow_ref", json!([3]))["result"], 99);

        let mut loaded = Interpreter::new(&aliased, 1);
        assert_eq!(
            db.open()
                .load_into_world(&aliased, &mut loaded.world)
                .unwrap(),
            3
        );
        assert_eq!(
            loaded.world.tables["T"][0],
            BTreeMap::from([
                ("id".into(), Value::U64(42)),
                ("delta".into(), Value::I64(-5)),
                ("flag".into(), Value::Bool(true)),
                ("target".into(), Value::Key("A".into(), 0)),
            ])
        );
        assert_eq!(
            loaded.world.tables["T"][1],
            BTreeMap::from([
                ("id".into(), Value::U64(u64::MAX)),
                ("delta".into(), Value::I64(0)),
                ("flag".into(), Value::Bool(false)),
                ("target".into(), Value::Key("A".into(), 0)),
            ])
        );
        db.check(
            "(SELECT group_concat(name || ':' || type) FROM
                (SELECT name, type FROM pragma_table_info('T') ORDER BY cid))
             = '__key:INTEGER,id:INTEGER,delta:INTEGER,flag:INTEGER,target:INTEGER'",
        );
        db.check(
            "(SELECT COUNT(*) FROM T WHERE
                typeof(id) = 'integer' AND typeof(delta) = 'integer'
                AND typeof(flag) = 'integer' AND typeof(target) = 'integer') = 2",
        );
        db.check("(SELECT group_concat(__key) FROM (SELECT __key FROM T ORDER BY __key)) = '3,10'");
        db.check(
            "EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_t_id')
             AND EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = 'trg_t_insert')",
        );
        db.check("NOT EXISTS (SELECT 1 FROM Audit)");

        let bad = Database::new();
        setup_legacy(&bad, "4x");
        assert!(bad.open().ensure_schema(&aliased).is_err());
        bad.refused(&aliased);
        bad.check("NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name = '__axiom_schema')");
        bad.check(
            "(SELECT group_concat(name || ':' || type) FROM
                (SELECT name, type FROM pragma_table_info('T') ORDER BY cid))
             = '__key:INTEGER,id:TEXT,delta:TEXT,flag:TEXT,target:TEXT'",
        );
        bad.check(
            "(SELECT typeof(id) = 'text' AND id = '42' FROM T WHERE __key = 3)
             AND (SELECT typeof(id) = 'text' AND id = '4x' FROM T WHERE __key = 10)",
        );

        let direct = Database::new();
        direct
            .open()
            .exec("CREATE TABLE T (__key INTEGER PRIMARY KEY, n TEXT NOT NULL); INSERT INTO T VALUES (0, '42');")
            .unwrap();
        let plain = module("@server durable table T { n: u64 }");
        assert!(direct.open().ensure_schema(&plain).is_err());
        direct.refused(&plain);
        direct.check("NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name = '__axiom_schema')");
        direct.check("(SELECT type FROM pragma_table_info('T') WHERE name = 'n') = 'TEXT'");
    }

    // The version that made f64 columns as TEXT stored 2.5 as '0'.
    #[test]
    fn legacy_text_columns_of_f64_are_refused_because_their_values_were_lost() {
        for ty in ["f64", "Rate", "f32"] {
            let db = Database::new();
            db.open()
                .exec("CREATE TABLE T (__key INTEGER PRIMARY KEY, id TEXT NOT NULL, rate TEXT NOT NULL); INSERT INTO T VALUES (0, '42', '0');")
                .unwrap();
            let m = module(&format!(
                "type Id = u64; type Rate = f64; @server durable table T {{ id: Id, rate: {ty} }}"
            ));
            for err in [db.open().ensure_schema(&m).unwrap_err(), db.refused(&m)] {
                assert!(
                    err.contains("`rate`") && err.contains("stored f64 values as 0"),
                    "{ty}: {err}"
                );
            }
            db.check("NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name = '__axiom_schema')");
            db.check(
                "(SELECT typeof(id) = 'text' AND id = '42' AND typeof(rate) = 'text' AND rate = '0' FROM T)",
            );
        }
    }

    #[test]
    fn manual_alter_table_and_schema_reset_migrations() {
        let mut db = Database::new();
        let m1 = module("@server durable table T { n: u64 }");
        db.open().ensure_schema(&m1).unwrap();
        db.open().exec("INSERT INTO T VALUES (0, 10)").unwrap();

        db.open()
            .exec("ALTER TABLE T ADD COLUMN m INTEGER NOT NULL DEFAULT 0")
            .unwrap();
        let m2 = module("@server durable table T { n: u64, m: u64 }");
        db.start(&m2);
        let mut loaded = Interpreter::new(&m2, 1);
        assert_eq!(
            db.open().load_into_world(&m2, &mut loaded.world).unwrap(),
            1
        );
        assert_eq!(loaded.world.tables["T"][0]["n"], Value::U64(10));
        assert_eq!(loaded.world.tables["T"][0]["m"], Value::U64(0));
        db.check("(SELECT columns FROM __axiom_schema WHERE name = 'T') = 'm: u64, n: u64'");

        if let Some(srv) = db.server.take() {
            srv.stop();
        }
        db.open().exec("ALTER TABLE T DROP COLUMN m").unwrap();
        db.start(&m1);
        db.check("(SELECT columns FROM __axiom_schema WHERE name = 'T') = 'n: u64'");

        if let Some(srv) = db.server.take() {
            srv.stop();
        }
        let m_i64 = module("@server durable table T { n: i64 }");
        let err = db.open().ensure_schema(&m_i64).unwrap_err();
        assert!(err.contains("__axiom_schema"), "{err}");
        let err = db.refused(&m_i64);
        assert!(err.contains("__axiom_schema"), "{err}");

        db.open()
            .exec("ALTER TABLE T RENAME COLUMN n TO N")
            .unwrap();
        let renamed = module("@server durable table T { N: i64 }");
        let err = db.open().ensure_schema(&renamed).unwrap_err();
        assert!(err.contains("`n` was stored as u64"), "{err}");
        db.open()
            .exec("ALTER TABLE T RENAME COLUMN N TO n")
            .unwrap();

        db.open()
            .exec("ALTER TABLE T ADD COLUMN k INTEGER NOT NULL DEFAULT 0")
            .unwrap();
        let m_i64_k = module("@server durable table T { n: i64, k: u64 }");
        let err = db.open().ensure_schema(&m_i64_k).unwrap_err();
        assert!(err.contains("__axiom_schema"), "{err}");
        let err = db.refused(&m_i64_k);
        assert!(err.contains("__axiom_schema"), "{err}");
        db.check("(SELECT columns FROM __axiom_schema WHERE name = 'T') = 'n: u64'");

        db.open()
            .exec("DELETE FROM __axiom_schema WHERE name = 'T'")
            .unwrap();
        db.start(&m_i64_k);
        let mut loaded = Interpreter::new(&m_i64_k, 2);
        assert_eq!(
            db.open()
                .load_into_world(&m_i64_k, &mut loaded.world)
                .unwrap(),
            1
        );
        assert_eq!(loaded.world.tables["T"][0]["n"], Value::I64(10));
        assert_eq!(loaded.world.tables["T"][0]["k"], Value::U64(0));
        db.check("(SELECT columns FROM __axiom_schema WHERE name = 'T') = 'k: u64, n: i64'");

        if let Some(srv) = db.server.take() {
            srv.stop();
        }
        db.open()
            .exec("ALTER TABLE T ADD COLUMN b INTEGER NOT NULL DEFAULT 7")
            .unwrap();
        let m_bad_bool = module("@server durable table T { n: i64, k: u64, b: bool }");
        assert!(db.open().ensure_schema(&m_bad_bool).is_err());
        db.refused(&m_bad_bool);
        db.check("(SELECT columns FROM __axiom_schema WHERE name = 'T') = 'k: u64, n: i64'");
    }

    #[test]
    fn key_type_mismatch_sentinel_collision_and_keys_from_world() {
        let m = module(
            "
            @server durable table A { v: u64 }
            @server durable table B { v: u64 }
            @server durable table L { a: Key<A> }
            @server fn insert_b(kb: Key<B>) -> u64 uses { L } { L.insert(kb); 0 }
            @server fn insert_raw(raw: u64) -> u64 uses { L } { L.insert(raw); 0 }
        ",
        );
        let mut db = Database::new();
        let port = db.start(&m);
        db.open()
            .exec("INSERT INTO A VALUES (3, 10), (8, 20); INSERT INTO B VALUES (7, 99);")
            .unwrap();

        reply(post(port, "insert_b", r#"{"args":[7]}"#), 500);
        db.check("NOT EXISTS (SELECT 1 FROM L)");

        // Key 5 is below the highest key in A (8) and absent, so its world position is u64::MAX.
        db.open().exec("INSERT INTO L VALUES (0, 5)").unwrap();
        reply(
            post(port, "insert_raw", &json!({"args": [u64::MAX]}).to_string()),
            500,
        );
        db.check("(SELECT COUNT(*) FROM L) = 1 AND (SELECT a FROM L WHERE __key = 0) = 5");

        assert_eq!(rpc(port, "insert_raw", json!([1]))["persisted_rows"], 1);
        db.check(
            "(SELECT COUNT(*) FROM L) = 2
             AND (SELECT a FROM L WHERE __key = 0) = 5
             AND (SELECT a FROM L WHERE __key = 1) = 8",
        );

        let store = db.open();
        let mut interp = Interpreter::new(&m, 1);
        store.load_into_world(&m, &mut interp.world).unwrap();

        let mut single = Value::Key("A".into(), 1);
        store.keys_from_world(&mut single).unwrap();
        assert_eq!(single, Value::Key("A".into(), 8));

        let mut dangling = Value::Key("A".into(), u64::MAX);
        store.keys_from_world(&mut dangling).unwrap();
        assert_eq!(dangling, Value::Key("A".into(), 5));

        let mut packed = Value::Struct(
            "Pair".into(),
            BTreeMap::from([
                ("first".into(), Value::Key("A".into(), 0)),
                ("second".into(), Value::Key("A".into(), 1)),
                ("count".into(), Value::U64(1)),
            ]),
        );
        store.keys_from_world(&mut packed).unwrap();
        assert_eq!(
            packed,
            Value::Struct(
                "Pair".into(),
                BTreeMap::from([
                    ("first".into(), Value::Key("A".into(), 3)),
                    ("second".into(), Value::Key("A".into(), 8)),
                    ("count".into(), Value::U64(1)),
                ]),
            )
        );
    }

    #[test]
    fn zero_column_durable_table_inserts_and_counts() {
        let m = module(
            "
            @server durable table Z { }
            @server fn add() -> Key<Z> uses { Z } { Z.insert() }
            @server fn count() -> u64 uses { Z } { Z.len() }
        ",
        );
        let mut db = Database::new();
        let port = db.start(&m);
        let first = rpc(port, "add", json!([]));
        assert_eq!(first["result"], 0);
        assert_eq!(first["persisted_rows"], 1);
        let second = rpc(port, "add", json!([]));
        assert_eq!(second["result"], 1);
        assert_eq!(second["persisted_rows"], 1);
        assert_eq!(rpc(port, "count", json!([]))["result"], 2);

        let port = db.start(&m);
        assert_eq!(rpc(port, "count", json!([]))["result"], 2);
        db.check("(SELECT group_concat(__key) FROM (SELECT __key FROM Z ORDER BY __key)) = '0,1'");
    }

    #[test]
    fn http_enforces_header_size_limit_and_colon_spacing() {
        let mut db = Database::new();
        let port = db.start(&module(CALC));
        let body = r#"{"args":[-5,7]}"#;
        let prefix = format!(
            "POST /rpc/calc HTTP/1.1\r\nContent-Length: {}\r\nX-Pad: ",
            body.len()
        );
        let send_padded = |head_bytes: usize| {
            let pad_len = head_bytes - prefix.len() - 4;
            let mut request = Vec::with_capacity(head_bytes + body.len());
            request.extend_from_slice(prefix.as_bytes());
            request.resize(prefix.len() + pad_len, b'a');
            request.extend_from_slice(b"\r\n\r\n");
            assert_eq!(request.len(), head_bytes);
            request.extend_from_slice(body.as_bytes());
            let mut stream = connect(port);
            stream.write_all(&request).unwrap();
            stream
        };

        assert_eq!(reply(send_padded(65_536), 200)["result"], 1007);
        reply(send_padded(65_537), 431);
        reply(send_padded(70 * 1024), 431);

        let mut stream = connect(port);
        write!(
            stream,
            "POST /rpc/calc HTTP/1.1\r\nContent-Length : 11\r\n\r\n{{\"args\":[]}}"
        )
        .unwrap();
        reply(stream, 400);
        assert_eq!(rpc(port, "calc", json!([-5, 7]))["result"], 1007);
    }

    #[test]
    fn refinement_parameters_are_checked_before_handler_runs() {
        let mut db = Database::new();
        let port = db.start(&module(
            r#"
            type Port = u64 where self >= 1 && self <= 65535;
            type Low = Port where self < 1024;
            type Name = str where self != "";
            @server durable table Log { port: u64, name: str }
            @server fn record(p: Low, name: Name) -> u64 uses { Log } {
                Log.insert(p, name);
                Log.len()
            }
            type Pos = u64 where self > 0;
            type Small = Pos where 100 / self > 1;
            @server fn small(n: Small) -> u64 { n }
        "#,
        ));
        for args in [
            json!([0, "ok"]),
            json!([1024, "ok"]),
            json!([70_000, "ok"]),
            json!([80, ""]),
        ] {
            reply(
                post(port, "record", &json!({"args": args}).to_string()),
                400,
            );
        }
        db.check("NOT EXISTS (SELECT 1 FROM Log)");
        // The condition of the base comes first, so the division never sees 0.
        let error = reply(post(port, "small", r#"{"args":[0]}"#), 400);
        assert!(error.to_string().contains("not a `Pos`"), "{error}");

        assert_eq!(rpc(port, "record", json!([1, "a"]))["result"], 1);
        assert_eq!(rpc(port, "record", json!([1023, "b"]))["result"], 2);
        db.check(
            "(SELECT group_concat(port || ':' || name) FROM
                (SELECT port, name FROM Log ORDER BY __key)) = '1:a,1023:b'",
        );
    }

    #[test]
    fn refinement_conditions_can_read_durable_tables() {
        let mut db = Database::new();
        let m = module(
            "
            @server durable table A { active: bool, hits: u64 }
            type Live = Key<A> where A[self].active;
            type Idx = u64 where self < A.len();
            @server fn hits(k: Live) -> u64 uses { A } { A[k].hits }
            @server fn copy(k: Live) -> u64 uses { A } { A.insert(true, A[k].hits); A.len() }
            @server fn index(i: Idx) -> u64 { i }
            @server fn note(i: Idx) -> u64 uses { A } { A.insert(true, i); A.len() }
        ",
        );
        db.open().ensure_schema(&m).unwrap();
        // The positions of these rows are 0, 1 and 2.
        db.open()
            .exec("INSERT INTO A VALUES (3, 1, 30), (7, 0, 70), (12, 1, 120)")
            .unwrap();
        let port = db.start(&m);
        let refused = |name: &str, arg: u64| {
            let body = json!({ "args": [arg] }).to_string();
            reply(post(port, name, &body), 400).to_string()
        };

        assert_eq!(rpc(port, "hits", json!([3]))["result"], 30);
        assert_eq!(rpc(port, "hits", json!([12]))["result"], 120);
        for name in ["hits", "copy"] {
            let error = refused(name, 7);
            assert!(error.contains("not a `Live`"), "{error}");
            for missing in [0, 1, 2, 13] {
                let error = refused(name, missing);
                assert!(error.contains("of `Live`"), "{error}");
            }
        }

        assert_eq!(rpc(port, "index", json!([2]))["result"], 2);
        for name in ["index", "note"] {
            let error = refused(name, 3);
            assert!(error.contains("not a `Idx`"), "{error}");
        }
        assert_eq!(rpc(port, "copy", json!([12]))["result"], 4);
        // The conditions see the row that the last request inserted.
        assert_eq!(rpc(port, "hits", json!([13]))["result"], 120);
        assert_eq!(rpc(port, "note", json!([3]))["result"], 5);
        db.check(
            "(SELECT group_concat(__key || ':' || hits) FROM (SELECT * FROM A ORDER BY __key))
                = '3:30,7:70,12:120,13:120,14:3'",
        );
    }

    // Tier 0 accepts a condition that calls a function with effects.
    #[test]
    fn refinement_conditions_cannot_change_durable_tables() {
        let mut db = Database::new();
        let port = db.start(&module(
            "
            @server durable table A { n: u64 }
            @server fn bump() -> bool uses { A } { A.insert(1); true }
            type Bump = u64 where bump();
            @server fn read(x: Bump) -> u64 { x }
            @server fn write(x: Bump) -> u64 uses { A } { A.insert(x); A.len() }
        ",
        ));
        for name in ["read", "write"] {
            let error = reply(post(port, name, r#"{"args":[5]}"#), 400).to_string();
            assert!(error.contains("changed a durable table"), "{error}");
        }
        db.check("NOT EXISTS (SELECT 1 FROM A)");
    }

    // `u8` and the like are aliases in the standard library, which `module` does not link.
    #[test]
    fn compact_numbers_are_accepted_and_checked_as_arguments() {
        let mut db = Database::new();
        let port = db.start(&module(
            "
            type Small = u8 where self > 0;
            @server fn byte(n: u8) -> u64 { n }
            @server fn half(n: u16) -> u64 { n }
            @server fn word(n: u32) -> u64 { n }
            @server fn signed(n: i32) -> i64 { n }
            @server fn small(n: Small) -> u64 { n }
            @server fn float(x: f32) -> bool { x > 1.25 }
        ",
        ));
        for (name, good, bad) in [
            ("byte", vec![0i64, 255], vec![-1i64, 256]),
            ("half", vec![0, 65_535], vec![-1, 65_536]),
            ("word", vec![0, 4_294_967_295], vec![-1, 4_294_967_296]),
            (
                "signed",
                vec![-2_147_483_648, 2_147_483_647],
                vec![-2_147_483_649, 2_147_483_648],
            ),
            ("small", vec![1, 255], vec![0, 256]),
        ] {
            for n in good {
                assert_eq!(rpc(port, name, json!([n]))["result"], n, "{name}");
            }
            for n in bad {
                let body = json!({ "args": [n] }).to_string();
                reply(post(port, name, &body), 400);
            }
        }
        assert_eq!(rpc(port, "float", json!([1.5]))["result"], true);
        assert_eq!(rpc(port, "float", json!([-0.5]))["result"], false);
        reply(post(port, "float", r#"{"args":["1.5"]}"#), 400);
    }

    #[test]
    fn compact_number_columns_work_in_new_and_legacy_databases() {
        let m = module(
            "
            @server durable table T { a: u8, b: u16, c: u32, d: i32 }
            @server fn add(c: u32, d: i32) -> u64 uses { T } { T.insert(255, 65535, c, d); T.len() }
            @server fn read_c(k: Key<T>) -> u64 uses { T } { T[k].c }
            @server fn read_d(k: Key<T>) -> i64 uses { T } { T[k].d }
        ",
        );
        for legacy in [false, true] {
            let mut db = Database::new();
            if legacy {
                db.open()
                    .exec(
                        "CREATE TABLE T (__key INTEGER PRIMARY KEY, a TEXT NOT NULL,
                            b TEXT NOT NULL, c TEXT NOT NULL, d TEXT NOT NULL);
                         INSERT INTO T VALUES (0, '255', '65535', '4294967295', '-7');",
                    )
                    .unwrap();
            }
            let port = db.start(&m);
            if !legacy {
                rpc(port, "add", json!([4_294_967_295u64, -7]));
            }
            assert_eq!(rpc(port, "add", json!([5, 6]))["result"], 2);
            assert_eq!(rpc(port, "read_c", json!([0]))["result"], 4_294_967_295u64);
            assert_eq!(rpc(port, "read_d", json!([0]))["result"], -7);
            db.check(
                "(SELECT count(*) FROM T WHERE typeof(a) = 'integer' AND typeof(b) = 'integer'
                    AND typeof(c) = 'integer' AND typeof(d) = 'integer') = 2",
            );
            db.check(
                "(SELECT columns FROM __axiom_schema WHERE name = 'T')
                    = 'a: u64, b: u64, c: u64, d: i64'",
            );
        }

        let mut db = Database::new();
        let port = db.start(&module(
            "
            @server durable table F { x: f32 }
            @server fn add(x: f32) -> u64 uses { F } { F.insert(x); F.len() }
        ",
        ));
        rpc(port, "add", json!([1.5]));
        db.check("(SELECT typeof(x) = 'real' AND x = 1.5 FROM F)");
    }

    const LIB: (&str, &str) = (
        "lib.ax",
        "module lib
         pub durable table T { n: u64, up: Key<T> }
         pub fn put(n: u64) -> u64 uses { T } { let k = T.insert(n, 0); T.len() }
         pub fn total() -> u64 uses { T } { T.sum(n) }",
    );
    const USE_LIB: (&str, &str) = (
        "main.ax",
        "module main
         import lib;
         fn main() -> u64 uses { lib::T } { lib::put(5) * 1000 + lib::total() }",
    );
    /// The tables of `LIB` and their record as a version without the names of modules made them.
    const OLD_T: &str =
        "CREATE TABLE T (__key INTEGER PRIMARY KEY, n INTEGER NOT NULL, up INTEGER NOT NULL);
        INSERT INTO T VALUES (0, 10, 0), (1, 20, 1);";
    const RECORD: &str =
        "CREATE TABLE __axiom_schema (name TEXT PRIMARY KEY, columns TEXT NOT NULL);";
    const RECORD_T: &str = "INSERT INTO __axiom_schema VALUES ('T', 'n: u64, up: Key<T>');";

    fn sum_module(module: &str, table: &str, n: u64) -> String {
        format!(
            "module {module}
             pub durable table {table} {{ n: u64 }}
             pub fn put() -> u64 uses {{ {table} }} {{ let k = {table}.insert({n}); {table}.sum(n) }}"
        )
    }

    fn sum_table(table: &str, n: u64) -> String {
        format!(
            "CREATE TABLE {table} (__key INTEGER PRIMARY KEY, n INTEGER NOT NULL);
             INSERT INTO {table} VALUES (0, {n});
             INSERT INTO __axiom_schema VALUES ('{table}', 'n: u64');"
        )
    }

    impl Database {
        /// The value of the program in `files`, or the error.
        fn run(&self, files: &[(&str, &str)]) -> Result<u64, String> {
            for (name, text) in files {
                fs::write(self.dir.join(name), text).unwrap();
            }
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"))
                .args(["run", "main.ax", "--db", "test.db"])
                .current_dir(&self.dir)
                .output()
                .unwrap();
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
            }
            let out = String::from_utf8(out.stdout).unwrap();
            let (_, value) = out.trim_end().rsplit_once(' ').unwrap();
            Ok(value.parse().unwrap_or_else(|_| panic!("{out}")))
        }

        /// The refusal of the program, which leaves the file as it is.
        fn refusal(&self, files: &[(&str, &str)]) -> String {
            let before = fs::read(self.path()).unwrap();
            let error = self.run(files).expect_err("the old table is not reported");
            assert!(error.contains("Nothing was changed"), "{error}");
            assert_eq!(fs::read(self.path()).unwrap(), before, "{error}");
            error
        }
    }

    /// The commands that a refusal prints.
    fn commands(error: &str) -> Vec<&str> {
        let quoted = error.split('`').skip(1).step_by(2);
        let is_sql = |s: &&str| s.starts_with("BEGIN;") || s.starts_with("CREATE ");
        quoted.filter(is_sql).collect()
    }

    /// Runs the program in `files` on the tables of `old`. While it is refused with `count`
    /// commands, runs the one at the next place of `choices`. Then it has `value`.
    #[track_caller]
    fn migrates(
        files: &[(&str, &str)],
        old: &str,
        choices: &[(usize, usize)],
        value: u64,
    ) -> Database {
        let db = Database::new();
        db.open().exec(old).unwrap();
        for (choice, count) in choices {
            let error = db.refusal(files);
            let commands = commands(&error);
            assert_eq!(commands.len(), *count, "{error}");
            db.open().exec(commands[*choice]).unwrap();
        }
        assert_eq!(db.run(files), Ok(value));
        db
    }

    /// The program in `files` is refused on the tables of `old`, and each of `owners` has the reason
    /// why it cannot have the rows of `T`.
    #[track_caller]
    fn refuses(files: &[(&str, &str)], old: &str, owners: &[(&str, &str)]) {
        let db = Database::new();
        db.open().exec(old).unwrap();
        let error = db.refusal(files);
        for (owner, reason) in owners {
            let text = format!("If the rows of `T` belong to `{owner}`, change the columns first, because `T` has another schema: {reason}.");
            assert!(error.contains(&text), "{error}");
            let rename = format!("RENAME TO \"{owner}\"");
            assert!(!error.contains(&rename), "{error}");
        }
    }

    #[test]
    fn a_table_without_the_name_of_its_module_is_kept_by_the_printed_command() {
        let files = [LIB, USE_LIB];
        let old = format!("{RECORD}{OLD_T}{RECORD_T}");
        let db = migrates(&files, &old, &[(0, 2)], 3035);
        db.check("(SELECT group_concat(n) = '10,20,5' AND group_concat(up) = '0,1,0' FROM lib__T)");
        db.check("(SELECT group_concat(name) = 'lib__T' FROM __axiom_schema)");
        let db = migrates(&files, &old, &[(1, 2)], 1005);
        db.check("(SELECT group_concat(n) = '10,20' FROM T)");
        // A database that is older than the record of the types.
        migrates(&files, OLD_T, &[(0, 2)], 3035);
        // A trigger does not take the name of a table.
        let trigger = "CREATE TRIGGER lib__T AFTER INSERT ON T BEGIN SELECT 1; END;";
        migrates(&files, &format!("{old}{trigger}"), &[(0, 2)], 3035);

        // Tables of three modules refer to the old one.
        let lib2 = (
            "lib2.ax",
            "module lib2\nimport lib;\npub durable table U { k: Key<T>, f: f64 }",
        );
        let main = (
            "main.ax",
            "module main
             import lib;
             import lib2;
             durable table E { k: Key<lib::T>, n: u64 }
             fn main() -> u64 uses { lib::T, lib2::U, E } {
                 let k = lib::T.insert(7, 0);
                 let e = E.insert(k, 3);
                 let u = lib2::U.insert(k, 2.5);
                 lib2::U.len() * 1000000 + E.len() * 100000 + lib::put(5) * 1000 + lib::total()
             }",
        );
        let old = format!(
            "{old}
             CREATE TABLE U (__key INTEGER PRIMARY KEY, k INTEGER NOT NULL, f REAL NOT NULL);
             INSERT INTO U VALUES (0, 1, 1.5);
             INSERT INTO __axiom_schema VALUES ('U', 'f: f64, k: Key<T>');
             CREATE TABLE E (__key INTEGER PRIMARY KEY, k INTEGER NOT NULL, n INTEGER NOT NULL);
             INSERT INTO E VALUES (0, 1, 4);
             INSERT INTO __axiom_schema VALUES ('E', 'k: Key<T>, n: u64');"
        );
        let db = migrates(&[LIB, lib2, main], &old, &[(0, 2)], 2_204_042);
        db.check("(SELECT group_concat(k || ':' || n) = '1:4,2:3' FROM E)");
        db.check("(SELECT group_concat(k || ':' || f) = '1:1.5,2:2.5' FROM lib2__U)");
    }

    #[test]
    fn an_old_table_that_can_belong_to_more_than_one_module_is_the_choice_of_the_user() {
        let (a, b) = (sum_module("a", "T", 7), sum_module("b", "T", 100));
        let main_of_two = "module main
            import a;
            import b;
            fn main() -> u64 uses { a::T, b::T } { a::put() * 1000 + b::put() }";
        let files = [("a.ax", &a[..]), ("b.ax", &b), ("main.ax", main_of_two)];
        let old = format!("{RECORD}{}", sum_table("T", 11));
        for (choice, value) in [(0, 18_100), (1, 7_111), (2, 7_100)] {
            migrates(&files, &old, &[(choice, 3)], value);
        }

        let main = USE_LIB.1.replace(
            "fn main() -> u64 uses { lib::T } {",
            "durable table T { n: u64, up: Key<T> }
             fn main() -> u64 uses { lib::T, T } { T.len() * 1000000 +",
        );
        let old = format!("{RECORD}{OLD_T}{RECORD_T}");
        for (choice, value) in [(0, 3035), (1, 2_001_005)] {
            migrates(&[LIB, ("main.ax", &main)], &old, &[(choice, 2)], value);
        }

        // The new name of one table is the old name of the other, and each has keys of its own rows.
        let module = |name: &str, table: &str, n: u64| {
            format!(
                "module {name}
                 pub durable table {table} {{ n: u64, up: Key<{table}> }}
                 pub fn put() -> u64 uses {{ {table} }} {{ let k = {table}.insert({n}, 0); {table}.sum(n) }}"
            )
        };
        let (a, b) = (module("a", "T", 7), module("b", "a__T", 100));
        let main = main_of_two.replace("b::T", "b::a__T");
        let files = [("a.ax", &a[..]), ("b.ax", &b), ("main.ax", &main)];
        let old = format!(
            "{RECORD}{OLD_T}{RECORD_T}
             CREATE TABLE a__T (__key INTEGER PRIMARY KEY, n INTEGER NOT NULL, up INTEGER NOT NULL);
             INSERT INTO a__T VALUES (0, 200, 0);
             INSERT INTO __axiom_schema VALUES ('a__T', 'n: u64, up: Key<a__T>');"
        );
        let db = migrates(&files, &old, &[(0, 2), (0, 2)], 37_300);
        for table in ["a__T", "b__a__T"] {
            db.check(&format!(
                "(SELECT columns = 'n: u64, up: Key<{table}>' FROM __axiom_schema WHERE name = '{table}')"
            ));
        }
    }

    #[test]
    fn a_key_follows_its_table_to_the_new_name() {
        let refused = |db: &Database, main: &str, files: &[(&str, &str)], old: &str, new: &str| {
            let files = [files, &[("main.ax", main)]].concat();
            let error = db.run(&files).unwrap_err();
            let column = format!("column `k` was stored as {old}, but the module has {new}");
            assert!(error.contains(&column), "{error}");
        };
        // The user gives the rows to `b`, so the key of the entry is no key of `a` any more.
        let (a, b) = (sum_module("a", "V", 999), sum_module("b", "V", 77));
        let modules = [("a.ax", &a[..]), ("b.ax", &b)];
        let main = "module main
            import a;
            import b;
            durable table Orders { k: Key<a::V> }
            fn main() -> u64 uses { a::V, b::V, Orders } { a::put() + b::V.sum(n) + Orders.len() }";
        let db = Database::new();
        let old = format!(
            "{RECORD}{}
             CREATE TABLE Orders (__key INTEGER PRIMARY KEY, k INTEGER NOT NULL);
             INSERT INTO Orders VALUES (0, 0);
             INSERT INTO __axiom_schema VALUES ('Orders', 'k: Key<V>');",
            sum_table("V", 77)
        );
        db.open().exec(&old).unwrap();
        let error = db.refusal(&[modules[0], modules[1], ("main.ax", main)]);
        assert_eq!(commands(&error).len(), 3, "{error}");
        db.open().exec(commands(&error)[1]).unwrap();
        refused(&db, main, &modules, "Key<b__V>", "Key<a__V>");

        // The program of `a` takes the table, and then the program of `b` finds its keys.
        let a = sum_module("a", "T", 7);
        let b = "module b
            pub durable table T { n: u64 }
            pub durable table E { k: Key<T>, m: u64 }
            pub fn put() -> u64 uses { T, E } { let k = T.insert(70); let e = E.insert(k, 1); T[E[0].k].n }";
        let main = "module main\nimport a;\nfn main() -> u64 uses { a::T } { a::put() }";
        let old = format!(
            "{RECORD}{}
             INSERT INTO T VALUES (1, 70);
             CREATE TABLE E (__key INTEGER PRIMARY KEY, k INTEGER NOT NULL, m INTEGER NOT NULL);
             INSERT INTO E VALUES (0, 1, 1);
             INSERT INTO __axiom_schema VALUES ('E', 'k: Key<T>, m: u64');",
            sum_table("T", 7)
        );
        let db = migrates(&[("a.ax", &a), ("main.ax", main)], &old, &[(0, 2)], 84);
        let main = "module main\nimport b;\nfn main() -> u64 uses { b::T, b::E } { b::put() }";
        refused(&db, main, &[("b.ax", b)], "Key<a__T>", "Key<b__T>");
        db.check("(SELECT group_concat(k) = '1' FROM E)");
    }

    #[test]
    fn an_owner_with_other_columns_is_named_with_the_reason() {
        let a = "module a
            pub durable table T { n: u64, m: u64 }
            pub fn put() -> u64 uses { T } { let k = T.insert(7, 1); T.sum(n) }";
        let main = "module main
            import a;
            import b;
            fn main() -> u64 uses { a::T, b::T } { a::put() * 1000 + b::put() }";
        let text = "module b
            pub durable table T { s: str }
            pub fn put() -> u64 uses { T } { let k = T.insert(\"x\"); T.len() }";
        let old = format!("{RECORD}{}", sum_table("T", 11));
        let no_m = ("a__T", "column `m` is missing");
        let files = [("a.ax", a), ("b.ax", text), ("main.ax", main)];
        refuses(&files, &old, &[no_m, ("b__T", "column `s` is missing")]);
        migrates(&files, &old, &[(0, 1)], 7001);

        let b = sum_module("b", "T", 100);
        let files = [("a.ax", a), ("b.ax", &b), ("main.ax", main)];
        refuses(&files, &old, &[no_m]);
        migrates(&files, &old, &[(0, 2)], 7111);
        let old = format!("{old}ALTER TABLE T ADD COLUMN m INTEGER NOT NULL DEFAULT 3;");
        refuses(&files, &old, &[("b__T", "the module has no column `m`")]);
        migrates(&files, &old, &[(0, 2)], 18_100);

        // The columns of the table of the program itself do not fit either.
        let main = USE_LIB.1.replace(
            "fn main() -> u64 uses { lib::T } {",
            "durable table T { n: u64 }
             fn main() -> u64 uses { lib::T, T } { T.len() * 100000 +",
        );
        let files = [LIB, ("main.ax", &main)];
        let old = format!("{RECORD}{OLD_T}{RECORD_T}");
        migrates(&files, &old, &[(0, 2)], 3035);
        let old = "CREATE TABLE T (__key INTEGER PRIMARY KEY, x REAL NOT NULL);";
        refuses(&files, old, &[("lib__T", "column `n` is missing")]);
    }

    #[test]
    fn a_variable_of_an_import_does_not_rename_a_table_of_the_entry() {
        let program = |import: &str, value: &str| {
            format!(
                "module main
                 {import}
                 durable table data {{ n: u64 }}
                 fn main() -> u64 uses {{ data }} {{ let k = data.insert(1); {value} }}"
            )
        };
        let alone = program("", "data.len()");
        let with_lib = program("import lib;", "data.len() * 10 + lib::f(0)");
        let lib = (
            "lib.ax",
            "module lib\npub fn f(data: u64) -> u64 { data + 1 }",
        );
        let db = Database::new();
        for (main, value) in [(&alone, 1), (&with_lib, 21), (&alone, 3), (&with_lib, 41)] {
            assert_eq!(db.run(&[lib, ("main.ax", main)]), Ok(value));
        }
    }

    #[test]
    fn the_server_that_split_writes_asks_for_the_old_table() {
        let db = Database::new();
        fs::write(db.dir.join("lib.ax"), LIB.1).unwrap();
        let app = format!("{}\n@client fn add(a: u64) -> u64 {{ a + 1 }}", USE_LIB.1);
        fs::write(db.dir.join("app.ax"), app).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args(["split", "app.ax", "-o", "out"])
            .current_dir(&db.dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let server = fs::read_to_string(db.dir.join("out/server.ax")).unwrap();
        let old = format!("{RECORD}{OLD_T}{RECORD_T}");
        let files = [("main.ax", &server[..])];
        migrates(&files, &old, &[(0, 2)], 3035);
        let old = format!("{RECORD}{}", sum_table("T", 30));
        refuses(&files, &old, &[("lib__T", "column `up` is missing")]);
        migrates(&files, &old, &[(0, 1)], 1005);
    }

    #[test]
    fn the_name_of_a_module_can_end_with_the_separator() {
        let lib = sum_module("a_", "T", 42);
        let main = "module main\nimport a_;\nfn main() -> u64 uses { a_::T } { a_::put() }";
        let old = format!("{RECORD}{}", sum_table("T", 42));
        migrates(&[("a_.ax", &lib), ("main.ax", main)], &old, &[(0, 2)], 84);
    }

    #[test]
    fn a_key_of_a_table_that_is_not_stored_can_have_its_old_name() {
        let lib = "module volatile
            pub table V { n: u64 }
            pub durable table H { k: Key<V> }
            pub fn go() -> u64 uses { V, H } { let v = V.insert(5); let h = H.insert(v); H.len() }";
        let main = "module main
            import volatile;
            fn main() -> u64 uses { volatile::V, volatile::H } { volatile::go() }";
        let old = format!(
            "{RECORD}
             CREATE TABLE H (__key INTEGER PRIMARY KEY, k INTEGER NOT NULL);
             INSERT INTO H VALUES (0, 0);
             INSERT INTO __axiom_schema VALUES ('H', 'k: Key<V>');"
        );
        let files = [("volatile.ax", lib), ("main.ax", main)];
        migrates(&files, &old, &[(0, 2)], 2);
        let unrelated = "CREATE TABLE V (subject TEXT);";
        migrates(&files, &format!("{old}{unrelated}"), &[(0, 2)], 2);
    }

    #[test]
    fn a_table_that_cannot_be_the_old_one_is_not_renamed() {
        let files = [LIB, USE_LIB];
        // The types differ, so the only command is the one that starts without the rows.
        let other =
            OLD_T.to_owned() + "INSERT INTO __axiom_schema VALUES ('T', 'n: i64, up: Key<T>');";
        let db = migrates(&files, &format!("{RECORD}{other}"), &[(0, 1)], 1005);
        db.check("(SELECT group_concat(n) = '10,20' FROM T)");

        let new = "CREATE TABLE lib__T (__key INTEGER PRIMARY KEY, n INTEGER NOT NULL, up INTEGER NOT NULL);
            INSERT INTO lib__T VALUES (0, 300, 0);
            INSERT INTO __axiom_schema VALUES ('lib__T', 'n: u64, up: Key<lib__T>');";
        let db = migrates(
            &files,
            &format!("{RECORD}{OLD_T}{RECORD_T}{new}"),
            &[],
            2305,
        );
        db.check("(SELECT group_concat(n) = '10,20' FROM T)");

        let subject = "CREATE TABLE T (subject TEXT); INSERT INTO T VALUES ('x');";
        let db = migrates(&files, subject, &[], 1005);
        db.check("(SELECT group_concat(subject) = 'x' FROM T)");

        for (table, choices) in [("user____axiom_schema", &[][..]), ("Branch__T", &[(0, 1)])] {
            let main = format!(
                "module main
                 durable table {table} {{ n: u64 }}
                 fn main() -> u64 uses {{ {table} }} {{ let k = {table}.insert(8); {table}.sum(n) }}"
            );
            let old = format!("{RECORD}{OLD_T}{RECORD_T}");
            let db = migrates(&[("main.ax", &main)], &old, choices, 8);
            db.check("(SELECT group_concat(n) = '10,20' FROM T)");
        }

        // The rows can only be those of the entry.
        let main = USE_LIB.1.replace(
            "fn main() -> u64 uses { lib::T } {",
            "durable table T { n: u64 }
             fn main() -> u64 uses { lib::T, T } { T.sum(n) * 100000 +",
        );
        let old = format!("{RECORD}{}", sum_table("T", 30));
        migrates(&[LIB, ("main.ax", &main)], &old, &[], 3_001_005);
    }
}
