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
             fn f(x: Vec) -> u64 { id(x.len()) }",
            "type I = u64; type Vec = Vec<I>;
             fn id<T>(n:T)->T { n }
             fn f(x: Vec) -> u64 { id(x.len()) }",
            "type Vec = Vec<I>;
             type I = u64;
             struct Box<T> { v: T }
             fn f(x: Vec) -> u64 { x.len() }",
            "type I = u64;
             type Vec = Vec<I>;
             fn f(x: Vec) -> u64 { x.len() }
             fn g() -> u64 { let v: Vec = Vec.new(); f(v) }",
            "type Map = Map<I, I>; type I = u64;",
            "struct Box<T> { v: T }
             type Box__u64 = Box<u64>; fn f(x: Box__u64) -> u64 { x.v }",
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
        assert_cycles(&check_module(&ws.merged), &[(5, "B -> A -> B")]);
    });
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
        fn main() -> u64 { use(g(P<u64 | str> { v: 3 })) }";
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
        fn f(c: Channel<J>) -> u64 { let a = c.recv(); a.v * 10 + a.w }
        fn g(x: Vec<Channel<U>>) -> u64 { 0 }
        fn main() -> u64 {
            let c = Channel<P<u64>>.new(4); c.send(P<u64> { v: 5, w: 6 });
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
             fn f() -> u64 { let h = H { s: 50 }; h.s }",
            "struct H { s: Small }
             fn f() -> u64 { let h = H { s: 5 }; h.s }",
        ),
        (
            "struct H { s: Small }
             fn f() -> u64 { let mut h = H { s: 1 }; h.s = 50; h.s }",
            "struct H { s: Small }
             fn f() -> u64 { let mut h = H { s: 1 }; h.s = 5; h.s }",
        ),
        (
            "table T { c: Small }
             fn f(id: Key<T>) -> u64 uses { T } { T[id].c = 50; T[id].c }",
            "table T { c: Small }
             fn f(id: Key<T>) -> u64 uses { T } { T[id].c = 5; T[id].c }",
        ),
        (
            "struct P { x: u64 }
             impl P { fn m(self: P, k: Small) -> u64 { k } }
             fn f(p: P) -> u64 { p.m(50) }",
            "struct P { x: u64 }
             impl P { fn m(self: P, k: Small) -> u64 { k } }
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
             impl P { fn bad(self: P, mut k: Small) -> u64 { k = 50; 1 } }
             fn f(p: P) -> u64 { let mut a: Small = 1; let z = p.bad(mut a); use_small(a) }",
            VerifyStatus::FallbackSim,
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
         fn plain() -> u64 { let mut p = Plain { a: 1 }; p.a = 2; p.a }",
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
