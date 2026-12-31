use axiom::acp::analyze_module;
use axiom::ast::{Item, Module, Tier};
use axiom::codegen_wasm::{emit_wasm_module, emit_wasm_module_with_str_abi};
use axiom::durable_sqlite::generate_schema_sql;
use axiom::fmt::format_module;
use axiom::parser::parse_module;
use axiom::server::{start_server_background, RunningServer};
use axiom::smt::VerifyStatus;
use axiom::tier_split::split_fullstack;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The module of `items`, with a client function for each `@server` function. Its `@server` block
/// calls the function, because the server answers only the endpoints of such blocks.
fn module(items: &str) -> Module {
    let mut source = format!("module storage\n{items}\n@client fn ui() -> u64 {{ 1 }}");
    for item in parse_module(&source).unwrap().items {
        let Item::Fn(f) = item else { continue };
        if f.tier != Tier::Server {
            continue;
        }
        let params = f.params.iter();
        let params: Vec<_> = params
            .map(|p| format!("{}: {}", p.name, p.ty.display()))
            .collect();
        let args: Vec<_> = f.params.iter().map(|p| p.name.as_str()).collect();
        let mut uses = f.uses.clone();
        if !uses.iter().any(|name| name == "Net") {
            uses.push("Net".into());
        }
        source.push_str(&format!(
            "\n@client fn ui_{name}({}) -> {} uses {{ {} }} {{ @server {{ {name}({}) }} }}",
            params.join(", "),
            f.ret_ty.display(),
            uses.join(", "),
            args.join(", "),
            name = f.name,
        ));
    }
    parse_module(&source).unwrap()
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

#[test]
fn split_keeps_server_blocks_out_of_client_bundle() {
    let cases = [
        (
            "let",
            "MARKER_LET_01",
            r#"module m
@client fn f(x: u64) -> u64 uses { Net } {
    let v: u64 = @server { let s = "MARKER_LET_01"; s.len() + x };
    v
}"#,
        ),
        (
            "arg",
            "MARKER_ARG_02",
            r#"module m
fn id(v: u64) -> u64 { v }
@client fn f(x: u64) -> u64 uses { Net } {
    id(@server { let s = "MARKER_ARG_02"; s.len() + x })
}"#,
        ),
        (
            "if",
            "MARKER_IF_03",
            r#"module m
@client fn f(x: u64) -> u64 uses { Net } {
    if x > 0 { @server { let s = "MARKER_IF_03"; s.len() + x } } else { 0 }
}"#,
        ),
        (
            "while",
            "MARKER_WHILE_04",
            r#"module m
@client fn f(x: u64) -> u64 uses { Net } {
    let mut i: u64 = 0;
    while @server { let s = "MARKER_WHILE_04"; i < x && s.len() > 0 } {
        i += 1;
    }
    i
}"#,
        ),
        (
            "match",
            "MARKER_MATCH_05",
            r#"module m
@client fn f(x: u64) -> u64 uses { Net } {
    match x {
        0 => @server { let s = "MARKER_MATCH_05"; s.len() },
        _ => x,
    }
}"#,
        ),
        (
            "struct",
            "MARKER_STRUCT_06",
            r#"module m
struct Boxed { v: u64 }
@client fn f(x: u64) -> u64 uses { Net } {
    let b = Boxed { v: @server { let s = "MARKER_STRUCT_06"; s.len() + x } };
    b.v
}"#,
        ),
        (
            "closure",
            "MARKER_CLOSURE_07",
            r#"module m
@client fn f(x: u64) -> u64 uses { Net } {
    let g = |a| @server { let s = "MARKER_CLOSURE_07"; s.len() };
    g(x)
}"#,
        ),
        (
            "method",
            "MARKER_METHOD_08",
            r#"module m
struct S { v: u64 }
impl S {
    fn grab(self) -> u64 uses { Net } {
        let v: u64 = self.v;
        @server { let s = "MARKER_METHOD_08"; s.len() + v }
    }
}
@client fn f(x: u64) -> u64 uses { Net } {
    let o = S { v: x };
    o.grab()
}"#,
        ),
        (
            "callee",
            "MARKER_CALLEE_09",
            r#"module m
fn helper(x: u64) -> u64 uses { Net } {
    @server { let s = "MARKER_CALLEE_09"; s.len() + x }
}
@client fn f(x: u64) -> u64 uses { Net } { helper(x) }"#,
        ),
    ];

    for (place, marker, src) in cases {
        let bundle =
            split_fullstack(&parse_module(src).unwrap()).unwrap_or_else(|e| panic!("{place}: {e}"));
        assert_eq!(bundle.rpc_endpoints.len(), 1, "{place}");
        assert!(
            !bundle
                .client_wasm
                .windows(marker.len())
                .any(|w| w == marker.as_bytes()),
            "{place}: marker leaked into client.wasm"
        );
        assert!(
            !bundle.client_bridge_mjs.contains(marker),
            "{place}: marker leaked into client_bridge.mjs"
        );
        assert!(
            !bundle.rpc_manifest_json.contains(marker),
            "{place}: marker leaked into rpc_manifest.json"
        );
        assert!(
            format_module(&bundle.server_module).contains(marker),
            "{place}: marker missing from server module"
        );
    }
}

#[test]
fn split_and_wasm_keep_secrets_out_of_client() {
    let client_reaches_secret = [
        (
            "direct call",
            "2:",
            "module m\n@client fn f() -> u64 { let _p = secret(42); 0 }",
        ),
        (
            "alias",
            "3:",
            "module m\ntype Pin = Secret<owner, u64>;\n@client fn f(p: Pin) -> u64 { 0 }",
        ),
        (
            "struct field",
            "3:",
            "module m\nstruct Boxed { p: Secret<owner, u64> }\n@client fn f(b: Boxed) -> u64 { 0 }",
        ),
        (
            "struct field with an alias",
            "4:",
            "module m\ntype Pin = Secret<owner, u64>;\nstruct Boxed { p: Pin }\n@client fn f(b: Boxed) -> u64 { 0 }",
        ),
        (
            "parameter",
            "2:",
            "module m\n@client fn f(p: Secret<owner, u64>) -> u64 { 0 }",
        ),
        (
            "shared function",
            "2:",
            "module m\nfn helper() -> u64 { let _p = secret(42); 0 }\n@client fn f() -> u64 { helper() }",
        ),
        (
            "method",
            "4:",
            "module m\nstruct S { v: u64 }\nimpl S {\n    fn peek(self) -> u64 { let _p = secret(self.v); self.v }\n}\n@client fn f(x: u64) -> u64 { let o = S { v: x }; o.peek() }",
        ),
        (
            "drop",
            "4:",
            "module m\nstruct S { v: u64 }\nimpl S {\n    fn drop(self) { let _p = secret(self.v); }\n}\n@client fn f(x: u64) -> u64 { let o = S { v: x }; o.v }",
        ),
        (
            "type condition",
            "2:",
            "module m\nfn check_pin(x: u64) -> bool { let _p = secret(x); true }\ntype Checked = u64 where check_pin(self);\n@client fn f(x: Checked) -> u64 { x }",
        ),
    ];
    for (kind, line, src) in client_reaches_secret {
        let err = split_fullstack(&parse_module(src).unwrap()).unwrap_err();
        assert!(
            err.starts_with(line) && err.contains("Secret"),
            "{kind}: {err}"
        );
    }

    let wasm_mod = parse_module(
        r#"module wasm_secret
fn secret_ret() -> Secret<owner, u64> { secret(42) }
fn secret_param(p: Secret<owner, u64>) -> u64 { 0 }
fn secret_str_ret() -> Secret<owner, str> { secret("pw") }
fn secret_str_param(p: Secret<owner, str>) -> u64 { 0 }
fn public_fn(x: u64) -> u64 { x +% 1 }
"#,
    )
    .unwrap();
    let wasm = emit_wasm_module_with_str_abi(&wasm_mod, &BTreeMap::new()).unwrap();
    assert!(wasm.exported_fns.iter().any(|n| n == "public_fn"));
    for forbidden in [
        "secret_ret",
        "secret_param",
        "secret_str_ret",
        "secret_str_param",
    ] {
        assert!(
            !wasm.exported_fns.iter().any(|n| n == forbidden),
            "exported {forbidden}: {:?}",
            wasm.exported_fns
        );
    }

    let server_only = parse_module(
        r#"module server_secret
fn master_pin() -> Secret<owner, u64> { secret(987654321) }
@server fn valid(p: u64) -> bool { audit declassify(master_pin()) == p }
@client fn login(p: u64) -> u64 uses { Net } { @server { if valid(p) { 1 } else { 0 } } }
"#,
    )
    .unwrap();
    let bundle = split_fullstack(&server_only).unwrap();
    assert_eq!(bundle.client_exports, vec!["login"]);
    assert!(!bundle.rpc_manifest_json.contains("master_pin"));
    assert!(!bundle.client_bridge_mjs.contains("master_pin"));
}

#[test]
fn split_and_server_refuse_fallback_sim_modules() {
    let src = r#"module unproven
fn hard(s: str, n: u64) -> u64 requires { n < 5 } ensures |r| { r == Str.len(Str.replace(s, "a", "bb")) } { n }
@client fn look(q: u64) -> u64 uses { Net } { @server { q + 1 } }
"#;
    let m = parse_module(src).unwrap();
    let report = analyze_module(&m);
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    assert!(report
        .tier1
        .iter()
        .all(|v| v.status != VerifyStatus::ProofFailed));
    assert!(report
        .tier1
        .iter()
        .any(|v| v.status == VerifyStatus::FallbackSim));
    assert!(!report.allows_codegen());

    let split_err = split_fullstack(&m).unwrap_err();
    assert!(split_err.contains("verification"), "{split_err}");

    let db = Database::new();
    let serve_err = db.refused(&m);
    assert!(
        serve_err.contains("verification") && !serve_err.contains("--features sqlite"),
        "{serve_err}"
    );

    let ax_path = db.dir.join("unproven.ax");
    let out_dir = db.dir.join("dist");
    fs::write(&ax_path, src).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("split")
        .arg(&ax_path)
        .arg("-o")
        .arg(&out_dir)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "CLI split unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!out_dir.exists(), "CLI split created output directory");
}

#[test]
fn wasm_without_split_refuses_tier_block() {
    let m = parse_module(
        "module raw_tier\n@client fn f(x: u64) -> u64 uses { Net } { @server { x +% 1 } }\n",
    )
    .unwrap();
    let err = emit_wasm_module(&m, &BTreeMap::new()).unwrap_err();
    assert!(err.contains("needs `axiom split`"), "{err}");
}

#[test]
fn variable_shadowing_type_name_still_checks_constructed_types() {
    let refused = [
        (
            "guard drop calls server fn",
            "srv",
            r#"module guard
@server fn srv() -> u64 { 99 }
struct Guard { x: u64 }
impl Drop for Guard { fn drop(self) { let _v = srv(); } }
fn ignore<T>(x: T) -> u64 { 1 }
@client fn f(Guard: u64) -> u64 { ignore(Guard { x: Guard }) }
"#,
        ),
        (
            "enum variant with secret field",
            "Secret",
            r#"module auth
typestate Auth { Locked { owner: u64, tok: Secret<owner, str> }, Open { id: u64 } }
@client fn f(Auth: u64) -> u64 { Auth.Open { id: Auth }; 1 }
"#,
        ),
    ];
    for (kind, needle, src) in refused {
        let err = split_fullstack(&parse_module(src).unwrap()).unwrap_err();
        assert!(err.contains(needle), "{kind}: {err}");
    }

    let ok = parse_module(
        r#"module token_shadow
struct token { raw: Secret<owner, str> }
@client fn check_len(token: str) -> u64 { token.len() }
"#,
    )
    .unwrap();
    let bundle = split_fullstack(&ok).unwrap();
    assert_eq!(bundle.client_exports, vec!["check_len"]);
}

#[test]
fn server_block_cannot_perform_effect_handled_by_client() {
    let refused = parse_module(
        r#"module eff_direct
effect Ask { fn q(k: u64) -> u64; }
fn inner(k: u64) -> u64 uses { Ask, Net } { @server { Ask.q(k) } }
@client fn f(a: u64) -> u64 uses { Net } { handle inner(a) with Ask { q(j) => j +% 10, } }
"#,
    )
    .unwrap();
    let err = split_fullstack(&refused).map(|_| ()).unwrap_err();
    assert!(err.contains("Ask"), "{err}");

    let ok = parse_module(
        r#"module eff_before
effect Ask { fn q(k: u64) -> u64; }
fn inner(k: u64) -> u64 uses { Ask, Net } { let z = Ask.q(k); @server { z } }
@client fn f(a: u64) -> u64 uses { Net } { handle inner(a) with Ask { q(j) => j +% 10, } }
"#,
    )
    .unwrap();
    assert_eq!(split_fullstack(&ok).unwrap().rpc_endpoints.len(), 1);
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use axiom::durable_sqlite::SqliteStore;
    use axiom::runtime::{Interpreter, Value};
    use axiom::tier_split::write_split_bundle;
    use serde_json::{json, Value as Json};
    use std::collections::HashSet;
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

    /// Calls the server function `name` through its client function in `module`.
    fn post(port: u16, name: &str, body: &str) -> TcpStream {
        let mut stream = connect(port);
        write!(
            stream,
            "POST /rpc/__rpc_ui_{name}_0 HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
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
        write!(stream, "POST /rpc/__rpc_ui_calc_0 HTTP/1.1\r\nContent-Len").unwrap();
        expect_pending(&stream);
        write!(stream, "gth: {}\r\n\r\n{body}", body.len()).unwrap();
        assert_eq!(reply(stream, 200)["result"], 1007);

        // Wait for the server to read the partial request before sending the second part.
        let mut stream = connect(port);
        let (first, rest) = body.split_at(11);
        write!(
            stream,
            "POST /rpc/__rpc_ui_calc_0 HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n{first}",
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
            write!(
                stream,
                "POST /rpc/__rpc_ui_calc_0 HTTP/1.1\r\n{headers}\r\n\r\n"
            )
            .unwrap();
            reply(stream, status);
        }
        let mut stream = connect(port);
        let body = r#"{"args":[-5,7]}"#;
        write!(
            stream,
            "POST /rpc/__rpc_ui_calc_0 HTTP/1.1\r\nContent-Length: 100\r\n\r\n{body}"
        )
        .unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        reply(stream, 400);
        assert_eq!(rpc(port, "calc", json!([-5, 7]))["result"], 1007);
    }

    /// Browsers open spare connections and send nothing. The server drops each after 5 seconds.
    #[test]
    fn silent_connections_do_not_hold_up_the_others() {
        let mut db = Database::new();
        let port = db.start(&module(CALC));
        let mut open: Vec<_> = (0..3).map(|_| connect(port)).collect();
        write!(open[2], "POST /rpc/__rpc_ui_calc_0 HTTP/1.1\r\n").unwrap();
        let start = Instant::now();
        assert_eq!(rpc(port, "calc", json!([-5, 7]))["result"], 1007);
        let time = start.elapsed();
        assert!(time < Duration::from_secs(4), "{time:?}");
    }

    #[test]
    fn both_parts_can_use_the_library() {
        for (body, value) in [
            (
                "match Bytes.from_str(s).into_utf8() { Ok(text) => Str.len(text), Err(e) => 0 }",
                7,
            ),
            ("if Json.is_valid(s) { 1 } else { 0 }", 1),
            ("Json.parse(s).len()", 1),
        ] {
            let mut m = module(&format!(
                "@server fn read(s: str) -> u64 {{ {body} }}
                 @client fn valid(s: str) -> u64 {{ if Json.is_valid(s) {{ 1 }} else {{ 0 }} }}"
            ));
            axiom::stdlib::link_referenced_stdlib(&mut m);
            let mut db = Database::new();
            let bundle = split_fullstack(&m).unwrap_or_else(|e| panic!("{body}: {e}"));
            write_split_bundle(&bundle, &db.dir.join("dist"))
                .unwrap_or_else(|e| panic!("{body}: {e}"));
            let port = db.start(&m);
            assert_eq!(rpc(port, "read", json!([r#"{"a":1}"#]))["result"], value);
        }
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
        for b in [true, false] {
            assert_eq!(rpc(port, "flag", json!([b]))["result"], b);
        }
        for number in ["0", "1"] {
            let body = format!(r#"{{"args":[{number}]}}"#);
            reply(post(port, "flag", &body), 400);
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
    fn a_size_that_no_memory_can_hold_fails_one_request_only() {
        let mut db = Database::new();
        let port = db.start(&module(
            "
            @server durable table T { n: u64 }
            @server fn small(n: u64) -> u64 { n + 1 }
            @server fn sum(a: u64) -> u64 { (0..a).sum() }
            @server fn map(a: u64) -> u64 { (0..a).map(|x| x + 1).len() }
            @server fn zeros(a: u64) -> u64 { Tensor.zeros(a, a).rows() }
            @server fn fill(a: u64) -> u64 { Tensor.fill(a, 2, 1.0).rows() }
            @server fn arange(a: u64) -> u64 { Tensor.arange(a, 2).rows() }
            @server fn matmul(a: u64) -> f64 uses { Gpu } { Gpu.matmul_f32(a) }
            @server fn vector(a: u64) -> u64 { let v: Vec<u64> = Vec.with_capacity(a); v.len() }
            @server fn insert(a: u64) -> u64 uses { T } { T.insert(a); Tensor.fill(a, 2, 1.0).rows() }
        ",
        ));
        for name in [
            "sum", "map", "zeros", "fill", "arange", "matmul", "vector", "insert",
        ] {
            for size in [288230376151711744, u64::MAX] {
                let stream = post(port, name, &json!({"args": [size]}).to_string());
                // `map` uses up all steps, which takes seconds in a debug build.
                stream.set_read_timeout(Some(TIMEOUT * 4)).unwrap();
                reply(stream, 400);
                assert_eq!(rpc(port, "small", json!([1]))["result"], 2, "{name} {size}");
            }
        }
        db.check("NOT EXISTS (SELECT 1 FROM T)");
        assert_eq!(rpc(port, "insert", json!([3]))["result"], 3);
        db.check("(SELECT count(*) = 1 AND max(n) = 3 FROM T)");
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
            "POST /rpc/__rpc_ui_calc_0 HTTP/1.1\r\nContent-Length: {}\r\nX-Pad: ",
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
            "POST /rpc/__rpc_ui_calc_0 HTTP/1.1\r\nContent-Length : 11\r\n\r\n{{\"args\":[]}}"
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
    fn client_types_cannot_have_a_condition_that_needs_the_server() {
        let db = Database::new();
        for (items, reason) in [
            (
                "type Live = Key<A> where A[self].active;
                 @server fn hits(k: Live) -> u64 uses { A } { A[k].hits }",
                "the table `A` is on the server",
            ),
            (
                "@server fn is_open(n: u64) -> bool { n < 9 }
                 type Open = u64 where is_open(self);
                 @server fn read(x: Open) -> u64 { x }",
                "client code cannot call the `@server` function `is_open`",
            ),
        ] {
            let m = module(&format!(
                "@server durable table A {{ active: bool, hits: u64 }}\n{items}"
            ));
            let err = db.refused(&m);
            assert!(err.contains(reason), "{items}: {err}");
        }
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
    fn a_refusal_names_every_old_table_that_its_choices_leave_without_an_owner() {
        let old = [sum_table("T", 11), sum_table("b__T", 500)].concat();
        let rename = |from: &str, to: &str| format!("ALTER TABLE \"{from}\" RENAME TO \"{to}\"");
        // The command that the user runs, and the tables with the rows of `T` and `b__T` at the end.
        let choices = [
            (rename("T", "c__T"), ["c__T", "a__b__T"]),
            (rename("b__T", "a__b__T"), ["c__T", "a__b__T"]),
            (rename("T", "a__b__T"), ["a__b__T", "b__T"]),
            ("CREATE TABLE".to_owned(), ["T", "b__T"]),
        ];
        for [first, second] in [["c__T", "a__b__T"], ["a__b__T", "c__T"]] {
            let main = format!(
                "module main
                 durable table {first} {{ n: u64 }}
                 durable table {second} {{ n: u64 }}
                 fn main() -> u64 uses {{ {first}, {second} }} {{ {first}.len() + {second}.len() }}"
            );
            let files = [("main.ax", &main[..])];
            for (choice, [t, b_t]) in &choices {
                let db = Database::new();
                db.open().exec(&format!("{RECORD}{old}")).unwrap();
                let error = db.refusal(&files);
                let offers = commands(&error);
                assert_eq!(offers.len(), 4, "{error}");
                for (offer, _) in &choices {
                    let count = offers.iter().filter(|c| c.contains(offer)).count();
                    assert_eq!(count, 1, "{offer}: {error}");
                }
                let command = offers.iter().find(|c| c.contains(choice)).unwrap();
                db.open().exec(command).unwrap();
                while let Err(error) = db.run(&files) {
                    db.open().exec(commands(&error)[0]).unwrap();
                }
                db.check(&format!("(SELECT group_concat(n) = '11' FROM {t})"));
                db.check(&format!("(SELECT group_concat(n) = '500' FROM {b_t})"));
            }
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

    fn post_path(port: u16, path: &str, body: &str) -> TcpStream {
        let mut stream = connect(port);
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream
    }

    fn run_node_client(db: &mut Database, m: &Module, checks: &str) {
        let bundle = split_fullstack(m).unwrap();
        let dist_dir = db.dir.join("dist");
        write_split_bundle(&bundle, &dist_dir).unwrap();
        let port = db.start(m);
        let bridge_url = serde_json::to_string(&format!(
            "file://{}",
            dist_dir.join("client_bridge.mjs").display()
        ))
        .unwrap();
        let wasm_path =
            serde_json::to_string(&dist_dir.join("client.wasm").display().to_string()).unwrap();
        let base_url = format!("http://127.0.0.1:{port}");
        let script = format!(
            "import assert from 'node:assert/strict';\n\
             import {{ loadAxiomClient, writeStr, readStr }} from {bridge_url};\n\
             const {{ exports }} = await loadAxiomClient({wasm_path}, {{ baseUrl: '{base_url}' }});\n\
             {checks}\n"
        );
        let script_path = db.dir.join("run.mjs");
        fs::write(&script_path, script).unwrap();
        let output = Command::new("node").arg(&script_path).output().unwrap();
        assert!(
            output.status.success(),
            "node failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn split_rpc_client_abi_round_trips_types_and_arities() {
        let m = parse_module(
            r#"module abi_round_trip
@server durable table Items { label: str, amount: u64 }
fn main() -> u64 uses { Items } {
    Items.insert("zero", 10);
    Items.insert("one", 20);
    0
}
@client fn echo_u64(x: u64) -> u64 uses { Net } { @server { x } }
@client fn echo_i64(x: i64) -> i64 uses { Net } { @server { x } }
@client fn echo_f64(x: f64) -> f64 uses { Net } { @server { x } }
@client fn echo_bool(x: bool) -> bool uses { Net } { @server { x } }
@client fn echo_str(x: str) -> str uses { Net } { @server { x } }
@client fn echo_key(k: Key<Items>) -> Key<Items> uses { Items, Net } { @server { k } }
@client fn push_item(tag: str, n: u64) uses { Items, Net } {
    @server { Items.insert(tag, n); }
}
@client fn item_count() -> u64 uses { Items, Net } { @server { Items.len() } }
@client fn arity0() -> u64 uses { Net } { @server { 42 } }
@client fn arity1(a: u64) -> u64 uses { Net } { @server { a +% 7 } }
@client fn arity4(a: u64, b: i64, c: bool, d: str) -> str uses { Net } {
    @server { f"{a}|{b}|{c}|{d}" }
}
@client fn arity8(
    a: u64, b: i64, c: f64, d: bool, e: str, f: Key<Items>, g: u64, h: i64
) -> str uses { Items, Net } {
    @server { f"{a}|{b}|{c}|{d}|{e}|{Items[f].label}|{g}|{h}" }
}
"#,
        )
        .unwrap();
        let mut db = Database::new();
        run_node_client(
            &mut db,
            &m,
            r#"
for (const v of [0n, (1n << 53n) + 1n, 1n << 63n, (1n << 64n) - 1n]) {
  assert.strictEqual(BigInt.asUintN(64, exports.echo_u64(v)), v, `u64 ${v}`);
}
for (const v of [-(1n << 63n), -1n, (1n << 63n) - 1n]) {
  assert.strictEqual(BigInt.asIntN(64, exports.echo_i64(v)), v, `i64 ${v}`);
}
for (const v of [-0, 0.1, 5e-324, 1e21, NaN, Infinity, -Infinity]) {
  const got = exports.echo_f64(v);
  assert.ok(Object.is(got, v), `f64 ${v} -> ${got}`);
}
for (const v of [0, 1]) {
  assert.strictEqual(exports.echo_bool(v), v, `bool ${v}`);
}
for (const s of ['', 'a"b\\c', 'a\u0000b', '😀🎉', '\uFEFFbom']) {
  const got = readStr(exports, exports.echo_str(writeStr(exports, s)));
  assert.strictEqual(got, s, `str ${JSON.stringify(s)}`);
}
for (const k of [0n, 1n]) {
  assert.strictEqual(BigInt.asUintN(64, exports.echo_key(k)), k, `key ${k}`);
}
exports.push_item(writeStr(exports, 'two'), 30n);
assert.strictEqual(BigInt.asUintN(64, exports.item_count()), 3n);
assert.strictEqual(BigInt.asUintN(64, exports.arity0()), 42n);
assert.strictEqual(BigInt.asUintN(64, exports.arity1(100n)), 107n);
assert.strictEqual(
  readStr(exports, exports.arity4(11n, -22n, 1, writeStr(exports, 'four'))),
  '11|-22|true|four'
);
assert.strictEqual(
  readStr(exports, exports.arity8(10n, -20n, 3.5, 0, writeStr(exports, 'mid'), 1n, 70n, -80n)),
  '10|-20|3.5|false|mid|one|70|-80'
);
"#,
        );
    }

    #[test]
    fn rpc_server_rejects_non_endpoint_functions() {
        let m = parse_module(
            r#"module expose_check
@server durable table Vault { pin: u64 }
fn main() -> u64 uses { Vault } { Vault.insert(4242); 0 }
@server fn read_pin(k: Key<Vault>) -> Secret<owner, u64> uses { Vault } { secret(Vault[k].pin) }
@server fn add_row(n: u64) -> u64 uses { Vault } { Vault.insert(n); Vault.len() }
fn shared_helper(x: u64) -> u64 { x +% 1 }
@client fn count() -> u64 uses { Vault, Net } { @server { Vault.len() } }
"#,
        )
        .unwrap();
        let mut db = Database::new();
        let port = db.start(&m);
        for (path, body) in [
            ("/rpc/read_pin", r#"{"args":[0]}"#),
            ("/rpc/add_row", r#"{"args":[99]}"#),
            ("/rpc/main", r#"{"args":[]}"#),
            ("/rpc/shared_helper", r#"{"args":[1]}"#),
        ] {
            reply(post_path(port, path, body), 404);
        }
        db.check(
            "(SELECT COUNT(*) FROM Vault) = 1 AND (SELECT pin FROM Vault WHERE __key = 0) = 4242",
        );
        assert_eq!(
            reply(post_path(port, "/rpc/__rpc_count_0", r#"{"args":[]}"#), 200)["result"],
            1
        );
    }

    #[test]
    fn rpc_enforces_requires_and_refuses_changed_vars() {
        let m = parse_module(
            r#"module req_check
@client fn withdraw(amt: u64) -> u64 uses { Net } requires { amt <= 100 } { @server { 100 -% amt } }
@client fn guarded(limit: u64, tag: u64) -> u64 uses { Net } requires { limit <= 100 } { @server { tag +% 1 } }
"#,
        )
        .unwrap();
        let bundle = split_fullstack(&m).unwrap();
        let guarded = bundle
            .rpc_endpoints
            .iter()
            .find(|ep| ep.name == "__rpc_guarded_0")
            .unwrap();
        let param_names: Vec<&str> = guarded.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(param_names, vec!["limit", "tag"]);

        let mut db = Database::new();
        let port = db.start(&m);
        reply(
            post_path(port, "/rpc/__rpc_withdraw_0", r#"{"args":[5000]}"#),
            400,
        );
        assert_eq!(
            reply(
                post_path(port, "/rpc/__rpc_withdraw_0", r#"{"args":[40]}"#),
                200
            )["result"],
            60
        );
        reply(
            post_path(port, "/rpc/__rpc_guarded_0", r#"{"args":[5000,7]}"#),
            400,
        );
        assert_eq!(
            reply(
                post_path(port, "/rpc/__rpc_guarded_0", r#"{"args":[10,7]}"#),
                200
            )["result"],
            8
        );

        for (kind, src) in [
            (
                "reassigned",
                "module m\n@client fn f(mut amt: u64) -> u64 uses { Net } requires { amt <= 100 } {\n    amt = amt +% 1;\n    @server { amt }\n}",
            ),
            (
                "shadowed",
                "module m\n@client fn f(amt: u64) -> u64 uses { Net } requires { amt <= 100 } {\n    let amt: u64 = 5000;\n    @server { amt }\n}",
            ),
        ] {
            let err = split_fullstack(&parse_module(src).unwrap()).unwrap_err();
            assert!(err.contains("requires") && err.contains("amt"), "{kind}: {err}");
        }
    }

    #[test]
    fn split_captures_locals_and_refuses_invalid_blocks() {
        let m = parse_module(
            r#"module cap_check
@client fn read_local(p: u64) -> u64 uses { Net } {
    let loc: u64 = p +% 10;
    @server { loc +% 1 }
}
@client fn read_loop(n: u64) -> u64 uses { Net } {
    let mut sum: u64 = 0;
    for i in 0..n {
        let step: u64 = @server { i +% 100 };
        sum = sum +% step;
    }
    sum
}
@client fn shadow_param(p: u64) -> u64 uses { Net } {
    let p: u64 = p +% 50;
    @server { p +% 2 }
}
@client fn match_copy(n: u64) -> u64 uses { Net } {
    match Some(n) {
        Some(v) => if true { let x = v; @server { x +% 3 } } else { 0 },
        None => 0,
    }
}
@client fn inner_shadow() -> u64 uses { Net } {
    let own: u64 = 999;
    let s: u64 = @server {
        let own: u64 = 5;
        own +% 4
    };
    own +% s
}
"#,
        )
        .unwrap();
        let bundle = split_fullstack(&m).unwrap();
        let inner = bundle
            .rpc_endpoints
            .iter()
            .find(|ep| ep.name == "__rpc_inner_shadow_0")
            .unwrap();
        assert!(inner.params.is_empty(), "{:?}", inner.params);

        let mut db = Database::new();
        run_node_client(
            &mut db,
            &m,
            r#"
assert.strictEqual(BigInt.asUintN(64, exports.read_local(5n)), 16n);
assert.strictEqual(BigInt.asUintN(64, exports.read_loop(3n)), 303n);
assert.strictEqual(BigInt.asUintN(64, exports.shadow_param(5n)), 57n);
assert.strictEqual(BigInt.asUintN(64, exports.match_copy(7n)), 10n);
assert.strictEqual(BigInt.asUintN(64, exports.inner_shadow()), 1008n);
"#,
        );

        let refusals = [
            (
                "vec capture",
                "5:",
                "Vec",
                "module m\n@client fn f() -> u64 uses { Net } {\n    let mut v: Vec<u64> = Vec.new();\n    v.push(1);\n    @server { v.len() }\n}",
            ),
            (
                "struct capture",
                "5:",
                "Point",
                "module m\nstruct Point { x: u64 }\n@client fn f(x: u64) -> u64 uses { Net } {\n    let p = Point { x: x };\n    @server { p.x }\n}",
            ),
            (
                "closure param",
                "3:",
                "its type is not known here",
                "module m\n@client fn f(x: u64) -> u64 uses { Net } {\n    let g = |a| @server { a +% 1 };\n    g(x)\n}",
            ),
            (
                "assign client var",
                "4:",
                "changes",
                "module m\n@client fn f(x: u64) -> u64 uses { Net } {\n    let mut y: u64 = x;\n    @server { y = y +% 1; 0 };\n    y\n}",
            ),
            (
                "return in block",
                "3:",
                "returns",
                "module m\n@client fn f(x: u64) -> u64 uses { Net } {\n    @server { return x; };\n    0\n}",
            ),
        ];
        for (kind, line, needle, src) in refusals {
            let err = split_fullstack(&parse_module(src).unwrap()).unwrap_err();
            assert!(
                err.starts_with(line) && err.contains(needle),
                "{kind}: {err}"
            );
        }
    }

    #[test]
    fn captured_refinement_conditions_hold_only_where_guaranteed() {
        let m = parse_module(
            r#"module captured_refinements
type Small = u64 where self < 10;
@server durable table Log { n: u64 }
fn small_fn() -> Small { 3 }
@client fn save_small() -> u64 uses { Log, Net } {
    let y = small_fn();
    @server { Log.insert(y); y }
}
@client fn branch_let(c: bool) -> u64 uses { Net } {
    let y = if c { small_fn() } else { 1000 };
    @server { y }
}
@client fn branch_match(c: bool) -> u64 uses { Net } {
    match if c { small_fn() } else { 1000 } {
        0 => 0,
        n => @server { n },
    }
}
@client fn reassigned_mut(s: Small) -> u64 uses { Net } {
    let mut y = s;
    y = 500;
    @server { y }
}
"#,
        )
        .unwrap();
        let mut db = Database::new();
        let port = db.start(&m);

        reply(
            post_path(port, "/rpc/__rpc_save_small_0", r#"{"args":[1000]}"#),
            400,
        );
        db.check("NOT EXISTS (SELECT 1 FROM Log)");
        assert_eq!(
            reply(
                post_path(port, "/rpc/__rpc_save_small_0", r#"{"args":[3]}"#),
                200
            )["result"],
            3
        );
        db.check("(SELECT COUNT(*) FROM Log) = 1 AND (SELECT n FROM Log WHERE __key = 0) = 3");

        assert_eq!(
            reply(
                post_path(port, "/rpc/__rpc_branch_let_0", r#"{"args":[1000]}"#),
                200
            )["result"],
            1000
        );
        assert_eq!(
            reply(
                post_path(port, "/rpc/__rpc_branch_match_0", r#"{"args":[1000]}"#),
                200
            )["result"],
            1000
        );
        assert_eq!(
            reply(
                post_path(port, "/rpc/__rpc_reassigned_mut_0", r#"{"args":[500]}"#),
                200
            )["result"],
            500
        );

        let elements = parse_module(
            r#"module captured_element
type Port = u64 where self >= 1024;
@server durable table Config { port: u64 }
@client fn save_ports(p: Port) -> u64 uses { Config, Net } {
    let mut ports = Vec<Port>.new();
    ports.push(p);
    let first = ports.get(0);
    @server { Config.insert(first); first }
}
"#,
        )
        .unwrap();
        let mut db = Database::new();
        let port = db.start(&elements);
        let path = "/rpc/__rpc_save_ports_0";
        let refused = reply(post_path(port, path, r#"{"args":[22]}"#), 400);
        let msg = refused["error"].as_str().unwrap();
        assert!(
            msg.contains("argument `first`") && msg.contains("not a `Port`"),
            "{msg}"
        );
        db.check("NOT EXISTS (SELECT 1 FROM Config)");
        let saved = reply(post_path(port, path, r#"{"args":[2000]}"#), 200);
        assert_eq!(saved["result"], 2000);
        db.check("(SELECT COUNT(*) FROM Config) = 1");

        let results = parse_module(
            r#"module block_results
type Small = u64 where self < 100;
@server durable table T { port: u32 }
fn mk(x: u64) -> Small { if x < 100 { x } else { 0 } }
fn main() -> u64 uses { T } { T.insert(80); T.insert(443); 0 }
@client fn column(at: u64) -> u64 uses { T, Net } { @server { T[at].port } }
@client fn looped(x: u64) -> u64 uses { Net } {
    @server { let mut t: u64 = 0; for i in 0..x { t = t +% i; } mk(t) }
}
@server fn need(s: Small) -> u64 { s }
@client fn two(x: u64) -> u64 uses { Net } { let y = @server { mk(x) }; @server { need(y) } }
"#,
        )
        .unwrap();
        let mut db = Database::new();
        let port = db.start(&results);
        for (name, arg, expected) in [
            ("__rpc_column_0", 1, 443),
            ("__rpc_looped_0", 4, 6),
            ("__rpc_two_0", 5, 5),
            ("__rpc_two_1", 5, 5),
        ] {
            let body = json!({ "args": [arg] }).to_string();
            let got = reply(post_path(port, &format!("/rpc/{name}"), &body), 200);
            assert_eq!(got["result"], expected, "{name}");
        }
        let refused = reply(
            post_path(port, "/rpc/__rpc_two_1", r#"{"args":[1000]}"#),
            400,
        );
        let msg = refused["error"].as_str().unwrap();
        assert!(
            msg.contains("argument `y`") && msg.contains("not a `Small`"),
            "{msg}"
        );
    }

    #[test]
    fn server_part_excludes_client_only_code_and_enforces_tier_boundaries() {
        let client_only_shared = [
            (
                "direct client call",
                "client_helper",
                r#"module s_direct
@client fn render(n: u64) -> u64 { n +% 1 }
fn client_helper(n: u64) -> u64 { render(n) }
@client fn ui(n: u64) -> u64 { client_helper(n) }
"#,
            ),
            (
                "trait impl method",
                "show_pair",
                r#"module s_trait
struct View { n: u64 }
trait Show { fn show(self: View) -> u64; }
@client fn render_num(n: u64) -> u64 { n +% 1 }
impl Show for View { fn show(self: View) -> u64 { render_num(self.n) } }
fn show_pair(a: View, b: View) -> u64 { a.show() +% b.show() }
@client fn ui() -> u64 { show_pair(View { n: 1 }, View { n: 2 }) }
"#,
            ),
            (
                "function value",
                "render_all",
                r#"module s_fnval
@client fn render(n: u64) -> u64 { n +% 1 }
fn render_all() -> u64 {
    let v = [1, 2];
    v.map(render).sum()
}
@client fn ui() -> u64 { render_all() }
"#,
            ),
            (
                "ensures contract",
                "do_double",
                r#"module s_ensures
@client fn spec_double(n: u64) -> u64 { n +% n }
fn do_double(n: u64) -> u64 ensures |r| { r == spec_double(n) } { n +% n }
@client fn ui(n: u64) -> u64 { do_double(n) }
"#,
            ),
        ];
        for (kind, helper, src) in client_only_shared {
            let bundle = split_fullstack(&parse_module(src).unwrap())
                .unwrap_or_else(|e| panic!("{kind}: {e}"));
            let server_src = format_module(&bundle.server_module);
            assert!(
                !server_src.contains(helper),
                "{kind}: `{helper}` leaked into server_module:\n{server_src}"
            );
        }

        let accepted = [
            (
                "marker trait of a bound",
                "impl Safe for G",
                r#"module s_marker
struct G { n: u64 }
trait Safe { }
impl Safe for G { }
fn tag<T: Safe>(g: T) -> u64 { 7 }
@client fn f(x: u64) -> u64 uses { Net } { @server { tag(G { n: x }) } }
"#,
            ),
            (
                "trait of a bound with an uncalled method",
                "impl Allowed for Token",
                r#"module s_uncalled
struct Token { id: u64 }
trait Allowed { fn tag(self: Token) -> u64; }
impl Allowed for Token { fn tag(self: Token) -> u64 { self.id } }
@server fn accept<T: Allowed>(x: T) -> u64 { 1 }
@server fn entry() -> u64 { accept(Token { id: 7 }) }
@client fn ui() -> u64 uses { Net } { @server { entry() } }
"#,
            ),
            (
                "inherent impl with a method for each side",
                "fn size",
                r#"module s_inherent
struct V { n: u64 }
@client fn paint(n: u64) -> u64 { n }
impl V {
    fn show(self: V) -> u64 { paint(self.n) }
    fn size(self: V) -> u64 { self.n +% 1 }
}
@client fn g(x: u64) -> u64 uses { Net } { let v = V { n: x }; v.show() +% @server { V { n: x }.size() } }
"#,
            ),
            (
                "match in an alias that binds a parameter name",
                "",
                r#"module s_alias_match
type Pos = u64 where match self { 0 => false, x => x > 0 };
@client fn pay(x: Pos) -> u64 uses { Net } requires { x > 10 } { @server { x } }
"#,
            ),
        ];
        for (kind, kept, src) in accepted {
            let bundle = split_fullstack(&parse_module(src).unwrap())
                .unwrap_or_else(|e| panic!("{kind}: {e}"));
            let server_src = format_module(&bundle.server_module);
            assert!(server_src.contains(kept), "{kind}:\n{server_src}");
        }

        for (item, secret) in [
            (
                "struct ServerSecret { s: Secret<owner, u64> }",
                "ServerSecret",
            ),
            ("type Hidden = Secret<owner, u64>;", "Hidden"),
            ("", "Secret<owner, u64>"),
        ] {
            let m = parse_module(&format!(
                r#"module s_option_secret
struct View {{ n: u64 }}
{item}
trait Show {{ fn show(self) -> u64; }}
impl Show for View {{ fn show(self: View) -> u64 {{ self.n }} }}
impl Show for Option<{secret}> {{ fn show(self: Option<{secret}>) -> u64 {{ 0 }} }}
@client fn ui() -> u64 {{ let v = View {{ n: 42 }}; v.show() }}
"#
            ))
            .unwrap();
            let bundle = split_fullstack(&m).unwrap_or_else(|e| panic!("{secret}: {e}"));
            assert_eq!(bundle.client_exports, vec!["ui"], "{secret}");
        }

        let bad_drop = parse_module(
            r#"module drop_bad
@server durable table Log { n: u64 }
struct G { n: u64 }
@client fn note(n: u64) -> u64 { n }
impl Drop for G { fn drop(self) uses { Log } { Log.insert(note(self.n)); } }
@client fn f(x: u64) -> u64 uses { Log, Net } { @server { let g = G { n: x }; g.n } }
"#,
        )
        .unwrap();
        let err = split_fullstack(&bad_drop).unwrap_err();
        assert!(err.contains("note"), "bad drop: {err}");

        let ok_drop = parse_module(
            r#"module drop_ok
@server durable table Log { n: u64 }
struct G { n: u64 }
impl Drop for G { fn drop(self) uses { Log } { Log.insert(self.n); } }
@client fn f(x: u64) -> u64 uses { Log, Net } { @server { let g = G { n: x }; g.n } }
"#,
        )
        .unwrap();
        let mut db = Database::new();
        let port = db.start(&ok_drop);
        assert_eq!(
            reply(post_path(port, "/rpc/__rpc_f_0", r#"{"args":[42]}"#), 200)["result"],
            42
        );
        db.check("(SELECT COUNT(*) FROM Log) = 1 AND (SELECT n FROM Log WHERE __key = 0) = 42");

        let client_cond = parse_module(
            r#"module cond_client
@client fn low(n: u64) -> bool { n < 100 }
fn ok(n: u64) -> bool { low(n) }
type Pos = u64 where ok(self);
@client fn f(x: Pos) -> u64 uses { Net } { @server { x } }
"#,
        )
        .unwrap();
        let err = split_fullstack(&client_cond).unwrap_err();
        assert!(err.contains("low"), "client cond: {err}");

        let client_key = parse_module(
            r#"module client_key
@client table Local { x: u64 }
@client fn sync(k: Key<Local>) -> Key<Local> uses { Net } { @server { k } }
"#,
        )
        .unwrap();
        let err = split_fullstack(&client_key).unwrap_err();
        assert!(
            err.contains("Local") && err.contains("only in the client"),
            "client key: {err}"
        );

        let schema_mod = parse_module(
            r#"module client_schema
@client durable table Local { x: u64 }
@server durable table Remote { y: u64 }
@client fn ui() -> u64 uses { Remote, Net } { @server { Remote.len() } }
"#,
        )
        .unwrap();
        let bundle = split_fullstack(&schema_mod).unwrap();
        assert!(
            bundle.schema_sql.contains("Remote"),
            "{}",
            bundle.schema_sql
        );
        assert!(
            !bundle.schema_sql.contains("Local"),
            "{}",
            bundle.schema_sql
        );

        let drop_targets = [
            (
                "alias in the target",
                "type Id = u64;
impl Drop for Guard<Id> { fn drop(self: Guard<Id>) uses { L } { log(self.v); } }",
            ),
            (
                "type parameter with the name of a client struct",
                "struct K { q: u64 }
@client fn k(x: u64) -> u64 { let a = K { q: x }; a.q }
impl<K> Drop for Guard<K> { fn drop(self: Guard<K>) uses { L } { log(1); } }",
            ),
            (
                "type parameter with the name of an alias",
                "struct Point { q: u64 }
type K = Point;
@client fn k(p: K) -> u64 { p.q }
impl<K> Drop for Guard<K> { fn drop(self: Guard<K>) uses { L } { log(1); } }",
            ),
        ];
        let drops = drop_targets.map(|(kind, items)| {
            let m = parse_module(&format!(
                r#"module drop_target
struct Guard<T> {{ v: T }}
fn guard<T>(v: T) -> Guard<T> {{ Guard<T> {{ v: v }} }}
@server durable table L {{ n: u64 }}
fn log(n: u64) uses {{ L }} {{ L.insert(n); }}
trait Drop {{ fn drop(self: Self); }}
{items}
@client fn f(x: u64) -> u64 uses {{ L, Net }} {{ @server {{ let g = guard(x); g.v }} }}
@client fn n() -> u64 uses {{ L, Net }} {{ @server {{ L.len() }} }}
"#
            ))
            .unwrap();
            let mut db = Database::new();
            let port = db.start(&m);
            for _ in 0..2 {
                let got = reply(post_path(port, "/rpc/__rpc_f_0", r#"{"args":[3]}"#), 200);
                assert_eq!(got["result"], 3, "{kind}");
            }
            let count = reply(post_path(port, "/rpc/__rpc_n_0", r#"{"args":[]}"#), 200);
            (kind, count["result"].clone())
        });
        assert_eq!(drops, drop_targets.map(|(kind, _)| (kind, json!(2))));

        let client_drop = parse_module(
            r#"module client_drop
type Id = u64;
struct Guard<T> { v: T }
fn guard<T>(v: T) -> Guard<T> { Guard<T> { v: v } }
trait Drop { fn drop(self: Self); }
impl Drop for Guard<Id> { fn drop(self: Guard<Id>) { let v = [1, 2]; let _x = v[self.v]; } }
@client fn f(x: u64) -> u64 { let g = guard(x); 5 }
"#,
        )
        .unwrap();
        run_node_client(
            &mut Database::new(),
            &client_drop,
            r#"
assert.strictEqual(exports.f(1n), 5n);
assert.throws(() => exports.f(9n), WebAssembly.RuntimeError);
"#,
        );
    }

    #[test]
    fn rpc_error_replies_report_fault_kind_without_values() {
        let m = parse_module(
            r#"module fault_kinds
@server durable table U { pin: Secret<owner, u64>, name: Secret<owner, str>, open: u64 }
fn main() -> u64 uses { U } {
    U.insert(secret(4242), secret("alice-secret"), 1);
    0
}
fn check_div(x: u64) -> bool {
    let server_magic: u64 = 7777;
    server_magic / x > 0
}
type GoodDiv = u64 where check_div(self);
@client fn bad_assert(g: u64) -> u64 uses { U, Net } {
    @server { assert_eq(audit declassify(U[0].pin), g); 1 }
}
@client fn bad_fail(g: u64) -> u64 uses { U, Net } fails { Bad } {
    @server { if g == 5 { fail Bad(audit declassify(U[0].name)); } 1 }
}
@client fn bad_key(g: u64) -> u64 uses { U, Net } {
    @server { U[audit declassify(U[0].pin) +% g].open }
}
@client fn bad_where(x: GoodDiv) -> u64 uses { Net } {
    @server { x }
}
"#,
        )
        .unwrap();
        let mut db = Database::new();
        let port = db.start(&m);

        let assert_err = reply(
            post_path(port, "/rpc/__rpc_bad_assert_0", r#"{"args":[5]}"#),
            400,
        );
        assert_eq!(assert_err["error"], "assertion failed");

        let fail_err = reply(
            post_path(port, "/rpc/__rpc_bad_fail_0", r#"{"args":[5]}"#),
            400,
        );
        assert_eq!(fail_err["error"], "fail Bad");

        let key_err = reply(
            post_path(port, "/rpc/__rpc_bad_key_0", r#"{"args":[5]}"#),
            400,
        );
        assert_eq!(key_err["error"], "runtime error");

        let where_err = reply(
            post_path(port, "/rpc/__rpc_bad_where_0", r#"{"args":[0]}"#),
            400,
        );
        let msg = where_err["error"].as_str().unwrap();
        assert!(msg.ends_with(": div_by_zero"), "{msg}");
        assert!(
            !msg.contains("7777") && !msg.contains("server_magic"),
            "{msg}"
        );
    }

    #[test]
    fn client_requires_traps_in_client_wasm() {
        let m = parse_module(
            r#"module client_req
fn need(x: u64) -> u64 requires { x > 10 } { x }
@client fn f(a: u64) -> u64 { need(a) }
"#,
        )
        .unwrap();
        let mut db = Database::new();
        run_node_client(
            &mut db,
            &m,
            r#"
assert.strictEqual(BigInt.asUintN(64, exports.f(11n)), 11n);
assert.throws(() => exports.f(5n), WebAssembly.RuntimeError);
"#,
        );
    }
}
