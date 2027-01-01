use axiom::ast::Module;
use axiom::daemon::AxiomDaemonEngine;
use axiom::inc_jit::IncrementalJitEngine;
use axiom::incremental::{IncrementalCheckReport, IncrementalDb};
use axiom::parser::parse_module;
use axiom::smt::VerifyStatus;
use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

fn test_dir(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("axiom-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    root
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn cli(root: &std::path::Path, cache: &std::path::Path, args: &[&str]) -> String {
    cli_with_exit(root, cache, args, 0)
}

fn cli_with_exit(
    root: &std::path::Path,
    cache: &std::path::Path,
    args: &[&str],
    code: i32,
) -> String {
    use std::process::{Command, Stdio};

    // A concurrent Z3 worker can inherit a pipe writer on macOS and prevent EOF.
    let stdout = root.join("stdout");
    let stderr = root.join("stderr");
    let status = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(root)
        .env("TMPDIR", cache)
        .args(args)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .status()
        .unwrap();
    let stdout = fs::read_to_string(stdout).unwrap();
    let stderr = fs::read_to_string(stderr).unwrap();
    assert_eq!(
        status.code(),
        Some(code),
        "{args:?}: {status}\nstdout: {stdout}\nstderr: {stderr}"
    );
    stdout
}

fn module(source: &str) -> Module {
    let m = parse_module(source).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(!check.has_errors(), "{source}: {:?}", check.diagnostics);
    m
}

fn compare_edit(name: &str, before: &Module, after: &Module, expected: (usize, usize)) {
    macro_rules! compare {
        ($compile:ident) => {{
            let label = format!("{name} {}", stringify!($compile));
            let mut engine = IncrementalJitEngine::new();
            let old = engine.$compile(before).unwrap().expect(&label);
            let warm = engine.$compile(after).unwrap().expect(&label);
            let cold = IncrementalJitEngine::new()
                .$compile(after)
                .unwrap()
                .expect(&label);
            assert_ne!(old.0, cold.0, "edit did not change code: {label}");
            assert_eq!(warm.0, cold.0, "{label}");
            assert_eq!((warm.3, warm.4), expected, "hits and recompiles: {label}");
        }};
    }
    compare!(compile_arm64_incremental);
    compare!(compile_x86_64_incremental);
}

const PROOF: &str = "module m
fn h(x: u64) -> u64 { x + 1 }
fn g(x: u64) -> u64 { h(x) }
fn f(x: u64) -> u64 requires { x <= 100 } ensures |r| { r == x + 1 } { g(x) }
fn main() -> u64 { f(1) }";

fn assert_proof(report: IncrementalCheckReport, status: VerifyStatus) {
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    let f = report
        .verifications
        .iter()
        .find(|v| v.fn_name == "f")
        .unwrap();
    assert_eq!(f.status, status, "{f:?}");
}

#[test]
fn changed_dependencies_match_a_fresh_compile() {
    for (name, source, from, to, counts) in [
        (
            "field type",
            "module m
         struct P { a: u64 }
         fn f(p: P) -> u64 { if p.a > 3 { 1 } else { 0 } }
         fn main() -> u64 { 0 }",
            "a: u64",
            "a: i64",
            (1, 1),
        ),
        (
            "field order",
            "module m
         struct P { a: u64, b: u64 }
         fn f(p: P) -> u64 { p.a }
         fn main() -> u64 { let p = new P { a: 4, b: 7 }; f(p) }",
            "a: u64, b: u64",
            "b: u64, a: u64",
            (0, 2),
        ),
        (
            "return type",
            "module m
         fn g() -> u64 { 0 }
         fn main() -> u64 { if g() > 3 { 1 } else { 0 } }",
            "g() -> u64",
            "g() -> i64",
            (0, 2),
        ),
        (
            "purity",
            "module m
         fn g() -> u64 { 0 }
         fn main() -> u64 { let unused = g(); 7 }",
            "{ 0 }",
            "{ if false { let v: Vec<u64> = []; } 0 }",
            (0, 2),
        ),
        (
            "variant order",
            "module m
         enum E { A, B }
         fn f(e: E) -> u64 { match e { E.A => 1, E.B => 2, } }
         fn main() -> u64 { let e = E.A; f(e) }",
            "A, B",
            "B, A",
            (0, 2),
        ),
        (
            "body in its caller",
            "module m
         enum E { A { n: u64 }, B }
         fn g(x: u64) -> E { if x > 3 { new E.A { n: x } } else { E.B } }
         fn main() -> u64 { match g(5) { E.A as a => a.n, E.B => 1 } }",
            "x > 3",
            "x > 9",
            (0, 2),
        ),
        (
            "constant",
            "module m
         fn n() -> u64 { 11 }
         fn main() -> u64 { comptime(n()) }",
            "11",
            "12",
            (0, 2),
        ),
        (
            "alias",
            "module m
         type S = u64 where self >= 0;
         fn f(x: S) -> u64 { if x -% 1 > 3 { 1 } else { 0 } }
         fn main() -> u64 { f(0) }",
            "S = u64",
            "S = i64",
            (0, 2),
        ),
    ] {
        let prepare = |s: &str| {
            let mut m = module(s);
            axiom::mono::specialize_module(&mut m);
            m
        };
        compare_edit(
            name,
            &prepare(source),
            &prepare(&source.replace(from, to)),
            counts,
        );
    }
}

#[test]
fn unrelated_functions_stay_cached() {
    let source = "module m
        fn bump(x: u64) -> u64 { x + 1 }
        fn main() -> u64 { bump(10) }";
    let before = module(source);
    compare_edit(
        "add",
        &before,
        &module(&format!("{source}\nfn other() -> u64 {{ 8 }}")),
        (2, 1),
    );
    compare_edit(
        "body",
        &before,
        &module(&source.replace("+ 1", "+ 2")),
        (1, 1),
    );
}

#[test]
fn inlining_invalidates_only_affected_callers() {
    let source = "module m
        fn bump(x: u64) -> u64 { let y = x + 1; y ^ x }
        fn early(x: u64) -> u64 { bump(x) }
        fn late(x: u64) -> u64 { bump(x) }
        fn main() -> u64 { early(1) + late(2) }";
    let inline = |s: &str| {
        let mut m = module(s);
        assert!(axiom::ssa::optimize_module_ssa(&mut m).fns_inlined >= 2);
        m
    };
    let before = inline(source);
    compare_edit(
        "inlined body",
        &before,
        &inline(&source.replace("+ 1", "+ 2")),
        (1, 3),
    );
    compare_edit(
        "extra inline",
        &before,
        &inline(&source.replacen("{ bump(x) }", "{ bump(bump(x)) }", 1)),
        (3, 1),
    );
}

#[test]
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn daemon_observes_signedness_edits() {
    use axiom::codegen_arm64::JitValue;
    for source in [
        "module m
         struct P { a: u64 }
         fn f() -> u64 { let p = new P { a: 0 -% 1 }; if p.a > 3 { 1 } else { 0 } }
         fn main() -> u64 { f() }",
        "module m
         struct P { a: u64 }
         fn big(p: P) -> u64 { if p.a > 3 { 1 } else { 0 } }
         fn main() -> u64 { big(new P { a: 0 -% 1 }) }",
        "module m
         fn g(x: u64) -> u64 { x -% 1 }
         fn f() -> u64 { if g(0) > 3 { 1 } else { 0 } }
         fn main() -> u64 { f() }",
    ] {
        let signed = source
            .replace("a: u64", "a: i64")
            .replace("x: u64) -> u64", "x: i64) -> i64");
        let mut daemon = AxiomDaemonEngine::new();
        assert_eq!(
            daemon.run_source(source).unwrap().value,
            JitValue::U64(1),
            "{source}"
        );
        assert_eq!(
            daemon.run_source(&signed).unwrap().value,
            JitValue::U64(0),
            "{signed}"
        );
    }
}

#[test]
fn incremental_check_invalidates_loop_proofs_after_callee_writes_change() {
    for (name, caller, original, changed) in [
        (
            "table",
            "fn f(k: Key<T>) -> u64 uses { T } requires { k < T.len() } ensures |r| { r == 0 } {
                 T[k].v = 0; let mut i = 0;
                 while i < 3 invariant { i <= 3, k < T.len() } decreases { 3 - i } { put(k); i += 1; }
                 T[k].v
             }",
            "table T { v: u64 }\nfn put(k: Key<T>) { }",
            "table T { v: u64 }\nfn put(k: Key<T>) uses { T } { T[k].v = 7; }",
        ),
        (
            "mut",
            "fn f() -> u64 ensures |r| { r == 0 } {
                 let mut x: u64 = 0; let mut i = 0;
                 while i < 3 invariant { i <= 3 } decreases { 3 - i } { put(x); i += 1; }
                 x
             }",
            "fn put(a: u64) { }",
            "fn put(mut a: u64) { a = 7; }",
        ),
    ] {
        let dir = test_dir(&format!("loop-effects-{name}"));
        let path = dir.join("main.ax");
        let check = ["check", "main.ax", "--incremental"];
        fs::write(&path, format!("module m\n{original}\n{caller}")).unwrap();
        let initial = cli_with_exit(&dir, &dir, &check, 0);
        assert!(initial.contains("Proven (SMT_T1)  f "), "{initial}");
        assert!(dir.join(".axiom/proof_cache.tsv").is_file());
        let caller = caller.replace("put(x)", "put(mut x)");
        fs::write(path, format!("module m\n{changed}\n{caller}")).unwrap();
        let updated = cli_with_exit(&dir, &dir, &check, 2);
        fs::remove_dir_all(dir).unwrap();
        assert!(updated.contains("Proof Failed (SMT_T1)  f "), "{updated}");
    }
}

/// The type of an element is the only thing that has an obligation in `f`.
#[test]
fn incremental_check_invalidates_a_proof_after_the_condition_of_an_element_changes() {
    let dir = test_dir("element-condition");
    let check = |limit: u64, code: i32| {
        let source = format!(
            "module m
             type Pct = u64 where self <= {limit};
             fn f(x: u64) -> u64 requires {{ x <= 50 }} {{ let v: Vec<Pct> = [x]; 0 }}"
        );
        fs::write(dir.join("main.ax"), source).unwrap();
        cli_with_exit(&dir, &dir, &["check", "main.ax", "--incremental"], code)
    };
    for hits in [0, 1] {
        let report = check(100, 0);
        assert!(
            report.contains("Proven (SMT_T1)  f (1/1 obligations)"),
            "{report}"
        );
        assert!(report.contains(&format!("Cache hits: {hits} ")), "{report}");
    }
    let report = check(10, 2);
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        report.contains("Proof Failed (SMT_T1)  f (0/1 obligations)"),
        "{report}"
    );
}

#[test]
fn changed_transitive_helper_invalidates_proof() {
    let mut db = IncrementalDb::new();
    let mut daemon = AxiomDaemonEngine::new();
    let changed = PROOF.replacen("x + 1", "x + 2", 1);
    for (source, status) in [
        (PROOF, VerifyStatus::Proven),
        (&changed, VerifyStatus::ProofFailed),
    ] {
        assert_proof(
            daemon.check_source_incremental(source).unwrap(),
            status.clone(),
        );
        assert_proof(db.check_incremental(&module(source)), status);
    }
}

#[test]
fn generic_signed_field_proofs_agree_across_checkers() {
    let mut db = IncrementalDb::new();
    let mut daemon = AxiomDaemonEngine::new();
    for (claim, status) in [
        ("r == 2", VerifyStatus::Proven),
        ("r == 1", VerifyStatus::ProofFailed),
    ] {
        let source = format!(
            "module m
            struct Box<T> {{ v: T }}
            fn f() -> u64 ensures |r| {{ {claim} }} {{
                let b: Box<i64> = new Box<i64> {{ v: 0 }};
                if b.v -% 1 > 3 {{ return 1; }}
                2
            }}
            fn main() -> u64 {{ f() }}"
        );
        let m = module(&source);
        let f = axiom::smt::verify_module(&m)
            .into_iter()
            .find(|v| v.fn_name == "f")
            .unwrap();
        assert_eq!(f.status, status, "{claim}: {f:?}");
        assert_proof(db.check_incremental(&m), status.clone());
        assert_proof(daemon.check_source_incremental(&source).unwrap(), status);
    }
}

#[test]
fn a_proof_does_not_hide_a_second_definition() {
    let mut daemon = AxiomDaemonEngine::new();
    let one = "fn helper() -> u64 { 1 }";
    let two = "fn helper() -> u64 { 2 }";
    for (helpers, duplicate) in [
        (one.to_string(), false),
        (format!("{one} {two}"), true),
        (format!("{two} {one}"), true),
        (one.to_string(), false),
    ] {
        let source = format!(
            "module m
            {helpers}
            fn f() -> u64 ensures |r| {{ r == 1 }} {{ helper() }}
            fn main() -> u64 {{ f() }}"
        );
        let report = daemon.check_source_incremental(&source).unwrap();
        let codes: Vec<_> = report.tier0.diagnostics.iter().map(|d| &d.code).collect();
        if duplicate {
            assert_eq!(codes, ["DUPLICATE_DEFINITION"], "{source}");
        } else {
            assert!(codes.is_empty(), "{source}: {codes:?}");
            assert_proof(report, VerifyStatus::Proven);
        }
    }
}

#[test]
fn proof_cache_bounds_history_and_retains_the_current_module() {
    const FUNCTIONS: usize = 100;
    let version = |value: usize| {
        let mut source = String::from("module m\n");
        for i in 0..FUNCTIONS {
            writeln!(source, "fn f{i}() -> u64 {{ {value} }}").unwrap();
        }
        module(&source)
    };
    let mut db = IncrementalDb::new();
    for i in 0..20 {
        let report = db.check_incremental(&version(i));
        assert_eq!(report.cache_hits, 0, "version {i}");
    }
    let root = test_dir("proof-history");
    db.save_to_dir(&root).unwrap();
    let saved = fs::read_to_string(root.join(".axiom/proof_cache.tsv")).unwrap();
    let entries = saved.lines().skip(1).count();
    let current = version(19);
    let restored = IncrementalDb::load_from_dir(&root).check_incremental(&current);
    fs::remove_dir_all(root).unwrap();
    assert!(
        entries < 2 * FUNCTIONS + 1024 + FUNCTIONS,
        "{entries} entries"
    );
    assert_eq!(db.check_incremental(&current).cache_hits, FUNCTIONS);
    assert_eq!(restored.cache_hits, FUNCTIONS);
}

#[test]
fn mixed_cache_misses_keep_source_order_and_refinement_checks() {
    use VerifyStatus::{ProofFailed, Proven, Unchecked};
    let m = module(
        "module cachemix
        type Plain = u64;
        type Port = u64 where self > 0;
        fn plain(x: Plain) -> Plain { x }
        fn port(p: Port) -> Port { p }
        fn base() -> u64 { 7 }
        fn reject() -> u64 { port(0) }
        fn last() -> u64 { 8 }",
    );
    let expected = [
        ("plain", Unchecked),
        ("port", Proven),
        ("base", Unchecked),
        ("reject", ProofFailed),
        ("last", Unchecked),
    ];
    let check = |results: &[axiom::smt::FnVerification]| {
        let actual: Vec<_> = results
            .iter()
            .map(|v| (v.fn_name.as_str(), v.status.clone()))
            .collect();
        assert_eq!(actual, expected);
        assert!(results[3].counterexample.is_some());
    };
    check(&axiom::smt::verify_module(&m));
    let mut db = IncrementalDb::new();
    for counts in [(0, 2), (4, 1)] {
        let report = db.check_incremental(&m);
        assert_eq!((report.cache_hits, report.z3_invocations), counts);
        check(&report.verifications);
    }
}

#[test]
fn fallback_simulation_is_never_cached() {
    let m = module("module m\nfn f(x: f64) -> f64 ensures |r| { r == x } { x % 2.0 }");
    let mut db = IncrementalDb::new();
    assert_proof(db.check_incremental(&m), VerifyStatus::FallbackSim);
    let root = test_dir("proof-fallback");
    db.save_to_dir(&root).unwrap();
    let saved = fs::read_to_string(root.join(".axiom/proof_cache.tsv")).unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(
        !saved.lines().any(|line| line.starts_with("f\t")),
        "{saved}"
    );
    let next = db.check_incremental(&m);
    assert_eq!(next.cache_hits, 0);
    assert_proof(next, VerifyStatus::FallbackSim);
}

#[test]
fn proof_cache_is_bound_to_the_compiler_build() {
    let root = test_dir("proof-build");
    let m = module(PROOF);
    let mut db = IncrementalDb::new();
    assert_proof(db.check_incremental(&m), VerifyStatus::Proven);
    db.save_to_dir(&root).unwrap();
    let same = IncrementalDb::load_from_dir(&root).check_incremental(&m);
    let path = root.join(".axiom/proof_cache.tsv");
    let saved = fs::read_to_string(&path).unwrap();
    let (_, entries) = saved.split_once('\n').unwrap();
    fs::write(path, format!("axiom-proof-cache\tother-build\n{entries}")).unwrap();
    let other = IncrementalDb::load_from_dir(&root).check_incremental(&m);
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(same.cache_hits, 4);
    assert_eq!(other.cache_hits, 0);
    assert_proof(other, VerifyStatus::Proven);
}

#[test]
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn fast_output_is_independent_of_a_warm_jit_cache() {
    let root = test_dir("fast-after-jit");
    fs::write(
        root.join("main.ax"),
        "module demo
        fn empty(v: Vec<u64>) -> u64 { 9 }
        fn read(v: Vec<u64>) -> u64 { v.len() }
        fn main() -> u64 { 5 }",
    )
    .unwrap();
    let cold = root.join("cold");
    let warm = root.join("warm");
    fs::create_dir(&cold).unwrap();
    fs::create_dir(&warm).unwrap();
    let build = ["build", "main.ax", "--fast", "-o", "./program"];
    let program = root.join("program");
    cli(&root, &cold, &build);
    let before = fs::read(&program).unwrap();
    fs::remove_file(&program).unwrap();
    cli(&root, &warm, &["run", "main.ax", "--jit"]);
    cli(&root, &warm, &build);
    let after = fs::read(&program).unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(
        before == after,
        "--fast output changed after JIT compilation"
    );
}

#[test]
fn each_run_gives_the_same_code() {
    let root = test_dir("same-code");
    // The optimiser removes the capacity check of both pushes.
    let source = "module gather
        fn main() -> u64 {
            let n: u64 = 64;
            let mut v: Vec<u64> = Vec<u64>.with_capacity(n);
            let mut x: Vec<u64> = Vec<u64>.with_capacity(n);
            let mut i: u64 = 0;
            while i < n { v.push(i *% 3); x.push(i *% 5); i += 1; }
            v[7] + x[9]
        }";
    fs::write(root.join("main.ax"), source).unwrap();
    // Each process has its own order of the hash maps.
    let compile = || {
        let ssa = cli_with_exit(&root, &root, &["build", "main.ax", "--emit-ssa"], 0);
        let llvm = ["build", "main.ax", "--emit-llvm", "-o", "app"];
        cli_with_exit(&root, &root, &llvm, 0);
        (ssa, fs::read_to_string(root.join("app.ll")).unwrap())
    };
    let first = compile();
    for _ in 1..8 {
        assert_eq!(compile(), first);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn register_pressure_has_deterministic_codegen() {
    let (_, source) = axiom::diff_fuzz::generate_stress_program(0, 42);
    let m = module(&source);
    let compile = || {
        let mut engine = IncrementalJitEngine::new();
        let arm = engine.compile_arm64_incremental(&m).unwrap().unwrap();
        let x86 = engine.compile_x86_64_incremental(&m).unwrap().unwrap();
        let ir = axiom::codegen_llvm::emit_llvm_ir(&m, &Default::default())
            .unwrap()
            .0;
        (arm.0, x86.0, ir)
    };
    assert_eq!(compile(), compile());
}

#[test]
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn cold_jits_compile_four_thousand_functions_within_thirty_seconds() {
    use std::time::{Duration, Instant};

    // In a debug build a linear JIT takes 2s here and 5s on CI, and a quadratic one takes 80s.
    const LIMIT: Duration = Duration::from_secs(30);
    const EXPECTED: u64 = 274_387_934_219;
    let mut source = String::from("module bench\n");
    for i in 0..4000 {
        let tail = if i % 80 == 0 {
            format!("f{}(s, y)", i + 1)
        } else {
            "s".to_owned()
        };
        writeln!(
            source,
            "fn f{i}(x: u64, y: u64) -> u64 {{
    let a = x *% {} +% y;
    let b = a ^ (x >> 7);
    let mut s: u64 = b;
    if a > b {{ s +%= {i}; }} else {{ s ^= y; }}
    {tail}
}}",
            2 * i + 3
        )
        .unwrap();
    }
    source.push_str("fn main() -> u64 {\n    let mut t: u64 = 1;\n");
    for i in (0..4000).step_by(80) {
        writeln!(source, "    t ^= f{i}({i}, 7);").unwrap();
    }
    source.push_str("    t\n}\n");

    let root = test_dir("cold-jit");
    fs::write(root.join("main.ax"), &source).unwrap();
    let start = Instant::now();
    let stdout = cli(&root, &root, &["run", "main.ax", "--jit"]);
    let full = start.elapsed();
    fs::remove_dir_all(root).unwrap();
    assert!(
        stdout.contains("JIT") && stdout.trim_end().ends_with(&format!("=> {EXPECTED}")),
        "{stdout}"
    );

    let start = Instant::now();
    let result = IncrementalJitEngine::new()
        .run_incremental(&module(&source))
        .unwrap();
    let incremental = start.elapsed();
    assert_eq!(result.recompiled_fns, 4001);
    assert_eq!(result.value, axiom::codegen_arm64::JitValue::U64(EXPECTED));
    eprintln!("Cold JITs: full {full:?}, incremental {incremental:?}");
    assert!(full < LIMIT, "full JIT took {full:?}");
    assert!(incremental < LIMIT, "incremental JIT took {incremental:?}");
}

#[test]
fn impurity_propagates_to_the_entire_call_chain() {
    let mut source = String::from("module chain\nfn main() -> u64 { let unused = f0(); 7 }\n");
    for i in 0..128 {
        writeln!(source, "fn f{i}() -> u64 {{ f{}() }}", i + 1).unwrap();
    }
    source.push_str("fn f128() -> u64 { 0 }");
    // Only the purity analysis sees the allocation. SSA removes the unreachable branch.
    let impure = module(&source.replace("{ 0 }", "{ if false { let v: Vec<u64> = []; } 0 }"));
    compare_edit("purity chain", &module(&source), &impure, (0, 130));
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    assert_eq!(
        IncrementalJitEngine::new()
            .run_incremental(&impure)
            .unwrap()
            .value,
        axiom::codegen_arm64::JitValue::U64(7)
    );
}

#[test]
fn full_ssa_struct_impl_incremental_jit_and_x86_fn_cache_hit() {
    let before = module(
        r#"module full_inc
struct Meter { base: u64, step: u64 }
impl Meter {
    fn run(self, n: u64) -> u64 {
        let mut s: u64 = self.base;
        let mut i: u64 = 0;
        while i < n {
            s = s + self.step + i;
            i += 1;
        }
        s
    }
}
fn helper_a(x: u64) -> u64 {
    let m = new Meter { base: x, step: 2 };
    m.run(5)
}
fn helper_b(x: u64) -> u64 {
    let m = new Meter { base: x, step: 3 };
    m.run(4)
}
fn main() -> u64 {
    helper_a(10) + helper_b(20)
}
"#,
    );
    let after = module(
        r#"module full_inc
struct Meter { base: u64, step: u64 }
impl Meter {
    fn run(self, n: u64) -> u64 {
        let mut s: u64 = self.base;
        let mut i: u64 = 0;
        while i < n {
            s = s + self.step + i;
            i += 1;
        }
        s
    }
}
fn helper_a(x: u64) -> u64 {
    let m = new Meter { base: x, step: 2 };
    m.run(5)
}
fn helper_b(x: u64) -> u64 {
    let m = new Meter { base: x, step: 7 };
    m.run(4)
}
fn main() -> u64 {
    helper_a(10) + helper_b(20)
}
"#,
    );
    // 4 specialized functions: Meter__run, helper_a, helper_b, main.
    // Editing only `helper_b` keeps 3 functions cached and recompiles only 1, bit-for-bit equal to cold!
    compare_edit("full-ssa struct impl", &before, &after, (3, 1));

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let mut engine = IncrementalJitEngine::new();
        let r1 = engine.run_incremental(&before).unwrap();
        // helper_a(10) = 10 + 5*2 + 10 = 30; helper_b(20) = 20 + 4*3 + 6 = 38 => 68
        assert_eq!(r1.value, axiom::codegen_arm64::JitValue::U64(68));
        assert_eq!(r1.recompiled_fns, 4);
        let r2 = engine.run_incremental(&after).unwrap();
        // helper_a(10) = 30; helper_b(20) = 20 + 4*7 + 6 = 54 => 84
        assert_eq!(r2.value, axiom::codegen_arm64::JitValue::U64(84));
        assert_eq!(r2.cache_hits, 3);
        assert_eq!(r2.recompiled_fns, 1);
    }

    // Verify persistent x86_64 fn_cache hits on repeated compilation.
    let _c1 = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&after).unwrap();
    let c2 = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&after).unwrap();
    assert!(
        c2.fn_cache_hits >= 4,
        "expected >= 4 x86_64 fn_cache hits on warm compile, got {}",
        c2.fn_cache_hits
    );
}

#[test]
fn full_ssa_jit_fn_cache_persists_strings_and_runtime_calls_across_engines() {
    let m = module(
        r#"module full_ssa_disk_cache
fn score_payload(n: u64) -> u64 {
    let mut v: Vec<u64> = [];
    let mut i: u64 = 0;
    while i < n {
        v.push(i + 1);
        i += 1;
    }
    let label: str = "axiom-disk-cached";
    let mut mp: Map<str, u64> = Map<str, u64>.new();
    mp[label] = v.wrapping_sum();
    mp.get_or(label, 0) + label.len()
}
fn main() -> u64 {
    score_payload(10)
}
"#,
    );

    // 1. Both ARM64 and x86_64 Full-SSA JIT functions with `ConstStr` + runtime calls
    //    must hit the relocatable disk `fn_cache` on the 2nd compile!
    let _a1 = axiom::codegen_arm64::compile_to_arm64_jit_words(&m).unwrap();
    let a2 = axiom::codegen_arm64::compile_to_arm64_jit_words(&m).unwrap();
    assert!(
        a2.fn_cache_hits >= 2,
        "expected ARM64 Full-SSA JIT fn_cache hits for ConstStr + Vec/Map/Str calls, got {}",
        a2.fn_cache_hits
    );
    let _x1 = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
    let x2 = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
    assert!(
        x2.fn_cache_hits >= 2,
        "expected x86_64 Full-SSA JIT fn_cache hits for ConstStr + Vec/Map/Str calls, got {}",
        x2.fn_cache_hits
    );

    // 2. A fresh cold `IncrementalJitEngine` must relocate & execute the disk-cached Full-SSA code!
    //    sum(1..=10)=55 + len("axiom-disk-cached")=17 => 72
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let mut eng = IncrementalJitEngine::new();
        let res = eng.run_incremental(&m).unwrap();
        assert_eq!(res.value, axiom::codegen_arm64::JitValue::U64(72));
    }
}

#[test]
#[cfg(unix)]
fn a_daemon_changes_nothing_that_other_threads_create() {
    use std::os::unix::fs::PermissionsExt;
    let root = test_dir("daemon-rights");
    let rights = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode();
    let expected = rights(&root);
    let nowhere = root.join("missing").join("axiomd.sock");
    let daemon = std::thread::spawn(move || {
        for _ in 0..20_000 {
            let mut server = AxiomDaemonEngine::new();
            assert!(server.serve_unix_socket(&nowhere).is_err());
        }
    });
    let mut wrong = Vec::new();
    while !daemon.is_finished() {
        let folder = root.join("folder");
        fs::create_dir(&folder).unwrap();
        wrong.extend(Some(rights(&folder)).filter(|found| *found != expected));
        fs::remove_dir(&folder).unwrap();
    }
    daemon.join().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(wrong.is_empty(), "{} folders: {:o}", wrong.len(), wrong[0]);
}

#[test]
fn axiomd_shared_incremental_db_and_cli_incremental_check_test() {
    let src = r#"module daemon_inc_demo
fn double_safe(x: u64) -> u64
    requires { x < 10000 }
    ensures |r| { r == x * 2 }
{
    x + x
}
fn main() -> u64 { double_safe(21) }
test "double_safe works" {
    assert(double_safe(15) == 30);
}
test "double_safe zero" {
    assert(double_safe(0) == 0);
}
"#;
    let root = test_dir("daemon-inc-cli");
    let file = root.join("main.ax");
    fs::write(&file, src).unwrap();

    // 1. In-process AxiomDaemonEngine: 1st check proves via Z3, 2nd check & test hit warm IncrementalDb!
    let mut daemon = AxiomDaemonEngine::new();
    let (r1, sd1) = daemon.handle_request_line(&format!(
        "{{\"cmd\":\"check\",\"path\":{}}}",
        axiom::util::json::esc(&file.to_string_lossy())
    ));
    assert!(
        !sd1 && r1.contains("\"ok\":true") && r1.contains("\"proven\":1"),
        "{r1}"
    );
    let (r2, _) = daemon.handle_request_line(&format!(
        "{{\"cmd\":\"check\",\"path\":{}}}",
        axiom::util::json::esc(&file.to_string_lossy())
    ));
    assert!(
        r2.contains("\"ok\":true")
            && r2.contains("\"z3_invocations\":0")
            && r2.contains("\"z3_cache_hits\":2"),
        "expected warm daemon check cache hit: {r2}"
    );
    let (rt, _) = daemon.handle_request_line(&format!(
        "{{\"cmd\":\"test\",\"path\":{}}}",
        axiom::util::json::esc(&file.to_string_lossy())
    ));
    assert!(
        rt.contains("\"ok\":true")
            && rt.contains("\"passed\":2")
            && rt.contains("\"z3_invocations\":0"),
        "expected warm daemon test run with 0 Z3 invocations: {rt}"
    );
    let (st, _) = daemon.handle_request_line(r#"{"cmd":"stats"}"#);
    assert!(st.contains("\"verify_cache_entries\":2"), "{st}");

    // 2. Live Unix socket roundtrip with `try_query_daemon`!
    #[cfg(unix)]
    {
        let sock = root.join("axiomd.sock");
        let sock_bg = sock.clone();
        let cache_bg = root.clone();
        let handle = std::thread::spawn(move || {
            let mut srv = AxiomDaemonEngine::new();
            srv.load_cache_from_dir(&cache_bg);
            let _ = srv.serve_unix_socket(&sock_bg);
            let _ = srv.save_cache_to_dir(&cache_bg);
        });
        for _ in 0..50 {
            if sock.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let req = format!(
            "{{\"cmd\":\"check\",\"path\":{}}}",
            axiom::util::json::esc(&file.to_string_lossy())
        );
        let q1 = axiom::daemon::try_query_daemon(&sock, &req).expect("daemon check 1");
        assert!(q1.contains("\"ok\":true"), "{q1}");
        let q2 = axiom::daemon::try_query_daemon(&sock, &req).expect("daemon check 2");
        assert!(q2.contains("\"z3_invocations\":0"), "{q2}");
        let _ = axiom::daemon::try_query_daemon(&sock, r#"{"cmd":"shutdown"}"#);
        let _ = handle.join();
    }

    // 3. CLI `axiom check --incremental --json` & `axiom test --incremental --jit` reuse `.axiom/proof_cache.tsv`!
    let bin = env!("CARGO_BIN_EXE_axiom");
    let chk = std::process::Command::new(bin)
        .args(["check", file.to_str().unwrap(), "--incremental", "--json"])
        .output()
        .unwrap();
    assert!(chk.status.success(), "{:?}", chk);
    let chk_out = String::from_utf8_lossy(&chk.stdout);
    assert!(
        chk_out.contains("\"ok\":true") && chk_out.contains("\"z3_invocations\":0"),
        "CLI incremental check should reuse saved proof_cache.tsv: {chk_out}"
    );
    let tst = std::process::Command::new(bin)
        .args(["test", file.to_str().unwrap(), "--incremental", "--jit"])
        .output()
        .unwrap();
    assert!(tst.status.success(), "{:?}", tst);
    let tst_out = String::from_utf8_lossy(&tst.stdout);
    assert!(
        tst_out.contains("2 passed; 0 failed") && tst_out.contains("runs: 0"),
        "CLI incremental --jit test should pass both tests with 0 Z3 runs: {tst_out}"
    );

    let _ = fs::remove_dir_all(&root);
}

fn cli_isolated(root: &std::path::Path, args: &[&str], code: i32) -> String {
    use std::process::{Command, Stdio};

    let home = root.join("home");
    let state = root.join("state");
    let tmp = root.join("tmp");
    for d in [&home, &state, &tmp] {
        fs::create_dir_all(d).unwrap();
    }
    let stdout = root.join("stdout");
    let stderr = root.join("stderr");
    let status = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(root)
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &state)
        .env("TMPDIR", &tmp)
        .args(args)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .status()
        .unwrap();
    let stdout = fs::read_to_string(&stdout).unwrap();
    let stderr = fs::read_to_string(&stderr).unwrap();
    assert_eq!(
        status.code(),
        Some(code),
        "{args:?}: {status}\nstdout: {stdout}\nstderr: {stderr}"
    );
    stdout
}

#[test]
fn edited_or_forged_proof_cache_is_ignored_while_untouched_cache_hits() {
    let root = test_dir("proof-cache-seal");
    let file = root.join("main.ax");
    let cache = root.join(".axiom/proof_cache.tsv");

    fs::write(
        &file,
        "module m\nfn f(x: u64) -> u64 requires { x < 10 } ensures |r| { r == x + 1 } { x + 1 }\n",
    )
    .unwrap();
    let first = cli_isolated(&root, &["check", "main.ax", "--incremental", "--json"], 0);
    assert!(first.contains("\"z3_invocations\":1"), "{first}");
    let second = cli_isolated(&root, &["check", "main.ax", "--incremental", "--json"], 0);
    assert!(
        second.contains("\"z3_cache_hits\":1") && second.contains("\"z3_invocations\":0"),
        "{second}"
    );

    fs::write(&file, "module m\nfn f(x: u64) -> u64 { x }\n").unwrap();
    cli_isolated(&root, &["check", "main.ax", "--json"], 0);
    let raw = fs::read_to_string(&cache).unwrap();
    let header = raw.lines().next().unwrap().to_string();
    let edited = raw.replace("\tUNCHECKED\t0\t0", "\tPROVEN\t1\t1");
    assert_ne!(raw, edited);
    fs::write(&cache, edited).unwrap();
    let after_edit: serde_json::Value =
        serde_json::from_str(&cli_isolated(&root, &["check", "main.ax", "--json"], 0)).unwrap();
    assert_eq!(
        after_edit["tier1_verifications"][0]["status"], "UNCHECKED",
        "{after_edit}"
    );

    let bad_src = "module m\nfn f(x: u64) -> u64 ensures |r| { r == 0 } { x }\n";
    let bad_rep = IncrementalDb::new().check_incremental(&module(bad_src));
    let full = &bad_rep.full_hashes["f"];
    let spec = &bad_rep.spec_hashes["f"];
    fs::write(&file, bad_src).unwrap();
    for forged in [
        format!("{header}\nf\t{full}\t{spec}\tPROVEN\t1\t1\n"),
        format!(
            "{header}\n{}\nf\t{full}\t{spec}\tPROVEN\t1\t1\n",
            "0".repeat(64)
        ),
    ] {
        fs::write(&cache, forged).unwrap();
        let out: serde_json::Value =
            serde_json::from_str(&cli_isolated(&root, &["check", "main.ax", "--json"], 2)).unwrap();
        assert_eq!(out["status"], "PROOF_FAILED", "{out}");
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn decreases_cache_invalidates_when_callee_body_changes() {
    let before = "module m
        fn g(n: u64) -> u64 requires { n <= 100 } ensures |r| { r <= 100 } { n }
        fn f(n: u64) -> u64 requires { n <= 100 } ensures |r| { r <= 100 } decreases { n } {
            if n == 0 { 0 } else { g(n) }
        }
        fn main() -> u64 { f(5) }";
    let after = before.replace("{ n }", "{ f(n) }");

    let mut db = IncrementalDb::new();
    assert_proof(db.check_incremental(&module(before)), VerifyStatus::Proven);
    let warm = db.check_incremental(&module(&after));
    let cold = IncrementalDb::new().check_incremental(&module(&after));
    let status = |rep: &IncrementalCheckReport| {
        rep.verifications
            .iter()
            .find(|v| v.fn_name == "f")
            .unwrap()
            .status
            .clone()
    };
    assert_eq!(status(&cold), VerifyStatus::FallbackSim);
    assert_eq!(status(&warm), status(&cold));

    let warm_root = test_dir("decreases-warm");
    let cold_root = test_dir("decreases-cold");
    fs::write(warm_root.join("main.ax"), before).unwrap();
    cli_isolated(&warm_root, &["check", "main.ax", "--json"], 0);
    fs::write(warm_root.join("main.ax"), &after).unwrap();
    let warm_out: serde_json::Value = serde_json::from_str(&cli_isolated(
        &warm_root,
        &["check", "main.ax", "--json"],
        2,
    ))
    .unwrap();
    fs::write(cold_root.join("main.ax"), &after).unwrap();
    let cold_out: serde_json::Value = serde_json::from_str(&cli_isolated(
        &cold_root,
        &["check", "main.ax", "--json"],
        2,
    ))
    .unwrap();
    assert_eq!(warm_out["status"], "FALLBACK_SIM", "{warm_out}");
    assert_eq!(cold_out["status"], "FALLBACK_SIM", "{cold_out}");

    let _ = fs::remove_dir_all(&warm_root);
    let _ = fs::remove_dir_all(&cold_root);
}

#[test]
fn proof_cache_invalidates_unchecked_fn_when_refined_field_name_is_added() {
    let v1 = "module m
struct Plain { val: u64 }
fn bad() -> u64 { let mut p = new Plain { val: 1 }; p.val = 1 - 2; p.val }
";
    let v2 = format!("{v1}type Pos = u64 where self > 0;\nstruct Guarded {{ val: Pos }}\n");

    let warm_root = test_dir("refined-field-warm");
    let cold_root = test_dir("refined-field-cold");

    fs::write(warm_root.join("main.ax"), v1).unwrap();
    let first: serde_json::Value = serde_json::from_str(&cli_isolated(
        &warm_root,
        &["check", "main.ax", "--json"],
        0,
    ))
    .unwrap();
    assert_eq!(first["tier1_verifications"][0]["status"], "UNCHECKED");

    fs::write(warm_root.join("main.ax"), &v2).unwrap();
    let warm: serde_json::Value = serde_json::from_str(&cli_isolated(
        &warm_root,
        &["check", "main.ax", "--json"],
        2,
    ))
    .unwrap();
    fs::write(cold_root.join("main.ax"), &v2).unwrap();
    let cold: serde_json::Value = serde_json::from_str(&cli_isolated(
        &cold_root,
        &["check", "main.ax", "--json"],
        2,
    ))
    .unwrap();
    assert_eq!(warm["tier1_verifications"][0]["status"], "PROOF_FAILED");
    assert_eq!(cold["tier1_verifications"][0]["status"], "PROOF_FAILED");

    let _ = fs::remove_dir_all(&warm_root);
    let _ = fs::remove_dir_all(&cold_root);
}

#[cfg(unix)]
#[test]
fn unchanged_cli_checks_keep_the_proof_cache_file() {
    use std::os::unix::fs::MetadataExt;
    let root = test_dir("unchanged-proof-file");
    let input = root.join("main.ax");
    let cache = root.join(".axiom/proof_cache.tsv");
    let check = || {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&root)
            .env("AXIOM_PROOF_CACHE_DIR", &root)
            .args(["check", "main.ax", "--incremental"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        fs::metadata(&cache).unwrap().ino()
    };
    fs::write(&input, "module m\nfn main() -> u64 { 13 }").unwrap();
    let first = check();
    assert_eq!(check(), first);
    fs::write(&input, "module m\nfn main() -> u64 { 14 }").unwrap();
    let changed = check();
    assert_ne!(changed, first);
    assert_eq!(check(), changed);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn linked_build_keeps_completed_direct_helpers_across_edits() {
    let root = test_dir("linked-helpers");
    let build = ["build", "main.ax", "--fast", "-o", "./program", "--run"];
    for count in [3, 40] {
        let cache = root.join(format!("cache{count}"));
        fs::create_dir(&cache).unwrap();
        let mut previous = None;
        for delta in [0, 0, 7] {
            let mut src = String::from("module helpers\n");
            for i in 0..count {
                let amount = if i == 0 { delta } else { i };
                writeln!(src, "fn h{i}(x:u64) -> u64 {{ x +% {amount} }}").unwrap();
            }
            src.push_str("fn main() -> u64 { let mut x=1;\n");
            for i in 0..count {
                writeln!(src, "x=h{i}(x);").unwrap();
            }
            src.push_str("let mut v: Vec<u64>=[]; v.push(x); v[0] }");
            fs::write(root.join("main.ax"), src).unwrap();
            let out = cli_with_exit(&root, &cache, &build, 0);
            assert!(
                out.contains("built-in linker")
                    && out
                        .trim()
                        .ends_with(&format!(" {}", 1 + count * (count - 1) / 2 + delta)),
                "{out}"
            );
            let image = fs::read(root.join("program")).unwrap();
            if let Some(old) = previous {
                assert_eq!(old == image, delta == 0);
                #[cfg(target_os = "macos")]
                assert!(out.contains(&format!("fn-cache hits: {count}\n")), "{out}");
            }
            previous = Some(image);
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_proof_depends_on_bodies_outside_the_caller() {
    let bound = "trait P { fn put(self) -> u64; }
        struct S { a: u64 }
        impl P for S { fn put(self) -> u64 { self.a } }
        fn f<X: P>(x: X) -> u64 ensures |r| { r <= 100 } {
            let v = x.put(); if v > 100 { 100 } else { v }
        }
        fn main() -> u64 { f(new S { a: 500 }) }";
    for (name, source, before, after) in [
        (
            "take",
            "fn g(take x: u64) -> u64 ensures |r| { r == x } { x }
             fn f() -> u64 ensures |r| { r == 1 } { g(take 1) }",
            "{ x }",
            "{ x = 0; x }",
        ),
        (
            "clause",
            "fn d() -> bool ensures |r| { r } { true }
             fn f() -> u64 ensures |r| { d(), r == 1 } { 1 }",
            "{ true }",
            "{ while false { } true }",
        ),
        (
            "unrelated-drop",
            "struct D { a: u64 }
             fn f<X>(take x: X) -> u64 ensures |r| { r == 1 } { 1 }",
            "struct D { a: u64 }",
            "struct D { a: u64 }
             impl Drop for D { fn drop(self) { 1 / self.a; } }",
        ),
        ("impl", bound, "{ self.a }", "{ self.a + 1 }"),
        (
            "second-impl",
            bound,
            "struct S",
            "struct R { a: u64 }
             impl P for R { fn put(self) -> u64 { self.a * 2 } }
             struct S",
        ),
    ] {
        for incremental in [false, true] {
            let root = test_dir(&format!("proof-body-{name}-{incremental}"));
            let mut args = vec!["check", "main.ax", "--json"];
            if incremental {
                args.push("--incremental");
            }
            let check = |program: &str, exit| {
                fs::write(root.join("main.ax"), format!("module m\n{program}")).unwrap();
                let output = cli_isolated(&root, &args, exit);
                serde_json::from_str::<serde_json::Value>(&output).unwrap()
            };
            // A stale proof would still be rechecked, even if a run then refuted it.
            let rechecked = |report: &serde_json::Value| {
                report["proof_rechecks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["fn"] == "f")
            };
            let first = check(source, 0);
            assert!(rechecked(&first), "{first}");
            assert!(root.join(".axiom/proof_cache.tsv").is_file());
            let updated = check(&source.replace(before, after), 2);
            fs::remove_dir_all(root).unwrap();
            assert!(!rechecked(&updated), "{name}: {updated}");
            assert_eq!(
                updated["proof_coverage"]["proof_failed"].as_u64().unwrap()
                    + updated["proof_coverage"]["fallback_sim"].as_u64().unwrap(),
                1,
                "{updated}"
            );
        }
    }
}

#[test]
fn alpha_renaming_reuses_z3_proofs_jit_code_and_csg_hashes() {
    let before_src = "module m
        fn helper(x: u64) -> u64 requires { x < 1000 } ensures |r| { r == x + 1 } {
            let step = x + 1;
            step
        }
        fn main() -> u64 ensures |out| { out == 42 } {
            let base = 41;
            helper(base)
        }";
    let after_src = "module m
        fn helper(value: u64) -> u64 requires { value < 1000 } ensures |res| { res == value + 1 } {
            let next_value = value + 1;
            next_value
        }
        fn main() -> u64 ensures |answer| { answer == 42 } {
            let input = 41;
            helper(input)
        }";
    let before = module(before_src);
    let after = module(after_src);

    // 1. Z3 proof cache: 100% cache hits, 0 Z3 invocations across parameter/local/binder renames!
    let mut db = IncrementalDb::new();
    let first = db.check_incremental(&before);
    assert!(!first.tier0.has_errors(), "{:?}", first.tier0.diagnostics);
    assert!(first.z3_invocations >= 2);
    assert!(
        first
            .verifications
            .iter()
            .all(|v| v.status == VerifyStatus::Proven),
        "{:?}",
        first.verifications
    );
    let second = db.check_incremental(&after);
    assert_eq!(second.z3_invocations, 0, "expected 0 Z3 calls on α-rename");
    assert_eq!(
        second.cache_hits, 2,
        "expected 2 proof cache hits on α-rename"
    );

    // 2. CSG hashes remain identical across α-renaming!
    let g1 = axiom::csg::SemanticGraph::build(&before);
    let g2 = axiom::csg::SemanticGraph::build(&after);
    assert_eq!(g1.nodes["helper"].hash, g2.nodes["helper"].hash);
    assert_eq!(g1.nodes["main"].hash, g2.nodes["main"].hash);

    // 3. Incremental ARM64 & x86_64 JIT codegen: 100% hits, 0 recompiles!
    let mut a64 = IncrementalJitEngine::new();
    let _ = a64.compile_arm64_incremental(&before).unwrap().unwrap();
    let warm_a64 = a64.compile_arm64_incremental(&after).unwrap().unwrap();
    assert_eq!(
        (warm_a64.3, warm_a64.4),
        (2, 0),
        "expected 2 ARM64 JIT hits and 0 recompiles"
    );

    let mut x64 = IncrementalJitEngine::new();
    let _ = x64.compile_x86_64_incremental(&before).unwrap().unwrap();
    let warm_x64 = x64.compile_x86_64_incremental(&after).unwrap().unwrap();
    assert_eq!(
        (warm_x64.3, warm_x64.4),
        (2, 0),
        "expected 2 x86_64 JIT hits and 0 recompiles"
    );
}

#[test]
fn pure_test_and_doctest_cache_respects_alpha_equivalence_effects_and_seal() {
    let root = test_dir("unison-test-cache");
    let file = root.join("main.ax");
    let report = root.join("report.json");
    let site = root.join("site");

    let src_v1 = r#"module cached_tests
/// ```axiom
/// assert_eq(add(2, 3), 5);
/// ```
pub fn add(x: u64, y: u64) -> u64 requires { x < 1000, y < 1000 } {
    let s = x + y;
    s
}
pub fn double(n: u64) -> u64 requires { n < 1000 } { n + n }
fn noisy() -> u64 uses { Console } {
    Console.print("side-effect");
    7
}
test "pure add" { assert_eq(add(10, 20), 30); }
test "pure double" { assert_eq(double(6), 12); }
test "effectful console" { assert_eq(noisy(), 7); }
"#;
    fs::write(&file, src_v1).unwrap();

    // 1. Cold incremental test run: 0 cached, writes sealed `.axiom/test_cache.tsv`.
    let out1 = cli_isolated(
        &root,
        &[
            "test",
            file.to_str().unwrap(),
            "--incremental",
            "--json",
            report.to_str().unwrap(),
        ],
        0,
    );
    assert!(out1.contains("3 passed; 0 failed"), "{out1}");
    let j1: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(j1["passed"], 3);
    assert_eq!(j1["cached"], 0);

    // 2. Warm incremental test run: both pure tests hit cache, Console test NEVER cached!
    let out2 = cli_isolated(
        &root,
        &[
            "test",
            file.to_str().unwrap(),
            "--incremental",
            "--json",
            report.to_str().unwrap(),
        ],
        0,
    );
    assert!(out2.contains("[CACHED]"), "{out2}");
    assert!(out2.contains("2 cached"), "{out2}");
    let j2: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(j2["cached"], 2, "{j2}");
    assert_eq!(j2["tests"][0]["cached"], true);
    assert_eq!(j2["tests"][1]["cached"], true);
    assert_eq!(j2["tests"][2]["cached"], false);

    // 3. α-renaming `add`'s parameters & local preserves cache hit for ALL pure tests!
    let src_alpha = src_v1
        .replace(
            "pub fn add(x: u64, y: u64) -> u64 requires { x < 1000, y < 1000 } {\n    let s = x + y;\n    s\n}",
            "pub fn add(lhs: u64, rhs: u64) -> u64 requires { lhs < 1000, rhs < 1000 } {\n    let total = lhs + rhs;\n    total\n}",
        );
    fs::write(&file, &src_alpha).unwrap();
    let out3 = cli_isolated(
        &root,
        &[
            "test",
            file.to_str().unwrap(),
            "--incremental",
            "--json",
            report.to_str().unwrap(),
        ],
        0,
    );
    assert!(out3.contains("2 cached"), "{out3}");
    let j3: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(j3["cached"], 2, "{j3}");

    // 4. Changing `add`'s body invalidates ONLY `pure add`; `pure double` stays cached!
    let src_edit = src_alpha.replace("lhs + rhs", "lhs + rhs + 0");
    fs::write(&file, &src_edit).unwrap();
    let out4 = cli_isolated(
        &root,
        &[
            "test",
            file.to_str().unwrap(),
            "--incremental",
            "--json",
            report.to_str().unwrap(),
        ],
        0,
    );
    assert!(out4.contains("1 cached"), "{out4}");
    let j4: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(j4["cached"], 1, "{j4}");
    assert_eq!(j4["tests"][0]["cached"], false);
    assert_eq!(j4["tests"][1]["cached"], true);
    assert_eq!(j4["tests"][2]["cached"], false);

    // 5. Tampering with `.axiom/test_cache.tsv` invalidates the HMAC seal (0 cached hits).
    let cache_path = root.join(".axiom/test_cache.tsv");
    let raw = fs::read_to_string(&cache_path).unwrap();
    fs::write(&cache_path, format!("{raw}# tampered\n")).unwrap();
    let out5 = cli_isolated(
        &root,
        &[
            "test",
            file.to_str().unwrap(),
            "--incremental",
            "--json",
            report.to_str().unwrap(),
        ],
        0,
    );
    let j5: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(
        j5["cached"], 0,
        "tampered test cache must be ignored: {out5}"
    );

    // 6. `axiom doc --test` caches pure doctests across repeat runs & α-renames!
    let doc1 = cli_isolated(
        &root,
        &[
            "doc",
            file.to_str().unwrap(),
            "-o",
            site.to_str().unwrap(),
            "--test",
        ],
        0,
    );
    assert!(doc1.contains("doc tests: 1 passed, 0 ignored"), "{doc1}");
    assert!(!doc1.contains("[cached]"), "{doc1}");

    let doc2 = cli_isolated(
        &root,
        &[
            "doc",
            file.to_str().unwrap(),
            "-o",
            site.to_str().unwrap(),
            "--test",
        ],
        0,
    );
    assert!(doc2.contains("ok [cached]"), "{doc2}");
    assert!(
        doc2.contains("doc tests: 1 passed, 0 ignored (1 cached)"),
        "{doc2}"
    );

    // α-renaming `double`'s parameter still keeps the doctest cached!
    fs::write(
        &file,
        src_edit
            .replace("n: u64", "v: u64")
            .replace("n < 1000", "v < 1000")
            .replace("n + n", "v + v"),
    )
    .unwrap();
    let doc3 = cli_isolated(
        &root,
        &[
            "doc",
            file.to_str().unwrap(),
            "-o",
            site.to_str().unwrap(),
            "--test",
        ],
        0,
    );
    assert!(doc3.contains("ok [cached]"), "{doc3}");

    // Breaking the doctest body invalidates the cache and fails!
    fs::write(
        &file,
        src_edit.replace("assert_eq(add(2, 3), 5);", "assert_eq(add(2, 3), 99);"),
    )
    .unwrap();
    let _ = cli_isolated(
        &root,
        &[
            "doc",
            file.to_str().unwrap(),
            "-o",
            site.to_str().unwrap(),
            "--test",
        ],
        1,
    );

    let _ = fs::remove_dir_all(&root);
}
