#[path = "support/engines.rs"]
mod engines;
mod support;
use axiom::check::{check_module, CheckResult};
use axiom::incremental::IncrementalDb;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::synth::{diff_verify_modules, synth_from_spec};
use axiom::workspace::load_workspace;
use std::{fs, sync::mpsc, thread, time::Duration};
use support::cli;

const SELF_ALIAS: &str = "type A = A;\nfn f(x: A) -> A { x }";
const BOX_ALIAS: &str = "struct Box<T> { v: T }\ntype A = Box<A>;\nfn f(x: A) -> u64 { 1 }";

fn program(items: &str) -> String {
    format!("module m\n{items}\nfn main() -> u64 {{ 1 }}\n")
}

fn assert_cycles(check: &CheckResult, expected: &[(usize, &str)]) {
    assert_eq!(check.diagnostics.len(), expected.len(), "{check:?}");
    for (d, &(line, path)) in check.diagnostics.iter().zip(expected) {
        assert_eq!(d.code, "RECURSIVE_TYPE_ALIAS", "{d:?}");
        assert_eq!(d.severity, "ERROR", "{d:?}");
        assert_eq!(d.symbol, path.split_once(" -> ").unwrap().0, "{d:?}");
        assert_eq!(d.line, line, "{d:?}");
        assert!(d.message.ends_with(path), "expected {path}: {d:?}");
    }
}

#[test]
fn recursive_aliases_report_only_the_cycles() {
    let direct = &[(2, "A -> A")][..];
    let mutual = &[(2, "A -> B -> A")][..];
    for (items, expected) in [
        (SELF_ALIAS, direct),
        (
            "type A = B;\ntype B = C;\ntype C = A;\nfn f(x: A) -> A { x }",
            &[(2, "A -> B -> C -> A")],
        ),
        (
            "type A = B;\ntype B = B;\nfn f(x: A) -> A { x }",
            &[(3, "B -> B")],
        ),
        ("type A = B;\ntype B = A;", mutual),
        (
            "type A = B where self > 1;\ntype B = A where self < 9;\nfn f(x: A) -> A { x }",
            mutual,
        ),
        ("type A = A | u64;\nfn f(x: u64) -> A { x }", direct),
        ("type A = Secret<o, A>;\nfn f(x: A) -> A { x }", direct),
        ("type A = Tainted<A>;\nfn f(x: A) -> A { x }", direct),
        ("type A = Vec<A>;", direct),
        ("type A = Map<A, A>;", direct),
        ("type A = Vec<A | u64>;", direct),
        (BOX_ALIAS, &[(3, "A -> A")]),
        (
            "struct Box<T> { v: T }\ntype A = Vec<A>;\nfn f(x: A) -> u64 { 1 }",
            &[(3, "A -> A")],
        ),
        (
            "type A = B;\ntype B = A;\ntype C = D;\ntype D = C;",
            &[(2, "A -> B -> A"), (4, "C -> D -> C")],
        ),
    ] {
        let m = parse_module(&program(items)).unwrap();
        assert_cycles(&check_module(&m), expected);
    }
}

fn check_and_specialize(items: &str) {
    let mut m = parse_module(&program(items)).unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{items}\n{check:?}");
    specialize_module(&mut m);
}

#[test]
fn acyclic_aliases_and_non_type_arguments_are_accepted() {
    within_minute(|| {
        for items in [
            "type A = B; type B = C; type C = u64; fn f(x: A) -> A { x }",
            "type A = Map<B, C>; type B = D; type C = D; type D = u64;",
            "enum Conn { Open { n: u64 }, Closed { n: u64 } } type Open = Conn<Open>;",
            "enum Conn { Open { n: u64 }, Closed { n: u64 } } type Open = Vec<Conn<Open>>;",
            "struct S { v: Vec<A> } type A = S;",
            "type o = Secret<o, u64>;",
            "type o = Vec<Secret<o, u64>>;",
            "table T { k: Key<T>, n: u64 } type T2 = Vec<Key<T2>>;",
            "struct Box<A> { v: A } type A = u64; type B = Box<A>; fn f(c: B) -> u64 { c.v }",
            "type I = Duo<u64>;
             struct Duo<I> { f0: Vec<I | Opt<I>> }
             struct Opt<I> { f0: Vec<Duo<I>> }
             fn use4(x: Opt<Opt<u64>>) -> u64 { 1 }",
        ] {
            check_and_specialize(items);
        }
    });
}

#[test]
fn generic_instantiation_skips_variant_table_and_owner_names() {
    within_minute(|| {
        for items in [
            "enum Conn { Open { n: u64 }, Closed { n: u64 } } type Open = Vec<Conn<Open>>;",
            "enum Conn { Open { n: u64 }, Closed { n: u64 } } type Open = Conn<Open>;
             fn f(v: Vec<Conn<Open>>) -> u64 { 1 }",
            "enum Conn { Open { n: u64 }, Closed { n: u64 } } type Open = Conn<Open>;
             fn f(v: Box<Conn<Open>>) -> u64 { 1 }",
            "table T { k: Key<T>, n: u64 } type T2 = Vec<Key<T2>>;",
            "type o = Vec<Secret<o, u64>>;",
        ] {
            check_and_specialize(&format!("struct Box<T> {{ v: T }}\n{items}"));
        }
    });
}

#[test]
fn recursive_struct_through_alias_keeps_its_diagnostic() {
    let m = parse_module(&program("struct S { a: A } type A = S;")).unwrap();
    let check = check_module(&m);
    assert_eq!(check.diagnostics.len(), 1, "{check:?}");
    assert_eq!(check.diagnostics[0].code, "RECURSIVE_STRUCT");
}

#[test]
fn imported_and_nested_variant_names_do_not_form_alias_cycles() {
    within_minute(|| {
        for source in [
            "module m
             import conn
             type Open = Conn<Open>;
             fn f(x: Open) -> u64 { 1 }
             fn answer(x: u64) -> u64 ensures |r| { r == 42 } { ?synth }
             fn main() -> u64 { answer(0) }",
            "module m
             enum Conn { Open { a: u64 }, Closed { b: u64 } }
             struct Box<T> { v: Vec<T> }
             type Open = Box<str | Conn<Open>>;
             fn f(x: Open) -> u64 { 1 }
             fn main() -> u64 { 1 }",
        ] {
            let report = axiom::acp::analyze_source(source).unwrap();
            assert!(!report.tier0.has_errors(), "{source}\n{:?}", report.tier0);
        }
    });
}

#[test]
fn aliases_in_nested_type_arguments_resolve_without_loading_imports() {
    within_minute(|| {
        let mut failures = Vec::new();
        for (imports, alias, target) in [
            ("import box", "Box<Id>", "Box<u64>"),
            ("import box", "str | P<Id>", "str | P<u64>"),
            (
                "import conn\ntype Open = Conn<Open>;",
                "Box<Id>",
                "Box<u64>",
            ),
        ] {
            let source = program(&format!(
                "{imports}
                 type Id = u64;
                 struct P<T> {{ v: T }}
                 fn f(x: P<{alias}>) -> u64 {{ 1 }}
                 fn g(x: P<{target}>) -> u64 {{ f(x) }}"
            ));
            let report = axiom::acp::analyze_source(&source).unwrap();
            if report.tier0.has_errors() {
                failures.push(format!("{source}\n{:?}", report.tier0.diagnostics));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    });
}

#[test]
fn check_and_run_reject_aliases_that_expand_to_their_own_name() {
    within_minute(|| {
        for items in [
            "type I = u64;
             type Vec = Vec<I>;
             fn id<T>(n: T) -> T { n }
             fn f(x: Vec<u64>) -> u64 { id(x.len()) }",
            "type I = u64; type Vec = Vec<I>;
             fn id<T>(n:T)->T { n }
             fn f(x: Vec<u64>) -> u64 { id(x.len()) }",
            "type Vec = Vec<I>;
             type I = u64;
             struct Box<T> { v: T }
             fn f(x: Vec<u64>) -> u64 { x.len() }",
            "type I = u64;
             type Vec = Vec<I>;
             fn f(x: Vec<u64>) -> u64 { x.len() }
             fn g() -> u64 { let v: Vec<u64> = Vec.new(); f(v) }",
            "type Map = Map<I, I>; type I = u64;",
        ] {
            for command in ["check", "run"] {
                let (out, err) = cli(&program(items), &[command], 1);
                assert!(
                    format!("{out}{err}").contains("built-in type"),
                    "{command}: {items}\n{out}\n{err}"
                );
            }
        }
        for items in [
            SELF_ALIAS,
            BOX_ALIAS,
            "type A = Vec<A>;",
            "type A = Map<A, A>;",
        ] {
            for command in ["check", "run"] {
                let (out, err) = cli(&program(items), &[command], 2);
                assert!(
                    format!("{out}{err}").contains("[RECURSIVE_TYPE_ALIAS]"),
                    "{command}: {items}\n{out}\n{err}"
                );
            }
        }
    });
}

#[test]
fn an_alias_can_have_the_name_of_the_copy_that_it_means() {
    let main = "module main
        struct Box<T> { v: T }
        type Box__u64 = Box<u64>;
        fn f(x: Box__u64) -> u64 { x.v }
        fn main() -> u64 { f(new Box<u64> { v: 41 }) + 1 }";
    engines::agree(main, 42);
}

fn within_minute(run: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        run();
        let _ = tx.send(());
    });
    if let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(Duration::from_secs(60)) {
        panic!("recursive alias processing did not finish within 60 seconds");
    }
    worker.join().unwrap();
}

#[test]
fn incremental_check_skips_proofs_for_recursive_aliases() {
    within_minute(|| {
        let m = parse_module(&program(BOX_ALIAS)).unwrap();
        let report = IncrementalDb::new().check_incremental(&m);
        assert_cycles(&report.tier0, &[(3, "A -> A")]);
        assert!(report.verifications.is_empty(), "{report:?}");
    });
}

#[test]
fn diff_verification_terminates_on_a_recursive_generic_alias() {
    within_minute(|| {
        let source = program(BOX_ALIAS);
        diff_verify_modules(&source, &source).unwrap();
    });
}

#[test]
fn synthesis_does_not_prove_a_recursive_alias() {
    within_minute(|| {
        let report = synth_from_spec(&program(SELF_ALIAS)).unwrap();
        assert!(!report.fully_proven, "{report:?}");
    });
}

#[test]
fn synthesis_keeps_the_hole_when_an_unrelated_alias_is_recursive() {
    within_minute(|| {
        let source = "module m
            type A = A;
            fn answer(x: u64) -> u64 ensures |r| { r == 42 } { ?synth }
            fn main() -> u64 { answer(0) }";
        let report = synth_from_spec(source).unwrap();
        assert!(report.synthesized_source.contains("?synth"), "{report:?}");
        assert!(report.synthesized_fns.is_empty(), "{report:?}");
        assert!(!report.fully_proven, "{report:?}");
    });
}

#[test]
fn workspace_reports_an_alias_cycle_across_imports() {
    within_minute(|| {
        let root = std::env::temp_dir().join(format!("axiom-aliases-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let a = root.join("a.ax");
        fs::write(&a, "module a\n\nimport b;\n\npub type A = b::B;\nfn f(x: A) -> A { x }\nfn main() -> u64 { 1 }").unwrap();
        fs::write(
            root.join("b.ax"),
            "module b\n\nimport a;\n\npub type B = a::A;",
        )
        .unwrap();
        let ws = load_workspace(&a).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_cycles(&check_module(&ws.merged), &[(5, "b__B -> A -> b__B")]);
    });
}

#[test]
fn a_function_type_can_have_functions_in_its_parameters() {
    // The native engines do not run these programs yet.
    for (items, value) in [
        (
            "fn two(f: fn(fn(u64) -> u64, u64) -> u64, g: fn(u64) -> u64) -> u64 { f(g, 5) * 10 }
             fn call(g: fn(u64) -> u64, x: u64) -> u64 { g(g(x)) }
             fn inc(x: u64) -> u64 { x + 1 }
             fn main() -> u64 { two(call, inc) }",
            "70",
        ),
        (
            "fn pair(f: fn(u64, fn(u64) -> (u64, u64)) -> u64, g: fn(u64) -> (u64, u64)) -> u64 { f(3, g) }
             fn sum(x: u64, g: fn(u64) -> (u64, u64)) -> u64 { let (a, b) = g(x); a * 10 + b }
             fn both(x: u64) -> (u64, u64) { (x, x * 2) }
             fn main() -> u64 { pair(sum, both) }",
            "36",
        ),
    ] {
        engines::runs(&format!("module m\n{items}"), &[&["run"]], value);
    }
}

#[test]
fn bracketed_types_round_trip_with_their_structure() {
    use axiom::ast::TypeExpr::*;
    use axiom::opt::generic_types::parse_generic_inst_str;

    for (text, ty) in [
        ("u64", U64),
        ("Vec<u64>", Named("Vec<u64>".into())),
        ("Map<str, Vec<u64>>", Named("Map<str, Vec<u64>>".into())),
        ("P<u64 | str>", Named("P<u64 | str>".into())),
        ("Secret<o, u64>", Secret("o".into(), Box::new(U64))),
        ("Tainted<str>", Tainted(Box::new(Str))),
        ("Key<Users>", Key("Users".into())),
        ("u64 | str", Union(vec![U64, Str])),
        ("Vec<Secret<o, u64>>", Named("Vec<Secret<o, u64>>".into())),
    ] {
        let (_, args) = parse_generic_inst_str(&format!("Outer<{text}>")).unwrap();
        assert_eq!(args, [ty], "{text}");
        assert_eq!(args[0].display(), text);
    }
}

#[test]
fn type_arguments_preserve_union_aliases_and_secret_elements() {
    let source = "module m
        type Id = u64;
        struct P<T> { v: T }
        fn f(x: P<Id | str>) -> u64 | str { x.v }
        fn g(x: P<u64 | str>) -> u64 | str { f(x) }
        fn use(v: u64 | str) -> u64 { 7 }
        fn main() -> u64 { use(g(new P<u64 | str> { v: 3 })) }";
    cli(source, &["check"], 0);
    let (out, _) = cli(source, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 7"), "{out}");
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let (out, _) = cli(source, &["run", "--jit"], 0);
        assert!(
            out.contains("JIT") && out.trim_end().ends_with("=> 7"),
            "{out}"
        );
    }
    let secret = r#"module m
        fn main() -> u64 uses { Console } {
            let mut v: Vec<Secret<owner, u64>> = Vec<Secret<owner, u64>>.new();
            v.push(secret(3)); let x = v.get(0); Console.print("x", x); v.len()
        }"#;
    let (out, _) = cli(secret, &["check"], 2);
    assert!(out.contains("[INFO_FLOW_SECRET_LEAK]"), "{out}");
}

#[test]
fn every_container_holds_the_types_behind_its_aliases() {
    let source = "module m
        type Id = u64;
        struct P<T> { v: T, w: u64 }
        type J = P<Id>;
        type U = P<Id> | str;
        fn f(c: Channel<J>) -> u64 uses { Task } { let a = c.recv(); a.v * 10 + a.w }
        fn g(x: Vec<Channel<U>>) -> u64 { 0 }
        fn main() -> u64 uses { Task } {
            let c = Channel<P<u64>>.new(4); c.send(new P<u64> { v: 5, w: 6 });
            let v: Vec<Channel<P<u64> | str>> = Vec.new();
            f(c) + g(v)
        }";
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    let engines = [&["run"][..], &["run", "--jit"]];
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    let engines = [&["run"][..]];
    for args in engines {
        let (out, _) = cli(source, args, 0);
        assert!(out.trim_end().ends_with("=> 56"), "{out}");
    }
}

#[test]
fn an_alias_named_like_a_state_does_not_change_an_enum_that_is_not_loaded() {
    let source = "module m
        import absent
        struct P<T> { v: T }
        type I = Other<Closed> | bool;
        type Closed = Conn<Closed>;
        fn f(x: P<I>) -> u64 { 1 }
        fn g(x: P<Other<Closed> | bool>) -> u64 { f(x) }
        fn main() -> u64 { 1 }";
    let check = check_module(&parse_module(source).unwrap());
    assert!(check.diagnostics.is_empty(), "{check:?}");
}

#[test]
fn refined_type_aliases_enforce_base_alias_predicates() {
    use axiom::smt::{verify_module, VerifyStatus};

    let defs = "type Small = u64 where self < 10;\ntype Mid = Small where self > 3;";
    let verify_f = |items: &str, expected: VerifyStatus| {
        let source = program(&format!("{defs}\n{items}"));
        let m = parse_module(&source).unwrap();
        let check = check_module(&m);
        assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
        let f = verify_module(&m)
            .into_iter()
            .find(|v| v.fn_name == "f")
            .unwrap();
        assert_eq!(f.status, expected, "{source}\n{f:?}");
    };
    for (wrong, right) in [
        (
            "fn use_mid(i: Mid) -> u64 { i }
             fn f() -> u64 ensures |r| { true } { use_mid(50) }",
            "fn use_mid(i: Mid) -> u64 { i }
             fn f() -> u64 ensures |r| { true } { use_mid(5) }",
        ),
        (
            "fn f() -> u64 ensures |r| { true } { let x: Mid = 50; x }",
            "fn f() -> u64 ensures |r| { true } { let x: Mid = 5; x }",
        ),
        ("fn f() -> Mid { 50 }", "fn f() -> Mid { 5 }"),
        (
            "fn f(x: Mid) -> u64 ensures |r| { r < 5 } { x }",
            "fn f(x: Mid) -> u64 ensures |r| { r > 3, r < 10 } { x }",
        ),
    ] {
        verify_f(wrong, VerifyStatus::ProofFailed);
        verify_f(right, VerifyStatus::Proven);
    }
}

#[test]
fn tainted_refinement_and_plain_alias_summaries_match_their_predicates() {
    use axiom::smt::{verify_module, VerifyStatus};

    let tainted_src = "module m
        type Port = u64 where self >= 1 && self <= 65535;
        fn five_tainted(p: Port) -> Tainted<Port> {
            let p1: Port = 1;
            let p2: Port = 2;
            let p3: Port = 3;
            let p4: Port = 4;
            let p5: Port = 5;
            if p == 1 { return taint(p2); }
            if p == 2 { return taint(p3); }
            if p == 3 { return taint(p4); }
            if p == 4 { return taint(p5); }
            taint(p1)
        }
        fn call_tainted(p: Port) -> u64 ensures |r| { r <= 100000 } {
            let next: Tainted<Port> = five_tainted(p);
            let clean: Port = sanitize(next);
            100000 / clean
        }
        fn main() -> u64 { call_tainted(1) }";
    let m = parse_module(tainted_src).unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let results = verify_module(&m);
    assert!(!results.is_empty());
    for v in &results {
        assert_eq!(v.status, VerifyStatus::Proven, "{v:?}");
    }

    let plain_src = "module m
        type PlainU64 = u64;
        fn pick(n: u64) -> PlainU64 {
            if n == 1 { return 1; }
            if n == 2 { return 2; }
            if n == 3 { return 3; }
            if n == 4 { return 4; }
            5
        }
        fn caller(n: u64) -> u64 ensures |r| { r <= 5 } { pick(n) }";
    let m = parse_module(plain_src).unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let caller = verify_module(&m)
        .into_iter()
        .find(|v| v.fn_name == "caller")
        .unwrap();
    assert_eq!(caller.status, VerifyStatus::FallbackSim, "{caller:?}");
}

#[test]
fn refined_type_predicate_is_checked_in_every_place() {
    use axiom::smt::{verify_module, VerifyStatus};

    let defs = "type Small = u64 where self < 10;\nfn use_small(k: Small) -> u64 { k + 1 }";
    let verify_f = |items: &str, expected: VerifyStatus| {
        let source = program(&format!("{defs}\n{items}"));
        let m = parse_module(&source).unwrap();
        let check = check_module(&m);
        assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
        let f = verify_module(&m)
            .into_iter()
            .find(|v| v.fn_name == "f")
            .unwrap();
        assert_eq!(f.status, expected, "{source}\n{f:?}");
    };
    for (wrong, right) in [
        (
            "fn f() -> u64 { let k: Small = 50; k }",
            "fn f() -> u64 { let k: Small = 5; k }",
        ),
        (
            "fn f(i: u64) -> u64 { let mut k: Small = 1; k = i; k }",
            "fn f(i: u64) -> u64 requires { i < 10 } { let mut k: Small = 1; k = i; k }",
        ),
        (
            "struct H { s: Small }
             fn f() -> u64 { let h = new H { s: 50 }; h.s }",
            "struct H { s: Small }
             fn f() -> u64 { let h = new H { s: 5 }; h.s }",
        ),
        (
            "struct H { s: Small }
             fn f() -> u64 { let mut h = new H { s: 1 }; h.s = 50; h.s }",
            "struct H { s: Small }
             fn f() -> u64 { let mut h = new H { s: 1 }; h.s = 5; h.s }",
        ),
        (
            "table T { c: Small }
             fn f(id: Key<T>) -> u64 uses { T } requires { id < T.len() } { T[id].c = 50; T[id].c }",
            "table T { c: Small }
             fn f(id: Key<T>) -> u64 uses { T } requires { id < T.len() } { T[id].c = 5; T[id].c }",
        ),
        (
            "struct P { x: u64 }
             impl P { fn m(self, k: Small) -> u64 { k } }
             fn f(p: P) -> u64 { p.m(50) }",
            "struct P { x: u64 }
             impl P { fn m(self, k: Small) -> u64 { k } }
             fn f(p: P) -> u64 { p.m(5) }",
        ),
        (
            "fn f() -> u64 { let v = [use_small(50)]; v.len() }",
            "fn f() -> u64 { let v = [use_small(5)]; v.len() }",
        ),
        (
            "fn f(c: bool) -> u64 { if c { use_small(50) } else { 1 } }",
            "fn f(c: bool) -> u64 { if c { use_small(5) } else { 1 } }",
        ),
        (
            "fn f(x: u64) -> u64 { match x { 0 => use_small(50), _ => 1 } }",
            "fn f(x: u64) -> u64 { match x { 0 => use_small(5), _ => 1 } }",
        ),
    ] {
        verify_f(wrong, VerifyStatus::ProofFailed);
        verify_f(right, VerifyStatus::Proven);
    }
}

#[test]
fn an_insert_checks_the_refined_columns() {
    use axiom::smt::{verify_module, VerifyStatus};

    for contract in ["", "ensures |r| { r == 1 }"] {
        for (value, fault) in [
            ("50, 2", Some("refinement_violated(Small)")),
            ("5, 2", None),
            ("x, 2", Some("refinement_violated(Small)")),
            ("if x < 10 { x } else { 9 }, 2", None),
            ("5, 1", Some("refinement_violated(Even)")),
        ] {
            let source = program(&format!(
                "type Small = u64 where self < 10;
                 type Even = u64 where self % 2 == 0;
                 table T {{ c: Small, d: Even }}
                 fn f(x: u64) -> u64 uses {{ T }} {contract} {{ T.insert({value}); 1 }}"
            ));
            let m = parse_module(&source).unwrap();
            let check = check_module(&m);
            assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
            let f = verify_module(&m).remove(0);
            let expected = match fault {
                Some(_) => VerifyStatus::ProofFailed,
                None => VerifyStatus::Proven,
            };
            assert_eq!(f.status, expected, "{source}\n{f:?}");
            let found = f.counterexample.as_ref().map(|c| c.fault.as_str());
            assert_eq!(found, fault, "{source}");
        }
    }
}

#[test]
fn refined_variable_keeps_predicate_only_across_proven_updates() {
    use axiom::smt::{verify_module, VerifyStatus};

    let defs = "type Small = u64 where self < 10;\nfn use_small(k: Small) -> u64 { k + 1 }";
    let verify_f = |items: &str, expected: VerifyStatus| {
        let source = program(&format!("{defs}\n{items}"));
        let m = parse_module(&source).unwrap();
        let check = check_module(&m);
        assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
        let f = verify_module(&m)
            .into_iter()
            .find(|v| v.fn_name == "f")
            .unwrap();
        assert_eq!(f.status, expected, "{source}\n{f:?}");
    };
    for (items, expected) in [
        (
            "fn step(mut k: Small) -> u64 ensures |r| { r == 1 } { if k < 9 { k += 1; } 1 }
             fn f() -> u64 { let mut a: Small = 1; let z = step(mut a); use_small(a) }",
            VerifyStatus::Proven,
        ),
        (
            "fn f(n: u64) -> u64 requires { n <= 20 } {
                 let mut a: Small = 1;
                 let mut i: u64 = 0;
                 while i < n invariant { i <= n } {
                     if a < 9 { a += 1; }
                     i += 1;
                 }
                 use_small(a)
             }",
            VerifyStatus::Proven,
        ),
        (
            "fn f(n: u64) -> u64 requires { n <= 20 } {
                 let mut a: Small = 1;
                 let mut i: u64 = 0;
                 while i < n invariant { i <= n } {
                     a = i;
                     i += 1;
                 }
                 use_small(a)
             }",
            VerifyStatus::ProofFailed,
        ),
        (
            "struct P { x: u64 }
             impl P { fn bad(self, mut k: Small) -> u64 { k = 50; 1 } }
             fn f(p: P) -> u64 { let mut a: Small = 1; let z = p.bad(mut a); use_small(a) }",
            VerifyStatus::ProofFailed,
        ),
    ] {
        verify_f(items, expected);
    }
}

#[test]
fn functions_without_refined_types_stay_unchecked() {
    use axiom::smt::{verify_module, VerifyStatus};

    let source = program(
        "type Small = u64 where self < 10;
         fn use_small(k: Small) -> u64 { k + 1 }
         struct Plain { a: u64 }
         fn bytes() -> u64 { let mut v: Vec<u8> = [1, 2]; v.push(3); v[0] }
         fn plain() -> u64 { let mut p = new Plain { a: 1 }; p.a = 2; p.a }",
    );
    let m = parse_module(&source).unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let results = verify_module(&m);
    for (name, expected) in [
        ("use_small", VerifyStatus::Proven),
        ("bytes", VerifyStatus::Unchecked),
        ("plain", VerifyStatus::Unchecked),
    ] {
        let f = results.iter().find(|v| v.fn_name == name).unwrap();
        assert_eq!(f.status, expected, "{f:?}");
    }
}

#[test]
fn type_parameter_hides_refined_alias_of_same_name() {
    use axiom::smt::{verify_module, VerifyStatus};

    let source = program(
        "type T = u64 where self < 3;
         fn same<T>(x: T, n: u64) -> u64 ensures |r| { r == 0 } {
             if x < 3 { 0 } else { 1 }
         }",
    );
    let m = parse_module(&source).unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let same = verify_module(&m)
        .into_iter()
        .find(|v| v.fn_name == "same")
        .unwrap();
    assert_ne!(same.status, VerifyStatus::Proven, "{same:?}");
}

#[test]
fn generic_call_with_type_parameter_named_like_alias_stays_unchecked() {
    use axiom::smt::{verify_module, VerifyStatus};

    let source = "module m
        type T = u64 where self < 3;
        fn same<T>(x: T) -> T { x }
        fn main() -> u64 { same(20) }";
    let m = parse_module(source).unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let results = verify_module(&m);
    for name in ["same", "main"] {
        let v = results.iter().find(|r| r.fn_name == name).unwrap();
        assert_eq!(v.status, VerifyStatus::Unchecked, "{v:?}");
    }
}

#[test]
fn refined_types_check_writes_externs_effects_and_try_statements() {
    use axiom::smt::{verify_module, VerifyStatus};

    let check_statuses = |source: &str, expected: &[(&str, VerifyStatus)]| {
        let m = parse_module(source).unwrap();
        let check = check_module(&m);
        assert!(!check.has_errors(), "{source}\n{:?}", check.diagnostics);
        let results = verify_module(&m);
        for (name, status) in expected {
            let v = results.iter().find(|r| r.fn_name == *name).unwrap();
            assert_eq!(&v.status, status, "{name}: {v:?}");
        }
    };

    check_statuses(
        "module m
         struct Pair { a: u64 }
         type ValidPair = Pair where self.a > 0;
         struct Holder { v: Vec<u64> }
         type NonEmptyHolder = Holder where self.v.len() > 0;
         type FirstPos = Vec<u64> where self.len() > 0 && self[0] > 0;
         struct G { v: FirstPos }
         fn victim() -> u64 ensures |r| { r > 0 } {
             let mut p: ValidPair = new Pair { a: 1 };
             let mut i: u64 = 0;
             while i < 1 invariant { i <= 1 } decreases { 1 - i } { p.a = 0; i += 1; }
             p.a
         }
         fn good() -> u64 ensures |r| { r > 0 } {
             let mut p: ValidPair = new Pair { a: 1 };
             let mut i: u64 = 0;
             while i < 1 invariant { i <= 1 } decreases { 1 - i } { p.a = 5; i += 1; }
             p.a
         }
         fn break_pair(mut p: ValidPair) ensures { true } { p.a = 0; }
         fn keep_pair(mut p: ValidPair) ensures { true } { p.a = 3; }
         fn plain(mut p: ValidPair) { p.a = 0; }
         fn use_pair() -> u64 ensures |r| { r > 0 } {
             let mut p: ValidPair = new Pair { a: 1 }; keep_pair(mut p); p.a
         }
         fn break_vec(mut v: FirstPos) ensures { true } { v[0] = 0; }
         fn clear(mut h: NonEmptyHolder) ensures { true } { h.v.clear(); }
         fn push(mut h: NonEmptyHolder) ensures { true } { h.v.push(1); }
         fn gclear(mut g: G) { g.v.clear(); }",
        &[
            ("victim", VerifyStatus::ProofFailed),
            ("break_pair", VerifyStatus::ProofFailed),
            ("plain", VerifyStatus::ProofFailed),
            ("break_vec", VerifyStatus::ProofFailed),
            ("clear", VerifyStatus::ProofFailed),
            ("gclear", VerifyStatus::ProofFailed),
            ("good", VerifyStatus::Proven),
            ("keep_pair", VerifyStatus::Proven),
            ("use_pair", VerifyStatus::Proven),
            ("push", VerifyStatus::Proven),
        ],
    );

    check_statuses(
        "module m
         type Pos = u64 where self > 0;
         effect Send { fn send(x: Pos) -> u64; }
         extern fn ext_sink(x: Pos) -> u64;
         fn bad_sender() -> u64 uses { Send } ensures |r| { true } { Send.send(0) }
         fn bad2() -> u64 uses { Send } { Send.send(0) }
         fn ok_send() -> u64 uses { Send } { Send.send(1) }
         fn bad_ffi() -> u64 uses { Ffi } { sanitize(ext_sink(0)) }
         fn ok_ffi() -> u64 uses { Ffi } ensures |r| { true } { sanitize(ext_sink(1)) }",
        &[
            ("bad_sender", VerifyStatus::ProofFailed),
            ("bad2", VerifyStatus::ProofFailed),
            ("ok_send", VerifyStatus::Proven),
            ("bad_ffi", VerifyStatus::ProofFailed),
            ("ok_ffi", VerifyStatus::Proven),
        ],
    );

    check_statuses(
        "module m
         struct Inspector { tag: u64 }
         impl Inspector { fn check(self, v: Vec<u64>) -> u64 { v.len() } }
         fn caller(v: Vec<u64>) -> u64 requires { v.len() == 2 } ensures |r| { r == 2 } {
             let ins = new Inspector { tag: 1 };
             let ignored = ins.check(v);
             v.len()
         }",
        &[("caller", VerifyStatus::Proven)],
    );

    check_statuses(
        r#"module m
         type Pos = u64 where self > 0;
         struct Config { count: Pos }
         fn banner(n: u64) -> str {
             let mut i: u64 = 0; while i < n { i = i +% 1; } "total count reached"
         }
         fn local(n: u64) -> u64 {
             let mut count: u64 = 0; while count < n { count = count +% 1; } count
         }
         fn show(c: Config) -> u64 {
             let mut i: u64 = 0; while i < c.count { i = i +% 1; } i
         }
         fn make(n: u64) -> Config { new Config { count: n } }
         fn make2() -> Config { new Config { count: 2 } }"#,
        &[
            ("banner", VerifyStatus::Unchecked),
            ("local", VerifyStatus::Unchecked),
            ("show", VerifyStatus::Unchecked),
            ("make", VerifyStatus::ProofFailed),
            ("make2", VerifyStatus::Proven),
        ],
    );

    check_statuses(
        "module m
         fn check_ok(x: u64) -> Result<u64, u64> { if x == 0 { Err(1) } else { Ok(x) } }
         fn a(x: u64) -> Result<u64, u64> ensures |r| { true } { check_ok(x)?; Ok(100 / x) }
         fn b(x: u64) -> Result<u64, u64>
             ensures |r| { match r { Ok(v) => v > 0, Err(e) => x > 0 } }
         { check_ok(x)?; Ok(x) }
         fn c(x: u64) -> Result<u64, u64>
             ensures |r| { match r { Ok(v) => v > 0, Err(e) => x == 0 && e == 1 } }
         { check_ok(x)?; Ok(x) }",
        &[
            ("a", VerifyStatus::Proven),
            ("b", VerifyStatus::ProofFailed),
            ("c", VerifyStatus::Proven),
        ],
    );
}

#[test]
fn a_mut_borrow_of_a_refined_field_without_a_contract_fails_its_proof() {
    use axiom::smt::{verify_module, VerifyStatus};

    let m = parse_module(
        "module m
         type Positive = u64 where self > 0;
         struct P { a: Positive, b: u64 }
         fn bump(mut x: u64) { x = 0; }
         fn reset(mut p: P) { bump(mut p.a); }",
    )
    .unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let found = verify_module(&m);
    let v = found.iter().find(|r| r.fn_name == "reset").unwrap();
    assert_eq!(v.status, VerifyStatus::ProofFailed, "{v:?}");
    let fault = &v.counterexample.as_ref().unwrap().fault;
    assert_eq!(fault, "refinement_violated(Positive)");
}

/// The errors of `T.call`, where the columns of `T` are `a: u64`, `c` of type `ty` and `d: u64`.
fn column_errors(ty: &str, call: &str) -> Vec<(String, String)> {
    let source = format!(
        "module m
         type Pct = u64 where self <= 100;
         type Low = Pct;
         type Lower = Low;
         type Word = u64;
         struct Pair {{ a: u64, b: u64 }}
         table T {{ a: u64, c: {ty}, d: u64 }}
         @gpu fn same(x: u64) -> u64 {{ x }}
         @gpu fn first(x: u64, y: u64) -> u64 {{ x }}
         fn f() uses {{ T }} {{ T.{call}; }}"
    );
    let check = check_module(&parse_module(&source).unwrap());
    let errors = check.diagnostics.into_iter();
    let errors = errors.filter(|d| d.severity == "ERROR");
    errors.map(|d| (d.code.to_string(), d.message)).collect()
}

#[test]
fn a_write_to_a_whole_column_with_a_condition_is_refused() {
    let writes = |column: &str, other: &str| {
        [
            format!("add_all({column}, 1)"),
            format!("map_gpu({column}, 2, 5)"),
            format!("map_reduce_sum_gpu({column}, 1, 5)"),
            format!("gpu_apply({column}, same)"),
            format!("gpu_apply2({column}, {other}, first)"),
        ]
    };
    let refused = |ty: &str, call: &str| {
        let errors = column_errors(ty, call);
        let [(code, message)] = &errors[..] else {
            panic!("{ty}: {call}: {errors:?}");
        };
        assert_eq!(code, "UNCHECKED_COLUMN_WRITE", "{ty}: {call}: {message}");
        assert!(message.contains("to column 'c'"), "{ty}: {call}: {message}");
    };
    for ty in ["Pct", "Lower"] {
        for call in writes("c", "d") {
            refused(ty, &call);
        }
        // They write to the other column, and `sum` to none.
        for call in writes("d", "c")
            .iter()
            .map(String::as_str)
            .chain(["sum(c)"])
        {
            assert_eq!(column_errors(ty, call), [], "{ty}: {call}");
        }
    }
    // It writes to every column.
    for ty in ["Pct", "Lower", "Pair"] {
        refused(ty, "fill_seq(3, 1)");
    }
    for ty in ["u64", "Word"] {
        for call in writes("c", "d")
            .iter()
            .map(String::as_str)
            .chain(["fill_seq(3, 1)"])
        {
            assert_eq!(column_errors(ty, call), [], "{ty}: {call}");
        }
    }
}

/// `check` proves the program that the hints of `UNCHECKED_COLUMN_WRITE` lead to.
#[test]
fn the_hints_for_a_write_to_a_whole_column_lead_to_a_program() {
    let program = |fill: &str, write: &str| {
        format!(
            "module m
             type Pct = u64 where self <= 100;
             table T {{ c: Pct, d: u64 }}
             fn fill(rows: u64) -> unit uses {{ T }} requires {{ rows <= 100 }} {{ {fill} }}
             fn write() -> unit uses {{ T }} {{ {write} }}
             fn main() -> u64 uses {{ T }} {{ fill(50); write(); T.len() + T.sum(c) }}"
        )
    };
    let fill = "let mut i = 0; while i < rows { T.insert(..); i += 1; }";
    let write = "let mut i = 0; while i < T.len() { T[i].c = value; i += 1; }";
    let (out, _) = cli(
        &program("T.fill_seq(rows, 1);", "T.add_all(c, 1);"),
        &["check"],
        2,
    );
    for hint in [fill, write] {
        assert!(out.contains(hint), "{hint}\n{out}");
    }
    let source = program(&fill.replace("..", "i, 1"), &write.replace("value", "7"));
    cli(&source, &["check"], 0);
    engines::runs(&source, engines::ENGINES, "400");
}

#[test]
fn methods_are_verified_for_refined_struct_fields() {
    use axiom::smt::{verify_module, VerifyStatus};

    let m = parse_module(
        "module m
         type Positive = u64 where self > 0;
         struct P { a: Positive, b: u64 }
         impl P {
             fn zero(mut self) { self.a = 0; }
             fn ok(mut self) { self.a = 3; }
             fn read(self) -> u64 { 10 / self.b }
         }",
    )
    .unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let results = verify_module(&m);
    for (name, expected) in [
        ("P.zero", VerifyStatus::ProofFailed),
        ("P.ok", VerifyStatus::Proven),
        ("P.read", VerifyStatus::Unchecked),
    ] {
        let v = results.iter().find(|r| r.fn_name == name).unwrap();
        assert_eq!(v.status, expected, "{name}: {v:?}");
    }
}

#[test]
fn method_calls_on_refined_struct_fields_preserve_or_reject_predicates() {
    use axiom::smt::{verify_module, VerifyStatus};

    let m = parse_module(
        "module m
         struct P { a: u64, b: u64 }
         type Pair = P where self.a <= self.b;
         struct W { g: Pair, k: u64 }
         impl P {
             fn zero(mut self) { self.b = 0; }
             fn grow(mut self) { self.b = 9; }
             fn slow(mut self) {
                 let mut i: u64 = 0;
                 while i < self.a { i = i + 1; }
                 self.b = i;
             }
         }
         fn bad(mut w: W) { w.g.zero(); }
         fn good(mut w: W) requires { w.g.a < 5 } { w.g.grow(); }
         fn hard(mut w: W) { w.g.slow(); }",
    )
    .unwrap();
    let check = check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let results = verify_module(&m);
    for (name, expected) in [
        ("bad", VerifyStatus::ProofFailed),
        ("good", VerifyStatus::Proven),
        ("hard", VerifyStatus::FallbackSim),
    ] {
        let v = results.iter().find(|r| r.fn_name == name).unwrap();
        assert_eq!(v.status, expected, "{name}: {v:?}");
    }
}

/// A function checks the condition of a type where it has the value. There, a variable with the
/// name `limit` would take the place of the function `limit` that the condition calls.
#[test]
fn a_variable_cannot_hide_a_function_that_a_condition_calls() {
    let items = "type Pct = u64 where self <= limit(0);
        fn limit(x: u64) -> u64 { 100 }
        struct S { limit: u64 }
        enum E { A { x: u64 }, B }
        effect Ask { fn ask(x: u64) -> u64; }";
    let each = "fn each(f: fn(u64) -> u64) -> u64 { f(1) }";
    let mut wrong = Vec::new();
    for function in [
        // The first one was proven, and `f(|y| 5000, 1000)` gave 1000.
        "fn f(NAME: fn(u64) -> u64, p: Pct) -> u64 ensures |r| { r <= 100 } { p }",
        "fn f(mut NAME: u64) -> unit { NAME = 1; }",
        "impl S { fn f(self, NAME: u64) -> u64 { NAME } }",
        "fn f<T>(NAME: T) -> T { NAME } fn g() -> u64 { f(1) }",
        "fn f(x: u64) -> u64 ensures |NAME| { NAME >= 0 } { x }",
        "fn f() -> u64 { let NAME = 5; NAME }",
        "fn f(x: u64) -> u64 { let (NAME, b) = (x, 2); b }",
        "fn f() -> u64 { let mut n = 0; for NAME in 0..3 { n += NAME; } n }",
        "fn f(v: Vec<u64>) -> u64 { let mut n = 0; for NAME in v { n += NAME; } n }",
        "fn f() -> u64 uses { Task } {
             let mut n = 0; par_for NAME in 0..3 reduce(+: n) { n += NAME; } n
         }",
        "fn f(e: E) -> u64 { match e { E.A as NAME => NAME.x, E.B => 0 } }",
        "fn f(o: Option<u64>) -> u64 { match o { Some(NAME) => NAME, None => 0 } }",
        "fn f() -> u64 { each(|NAME| NAME) }",
        "fn f(v: Vec<u64>) -> Vec<u64> { v.map(|NAME| NAME + 1) }",
        "fn f(x: u64) -> u64 { handle Ask.ask(x) with Ask { ask(NAME) => NAME } }",
        "test \"t\" { let NAME = 5; assert(NAME == 5); }",
    ] {
        let errors = |name: &str| {
            let function = function.replace("NAME", name);
            let source = program(&format!("{items}\n{each}\n{function}"));
            let result = check_module(&parse_module(&source).expect(&function));
            let errors = result.diagnostics.into_iter();
            let errors = errors.filter(|d| d.severity == "ERROR");
            let errors = errors.map(|d| (d.code, d.message, d.suggestions));
            errors.collect::<Vec<_>>()
        };
        let expected = (
            "RESERVED_SYMBOL".to_owned(),
            "variable `limit` has the name of a function that the condition of type `Pct` calls"
                .to_owned(),
            vec!["rename the variable `limit`".to_owned()],
        );
        let (hides, renamed) = (errors("limit"), errors("other"));
        if hides != [expected] || !renamed.is_empty() {
            wrong.push(format!("{function}\n  {hides:?}\n  {renamed:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // A field is no variable, and a program can call the function and pass it on. Only the
    // interpreter runs `each`, because a proof does not follow a call of `f`.
    let source = |x: u64| {
        format!(
            "module m\n{items}
             fn f(p: Pct, max: u64) -> u64 {{ if p < max {{ p }} else {{ max }} }}
             fn main() -> u64 {{ let s = new S {{ limit: 3 }}; f({x}, 1000) + s.limit + limit(5) }}"
        )
    };
    engines::agree(&source(100), 203);
    let passes = format!("module m\n{items}\n{each}\nfn main() -> u64 {{ each(limit) }}");
    engines::runs(&passes, &[&["run"]], "100");
    for engine in engines::ALL {
        let (status, out, err) = support::outcome(&source(101), &[], engine);
        assert!(!status.success(), "{engine:?}: {out}{err}");
    }
}

#[test]
fn a_mutable_row_is_written_back_through_an_alias() {
    engines::agree(
        "module m
         type Row = Vec<f64>;
         fn renew(mut r: Row) { r = [3.0, 4.0]; }
         fn main() -> u64 {
             let mut v: Vec<Row> = Vec.new();
             let r: Row = [1.0];
             v.push(r);
             renew(mut v[0]);
             v[0].len()
         }",
        2,
    );
}

#[test]
fn a_local_row_accepts_its_vector_methods() {
    engines::agree(
        "module m
         type Row = Vec<f64>;
         fn main() -> u64 { let r: Row = [1.0]; r.len() }",
        1,
    );
}
