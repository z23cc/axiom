use crate::support;

use axiom::acp::{McpState, handle_mcp_message};
use serde_json::{Value, json};

const PROBE: &str = r#"module probe
fn fee(x: u64) -> u64 {
    let net = x + 1;
    if net > 5 { ?compute_fee } else { 0 }
}
test "hits" { assert_eq(fee(8), 9); }
test "skips" { assert_eq(fee(1), 0); }"#;

fn cli(src: &str, args: &[&str]) -> Value {
    let (out, _) = support::cli(src, args, 0);
    serde_json::from_str(&out).unwrap()
}

fn rpc(request: Value) -> Value {
    let response = handle_mcp_message(&mut McpState::default(), &request.to_string()).unwrap();
    serde_json::from_str(&response).unwrap()
}

fn request(args: Value) -> Value {
    rpc(json!({
        "jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":"axiom_holes", "arguments":args}
    }))
}

fn text(response: &Value) -> Value {
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn tool(args: Value) -> Value {
    text(&request(args))
}

#[test]
fn snapshots_join_the_static_hole_and_the_call_that_reached_it() {
    let list = rpc(json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}));
    let schema = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "axiom_holes")
        .unwrap();
    assert_eq!(
        schema["inputSchema"]["properties"]["inputs"]["maxItems"],
        16
    );
    let base = cli(PROBE, &["holes", "--json"]);
    assert!(base.get("samples").is_none());
    assert_eq!(base, tool(json!({"source":PROBE})));

    let live = cli(PROBE, &["holes", "--live", "--json"]);
    assert_eq!(live, tool(json!({"source":PROBE, "live":true})));
    assert_eq!(live["typed_holes"], base["typed_holes"]);
    let runs = &live["samples"];
    assert_eq!(runs[0]["status"], "reached");
    let hit = &runs[0]["hit"];
    assert_eq!(hit["id"], "compute_fee");
    assert_eq!(hit["line"], 4);
    assert_eq!(hit["col"], 18);
    assert_eq!(hit["values"], json!({"x":"8","net":"9"}));
    assert_eq!(
        hit["stack"],
        json!([{"fn":"test::hits","call":1},{"fn":"fee","call":2}])
    );
    assert_eq!(hit["path"][0]["condition"], "(net > 5)");
    assert_eq!(hit["path"][0]["taken"], true);
    assert_eq!(hit["path"][0]["call"], 2);
    assert_eq!(runs[1]["status"], "completed");
    assert!(runs[1]["hit"].is_null());
}

#[test]
fn named_struct_inputs_support_contracts_and_failure_isolation() {
    let src = include_str!("../examples/ai_typed_holes.ax");
    let rows = json!([
        {"cart":{"subtotal":100,"discount":15}},
        {"cart":{"subtotal":1,"discount":3}},
        {"cart":{"subtotal":500,"discount":0}}
    ]);
    let live = cli(
        src,
        &[
            "holes",
            "--fn",
            "checkout",
            "--inputs",
            &rows.to_string(),
            "--json",
        ],
    );
    assert_eq!(
        live,
        tool(json!({"source":src,"fn":"checkout","inputs":rows}))
    );
    assert_eq!(live["typed_holes"][0]["expected_type"], "u64");
    assert_eq!(
        live["typed_holes"][0]["ensures_constraints"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let runs = &live["samples"];
    assert_eq!(runs[0]["hit"]["values"]["net"], "85");
    assert_eq!(runs[0]["hit"]["values"]["bps"], "800");
    assert_eq!(runs[0]["hit"]["stack"].as_array().unwrap().len(), 1);
    assert_eq!(runs[1]["status"], "fault");
    assert!(
        runs[1]["fault"]
            .as_str()
            .unwrap()
            .contains("requires violated")
    );
    assert_eq!(runs[2]["hit"]["values"]["net"], "500");
}

#[test]
fn distinguish_same_named_sites_and_recursive_frames() {
    let src = r#"module nested
fn f(n: u64, flag: bool) -> u64 {
    if n > 0 { return f(n - 1, flag); }
    if flag { ?same } else { ?same }
}"#;
    let result =
        tool(json!({"source":src, "fn":"f","inputs":[{"n":2,"flag":false},{"n":0,"flag":true}]}));
    let a = &result["samples"][0]["hit"];
    let b = &result["samples"][1]["hit"];
    assert_eq!(a["id"], "same", "{result}");
    assert_eq!(b["id"], "same");
    assert_eq!(a["col"], result["typed_holes"][1]["col"]);
    assert_eq!(b["col"], result["typed_holes"][0]["col"]);
    assert_ne!(a["col"], b["col"]);
    assert_eq!(a["values"]["n"], "0");
    assert_eq!(a["stack"].as_array().unwrap().len(), 3);
    assert_eq!(a["path"][3]["taken"], false);
    assert_eq!(a["path"][3]["call"], 3);
    assert_eq!(b["path"][1]["taken"], true);
}

#[test]
fn bounded_execution_preserves_the_last_decisions_and_the_first_hole() {
    let src = r#"module loops
fn probe(n: u64) -> u64 {
    let mut i = 0;
    while i < n { i += 1; }
    let a: u64 = ?first;
    let b: u64 = ?second;
    a + b
}"#;
    let runs =
        &tool(json!({"source":src, "fn":"probe", "inputs":[{"n":100000},{"n":90}]}))["samples"];
    assert_eq!(runs[0]["status"], "fault", "{runs}");
    assert_eq!(runs[0]["steps"], 10_000);
    assert!(
        runs[0]["fault"]
            .as_str()
            .unwrap()
            .contains("fuel exhausted")
    );
    let hit = &runs[1]["hit"];
    assert_eq!(hit["id"], "first");
    assert_eq!(hit["values"]["i"], "90");
    assert_eq!(hit["path_truncated"], true);
    assert_eq!(hit["path"].as_array().unwrap().len(), 64);
    assert_eq!(hit["path"][63]["taken"], false);
}

#[test]
fn unsupported_host_effects_stop_before_the_operation() {
    let file =
        std::env::temp_dir().join(format!("axiom-live-holes-{}-sentinel", std::process::id()));
    assert!(!file.exists());
    let source = format!(
        r#"module io
        fn f() -> u64 uses {{ Fs }} {{
            let ok = Fs.write_text("{}", "unexpected");
            ?h
        }}"#,
        file.display()
    );
    let report = tool(json!({"source":source,"fn":"f","inputs":[{}]}));
    assert!(!file.exists());
    assert_eq!(report["samples"][0]["status"], "fault", "{report}");
    assert!(
        report["samples"][0]["fault"]
            .as_str()
            .unwrap()
            .contains("method calls")
    );
}

#[test]
fn bad_requests_never_fall_back_to_running_tests_or_coercing_integers() {
    for rows in [json!([]), json!(vec![json!({"x":1}); 17])] {
        let r = request(json!({"source":PROBE,"fn":"fee","inputs":rows}));
        assert_eq!(r["error"]["code"], -32602, "{r}");
        let message = "axiom_holes: 'inputs' is not in the range from 1 to 16";
        assert_eq!(r["error"]["message"], message);
    }
    let refused = |args: Value| {
        let r = request(args);
        assert_eq!(r["result"]["isError"], true, "{r}");
        let answer = text(&r);
        assert_eq!(answer["ok"], false, "{r}");
        assert!(answer["error"].is_string(), "{r}");
    };
    for rows in [
        json!([{}]),
        json!([{"x":1,"y":2}]),
        json!([{"x":true}]),
        json!([{"x":-1}]),
        json!([{"x":1.5}]),
    ] {
        refused(json!({"source":PROBE,"fn":"fee","inputs":rows}));
    }
    let (_, err) = support::cli(
        PROBE,
        &[
            "holes",
            "--fn",
            "fee",
            "--inputs",
            r#"[{"x":18446744073709551616}]"#,
        ],
        2,
    );
    assert!(err.contains("u64"), "{err}");
    let r = tool(json!({"source":PROBE,"fn":"fee","inputs":[{"x":u64::MAX}]}));
    assert!(
        r["samples"][0]["fault"]
            .as_str()
            .unwrap()
            .contains("overflow")
    );
    refused(json!({"source":PROBE,"fn":"fee","inputs":[{"x":1}],"live":false}));
}

#[test]
fn invisible_values_are_not_recovered_from_erased_runtime_labels() {
    let source = r#"module labels
struct Wrapped { x: Secret<owner, u64> }
fn observe() -> u64 {
    let s: Secret<owner, u64> = secret(987654321);
    let wrapped = new Wrapped { x: s };
    let visible = 7;
    ?h
}"#;
    let report = tool(json!({"source":source,"fn":"observe","inputs":[{}]}));
    assert_eq!(
        report["samples"][0]["hit"]["values"],
        json!({"s":"<redacted>", "wrapped":"<redacted>","visible":"7"}),
        "{report}"
    );
}

#[test]
fn a_hole_shows_the_variable_that_is_visible_there() {
    let source = r#"module shadows
fn g(x: u64) -> u64 { let x = x * 2; let x = x + 1; ?q }
fn f(x: u64) -> u64 {
    let a = x + 1;
    let r: u64 = if x > 2 { let a = x * 100; let x: i64 = -4; ?p } else { 0 };
    a + r
}
test "g" { assert_eq(g(5), 0); }
test "f" { assert_eq(f(5), 0); }"#;
    let report = cli(source, &["holes", "--live", "--json"]);
    let values = |nth: usize| &report["samples"][nth]["hit"]["values"];
    assert_eq!(values(0), &json!({"x":"11"}), "{report}");
    assert_eq!(values(1), &json!({"a":"500","x":"-4"}), "{report}");
}

#[test]
fn short_circuit_and_call_depth_stop_without_guessing_an_answer() {
    let source = r#"module logic
fn test_input(n: u64) -> bool {
    if n > 0 { return test_input(n - 1); }
    n == 0 && ?flag
}"#;
    let report = tool(json!({"source":source,"fn":"test_input","inputs":[{"n":75},{"n":0}]}));
    let runs = &report["samples"];
    assert!(
        runs[0]["fault"]
            .as_str()
            .is_some_and(|f| f.contains("call depth")),
        "{report}"
    );
    assert_eq!(runs[1]["hit"]["id"], "flag");
    assert_eq!(runs[1]["hit"]["path"][1]["condition"], "(n == 0)");
    assert_eq!(runs[1]["hit"]["path"][1]["taken"], true);
}

#[test]
fn anonymous_holes_keep_checker_ids_and_normal_execution_still_stops() {
    use axiom::runtime::{Interpreter, Value as RuntimeValue};

    let source = "module anon\nfn f(x: i64) -> i64 { if x < 0 { ? } else { ? } }";
    let report = tool(json!({"source":source,"fn":"f","inputs":[{"x":i64::MIN},{"x":0}]}));
    let runs = &report["samples"];
    assert_eq!(runs[0]["hit"]["id"], "hole_1");
    assert_eq!(runs[0]["hit"]["values"]["x"], i64::MIN.to_string());
    assert_eq!(runs[1]["hit"]["id"], "hole_2");

    let m = axiom::parser::parse_module(source).unwrap();
    let mut vm = Interpreter::new(&m, 0);
    let fault = vm.call_fn("f", &mut [RuntimeValue::I64(-1)]).unwrap_err();
    assert!(
        fault
            .display()
            .contains("cannot execute incomplete typed hole")
    );
}
