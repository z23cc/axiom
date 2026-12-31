use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};

const BODY: &str = "{ let x = 1; let y = 2; let z = 3; x + y + z }";

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn open(source: &str) -> Sessions {
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    cli
}

fn draft(cli: &mut Sessions, session: &str, name: &str, body: &str) {
    ok(cli, json!({"op":"begin","session":session}));
    ok(
        cli,
        json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":body}),
    );
}

fn assert_all_orders(source: &str, edits: [(&str, &str, &str, &str); 3]) {
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut cli = open(source);
        let sessions = ["a", "b", "c"];
        for (session, (name, body, old, new)) in sessions.into_iter().zip(edits) {
            draft(&mut cli, session, name, &body.replace(old, new));
        }
        let mut expected = source.to_owned();
        for (step, i) in order.into_iter().enumerate() {
            let (_, _, old, new) = edits[i];
            expected = expected.replace(old, new);
            let reply = ok(&mut cli, json!({"op":"commit","session":sessions[i]}));
            assert_eq!(reply["revision"], step + 1);
            let head = ok(&mut cli, json!({"op":"head"}));
            assert_eq!(head["source"], expected, "order {order:?}, step {step}");
        }
    }
}

#[test]
fn three_independent_initializers_merge_in_every_commit_order() {
    assert_all_orders(
        &format!("module app\nfn sum() -> u64 {BODY}\n"),
        [
            ("sum", BODY, "x = 1", "x = 100"),
            ("sum", BODY, "y = 2", "y = 4 * 5"),
            ("sum", BODY, "z = 3", "z = 7"),
        ],
    );
}

#[test]
fn three_disjoint_functions_merge_in_every_commit_order() {
    assert_all_orders(
        "module app
fn first() -> u64 { 1 }
fn second() -> u64 { 2 }
fn third() -> u64 { 3 }
",
        [
            ("first", "{ 1 }", "1", "100"),
            ("second", "{ 2 }", "2", "20"),
            ("third", "{ 3 }", "3", "7"),
        ],
    );
}

#[test]
fn rebase_reuses_unrelated_proofs_and_retains_the_merge_for_later_replay() {
    let source = format!(
        "module app
fn spare() -> u64 ensures |r| {{ r <= 10 }} {{ 4 }}
fn sum() -> u64 {BODY}
fn bounded() -> u64 ensures |r| {{ r <= 20 }} {{ sum() }}
"
    );
    let mut cli = open(&source);
    draft(&mut cli, "a", "sum", &BODY.replace("1", "5"));
    draft(&mut cli, "b", "sum", &BODY.replace("2", "6"));
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let head = ok(&mut cli, json!({"op":"head"}));
    let expected = source.replace("x = 1", "x = 5").replace("y = 2", "y = 6");
    let preview = ok(&mut cli, json!({"op":"preview","session":"b"}));
    assert_eq!(preview["source"], expected);
    let merged = ok(&mut cli, json!({"op":"rebase","session":"b"}));
    assert_eq!(merged["base_revision"], 1);
    assert_eq!(merged["source"], expected);
    assert_eq!(merged["cache_hits"], 1); // Only spare is independent of sum.
    assert_eq!(ok(&mut cli, json!({"op":"head"})), head);

    draft(&mut cli, "c", "spare", "{ 9 }");
    ok(&mut cli, json!({"op":"commit","session":"c"}));
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    let head = ok(&mut cli, json!({"op":"head"}));
    assert_eq!(head["revision"], 3);
    assert_eq!(head["source"], expected.replace("{ 4 }", "{ 9 }"));
}

fn assert_blocked(cli: &mut Sessions, code: &str) {
    ok(cli, json!({"op":"commit","session":"a"}));
    let head = ok(cli, json!({"op":"head"}));
    let read = json!({"op":"read","session":"b"});
    let before = ok(cli, read.clone());
    for op in ["preview", "rebase", "commit"] {
        let reply = cli.handle(&json!({"op":op,"session":"b"}));
        assert_eq!(reply["error"]["code"], code, "{op} returned {reply}");
        if code == "conflict" {
            assert_eq!(reply["error"]["symbol"], "sum");
        }
        assert_eq!(ok(cli, json!({"op":"head"})), head);
        if op != "commit" {
            assert_eq!(ok(cli, read.clone()), before);
        }
    }
}

#[test]
fn individually_valid_edits_that_break_a_callers_proof_never_publish_together() {
    let mut cli = open(&format!(
        "module app
fn sum() -> u64 {BODY}
fn bounded() -> u64 ensures |r| {{ r <= 7 }} {{ sum() }}
"
    ));
    // Each draft sums to 7. Their combination sums to 8.
    draft(&mut cli, "a", "sum", &BODY.replace("1", "2"));
    draft(&mut cli, "b", "sum", &BODY.replace("2", "3"));
    assert_blocked(&mut cli, "rejected");
}

#[test]
fn overlapping_edits_and_old_or_new_dependencies_conflict_in_both_orders() {
    let chain = "{ let x = 1; let y = x + 2; let z = y + 3; z }";
    for (base, old, new) in [
        (BODY, "x = 1", "x = 5"),
        (BODY, "x = 1", "x = 4"),
        (BODY, "y = 2", "y = x + 2"),
        (chain, "y = x + 2", "y = 2"),
        (chain, "z = y + 3", "z = y + 4"),
        (chain, "; z }", "; z + 1 }"),
    ] {
        let first = base.replace("x = 1", "x = 4");
        let second = base.replace(old, new);
        for (a, b) in [(&first, &second), (&second, &first)] {
            let mut cli = open(&format!("module app\nfn sum() -> u64 {base}\n"));
            draft(&mut cli, "a", "sum", a);
            draft(&mut cli, "b", "sum", b);
            assert_blocked(&mut cli, "conflict");
        }
    }
}

#[test]
fn observing_the_function_blocks_an_otherwise_independent_merge() {
    let mut cli = open(&format!("module app\nfn sum() -> u64 {BODY}\n"));
    draft(&mut cli, "a", "sum", &BODY.replace("1", "5"));
    draft(&mut cli, "b", "sum", &BODY.replace("2", "6"));
    ok(&mut cli, json!({"op":"observe","session":"b","name":"sum"}));
    assert_blocked(&mut cli, "conflict");
}

fn assert_pair_merges(source: &str, edits: [Value; 2], expected: &[&str]) {
    for (first, second) in [("a", "b"), ("b", "a")] {
        let mut cli = open(source);
        for (session, edit) in ["a", "b"].into_iter().zip(&edits) {
            ok(&mut cli, json!({"op":"begin","session":session}));
            ok(
                &mut cli,
                json!({"op":"batch","session":session,"edits":[edit]}),
            );
        }
        ok(&mut cli, json!({"op":"commit","session":first}));
        let preview = ok(&mut cli, json!({"op":"preview","session":second}));
        ok(&mut cli, json!({"op":"commit","session":second}));
        let head = ok(&mut cli, json!({"op":"head"}));
        assert_eq!(head["revision"], 2);
        assert_eq!(head["source"], preview["source"]);
        let merged = head["source"].as_str().unwrap();
        for fragment in expected {
            assert_eq!(
                merged.matches(fragment).count(),
                1,
                "{fragment} in {merged}"
            );
        }
    }
}

const MATCH_BODY: &str = "{ match flag { true => 1, false => 2 } }";

#[test]
fn different_match_arms_merge_in_both_orders() {
    assert_pair_merges(
        &format!("module app\nfn pick(flag: bool) -> u64 {MATCH_BODY}\n"),
        [
            json!({"fn_name":"pick","code":MATCH_BODY.replace('1', "10")}),
            json!({"fn_name":"pick","code":MATCH_BODY.replace('2', "20")}),
        ],
        &["{ match flag { true => 10, false => 20 } }"],
    );
}

#[test]
fn independent_if_blocks_merge_in_both_orders() {
    let body = "{ if flag { let x = 1; x } else { let y = 2; y } }";
    assert_pair_merges(
        &format!("module app\nfn pick(flag: bool) -> u64 {body}\n"),
        [
            json!({"fn_name":"pick","code":body.replace('1', "10")}),
            json!({"fn_name":"pick","code":body.replace('2', "20")}),
        ],
        &["{ if flag { let x = 10; x } else { let y = 20; y } }"],
    );
}

#[test]
fn distinct_fields_and_variants_append_to_the_same_declaration_in_both_orders() {
    assert_pair_merges(
        "module app\nstruct Point { x: u64 }\nfn keep() -> u64 { 1 }\n",
        [
            json!({"kind":"replace_struct","name":"Point","code":"struct Point { x: u64, y: u64 }"}),
            json!({"kind":"replace_struct","name":"Point","code":"struct Point { x: u64, z: bool }"}),
        ],
        &["struct Point", "x: u64", "y: u64", "z: bool"],
    );
    assert_pair_merges(
        "module app\nenum Color { Red }\nfn keep() -> u64 { 1 }\n",
        [
            json!({"kind":"replace_enum","name":"Color","code":"enum Color { Red, Green }"}),
            json!({"kind":"replace_enum","name":"Color","code":"enum Color { Red, Blue }"}),
        ],
        &["enum Color", "Red", "Green", "Blue"],
    );
}

#[test]
fn function_and_struct_additions_to_one_module_merge_in_both_orders() {
    assert_pair_merges(
        "module app\nfn keep() -> u64 { 1 }\n",
        [
            json!({"kind":"add_fn","fn_name":"app::extra","code":"fn extra() -> u64 { 2 }"}),
            json!({"kind":"add_struct","name":"app::Point","code":"struct Point { x: u64 }"}),
        ],
        &[
            "fn keep() -> u64 { 1 }",
            "fn extra() -> u64 { 2 }",
            "struct Point { x: u64 }",
        ],
    );
}

#[test]
fn overlapping_match_arm_reports_change_slot_and_current_rebase_base() {
    let mut cli = open(&format!(
        "module app\nfn pick(flag: bool) -> u64 {MATCH_BODY}\n"
    ));
    draft(&mut cli, "a", "pick", &MATCH_BODY.replace('1', "10"));
    draft(&mut cli, "b", "pick", &MATCH_BODY.replace('1', "11"));
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let head = ok(&mut cli, json!({"op":"head"}));
    assert_eq!(head["revision"], 1);
    for op in ["preview", "rebase", "commit"] {
        let reply = cli.handle(&json!({"op":op,"session":"b"}));
        let error = &reply["error"];
        assert_eq!(error["code"], "conflict", "{op} returned {reply}");
        assert_eq!(error["symbol"], "pick");
        for field in ["change", "slot"] {
            assert!(
                error[field].as_str().is_some_and(|s| !s.trim().is_empty()),
                "{op} returned {reply}"
            );
        }
        assert_eq!(error["rebase_base"], head["revision"]);
        assert_eq!(ok(&mut cli, json!({"op":"head"})), head);
    }
}
