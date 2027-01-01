use crate::support;
use serde_json::Value;

fn run(source: &str, args: &[&str]) -> Value {
    report(source, args, 2)
}

fn report(source: &str, args: &[&str], exit: i32) -> Value {
    let (out, _) = support::cli(source, args, exit);
    serde_json::from_str(&out).unwrap()
}

/// The report of each function that `axiom sim` tried.
fn sims(source: &str, args: &[&str], exit: i32) -> Vec<Value> {
    let args = [&["sim", "--json"], args].concat();
    let report = report(source, &args, exit);
    report["tier2_simulations"].as_array().unwrap().clone()
}

const IDENTITY: &str = r#"module replay_case
fn ident(x: u64) -> u64 ensures |r| { r < 25 } { x }
"#;

#[test]
fn interpreter_replays_the_input_bucket_including_legacy_seeds() {
    let batch = run(IDENTITY, &["sim", "--seeds", "2", "--json"]);
    let first = &batch["tier2_simulations"][0]["failure"];
    for seed in [
        first["replay_seed"].as_str().unwrap(),
        "sim://0x9e3783c97f4a7c16",
    ] {
        let fixed = run(IDENTITY, &["sim", "--seed", seed, "--json"]);
        assert_eq!(&fixed["tier2_simulations"][0]["failure"], first);
    }
    assert_eq!(first["original_inputs"]["x"], "105");
    assert_eq!(first["shrunk_inputs"]["x"], "25");
}

#[test]
fn shrink_does_not_replace_a_postcondition_failure_with_division_by_zero() {
    let source = r#"module shrink
fn check(x: u64) -> u64 ensures |r| { x < 25 } { 100 / x }
"#;
    let report = run(source, &["sim", "--seeds", "2", "--json"]);
    let fail = &report["tier2_simulations"][0]["failure"];
    assert!(fail["fault"].as_str().unwrap().contains("ensures"));
    assert_eq!(fail["shrunk_inputs"]["x"], "25");
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn native_replay_recreates_the_rng_stream_and_the_violated_clause() {
    for (effects, body) in [("", "x"), ("uses { Rand }", "let v = Rand.next_u64(); x")] {
        let source = format!(
            r#"module jit_case
fn ident(x: u64) -> u64 {effects} ensures |r| {{ r == x, r != 7936 }} {{ {body} }}
"#
        );
        let batch = run(&source, &["sim", "--seeds", "23", "--jit", "--json"]);
        let report = &batch["tier2_simulations"][0];
        assert_eq!(report["seeds_tested"], 20);
        assert_eq!(report["valid_cases_run"], 20);
        let first = &report["failure"];
        assert_eq!(first["original_inputs"]["x"], "7936");
        assert!(first["fault"].as_str().unwrap().contains("7936"));
        let seed = first["replay_seed"].as_str().unwrap();
        let fixed = run(&source, &["sim", "--seed", seed, "--json"]);
        assert_eq!(&fixed["tier2_simulations"][0]["failure"], first);
    }
}

const CAUSAL: &str = r#"module causal
fn on_init(node: u64, n: u64) uses { Net } {
    if node == 0 { Net.send(1, 1, 100, 1001); }
}
fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) uses { Net } {
    if kind == 1 { Net.send(2, 2, 100, 1002); }
    if kind == 2 { let bad = 1 / (payload - 100); }
}
fn node_metric(node: u64) -> u64 { 0 }
"#;

#[test]
fn cluster_cannot_shrink_away_the_send_that_enabled_a_delivery() {
    let report = run(
        CAUSAL,
        &[
            "cluster-sim",
            "--seeds",
            "1",
            "--nodes",
            "4",
            "--drop-pct",
            "0",
            "--dup-pct",
            "0",
            "--json",
        ],
    );
    let fail = &report["failure"];
    assert_eq!(fail["original_steps"], 2);
    assert_eq!(fail["shrunk_steps"].as_array().unwrap().len(), 2);
    assert!(fail["shrunk_steps"][0].as_str().unwrap().contains("1001"));
    let seed = fail["replay_seed"].as_str().unwrap();
    let fixed = run(CAUSAL, &["cluster-sim", "--seed", seed, "--json"]);
    assert_eq!(fixed, report);
}

#[test]
fn legacy_cluster_seed_preserves_duplicate_delivery() {
    let report = run(
        include_str!("../examples/distributed_buggy.ax"),
        &[
            "cluster-sim",
            "--seed",
            "sim://cluster:0xf1bc8ed17853e0a9",
            "--json",
        ],
    );
    let steps = report["failure"]["shrunk_steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert!(steps[0].as_str().unwrap().contains("DUPLICATE"));
}

#[test]
fn cluster_shrink_keeps_the_faulting_state_transition() {
    // Both messages are in flight at initialization. Omitting the first one
    // changes the second failure from division by zero to underflow.
    let source = r#"module state
table Status { value: u64, }
fn on_init(node: u64, n: u64) uses { Net, Status } {
    let key = Status.insert(0);
    if node == 0 {
        Net.send(1, 1, 100, 1001);
        Net.send(1, 2, 100, 1002);
    }
}
fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) uses { Status } {
    if kind == 1 { Status[0].value += 1; }
    if kind == 2 {
        if Status[0].value == 0 { let underflow = 0 - payload; }
        let bad = 1 / (payload - 100);
    }
}
fn node_metric(node: u64) -> u64 { 0 }
"#;
    let report = run(
        source,
        &[
            "cluster-sim",
            "--seeds",
            "1",
            "--drop-pct",
            "0",
            "--dup-pct",
            "0",
            "--json",
        ],
    );
    assert!(
        report["failure"]["fault"]
            .as_str()
            .unwrap()
            .contains("div_by_zero")
    );
    assert_eq!(
        report["failure"]["shrunk_steps"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn mcp_simulation_tools_accept_the_reported_uri() {
    use axiom::acp::{McpState, handle_mcp_message};
    use serde_json::json;

    let mut state = McpState::default();
    let mut rpc = |method: &str, params: Value| -> Value {
        let msg = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let response = handle_mcp_message(&mut state, &msg.to_string()).unwrap();
        serde_json::from_str(&response).unwrap()
    };
    let list = rpc("tools/list", json!({}));
    for (name, source, field, args) in [
        (
            "axiom_sim",
            IDENTITY,
            "/tier2_simulations/0/failure",
            json!({"seeds":2}),
        ),
        (
            "axiom_cluster_sim",
            CAUSAL,
            "/failure",
            json!({"seeds":2, "nodes":4, "drop_pct":0, "dup_pct":0}),
        ),
    ] {
        let schema = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        assert_eq!(
            schema["inputSchema"]["properties"]["seed"]["type"],
            "string"
        );
        let mut call = |mut args: Value| -> Value {
            args["source"] = json!(source);
            let resp = rpc("tools/call", json!({"name":name,"arguments":args}));
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        let batch = call(args);
        let fail = batch.pointer(field).unwrap();
        let replay = call(json!({"seed":fail["replay_seed"].as_str().unwrap()}));
        assert_eq!(replay.pointer(field).unwrap(), fail);
        if name == "axiom_cluster_sim" {
            assert_eq!(replay["nodes"], 4);
        }
    }
}

#[test]
fn malformed_replay_is_an_error_instead_of_a_different_simulation() {
    for seed in [
        "sim://not-a-seed",
        "sim://0x1/jit/0/ident",
        "sim://0x1/jit/3/missing",
    ] {
        let (_, err) = support::cli(IDENTITY, &["sim", "--seed", seed, "--json"], 1);
        assert!(err.contains("sim error"), "{err}");
    }
    for (settings, part) in [
        ("2/0", "duplicate percentage"),
        ("0/0/0", "node count"),
        ("3/101/0", "drop percentage"),
        ("3/0/200", "duplicate percentage"),
    ] {
        let seed = format!("sim://cluster:0x1/{settings}");
        let args = ["cluster-sim", "--seed", &seed, "--json"];
        let (_, err) = support::cli(CAUSAL, &args, 1);
        let error = format!("cluster-sim error: invalid replay {part}");
        assert!(err.contains(&error), "{settings}: {err}");
    }
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn native_replay_generates_negative_signed_inputs() {
    let source = r#"module signed_replay
fn ident(x: i64) -> i64 ensures |r| { r != -53 } { x }
"#;
    let batch = run(source, &["sim", "--seeds", "19", "--jit", "--json"]);
    let failure = &batch["tier2_simulations"][0]["failure"];
    assert_eq!(failure["original_inputs"]["x"], "-53");
    let seed = failure["replay_seed"].as_str().unwrap();
    assert!(seed.contains("/jit/"));
    let fixed = run(source, &["sim", "--seed", seed, "--json"]);
    assert_eq!(&fixed["tier2_simulations"][0]["failure"], failure);
}

#[test]
fn only_the_requires_of_the_called_function_rejects_an_input() {
    for (body, clause) in [
        // For most inputs, for every input, and in a call of the function itself.
        ("if x > 10 { need(0) } else { x }", "(x > 0)"),
        ("need(x - x)", "(x > 0)"),
        ("if x == 1 { user(0) } else { x }", "(x != 0)"),
    ] {
        let source = format!(
            "module nested
             fn need(x: u64) -> u64 requires {{ x > 0 }} {{ x }}
             fn user(x: u64) -> u64 requires {{ x != 0 }} ensures |r| {{ r <= x }} {{ {body} }}"
        );
        let fault = format!("requires violated: {clause}");
        for mode in [&[][..], &["--jit"]] {
            let user = &sims(&source, mode, 2)[1];
            assert_eq!(user["status"], "SIM_FAILED", "{body}");
            assert_eq!(user["failure"]["fault"], fault, "{body}");
        }
        let fuzz = run(&source, &["fuzz", "--json"]);
        assert_eq!(fuzz["functions"][0]["status"], "FAILED", "{body}");
        assert_eq!(fuzz["functions"][0]["finding"]["fault"], fault, "{body}");
    }
}

#[test]
fn used_up_steps_are_inconclusive_and_never_a_failure() {
    let program = |rounds: u64, requires: &str| {
        format!(
            "module steps
             fn count(x: u64) -> u64 {requires} ensures |r| {{ r == {rounds} }} {{
                 let mut i: u64 = 0;
                 while i < {rounds} {{ i += 1; }}
                 i
             }}
             test \"short\" {{ assert(true); }}
             test \"long\" {{ assert(count(7) == {rounds}); }}"
        )
    };
    // A round takes 6 steps. Two calls use more than 10,000,000 steps, but none does alone.
    let (enough, too_many) = (1_500_000, 9_000_000);
    let once = "requires { x == 7 }";
    let out_of_steps = "the step budget of the interpreter ran out";

    let (out, _) = support::cli(&program(enough, ""), &["test"], 0);
    assert!(out.contains("2 passed; 0 failed (total"), "{out}");
    let (out, _) = support::cli(&program(too_many, ""), &["test"], 1);
    assert!(out.contains("1 passed; 0 failed; 1 inconclusive"), "{out}");

    let sim = &sims(&program(enough, ""), &["--seeds", "2"], 0)[0];
    assert_eq!(sim["status"], "SIM_VERIFIED");
    assert_eq!(sim["valid_cases_run"], 2);
    let sim = &sims(&program(too_many, ""), &["--seeds", "1"], 3)[0];
    assert_eq!(sim["status"], "SIM_INCONCLUSIVE");
    assert_eq!(sim["inconclusive"], out_of_steps);

    let args = ["fuzz", "--iters", "64", "--json"];
    // A case of the fuzzer has a quarter of the steps.
    let fuzz = &report(&program(400_000, once), &args, 0)["functions"][0];
    assert_eq!(fuzz["status"], "PASSED");
    for rounds in [enough, too_many] {
        let fuzz = &report(&program(rounds, once), &args, 3)["functions"][0];
        assert_eq!(fuzz["status"], "INCONCLUSIVE");
        assert_eq!(fuzz["reason"], out_of_steps);
    }
}

#[test]
fn sim_makes_correct_functions_inputs_that_a_program_can_build() {
    let source = "module inputs
        type Port = u64 where self >= 1 && self <= 65535;
        type One = u64 where self == 1;
        enum Shape { Circle { r: u64 }, Empty }
        struct Host { port: Port }
        fn vector(x: Vec<u64>, s: str) -> u64 ensures |r| { r == x.len() + s.len() } { x.len() + s.len() }
        fn map(x: Map<u64, u64>) -> u64 ensures |r| { r == x.len() } { x.len() }
        fn shape(x: Shape) -> u64 ensures |r| { r < 2 } { match x { Shape.Circle as c => 1, Shape.Empty => 0 } }
        fn option(x: Option<u64>) -> u64 ensures |r| { r == x.unwrap_or(0) } { x.unwrap_or(0) }
        fn tuple(x: (u64, bool)) -> u64 ensures |r| { r <= x.0 } { if x.1 { x.0 } else { 0 } }
        fn refined(x: Port) -> bool ensures |r| { r } { x >= 1 && x <= 65535 }
        fn port(x: u64) -> bool { x >= 1 && x <= 65535 }
        fn field(x: Host) -> bool ensures |r| { r } { port(x.port) }
        fn payload(x: Option<Port>) -> bool ensures |r| { r } { port(x.unwrap_or(1)) }
        fn elements(x: Vec<Port>) -> bool ensures |r| { r } {
            for i in 0..x.len() { if !port(x[i]) { return false; } }
            true
        }
        fn keys(x: Map<Port, u64>) -> bool ensures |r| { r } { !x.has(0) }
        fn values(x: Map<One, Port>) -> bool ensures |r| { r } { port(x.get_or(1, 1)) }";
    for mode in [&[][..], &["--jit"]] {
        let reports = sims(source, mode, 0);
        assert_eq!(reports.len(), 11);
        for report in reports {
            assert_eq!(report["status"], "SIM_VERIFIED", "{report}");
            assert!(report["valid_cases_run"].as_u64() > Some(100), "{report}");
        }
    }
}

#[test]
fn simplified_inputs_meet_the_predicates_of_their_types() {
    for (param, requires, body, simplest) in [
        ("Port", "true", "x", "1"),
        ("Port", "x > 10", "x", "11"),
        ("Host", "true", "x.port", "Host { port: 1 }"),
        (
            "Link",
            "true",
            "match x { Link.Up as u => u.port, Link.Down => 0 }",
            "Link.Up { port: 1 }",
        ),
        (
            "Option<Port>",
            "true",
            "match x { Some(p) => p, None => 0 }",
            "Option<Port>.Some { value: 1 }",
        ),
        ("Vec<Port>", "true", "x.len()", "[1]"),
        ("Map<One, Port>", "true", "x.len()", "{1: 1}"),
    ] {
        let source = format!(
            "module refined
             type Port = u64 where self >= 1 && self <= 65535;
             type One = u64 where self == 1;
             struct Host {{ port: Port }}
             enum Link {{ Up {{ port: Port }}, Down }}
             fn zero(x: {param}) -> u64 requires {{ {requires} }} ensures |r| {{ r == 0 }} {{ {body} }}"
        );
        for mode in [&[][..], &["--jit"]] {
            let failure = &sims(&source, mode, 2)[0]["failure"];
            assert_eq!(failure["fault"], "ensures violated: (r == 0)", "{param}");
            assert_eq!(failure["shrunk_inputs"]["x"], simplest, "{param}");
        }
    }
}

#[test]
fn signed_elements_of_a_vector_argument_keep_their_sign() {
    for (param, body) in [
        ("Vec<i64>", "x.len() == 0 || x[0] <= 9223372036854775807"),
        ("Vec<Cold>", "x.len() == 0 || x[0] < 0"),
        ("Log", "x.v.len() == 0 || x.v[0] <= 9223372036854775807"),
    ] {
        let source = format!(
            "module signed
             type Cold = i64 where self < -5;
             struct Log {{ v: Vec<i64> }}
             fn holds(x: {param}) -> bool ensures |r| {{ r }} {{ {body} }}"
        );
        for mode in [&[][..], &["--jit"]] {
            let report = &sims(&source, mode, 0)[0];
            assert_eq!(report["status"], "SIM_VERIFIED", "{param}");
        }
        let fuzz = report(&source, &["fuzz", "--json"], 0);
        assert_eq!(fuzz["all_passed"], true, "{param}");
    }
}

#[test]
fn sim_without_a_valid_input_is_inconclusive() {
    for (function, reason) in [
        (
            "f(x: u64) -> u64 requires { x > 5, x < 3 }",
            "no generated input satisfied `requires`",
        ),
        (
            "f(x: Never) -> u64",
            "no generated input satisfied `requires`",
        ),
        (
            "f(g: fn(u64) -> u64, x: u64) -> u64",
            "cannot make inputs of type",
        ),
        ("f<T>(x: T) -> T", "a generic function has no inputs"),
    ] {
        let source = format!(
            "module none
             type Never = u64 where self > 5 && self < 3;
             fn {function} ensures |r| {{ true }} {{ x }}"
        );
        for mode in [&[][..], &["--jit"]] {
            let report = &sims(&source, mode, 3)[0];
            assert_eq!(report["status"], "SIM_INCONCLUSIVE", "{function}");
            assert_eq!(report["valid_cases_run"], 0, "{function}");
            let found = report["inconclusive"].as_str().unwrap();
            assert!(found.starts_with(reason), "{function}: {found}");
        }
    }
}

#[test]
fn native_code_tries_the_same_inputs_as_the_interpreter() {
    let source = "module edges
        fn next(x: u64) -> u64 ensures |r| { r < 100 } { if x > 1000 && x % 100 == 77 { 100 } else { 0 } }
        fn magnitude(x: i64) -> i64 ensures |r| { r >= 0 } { if x < 0 { -x } else { x } }";
    let sweep = |mode: &[&str]| {
        let mut reports = sims(source, &[&["--seeds", "5000"], mode].concat(), 2);
        for report in &mut reports {
            // It names the engine.
            let failure = report["failure"].as_object_mut().unwrap();
            failure.remove("replay_seed").unwrap();
        }
        reports
    };
    let interpreted = sweep(&[]);
    assert_eq!(
        interpreted[1]["failure"]["original_inputs"]["x"],
        i64::MIN.to_string()
    );
    assert_eq!(sweep(&["--jit"]), interpreted);
}

/// Each row is about its last function. Without a fault, that function keeps its contract.
#[test]
fn sim_and_fuzz_give_a_contract_the_same_verdict() {
    for (functions, fault) in [
        // Only a call of another function breaks a rule, and only for one input in a hundred.
        (
            "fn low(x: u64) -> u64 ensures |r| { r < 5 } { x }
             fn f(x: u64) -> bool ensures |r| { r } {
                 if x > 5000 && x % 100 == 77 { low(9); }
                 true
             }",
            Some("ensures violated: (r < 5)"),
        ),
        (
            "fn down(n: u64) -> u64 ensures |r| { n != 7 || r == 1 } decreases { n } {
                 if n == 0 { 0 } else { down(n - 1) }
             }
             fn f(x: u64) -> bool ensures |r| { r } {
                 if x > 5000 && x % 100 == 77 { down(9); }
                 true
             }",
            Some("ensures violated: ((n != 7) || (r == 1))"),
        ),
        (
            "fn inner(x: u64) -> bool requires { x > 0 } { true }
             fn f(x: u64) -> u64 requires { inner(x) } ensures |r| { r == x } { x }",
            Some("requires violated: (x > 0)"),
        ),
        // Another fault in `requires` rejects the input.
        (
            "fn f(x: u64) -> u64 requires { x < 100000 && x * x == 96059601 } ensures |r| { r == 9801 } { x }",
            None,
        ),
        (
            "fn f(x: u64) -> u64 requires { 10 / x > 1 } ensures |r| { r > 1 } { 10 / x }",
            None,
        ),
        (
            "fn f(ret: u64) -> u64 requires { ret == 5 } ensures { ret == 5 } { 0 }",
            None,
        ),
        // Every case has its own world.
        (
            r#"fn f(x: u64) -> bool uses { Fs } ensures |r| { r } {
                 let fresh = Fs.read_text("/slot").is_none();
                 let _ok = Fs.write_text("/slot", "seen");
                 fresh
             }"#,
            None,
        ),
        (
            r#"fn f(x: u64) -> u64 uses { Fs } ensures |r| { r == 0 } {
                 let text = sanitize(Fs.read_text("count.txt").unwrap_or(""));
                 Fs.write_text("count.txt", f"{text}x");
                 text.len()
             }"#,
            None,
        ),
        (
            r#"fn f(x: u64) -> bool uses { Io, Out } ensures |r| { r } {
                 let fresh = Io.read_file("out.txt").is_none();
                 Out.reset(); Out.str("ab");
                 fresh && Out.write_file("out.txt") && Io.read_file("out.txt").unwrap_or("") == "ab"
             }"#,
            None,
        ),
        (
            r#"fn f(x: u64) -> bool uses { Fs, Io } ensures |r| { r } {
                 let fresh = Io.read_file("w.gguf").is_none();
                 let saved = Tensor.fill(2, 3, 1.5).save_gguf("w.gguf");
                 let t = Tensor.load_gguf("w.gguf");
                 fresh && saved && t.rows() == 2 && t.cols() == 3 && t.get(1, 2) == 1.5
             }"#,
            None,
        ),
        // The time comes from the seed, and the environment is empty.
        (
            "fn f(x: u64) -> u64 uses { Clock } ensures |r| { r / 100000 == 17000 } {
                 Clock.monotonic_ns() / 1000000000
             }",
            None,
        ),
        (
            "fn f(x: u64) -> u64 uses { Clock } ensures |r| { r / 100000 == 17000 } {
                 Clock.monotonic_ms() / 1000
             }",
            None,
        ),
        (
            r#"fn f(x: u64) -> bool uses { Io } ensures |r| { r } { Io.env("TMPDIR").is_none() }"#,
            None,
        ),
        // A simulated program has no arguments, and an empty file is not a missing one.
        (
            r#"fn f(x: u64) -> bool uses { Fs, Io } ensures |r| { r } {
                 let missing = Io.read_file("empty.txt").is_none();
                 Fs.write_text("empty.txt", "");
                 let empty = match Io.read_file("empty.txt") { Some(s) => s.len() == 0, None => false };
                 missing && empty && Io.arg(Io.argc()).is_none() && Io.arg(x).is_none()
             }"#,
            None,
        ),
    ] {
        let source = format!("module verdicts\n{functions}");
        let exit = if fault.is_some() { 2 } else { 0 };
        for mode in [&["--seeds", "1000"][..], &["--seeds", "1000", "--jit"]] {
            let reports = sims(&source, mode, exit);
            let f = reports.last().unwrap();
            assert_eq!(f["failure"]["fault"].as_str(), fault, "{mode:?}: {source}");
            assert!(f["valid_cases_run"].as_u64() > Some(0), "{mode:?}: {f}");
        }
        let fuzz = report(&source, &["fuzz", "--iters", "2000", "--json"], exit);
        let f = fuzz["functions"].as_array().unwrap().last().unwrap();
        assert_eq!(f["finding"]["fault"].as_str(), fault, "fuzz: {source}");
        assert!(f["executed"].as_u64() > Some(0), "fuzz: {f}");
    }
}

#[test]
fn a_simulation_does_not_write_the_files_of_the_user() {
    let root = std::env::temp_dir().join(format!("axiom-sim-files-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let settings = root.join("settings.txt");
    std::fs::write(&settings, "mine").unwrap();
    let files = || {
        let files = std::fs::read_dir(&root).unwrap();
        let mut names: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
        names.sort();
        (names, std::fs::read_to_string(&settings).unwrap())
    };
    let source = r#"module files
        fn save(x: u64) -> bool uses { Fs, Out } ensures |r| { r } {
            Out.reset(); Out.str("new");
            Fs.write_text("ROOT/settings.txt", "new") && Out.write_file("ROOT/out.txt")
                && Tensor.fill(1, 1, 1.0).save_gguf("ROOT/w.gguf")
        }
        test "save" { assert(save(1)); }
        fn on_init(node: u64, n: u64) uses { Fs, Net, Out } { if save(node) { Net.send(0, 1, 1); } }
        fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) {}
        fn node_metric(node: u64) -> u64 { 0 }
        fn expected_cluster_sum(n: u64) -> u64 { 0 }
        fn main() -> u64 uses { Fs, Out } { if save(1) { 1 } else { 0 } }"#;
    let source = source.replace("ROOT", root.to_str().unwrap());
    // `axiom test` runs nothing while a contract has no proof.
    let without_contract = source.replace("ensures |r| { r }", "");
    for (source, args) in [
        (&source, &["sim", "--seeds", "20"][..]),
        (&source, &["sim", "--seeds", "20", "--jit"]),
        (&source, &["fuzz", "--iters", "20"]),
        (&without_contract, &["test"]),
        (
            &source,
            &["cluster-sim", "--seed", "sim://cluster:0x1/2/0/0"],
        ),
    ] {
        support::cli(source, args, 0);
        let found = files();
        assert_eq!(
            found,
            (vec!["settings.txt".into()], "mine".into()),
            "{args:?}"
        );
    }
    support::cli(&source, &["run"], 0);
    let names = ["out.txt", "settings.txt", "w.gguf"].map(Into::into);
    assert_eq!(files(), (names.to_vec(), "new".into()));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_simulation_has_the_same_time_in_every_run() {
    let source = "module odd
        fn f(x: u64) -> u64 uses { Clock } ensures |r| { r == 0 } { Clock.monotonic_ns() / 1000 % 2 }";
    let first = sims(source, &["--seeds", "3"], 2);
    for _ in 0..4 {
        assert_eq!(sims(source, &["--seeds", "3"], 2), first);
    }
}

/// Another program has the port, so only the network of the simulation can answer.
#[test]
fn a_simulation_has_a_network_of_its_own() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let source = r#"module net
        fn f(x: u64) -> bool uses { Net } ensures |r| { r } {
            Net.http_serve(PORT, "hello") == PORT
                && sanitize(Net.http_get("127.0.0.1", PORT, "/")) == "hello"
                && sanitize(Net.http_post("127.0.0.1", PORT, "/", "x")) == "hello"
        }"#;
    let port = taken.local_addr().unwrap().port().to_string();
    let source = source.replace("PORT", &port);
    assert_eq!(sims(&source, &[], 0)[0]["status"], "SIM_VERIFIED");
    let fuzz = report(&source, &["fuzz", "--iters", "20", "--json"], 0);
    assert_eq!(fuzz["all_passed"], true);
}

#[test]
fn a_router_in_a_simulation_is_inconclusive_and_never_a_failure() {
    let reason = "a simulation has no HttpRouter, because it listens on a port of this computer";
    for mode in ["serve", "serve_async"] {
        let serve = format!(
            r#"module router
               fn port(x: u64) -> u64 uses {{ Net }} ensures |r| {{ r > 0 }} {{
                   let mut r = HttpRouter.new(); r.route("/", "hi"); r.{mode}(0)
               }}"#
        );
        for args in [&[][..], &["--jit"]] {
            let sim = &sims(&serve, args, 3)[0];
            assert_eq!(sim["status"], "SIM_INCONCLUSIVE", "{sim}");
            assert_eq!(sim["inconclusive"], reason);
        }
        let fuzz = &report(&serve, &["fuzz", "--json"], 3)["functions"][0];
        assert_eq!(fuzz["status"], "INCONCLUSIVE", "{fuzz}");
        assert_eq!(fuzz["reason"], reason);

        // `axiom test` runs nothing while a contract has no proof.
        let serve = serve.replace("ensures |r| { r > 0 }", "");
        let test = format!("{serve}\ntest \"serves\" {{ assert(port(1) > 0); }}");
        let (out, _) = support::cli(&test, &["test"], 1);
        assert!(
            out.contains(&format!("INCONCLUSIVE: {reason}\n")),
            "{mode}: {out}"
        );
        assert!(out.contains("0 failed; 1 inconclusive"), "{mode}: {out}");

        for place in ["on_init", "on_message", "node_metric", "expected"] {
            let serves = |name: &str| if name == place { "port(1)" } else { "0" };
            let cluster = format!(
                "{serve}
                 fn on_init(node: u64, n: u64) uses {{ Net }} {{
                     if node == 0 {{ Net.send(1, 1, 7); }} let _p = {};
                 }}
                 fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) uses {{ Net }} {{
                     let _p = {};
                 }}
                 fn node_metric(node: u64) -> u64 uses {{ Net }} {{ {} }}
                 fn expected_cluster_sum(n: u64) -> u64 uses {{ Net }} {{ {} }}",
                serves("on_init"),
                serves("on_message"),
                serves("node_metric"),
                serves("expected"),
            );
            let args = ["cluster-sim", "--seed", "sim://cluster:0x1/2/0/0"];
            let (out, err) = support::cli(&cluster, &args, 1);
            assert_eq!(out, "", "{mode} in {place}");
            let error = format!("cluster-sim error: {reason}\n");
            assert_eq!(err, error, "{mode} in {place}");
        }
    }
}

#[test]
fn only_a_run_has_the_clock_of_the_computer() {
    let seconds = || {
        let now = std::time::SystemTime::now();
        let since_1970 = now.duration_since(std::time::UNIX_EPOCH);
        since_1970.unwrap().as_secs()
    };
    let before = seconds();
    let source = "module clock\nfn main() -> u64 uses { Clock } { Clock.unix_seconds() }";
    let (out, _) = support::cli(source, &["run"], 0);
    let clock: u64 = out.trim_end().rsplit(' ').next().unwrap().parse().unwrap();
    assert!((before - 2..=seconds() + 2).contains(&clock), "{out}");

    // It advances by more than a step each time that the program looks.
    let source = "module timer
        fn main() -> bool uses { Clock } {
            let start = Clock.monotonic_us();
            for _i in 0..100000 { }
            Clock.monotonic_us() - start > 100
        }";
    let (out, _) = support::cli(source, &["run"], 0);
    assert!(out.trim_end().ends_with("=> true"), "{out}");

    let source = "module virtual_clock
        test \"now\" { assert(Clock.unix_seconds() / 100000 == 17000); }
        test \"elapsed\" { assert(Clock.monotonic_us() / 100000000000 == 17000); }";
    support::cli(source, &["test"], 0);
}

#[test]
fn native_code_gets_the_random_numbers_of_the_seed() {
    let source = "module lucky
        fn f(x: u64) -> u64 uses { Rand } ensures |r| { r != 1337 } { Rand.next_u64() % 2000 }";
    let interpreted = sims(source, &[], 2);
    assert_eq!(interpreted[0]["seeds_tested"], 125);
    assert_eq!(sims(source, &["--jit"], 2), interpreted);
}

#[test]
fn a_large_seed_or_number_does_not_overflow_the_inputs() {
    let sum = |count: usize| {
        let params: Vec<_> = (0..count).map(|i| format!("p{i}: u64")).collect();
        let params = params.join(", ");
        format!("module large\nfn f({params}) -> u64 ensures |r| {{ r == p0 }} {{ p0 }}")
    };
    let with_number = |big: i128| {
        format!(
            "module large\nfn f(x: u64) -> u64 ensures |r| {{ r == x }} {{ let big = {big}; x }}"
        )
    };
    let number = with_number(u64::MAX.into());
    let (_, err) = support::cli(&with_number(i128::MAX), &["sim", "--json"], 1);
    assert!(err.contains("does not fit in u64"), "{err}");
    // The seed of the last case.
    let last = "0x61c8905680b583ec";
    for (source, seed) in [(&sum(8), last), (&sum(19), "0x0"), (&number, "0x0")] {
        for mode in [&["--seed", seed][..], &["--seed", seed, "--jit"]] {
            assert_eq!(sims(source, mode, 0)[0]["status"], "SIM_VERIFIED");
        }
    }
    let fuzz = report(&number, &["fuzz", "--iters", "2000", "--json"], 0);
    assert_eq!(fuzz["all_passed"], true);
}

/// One input in 50021 faults. The interpreter tries only the first 2000 of `fuzz`.
#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn a_rare_fault_of_native_code_is_a_finding() {
    let source = "module rare
        fn f(x: u64) -> u64 ensures |r| { r <= 1 } {
            if (x *% 2654435761) % 50021 == 4321 { 1 / (x - x) } else { 1 }
        }";
    let fuzzed = run(source, &["fuzz", "--iters", "3000000", "--json"]);
    let simulated = sims(source, &["--jit", "--seeds", "3000000"], 2);
    for failure in [&fuzzed["functions"][0]["finding"], &simulated[0]["failure"]] {
        let fault = failure["fault"].as_str().unwrap();
        assert!(fault.contains("div_by_zero"), "{failure}");
    }
}

#[test]
fn cluster_distinguishes_checks_from_drops_and_the_step_limit() {
    let source = include_str!("../examples/distributed_idempotent.ax");
    let simulate = |seed: &str, exit: i32| {
        let (out, _) = support::cli(source, &["cluster-sim", "--seed", seed, "--json"], exit);
        serde_json::from_str::<Value>(&out).unwrap()
    };
    let lost = simulate("sim://cluster:0x1/3/100/0", 3);
    assert_eq!(lost["status"], "CLUSTER_INCONCLUSIVE");
    assert_eq!(lost["total_drops"], 2);
    assert_eq!(lost["total_deliveries"], 0);
    assert_eq!(lost["invariant_checks"], 0);
    assert_eq!(lost["unchecked_seeds"], 1);
    assert_eq!(lost["last_run"]["stop_reason"], "quiescent");
    assert_eq!(lost["last_run"]["final_sum"], 2850);
    assert_eq!(lost["last_run"]["expected_sum"], 3000);
    assert_eq!(
        lost,
        simulate(lost["last_run"]["replay_seed"].as_str().unwrap(), 3)
    );

    let complete = simulate("sim://cluster:0x1/3/0/0", 0);
    assert_eq!(complete["status"], "CLUSTER_VERIFIED");
    assert_eq!(complete["invariant_checks"], 2);
    assert_eq!(complete["last_run"]["final_sum"], 3000);
    assert_eq!(complete["last_run"]["pending_messages"], 0);

    let limited = simulate("sim://cluster:0x1/3/0/100", 3);
    assert_eq!(limited["status"], "CLUSTER_INCONCLUSIVE");
    assert_eq!(limited["step_limit_seeds"], 1);
    assert_eq!(limited["invariant_checks"], 80);
    assert_eq!(limited["last_run"]["stop_reason"], "step_limit");
    assert_eq!(limited["last_run"]["pending_messages"], 2);
}

/// Two nodes. The first one sends three messages to the other one.
fn busy_cluster(on_message: u64, node_metric: u64) -> String {
    let work = |rounds: u64| format!("let mut i: u64 = 0; while i < {rounds} {{ i += 1; }}");
    let (on_message, node_metric) = (work(on_message), work(node_metric));
    format!(
        "module busy
         fn on_init(node: u64, n: u64) uses {{ Net }} {{
             if node == 0 {{ for id in 0..3 {{ Net.send(1, 1, id, id); }} }}
         }}
         fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) {{ {on_message} }}
         fn node_metric(node: u64) -> u64 {{ {node_metric} 1 }}
         fn expected_cluster_sum(n: u64) -> u64 {{ n }}"
    )
}

#[test]
fn each_call_of_a_cluster_has_its_own_steps() {
    let args = ["cluster-sim", "--seed", "sim://cluster:0x1/2/0/0", "--json"];
    // Three messages use more than 10,000,000 steps, but none does alone.
    let correct = report(&busy_cluster(1_000_000, 0), &args, 0);
    assert_eq!(correct["status"], "CLUSTER_VERIFIED");
    assert_eq!(correct["invariant_checks"], 3);

    for (source, deliveries) in [
        (busy_cluster(9_000_000, 0), 0),
        (busy_cluster(0, 9_000_000), 1),
    ] {
        let stopped = report(&source, &args, 3);
        assert_eq!(stopped["status"], "CLUSTER_INCONCLUSIVE");
        assert_eq!(stopped["out_of_steps_seeds"], 1);
        assert_eq!(stopped["last_run"]["stop_reason"], "out_of_steps");
        assert_eq!(stopped["total_deliveries"], deliveries);
        assert_eq!(stopped["failure"], Value::Null);
    }
}

#[test]
fn steps_used_up_outside_of_a_message_are_inconclusive() {
    let work = "let mut i: u64 = 0; while i < 9000000 { i += 1; }";
    for functions in [
        format!("fn on_init(node: u64, n: u64) {{ {work} }}"),
        format!(
            "fn on_init(node: u64, n: u64) {{}} fn expected_cluster_sum(n: u64) -> u64 {{ {work} n }}"
        ),
        format!(
            "fn on_init(node: u64, n: u64) {{}} fn expected_final_sum(n: u64) -> u64 {{ {work} n }}"
        ),
    ] {
        let source = format!(
            "module setup
             {functions}
             fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) {{}}
             fn node_metric(node: u64) -> u64 {{ 1 }}"
        );
        let args = ["cluster-sim", "--seed", "sim://cluster:0x1/2/0/0", "--json"];
        let stopped = report(&source, &args, 3);
        assert_eq!(stopped["status"], "CLUSTER_INCONCLUSIVE", "{functions}");
        assert_eq!(stopped["out_of_steps_seeds"], 1, "{functions}");
        let reason = &stopped["last_run"]["stop_reason"];
        assert_eq!(reason, "out_of_steps", "{functions}");
    }
}

#[test]
fn cluster_never_treats_missing_failed_or_overflowing_metrics_as_success() {
    let src = r#"module metrics
        fn on_init(node: u64, n: u64) uses { Net } {
            if node == 0 { Net.send(1, 0, 0, 0); }
        }
        fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) {}
        fn node_metric(node: u64) -> u64 { 18446744073709551615 }
    "#;
    let args = ["cluster-sim", "--seed", "sim://cluster:0x1/2/0/0", "--json"];
    let (out, _) = support::cli(src, &args, 3);
    let no_target: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(no_target["status"], "CLUSTER_INCONCLUSIVE");
    assert_eq!(no_target["total_deliveries"], 1);
    assert_eq!(no_target["invariant_checks"], 0);
    let with_target =
        format!("{src}fn expected_cluster_sum(n: u64) -> u64 {{ 18446744073709551615 }}");
    let exceeded = run(&with_target, &args);
    assert!(
        exceeded["failure"]["fault"]
            .as_str()
            .unwrap()
            .contains("36893488147419103230")
    );
    assert_eq!(exceeded["invariant_checks"], 1);
    let broken = with_target.replacen("18446744073709551615", "1 / node", 1);
    let failed = run(&broken, &args);
    assert!(
        failed["failure"]["fault"]
            .as_str()
            .unwrap()
            .contains("node_metric failed")
    );
    assert_eq!(failed["invariant_checks"], 0);
}

#[test]
fn max_replicas_converge_after_every_update_arrives_despite_duplicates() {
    use axiom::cluster_sim::{ChaosConfig, simulate_cluster};
    let module =
        axiom::parser::parse_module(include_str!("../examples/distributed_max.ax")).unwrap();
    let mut duplicates = 0;
    for seed in 1..=32 {
        let report = simulate_cluster(
            &module,
            ChaosConfig {
                num_nodes: 3,
                seeds: 1,
                drop_pct: 0,
                dup_pct: 40,
                fixed_seed: Some(seed),
            },
        )
        .unwrap();
        assert_eq!(report.status, "CLUSTER_VERIFIED");
        let last = report.last_run.unwrap();
        assert_eq!(last.stop_reason, "quiescent");
        assert_eq!(last.deliveries, 6 + report.total_duplicates);
        // No version exceeds three, so nine requires all three replicas to agree.
        assert_eq!(last.final_sum, Some(9), "seed {seed}");
        duplicates += report.total_duplicates;
    }
    assert!(duplicates > 0);
}
