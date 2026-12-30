use super::*;

#[cfg(feature = "sqlite")]
#[test]
fn durable_sqlite_persists_across_independent_interpreter_restarts() {
    let src = include_str!("../../examples/billing/billing_fullstack.ax");
    let m = parse_module(src).unwrap();
    let db_path = std::env::temp_dir().join("axiom_test_durable_restart.db");
    let _ = std::fs::remove_file(&db_path);

    // Session 1: initialize durable Accounts and run Z3-proven settlement (Alice 500->350, Bob 100->250)
    {
        let store = SqliteStore::open(&db_path).expect("open sqlite");
        store.ensure_schema(&m).expect("create schema");
        let mut interp = Interpreter::new(&m, 42);
        let res = interp.call_fn("main", &mut []).expect("run main");
        assert_eq!(res, Value::U64(250));
        let written = store.sync_from_world(&m, &interp.world).expect("sync");
        assert_eq!(written, 2);
    }

    // Session 2 (cold restart!): reload from SQLite and transfer another 50 (Alice 350->300, Bob 250->300)
    {
        let store = SqliteStore::open(&db_path).expect("reopen sqlite");
        let mut interp = Interpreter::new(&m, 99);
        let loaded = store.load_into_world(&m, &mut interp.world).expect("load");
        assert_eq!(loaded, 2);

        let mut args = vec![
            Value::Key("Accounts".into(), 0),
            Value::Key("Accounts".into(), 1),
            Value::U64(50),
            Value::U64(1),
        ];
        let bob_bal = interp.call_fn("transfer_rpc", &mut args).expect("transfer");
        assert_eq!(bob_bal, Value::U64(300));
        store.sync_from_world(&m, &interp.world).expect("sync2");
    }

    // Session 3: verify persisted final balances survive second restart!
    {
        let store = SqliteStore::open(&db_path).expect("reopen sqlite 3");
        let mut interp = Interpreter::new(&m, 100);
        store.load_into_world(&m, &mut interp.world).expect("load3");
        let mut args_a = vec![Value::Key("Accounts".into(), 0)];
        let mut args_b = vec![Value::Key("Accounts".into(), 1)];
        assert_eq!(
            interp.call_fn("render_balance", &mut args_a).unwrap(),
            Value::U64(300)
        );
        assert_eq!(
            interp.call_fn("render_balance", &mut args_b).unwrap(),
            Value::U64(300)
        );
    }

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn standalone_wasm_compiler_executes_in_real_nodejs_v8() {
    let src = r#"module wasm_math
fn sum_n(n: u64) -> u64 {
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < n {
        i += 1;
        acc += i;
    }
    acc
}
"#;
    let m = parse_module(src).unwrap();
    let res = emit_wasm_module(&m, &BTreeMap::new()).expect("emit wasm");
    assert_eq!(&res.bytes[0..4], b"\0asm");

    let wasm_path = std::env::temp_dir().join("axiom_test_math.wasm");
    std::fs::write(&wasm_path, &res.bytes).unwrap();

    let script = format!(
        "const fs = require('fs');\
         const bytes = fs.readFileSync({});\
         if (!WebAssembly.validate(bytes)) throw new Error('invalid wasm');\
         WebAssembly.instantiate(bytes, {{ env: {{ rpc_call: ()=>0n, clock_now: ()=>1n, console_i64: ()=>{{}} }} }})\
           .then(({{instance}}) => {{ process.stdout.write(instance.exports.sum_n(100n).toString()); }});",
        serde_esc_path(&wasm_path)
    );
    let out = Command::new("node")
        .args(["-e", &script])
        .output()
        .expect("run node");
    assert!(
        out.status.success(),
        "node wasm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "5050");
    let _ = std::fs::remove_file(&wasm_path);
}

#[cfg(feature = "sqlite")]
#[test]
fn fullstack_wasm_client_talks_over_http_to_live_sqlite_axiom_server() {
    let src = include_str!("../../examples/billing/billing_fullstack.ax");
    let m = parse_module(src).unwrap();

    let dist_dir = std::env::temp_dir().join("axiom_test_fullstack_dist");
    let db_path = std::env::temp_dir().join("axiom_test_fullstack_live.db");
    let _ = std::fs::remove_dir_all(&dist_dir);
    let _ = std::fs::remove_file(&db_path);

    let bundle = split_fullstack(&m).expect("split fullstack");
    assert_eq!(bundle.rpc_endpoints.len(), 2);
    assert!(bundle.rpc_endpoints.iter().all(|e| e.secret_safe));
    write_split_bundle(&bundle, &dist_dir).expect("write dist");

    // Start real HTTP/RPC server on ephemeral port backed by real SQLite DB
    let srv = start_server_background(&m, &db_path, 0, true).expect("start server");

    // Execute real compiled `client.wasm` inside Node.js using generated `client_bridge.mjs`!
    // 1. Call Wasm `render_balance(0n)` -> Wasm calls `env.rpc_call` -> HTTP POST to Axiom Server -> SQLite -> returns 350n!
    // 2. Trigger server-side `transfer_rpc(0, 1, 50, 1)` over HTTP -> commits to SQLite!
    // 3. Call Wasm `projected_balance(1n, 25n)` -> Wasm fetches Bob's new SQLite balance (300n) via RPC + adds 25n inside Wasm -> 325n!
    let verify_script = format!(
        "import {{ loadAxiomClient }} from 'file://{bridge}';\n\
         const baseUrl = '{url}';\n\
         const {{ exports }} = await loadAxiomClient('{wasm}', {{ baseUrl }});\n\
         const alice0 = exports.render_balance(0n);\n\
         const bob0 = exports.render_balance(1n);\n\
         const txRes = await fetch(baseUrl + '/rpc/transfer_rpc', {{ method: 'POST', headers: {{'content-type':'application/json'}}, body: JSON.stringify({{args:[0,1,50,1]}}) }}).then(r=>r.json());\n\
         const bobProj = exports.projected_balance(1n, 25n);\n\
         process.stdout.write(JSON.stringify({{ alice0: alice0.toString(), bob0: bob0.toString(), txOk: txRes.ok, bobProj: bobProj.toString() }}));\n",
        bridge = dist_dir.join("client_bridge.mjs").display(),
        wasm = dist_dir.join("client.wasm").display(),
        url = srv.base_url
    );
    let verify_mjs = dist_dir.join("verify_live.mjs");
    std::fs::write(&verify_mjs, &verify_script).unwrap();

    let out = Command::new("node")
        .arg(&verify_mjs)
        .output()
        .expect("run node fullstack test");
    srv.stop();

    assert!(
        out.status.success(),
        "live fullstack wasm test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout.trim(),
        r#"{"alice0":"350","bob0":"250","txOk":true,"bobProj":"325"}"#
    );

    let _ = std::fs::remove_dir_all(&dist_dir);
    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn v17_typed_vec_smap_channel_spawn_and_native_posix_http_loopback() {
    // 1. Compile-time Data Race rejection: mutating outer variable inside `spawn` MUST fail Tier 0!
    let racy_spawn = r#"module racy_spawn
fn bad() -> u64 {
    let mut counter: u64 = 0;
    spawn {
        counter += 1;
    }
    counter
}
"#;
    let racy_rep = acp::analyze_source(racy_spawn).expect("analyze racy_spawn");
    assert!(
        racy_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_SPAWN_SHARED_MUT"),
        "expected DATA_RACE_SPAWN_SHARED_MUT on racy spawn: {:?}",
        racy_rep.tier0.diagnostics
    );

    // 2. Zero-Trust HTTP taint enforcement: unsanitized `Net.http_get` into `AuditLog` MUST fail!
    let tainted_http = r#"module tainted_http
fn bad() uses { Net, AuditLog } {
    let body = Net.http_get("127.0.0.1", 8080, "/");
    let _id = AuditLog.record(body);
}
"#;
    let th_rep = acp::analyze_source(tainted_http).expect("analyze tainted_http");
    assert!(
        th_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "INFO_FLOW_TAINTED_SINK"),
        "unsanitized Net.http_get must trigger INFO_FLOW_TAINTED_SINK: {:?}",
        th_rep.tier0.diagnostics
    );

    // 3. Full native POSIX socket HTTP/1.1 loopback + Channel + spawn + Vec<f64> + Vec<str> + Map<str,u64>!
    let src = r#"module v17_net_conc
fn main() -> u64 uses { Net } {
    let mut vf: Vec<f64> = Vec.new_f64();
    vf.push(1.25);
    vf.push(2.75);
    let fsum: f64 = vf.sum();

    let mut vs: Vec<str> = Vec.new_str();
    vs.push("alpha");
    vs.push("beta");
    let vs_ok: u64 = if Str.eq(vs.get(1), "beta") && vs.len() == 2 { 10 } else { 0 };

    let mut sm: Map<str, u64> = Map.new_str();
    sm.set("tokens", 42);
    sm.set("layers", 32);
    let sm_val: u64 = if sm.has("tokens") { sm.get("tokens") + sm.len() } else { 0 };

    let ch = Channel.new();
    spawn {
        ch.send(700);
        ch.send(77);
    }
    let a: u64 = ch.recv();
    let b: u64 = ch.recv();

    let port: u64 = Net.http_serve(0, "hello-from-axiom-socket");
    let resp: str = sanitize(Net.http_get("127.0.0.1", port, "/ping"));
    let net_ok: u64 = if Str.contains(resp, "hello-from-axiom-socket") && fsum > 3.99 { 1000 } else { 0 };

    // 10 + (42 + 2) + 700 + 77 + 1000 = 1831
    vs_ok + sm_val + a + b + net_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v17_net_conc");
    assert!(
        !rep.tier0.has_errors(),
        "v17_net_conc Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v17_net_conc");

    // 3a. Interpreter execution (real live POSIX socket loopback!)
    let mut interp = Interpreter::new(&m, 1);
    let iv = interp
        .call_fn("main", &mut [])
        .expect("interp v17_net_conc");
    assert_eq!(iv.as_i128(), Some(1831));

    // 3b. Native LLVM binary execution (real OS pthread `spawn` + POSIX mutex/condvar `Channel` + POSIX HTTP!)
    let bin = std::env::temp_dir().join("axiom_v17_net_conc_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v17_net_conc");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v17_net_conc");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1831"),
        "unexpected v17_net_conc native stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3c. Cross-platform zero-LLVM `--jit` compilation (x86_64 + ARM64) & live native execution!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("compile v17_net_conc x86_64 JIT");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v17_net_conc");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1831));
}

#[test]
fn v18_multi_route_http_router_format_str_and_match_guards() {
    // 1. Secret inside f"..." interpolation MUST be rejected with `INFO_FLOW_SECRET_LEAK`!
    let bad_secret_fmt = r#"module bad_fmt_secret
fn leak(pin: Secret<user, u64>) -> str {
    f"pin={pin}"
}
"#;
    let rep_sec = acp::analyze_source(bad_secret_fmt).expect("analyze bad_fmt_secret");
    assert!(
        rep_sec
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "INFO_FLOW_SECRET_LEAK"),
        "Secret inside f-string must trigger INFO_FLOW_SECRET_LEAK: {:?}",
        rep_sec.tier0.diagnostics
    );

    // 2. Multi-Route POSIX HttpRouter (ephemeral port 0!) + f"..." + Match Pattern::Bind & Guards!
    let src_router = r#"module v18_router_fmt
fn score_band(x: u64) -> u64 {
    match x {
        v if v >= 100 => v + 50,
        v if v >= 50 => v + 10,
        _ => 1,
    }
}

fn main() -> u64 uses { Net } {
    let b = score_band(120) + score_band(60) + score_band(5); // 170 + 70 + 1 = 241
    let tag = f"band={b},ver={18}";
    let mut r = HttpRouter.new();
    r.route("/health", "ok");
    r.route("/api", tag);
    let port = r.serve(0);
    let h = sanitize(Net.http_get("127.0.0.1", port, "/health"));
    let a = sanitize(Net.http_get("127.0.0.1", port, "/api"));
    let m = sanitize(Net.http_get("127.0.0.1", port, "/missing"));
    if Str.contains(h, "ok") && Str.contains(a, "band=241,ver=18") && Str.contains(m, "Not Found") {
        return b;
    }
    0
}
"#;

    // 2a. Interpreter
    let rep = acp::analyze_source(src_router).expect("analyze v18_router_fmt");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let mi = parse_module(src_router).expect("parse v18_router_fmt");
    let mut interp = Interpreter::new(&mi, 1);
    let iv = interp.call_fn("main", &mut []).expect("interp router");
    assert_eq!(iv.as_i128(), Some(241));

    // 2b. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v18_router_bin");
    let built = compile_to_native(&mi, &BTreeSet::new(), &bin, false).expect("build router");
    let run = Command::new(&built.bin_path).output().expect("exec router");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 241"),
        "expected [Axiom Native] 241 from HttpRouter:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2c. Zero-LLVM Native JIT
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        use axiom::codegen_arm64::JitValue;
        let jres = jit_run_native(&mi).expect("jit router");
        assert_eq!(jres.value, JitValue::U64(241));
    }
}

#[test]
fn v19_concurrent_parameterized_http_router_dynamic_params_and_post() {
    let src = r#"module v19_http_params
fn main() -> u64
    uses { Net }
{
    let r = HttpRouter.new();
    r.route_method("GET", "/users/:id", "profile=:id");
    r.route_method("GET", "/items/:cat/:code", "cat=:cat,code=:code");
    r.route_method("POST", "/submit", "received=:body");
    let port = r.serve(0);

    let g1 = sanitize(Net.http_get("127.0.0.1", port, "/users/777"));
    let g2 = sanitize(Net.http_get("127.0.0.1", port, "/items/gpu/m5max"));
    let p1 = sanitize(Net.http_post("127.0.0.1", port, "/submit", "payload_ok"));
    let miss = sanitize(Net.http_get("127.0.0.1", port, "/unknown"));

    let mut score: u64 = 0;
    if Str.contains(g1, "profile=777") {
        score += 100;
    }
    if Str.contains(g2, "cat=gpu,code=m5max") {
        score += 200;
    }
    if Str.contains(p1, "received=payload_ok") {
        score += 300;
    }
    if Str.contains(miss, "Not Found") || Str.contains(miss, "404") {
        score += 400;
    }
    score
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v19_http_params");
    assert!(
        !rep.tier0.has_errors(),
        "v19_http_params Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let m = parse_module(src).expect("parse v19_http_params");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 0x1903);
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(1000));

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v19_http_native");
    compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("compile v19_http_params");
    let out = Command::new(&bin).output().expect("exec v19_http_params");
    assert!(
        out.status.success()
            && String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1000"),
        "native v19_http_params failed: stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 3. Zero-LLVM Native JIT
    let jres = jit_run_native(&m).expect("JIT v19_http_params");
    assert_eq!(jres.value, axiom::codegen_arm64::JitValue::U64(1000));

    let _ = std::fs::remove_file(&bin);
}

#[test]
fn v20_dynamic_fn_handler_http_router_executes_live_axiom_logic_per_request() {
    // 1. Wrong handler signature MUST be rejected at Tier 0!
    let bad_src = r#"module v20_bad_route_fn
fn wrong_sig(x: u64) -> u64 { x + 1 }
fn main() -> u64 uses { Net } {
    let mut r = HttpRouter.new();
    r.route_fn("GET", "/bad/:x", wrong_sig);
    r.serve(0)
}
"#;
    let bad_rep = acp::analyze_source(bad_src).expect("analyze bad_route_fn");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "ROUTE_FN_SIGNATURE_MISMATCH"),
        "expected ROUTE_FN_SIGNATURE_MISMATCH: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Real dynamic Axiom function-callback handlers over POSIX TCP loopback!
    let src = r#"module v20_route_fn
fn handle_double(param: str, _body: str) -> str {
    let n: u64 = Str.to_u64(param);
    f"{n * 2}"
}

fn handle_post_tag(param: str, body: str) -> str {
    let blen: u64 = Str.len(body);
    f"{param}:{blen}"
}

fn main() -> u64 uses { Net } {
    let mut r = HttpRouter.new();
    r.route_fn("GET", "/double/:n", handle_double);
    r.route_fn("POST", "/tag/:name", handle_post_tag);
    let port: u64 = r.serve(0);

    let g1: str = sanitize(Net.http_get("127.0.0.1", port, "/double/21"));
    let g2: str = sanitize(Net.http_get("127.0.0.1", port, "/double/100"));
    let p1: str = sanitize(Net.http_post("127.0.0.1", port, "/tag/axiom", "hello-v20"));

    let ok1: u64 = if Str.eq(g1, "42") { 100 } else { 0 };
    let ok2: u64 = if Str.eq(g2, "200") { 200 } else { 0 };
    let ok3: u64 = if Str.eq(p1, "axiom:9") { 300 } else { 0 };
    ok1 + ok2 + ok3
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v20_route_fn");
    assert!(
        !rep.tier0.has_errors(),
        "v20_route_fn Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v20_route_fn");

    // 1. Interpreter live dynamic callback server
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(600)
    );

    // 2. LLVM Native live dynamic callback server
    let bin = std::env::temp_dir().join("axiom_v20_route_fn_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v20_route_fn");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_route_fn");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 600"),
        "unexpected v20_route_fn LLVM stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (`ADR X0` on ARM64 / `LEA RAX, [RIP + rel32]` on x86_64)!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v20_route_fn");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v20_route_fn");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(600));
}

#[test]
fn v31_kqueue_epoll_nonblocking_async_http_reactor_and_production_str_time_stdlib() {
    let src = r#"module v31_async_http_stdlib

fn handle_sq(param: str, _body: str) -> str {
    let n: u64 = Str.to_u64(param);
    f"sq={n * n}"
}

fn main() -> u64 uses { Net } {
    let t0: u64 = Time.now_ms();
    let trimmed: str = Str.trim("  hello-axiom-v31  ");
    let sliced: str = Str.slice(trimmed, 6, 11);
    let replaced: str = Str.replace(trimmed, "-", "_");
    let s_ok: u64 = if Str.starts_with(trimmed, "hello")
        && Str.ends_with(trimmed, "v31")
        && Str.eq(sliced, "axiom")
        && Str.eq(replaced, "hello_axiom_v31")
    {
        100
    } else {
        0
    };

    let router = HttpRouter.new();
    router.route_fn("GET", "/sq/:n", handle_sq);
    router.route_method("POST", "/ping", "pong=:body");
    let port: u64 = router.serve_async(0);

    let mut hits: u64 = 0;
    for k in 1..11 {
        let path: str = f"/sq/{k}";
        let resp: str = sanitize(Net.http_get("127.0.0.1", port, path));
        let exp: str = f"sq={k * k}";
        if Str.eq(resp, exp) {
            hits = hits + 1;
        }
    }
    let post_resp: str = sanitize(Net.http_post("127.0.0.1", port, "/ping", "reactor_ok"));
    let p_ok: u64 = if Str.eq(post_resp, "pong=reactor_ok") { 200 } else { 0 };
    let t1: u64 = Time.now_ms();
    let t_ok: u64 = if t1 >= t0 { 10 } else { 0 };
    s_ok + hits + p_ok + t_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v31_async_http_stdlib");
    assert!(
        !rep.tier0.has_errors(),
        "v31_async_http_stdlib Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v31_async_http_stdlib");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 31);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(320)
    );

    // 2. LLVM Native (real OS kqueue on macOS / epoll on Linux!)
    let bin = std::env::temp_dir().join("axiom_v31_async_http_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("LLVM v31_async_http");
    let out = Command::new(&built.bin_path).output().expect("exec LLVM");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 320"),
        "expected [Axiom Native] 320, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM Native JIT (live kqueue/epoll reactor invoking JIT callback!)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v31_async_http");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("jit_run_native v31_async_http");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(320));
}

#[test]
fn v32_rfc8259_json_parse_and_fast_scanner() {
    let src = r#"
module v32_json_doc
fn main() -> u64 {
    let raw: str = "{\"id\":1048576,\"user\":\"alice_chen\",\"amount\":987654,\"verified\":true,\"nested\":{\"a\":[1,2,3]}}";
    let doc = Json.parse(raw);
    let bad = Json.parse("{\"unterminated\": [1, 2");
    let v1: u64 = if doc.is_valid() && !bad.is_valid() && doc.len() == 5 { 100 } else { 0 };
    let v2: u64 = if doc.has("user") && !doc.has("missing") && doc.get_bool("verified") { 200 } else { 0 };
    let v3: u64 = if Str.eq(sanitize(doc.get_str("user")), "alice_chen")
        && sanitize(doc.get_u64("id")) == 1048576
        && sanitize(doc.get_u64("amount")) == 987654
    {
        300
    } else {
        0
    };
    let v4: u64 = if Str.eq(sanitize(Json.get_str(raw, "user")), "alice_chen")
        && sanitize(Json.get_u64(raw, "amount")) == 987654
    {
        400
    } else {
        0
    };
    v1 + v2 + v3 + v4
}
"#;
    let m = parse_module(src).expect("parse json_doc");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "json_doc check failed: {:?}",
        chk.diagnostics
    );

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp json_doc")
        .as_i128()
        .unwrap() as u64;
    assert_eq!(expected, 1000);

    let jit = jit_run_native(&m).expect("jit json_doc");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_json_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm json_doc");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec llvm json_doc");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}
