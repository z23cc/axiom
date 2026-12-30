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
        let db = Database::new();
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
        db.check("NOT EXISTS (SELECT 1 FROM Accounts)");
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
}
