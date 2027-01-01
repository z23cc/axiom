use axiom::ai::semantic::protocol::Sessions;
use serde_json::{Value, json};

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

#[test]
fn added_types_survive_restore_without_entering_function_symbols() {
    let mut cli = open("module app\nfn keep() -> u64 { 1 }\n");
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    ok(
        &mut cli,
        json!({"op":"batch","session":"a","edits":[
            {"kind":"add_struct","name":"Point","code":"struct Point { x: u64 }"},
            {"kind":"add_enum","name":"Color","code":"enum Color { Red, Blue }"}
        ]}),
    );
    let symbols = json!({"op":"symbols","session":"a"});
    assert_eq!(ok(&mut cli, symbols.clone())["symbols"], json!(["keep"]));
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let head = ok(&mut cli, json!({"op":"head"}));
    let source = head["source"].as_str().unwrap();
    assert!(source.contains("struct Point { x: u64 }"));
    assert!(source.contains("enum Color { Red, Blue }"));

    let checkpoint = ok(&mut cli, json!({"op":"checkpoint"}));
    let mut restored = Sessions::default();
    ok(
        &mut restored,
        json!({"op":"restore","checkpoint":checkpoint["checkpoint"]}),
    );
    assert_eq!(ok(&mut restored, json!({"op":"head"})), head);
    ok(&mut restored, json!({"op":"begin","session":"a"}));
    assert_eq!(ok(&mut restored, symbols)["symbols"], json!(["keep"]));
}

const POINT_SOURCE: &str = "module app\nstruct Point { x: u64 }\nfn keep() -> u64 { 1 }\n";

fn append_point_field(cli: &mut Sessions, session: &str, field: &str) {
    ok(cli, json!({"op":"begin","session":session}));
    let code = format!("struct Point {{ x: u64, {field} }}");
    ok(
        cli,
        json!({"op":"batch","session":session,"edits":[
            {"kind":"replace_struct","name":"Point","code":code}
        ]}),
    );
}

#[test]
fn competing_field_additions_report_the_qualified_slot() {
    let mut cli = open(POINT_SOURCE);
    append_point_field(&mut cli, "a", "y: u64");
    append_point_field(&mut cli, "b", "y: bool");
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let head = ok(&mut cli, json!({"op":"head"}));
    for op in ["preview", "rebase", "commit"] {
        let reply = cli.handle(&json!({"op":op,"session":"b"}));
        assert_eq!(reply["error"]["code"], "conflict", "{op} returned {reply}");
        assert_eq!(reply["error"]["slot"], "Point.y", "{op} returned {reply}");
        assert_eq!(ok(&mut cli, json!({"op":"head"})), head);
    }
}

#[test]
fn rebased_field_addition_replays_after_a_third_writer_commits() {
    let mut cli = open(POINT_SOURCE);
    append_point_field(&mut cli, "a", "y: u64");
    append_point_field(&mut cli, "b", "z: bool");
    append_point_field(&mut cli, "c", "w: u64");
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let rebased = ok(&mut cli, json!({"op":"rebase","session":"b"}));
    assert_eq!(rebased["base_revision"], 1);
    let draft = rebased["source"].as_str().unwrap();
    assert!(draft.contains("y: u64") && draft.contains("z: bool") && !draft.contains("w: u64"));
    ok(&mut cli, json!({"op":"commit","session":"c"}));
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    let head = ok(&mut cli, json!({"op":"head"}));
    assert_eq!(head["revision"], 3);
    let source = head["source"].as_str().unwrap();
    for field in ["x: u64", "y: u64", "z: bool", "w: u64"] {
        assert_eq!(source.matches(field).count(), 1, "{source}");
    }
}

#[test]
fn editing_a_just_added_function_prevents_replay_across_another_addition() {
    let mut cli = open("module app\nfn keep() -> u64 { 1 }\n");
    for name in ["extra", "other"] {
        ok(&mut cli, json!({"op":"begin","session":name}));
        ok(
            &mut cli,
            json!({"op":"patch","session":name,"kind":"add_fn","fn_name":name,
                "code":format!("fn {name}() -> u64 {{ 2 }}")}),
        );
    }
    ok(
        &mut cli,
        json!({"op":"patch","session":"extra","kind":"replace_body","fn_name":"extra","code":"{ 3 }"}),
    );
    ok(&mut cli, json!({"op":"commit","session":"other"}));
    let head = ok(&mut cli, json!({"op":"head"}));
    for op in ["preview", "rebase", "commit"] {
        let reply = cli.handle(&json!({"op":op,"session":"extra"}));
        assert_eq!(reply["error"]["code"], "conflict", "{op} returned {reply}");
        assert_eq!(ok(&mut cli, json!({"op":"head"})), head);
    }
}

#[test]
fn direct_struct_and_function_additions_merge_in_both_orders() {
    let point = "struct Point { x: u64 }";
    let extra = "fn extra() -> u64 { 2 }";
    for order in [["add_struct", "add_fn"], ["add_fn", "add_struct"]] {
        let mut cli = open("module app\nfn keep() -> u64 { 1 }\n");
        for (op, code) in [("add_struct", point), ("add_fn", extra)] {
            ok(&mut cli, json!({"op":"begin","session":op}));
            ok(&mut cli, json!({"op":op,"session":op,"code":code}));
        }
        for session in order {
            ok(&mut cli, json!({"op":"commit","session":session}));
        }
        let head = ok(&mut cli, json!({"op":"head"}));
        assert_eq!(head["revision"], 2);
        let source = head["source"].as_str().unwrap();
        for item in [point, extra, "fn keep() -> u64 { 1 }"] {
            assert_eq!(source.matches(item).count(), 1, "{order:?}: {source}");
        }
    }
}

#[test]
fn concurrent_local_function_cannot_retarget_an_imported_call_in_either_order() {
    for (first, second) in [("local", "caller"), ("caller", "local")] {
        let mut cli = Sessions::default();
        ok(
            &mut cli,
            json!({"op":"open","entry":"main.ax","files":{
                "main.ax":"module app\nimport prices;\nfn keep() -> u64 { 0 }\n",
                "prices.ax":"module prices\npub fn fee() -> u64 { 1 }\n"
            }}),
        );
        for (session, name, code) in [
            ("caller", "newfee", "fn newfee() -> u64 { fee() }"),
            ("local", "fee", "fn fee() -> u64 { 22 }"),
        ] {
            ok(&mut cli, json!({"op":"begin","session":session}));
            ok(
                &mut cli,
                json!({"op":"patch","session":session,"kind":"add_fn","fn_name":name,"code":code}),
            );
        }
        ok(&mut cli, json!({"op":"commit","session":first}));
        let head = ok(&mut cli, json!({"op":"head"}));
        let reply = cli.handle(&json!({"op":"commit","session":second}));
        assert_eq!(reply["error"]["code"], "conflict", "{first} first: {reply}");
        assert_eq!(ok(&mut cli, json!({"op":"head"})), head);
    }
}

#[test]
fn replay_after_an_unrelated_body_edit_preserves_the_entire_type_declaration() {
    for (kind, name, original, replacement) in [
        (
            "replace_struct",
            "Position",
            "struct Position { x: u64 }",
            "struct Position { x: u64, // in meters\n    y: u64, // from GPS\n}",
        ),
        (
            "replace_enum",
            "Fix",
            "enum Fix { Unknown }",
            "enum Fix { Unknown, // precise fix\n    Exact, // from GPS\n}",
        ),
    ] {
        let mut cli = open(&format!(
            "module app\n{original}\nfn keep() -> u64 {{ 1 }}\n"
        ));
        ok(&mut cli, json!({"op":"begin","session":"a"}));
        ok(
            &mut cli,
            json!({"op":"patch","session":"a","kind":kind,"name":name,"code":replacement}),
        );
        draft(&mut cli, "b", "keep", "{ 2 }");
        ok(&mut cli, json!({"op":"commit","session":"b"}));
        ok(&mut cli, json!({"op":"commit","session":"a"}));
        let head = ok(&mut cli, json!({"op":"head"}));
        assert_eq!(
            head["source"],
            format!("module app\n{replacement}\nfn keep() -> u64 {{ 2 }}\n")
        );
    }
}

#[test]
fn concurrent_member_appends_keep_both_sets_of_comments_with_their_members() {
    for (kind, name, prefix, left, right) in [
        (
            "replace_struct",
            "Position",
            "struct Position { x: u64",
            "// in meters\n    y: u64, // from GPS\n",
            "// altitude\n    z: u64, // from radar\n",
        ),
        (
            "replace_enum",
            "Fix",
            "enum Fix { Unknown",
            "// precise fix\n    Exact, // from GPS\n",
            "// estimate\n    Approximate, // from radar\n",
        ),
    ] {
        assert_pair_merges(
            &format!("module app\n{prefix} }}\nfn keep() -> u64 {{ 1 }}\n"),
            [left, right].map(
                |member| json!({"kind":kind,"name":name,"code":format!("{prefix}, {member}}}")}),
            ),
            &[prefix, left, right],
        );
    }
}

#[test]
fn concurrent_type_shadowing_preserves_imported_drop_bindings_in_both_orders() {
    let body = "{ let p = new P { x: 5 }; p.x }";
    for edit in [
        json!({"kind":"replace_body","fn_name":"base","code":body}),
        json!({"kind":"add_fn","fn_name":"extra","code":format!("fn extra() -> u64 {body}")}),
        json!({"kind":"add_test","test_name":"read","code":r#"test "read" { let p = new P { x: 5 }; assert(p.x == 5); }"#}),
    ] {
        for (first, second) in [("type", "use"), ("use", "type")] {
            for name in ["P", "Unrelated"] {
                let mut cli = Sessions::default();
                ok(
                    &mut cli,
                    json!({"op":"open","entry":"main.ax","files":{
                        "main.ax":"module app\nimport prices;\nfn base() -> u64 { 0 }\n",
                        "prices.ax":"module prices\npub fn note() -> u64 { 1 }\npub struct P { pub x: u64 }\nimpl Drop for P { fn drop(self) { let _v = note(); } }\n"
                    }}),
                );
                for session in ["type", "use"] {
                    ok(&mut cli, json!({"op":"begin","session":session}));
                }
                ok(
                    &mut cli,
                    json!({"op":"batch","session":"type","edits":[{"kind":"add_struct","name":name,"code":format!("struct {name} {{ x: u64 }}")}]}),
                );
                let request = if edit["kind"] == "replace_body" {
                    json!({"op":"patch","session":"use","kind":"replace_body","fn_name":"base","code":body})
                } else {
                    json!({"op":"batch","session":"use","edits":[edit]})
                };
                ok(&mut cli, request);
                if let Some(caller) = edit["fn_name"].as_str() {
                    let deps = ok(
                        &mut cli,
                        json!({"op":"dependents","session":"use","name":"prices::note"}),
                    );
                    assert_eq!(deps["transitive_callers"], json!([caller]));
                }
                ok(&mut cli, json!({"op":"commit","session":first}));
                let head = ok(&mut cli, json!({"op":"head"}));
                for op in ["preview", "rebase", "commit"] {
                    let request = json!({"op":op,"session":second});
                    if name == "P" {
                        let reply = cli.handle(&request);
                        assert_eq!(
                            reply["error"]["code"], "conflict",
                            "{edit} {first} first {op}: {reply}"
                        );
                        assert_eq!(ok(&mut cli, json!({"op":"head"})), head);
                    } else {
                        ok(&mut cli, request);
                    }
                }
            }
        }
    }
}
