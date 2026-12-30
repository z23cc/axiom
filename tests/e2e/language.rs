use super::*;

#[test]
fn v10_zero_cost_effects_generics_enum_f64_bitwise_and_metal_simdgroup_matmul() {
    // 1. Showcase passes Tier 0 + Z3 verification cleanly
    let src = include_str!("../../examples/archive/v10_showcase.ax");
    let rep = acp::analyze_source(src).expect("analyze v10_showcase");
    assert!(
        !rep.tier0.has_errors(),
        "unexpected Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    // 2. Verify Tier 0 rejects non-exhaustive `effect` handler AND non-exhaustive `enum` match!
    let bad_eff = r#"module bad_eff
effect E { fn a(x: u64) -> u64; fn b(x: u64) -> u64; }
fn run() -> u64 { handle E.a(1) with E { a(x) => x } }
"#;
    let be = acp::analyze_source(bad_eff).unwrap();
    assert!(
        be.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "EFFECT_HANDLER_NON_EXHAUSTIVE"),
        "expected EFFECT_HANDLER_NON_EXHAUSTIVE, got {:?}",
        be.tier0.diagnostics
    );

    let bad_enum = r#"module bad_enum
enum Color { Red, Green, Blue }
fn score(c: Color) -> u64 { match c { Color.Red => 1, Color.Green => 2 } }
"#;
    let bm = acp::analyze_source(bad_enum).unwrap();
    assert!(
        bm.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MATCH_NON_EXHAUSTIVE"),
        "expected MATCH_NON_EXHAUSTIVE, got {:?}",
        bm.tier0.diagnostics
    );

    // 3. Verify zero-cost compile-time specialization stats (effects + generics!)
    let mut m_spec = parse_module(src).unwrap();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.effect_handlers_inlined >= 2,
        "expected static effect handler inlining, got {:?}",
        mstats
    );
    assert!(
        mstats.generic_instances_created >= 2,
        "expected generic monomorphization for u64 + f64, got {:?}",
        mstats
    );

    // 4. Verify Z3-validated E-Graph bitwise strength reduction (`* 8` -> `<< 3`, `/ 4` -> `>> 2`, `% 16` -> `& 15`)
    // Bound the multiplicand so a left shift cannot hide checked overflow.
    let sr_expr = axiom::parser::parse_expr_str("((x & 255) * 8) + (x / 4) + (x % 16)").unwrap();
    let (opt, before, after) = optimize_expr_egraph(&sr_expr).expect("strength reduction");
    assert!(
        after < before,
        "expected lower cost: {} -> {}",
        before,
        after
    );
    let opt_s = fmt::format_expr(&opt);
    assert!(
        opt_s.contains("<<") && opt_s.contains(">>") && opt_s.contains('&'),
        "expected bitwise strength reduction, got: {}",
        opt_s
    );

    // 5. Execute all `test "..." { ... }` blocks via built-in Interpreter test runner!
    let m = parse_module(src).unwrap();
    let mut test_cnt = 0usize;
    for item in &m.items {
        if let axiom::ast::Item::Test(t) = item {
            let mut interp = Interpreter::new(&m, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("test '{}' failed: {}", t.name, e.display()));
            test_cnt += 1;
        }
    }
    assert_eq!(test_cnt, 3);

    // 6. Compile to native ARM64/x86_64 binary (with Metal simdgroup_float8x8 on Apple Silicon!) and run!
    let bin = std::env::temp_dir().join("axiom_v10_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v10_showcase");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("run v10_showcase");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("eff: 72")
            && stdout.contains("area: 48 30")
            && stdout.contains("max_u: 45")
            && stdout.contains("max_f: 9.25")
            && stdout.contains("hash: 269")
            && stdout.contains("[Axiom Native] 464"),
        "unexpected v10_showcase output:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v17_comptime_folding_zero_cost_trait_impl_and_try_propagation() {
    // 1. Impure `comptime(...)` MUST be rejected at Tier 0 with `COMPTIME_IMPURE`!
    let impure_ct = r#"module impure_ct
fn bad() -> u64 uses { Clock } {
    comptime(Clock.now())
}
"#;
    let imp_rep = acp::analyze_source(impure_ct).expect("analyze impure_ct");
    assert!(
        imp_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "COMPTIME_IMPURE"),
        "impure comptime must trigger COMPTIME_IMPURE: {:?}",
        imp_rep.tier0.diagnostics
    );

    // 2. Missing trait method MUST be caught with `TRAIT_MISSING_METHOD`!
    let bad_trait = r#"module bad_trait
struct Box2 { w: u64, h: u64 }
trait Area { fn area(self) -> u64; fn perim(self) -> u64; }
impl Area for Box2 {
    fn area(self) -> u64 { self.w * self.h }
}
"#;
    let bt_rep = acp::analyze_source(bad_trait).expect("analyze bad_trait");
    assert!(
        bt_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_MISSING_METHOD"),
        "incomplete trait impl must trigger TRAIT_MISSING_METHOD: {:?}",
        bt_rep.tier0.diagnostics
    );

    // 3. Full `examples/archive/v17_omnipotence.ax` showcase: comptime fold + static trait impl + ? propagation!
    let showcase = include_str!("../../examples/archive/v17_omnipotence.ax");
    let show_rep = acp::analyze_source(showcase).expect("analyze v17_omnipotence");
    assert!(
        !show_rep.tier0.has_errors(),
        "v17_omnipotence Tier 0 errors: {:?}",
        show_rep.tier0.diagnostics
    );
    let m_show = parse_module(showcase).expect("parse v17_omnipotence");
    let mut m_mono = m_show.clone();
    let mstats = specialize_module(&mut m_mono);
    assert!(
        mstats.comptime_exprs_folded >= 1 && mstats.trait_methods_monomorphized >= 1,
        "expected comptime folded & trait monomorphized: {:?}",
        mstats
    );

    // Run showcase embedded test & LLVM native binary
    for it in &m_show.items {
        if let axiom::ast::Item::Test(t) = it {
            let mut interp = Interpreter::new(&m_show, 7);
            interp.run_test(t).unwrap_or_else(|e| {
                panic!("v17 showcase test `{}` failed: {}", t.name, e.display())
            });
        }
    }
    let bin = std::env::temp_dir().join("axiom_v17_showcase_bin");
    let built =
        compile_to_native(&m_show, &BTreeSet::new(), &bin, false).expect("build v17 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v17 showcase");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 7412"),
        "unexpected v17 showcase native stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 4. Test `?` error propagation operator in interpreter!
    let try_src = r#"module v17_try
fn checked_div(a: u64, b: u64) -> u64
    fails { DivZero }
{
    if b == 0 {
        fail DivZero("zero denominator");
    }
    a / b
}

fn pipeline(x: u64, d: u64) -> u64
    fails { DivZero }
{
    let q: u64 = checked_div(x, d)?;
    q + 10
}
"#;
    let try_rep = acp::analyze_source(try_src).expect("analyze v17_try");
    assert!(
        !try_rep.tier0.has_errors(),
        "{:?}",
        try_rep.tier0.diagnostics
    );
    let m_try = parse_module(try_src).expect("parse v17_try");
    let mut interp = Interpreter::new(&m_try, 1);
    let ok_val = interp
        .call_fn("pipeline", &mut [Value::U64(40), Value::U64(4)])
        .expect("pipeline ok");
    assert_eq!(ok_val.as_i128(), Some(20));
    let err_res = interp.call_fn("pipeline", &mut [Value::U64(40), Value::U64(0)]);
    assert!(
        matches!(err_res, Err(axiom::runtime::RuntimeFault::DeclaredFail(ref e, _)) if e == "DivZero"),
        "expected ? operator to propagate DeclaredFail(DivZero), got {:?}",
        err_res
    );
}

#[test]
fn v19_ergonomic_vec_literals_indexing_for_in_and_z3_bounds_elision() {
    // 1. Tier 0 MUST reject mutating an immutable Vec via `v[0] = ...` (`IMMUTABLE_MUTATION`)!
    let immut_src = r#"module v19_immut_vec
fn bad() -> u64 {
    let v = [10, 20, 30];
    v[0] = 99;
    v[0]
}
"#;
    let bad_rep = acp::analyze_source(immut_src).expect("analyze immut_src");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "IMMUTABLE_MUTATION"),
        "expected IMMUTABLE_MUTATION on immutable v[0] = 99, got {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Full ergonomic Vec<u64>, Vec<f64>, Vec<str> literals + indexing + `for x in vec` + bounds elision!
    let src = r#"module v19_ergo_all
fn main() -> u64 {
    let mut nums = [10, 20, 30, 40, 50];
    nums[1] = 25;
    nums[3] += 10; // [10, 25, 30, 50, 50] -> sum = 165

    let mut total_for_in: u64 = 0;
    for x in nums {
        total_for_in += x;
    }

    // Bounds-elided read & write loops!
    for i in 0..nums.len() {
        nums[i] += 1;
    }
    let mut total_elided: u64 = 0;
    for i in 0..nums.len() {
        total_elided += nums[i]; // 170
    }

    let weights = [1.5, 2.5, 4.0];
    let mut wsum: f64 = 0.0;
    for w in weights {
        wsum += w;
    }
    let mut f_ok: u64 = 0;
    if wsum > 7.99 && wsum < 8.01 && weights[2] > 3.99 {
        f_ok = 100;
    }

    let tags = ["alpha", "beta", "gamma"];
    let mut s_ok: u64 = 0;
    if Str.eq(tags[1], "beta") {
        s_ok = 200;
    }

    total_for_in + total_elided + f_ok + s_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v19_ergo_all");
    assert!(
        !rep.tier0.has_errors(),
        "v19_ergo_all Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let m = parse_module(src).expect("parse v19_ergo_all");
    // Verify `mono::specialize_module` elides bounds checks across `for x in`, `nums[i] += 1`, and `nums[i]`!
    let mut m_mono = m.clone();
    let mstats = specialize_module(&mut m_mono);
    assert!(
        mstats.bounds_checks_elided >= 4,
        "expected >=4 bounds checks elided, got {:?}",
        mstats
    );

    // Interpreter
    let mut interp = Interpreter::new(&m, 0x1902);
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(635));

    // LLVM Native
    let bin = std::env::temp_dir().join("axiom_v19_ergo_native");
    compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("compile v19_ergo_all");
    let out = Command::new(&bin).output().expect("run v19_ergo_all");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 635"),
        "native v19_ergo_all failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // Zero-LLVM Native JIT + cross-platform x86_64 bytecode check
    let jres = jit_run_native(&m).expect("JIT v19_ergo_all");
    assert_eq!(jres.value, axiom::codegen_arm64::JitValue::U64(635));
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT compile v19_ergo_all");
    assert!(x64_jit.simd_loops_vectorized >= 1);

    let _ = std::fs::remove_file(&bin);
}

#[test]
fn v20_generic_struct_enum_option_result_and_soa_vec_struct_zero_cost() {
    // 1. Exhaustiveness check MUST catch missing variant on generic `enum Option<T>`!
    let bad_src = r#"module v20_bad_opt
enum Option<T> {
    Some { val: T },
    None,
}
fn bad(o: Option<u64>) -> u64 {
    match o {
        Option<u64>.Some(s) => s.val,
    }
}
"#;
    let bad_rep = acp::analyze_source(bad_src).expect("analyze bad_opt");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MATCH_NON_EXHAUSTIVE"),
        "expected MATCH_NON_EXHAUSTIVE on generic Option<u64>: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Full generic ADTs (`Pair<A,B>`, `Option<T>`, `Result<T,E>`) + SoA `Vec<Point>`
    let src = r#"module v20_generics_soa
struct Pair<A, B> {
    first: A,
    second: B,
}

enum Option<T> {
    Some { val: T },
    None,
}

enum Result<T, E> {
    Ok { val: T },
    Err { err: E },
}

struct Point {
    x: u64,
    y: f64,
    active: bool,
}

fn eval_opt(o: Option<u64>) -> u64 {
    match o {
        Option<u64>.Some(s) => s.val,
        Option<u64>.None => 100,
    }
}

fn eval_res(r: Result<u64, u64>) -> u64 {
    match r {
        Result<u64, u64>.Ok(ok) => ok.val,
        Result<u64, u64>.Err(e) => e.err,
    }
}

fn main() -> u64 {
    let p: Pair<u64, f64> = Pair<u64, f64> { first: 30, second: 4.5 };
    let o1: Option<u64> = Option<u64>.Some { val: p.first + 12 };
    let o2: Option<u64> = Option<u64>.None;
    let r1: Result<u64, u64> = Result<u64, u64>.Ok { val: eval_opt(o1) + eval_opt(o2) };
    let r2: Result<u64, u64> = Result<u64, u64>.Err { err: 7 };
    let adt_sum: u64 = eval_res(r1) + eval_res(r2); // 142 + 7 = 149

    let mut pts: Vec<Point> = Vec<Point>.new();
    pts.push(Point { x: 10, y: 1.5, active: true });
    pts.push(Point { x: 20, y: 2.5, active: false });
    pts.push(Point { x: 30, y: 3.5, active: true });
    pts[1] = Point { x: 25, y: 2.0, active: true };

    let mut active_x: u64 = 0;
    let mut y_acc: f64 = 0.0;
    for pt in pts {
        if pt.active {
            active_x = active_x + pt.x;
        }
        y_acc = y_acc + pt.y;
    }
    let col_proj: u64 = pts[2].x; // SoA column projection!
    let y_ok: u64 = if y_acc > 6.9 && y_acc < 7.1 && p.second > 4.4 { 1000 } else { 0 };
    // 149 + 65 + 30 + 1000 = 1244
    adt_sum + active_x + col_proj + y_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v20_generics_soa");
    assert!(
        !rep.tier0.has_errors(),
        "v20_generics_soa Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v20_generics_soa");
    let mut m_spec = m.clone();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.generic_types_monomorphized >= 3 && mstats.soa_vecs_lowered >= 1,
        "expected generic types monomorphized & SoA Vec lowered: {:?}",
        mstats
    );

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(1244)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v20_generics_soa_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v20_generics_soa");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_generics_soa");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1244"),
        "unexpected v20_generics_soa LLVM stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v20_generics_soa");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v20_generics_soa");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1244));
}

#[test]
fn v20_multifile_module_namespaces_collision_free_mod_colon_sym() {
    let dir = std::env::temp_dir().join("axiom_v20_namespaces_ws");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp ws dir");

    std::fs::write(
        dir.join("billing.ax"),
        r#"module billing
struct Record {
    amount: u64,
}
fn compute(x: u64) -> u64
    requires { x < 10000 }
{
    let r: Record = Record { amount: x * 2 };
    r.amount
}
"#,
    )
    .expect("write billing.ax");

    std::fs::write(
        dir.join("analytics.ax"),
        r#"module analytics
struct Record {
    score: u64,
}
fn compute(x: u64) -> u64
    requires { x < 10000 }
{
    let r: Record = Record { score: x + 100 };
    r.score
}
"#,
    )
    .expect("write analytics.ax");

    std::fs::write(
        dir.join("main.ax"),
        r#"module main
import billing;
import analytics;

fn main() -> u64 {
    let a: u64 = billing::compute(21);
    let b: u64 = analytics::compute(21);
    let br: billing::Record = billing::Record { amount: a };
    let ar: analytics::Record = analytics::Record { score: b };
    br.amount + ar.score
}
"#,
    )
    .expect("write main.ax");

    let ws = axiom::workspace::load_workspace(&dir.join("main.ax")).expect("load namespaced ws");
    let chk = axiom::check::check_module(&ws.merged);
    assert!(
        !chk.has_errors(),
        "namespaced workspace Tier 0 errors: {:?}",
        chk.diagnostics
    );

    // Z3 formal proof across colliding modules!
    let verifs = axiom::smt::verify_module(&ws.merged);
    assert!(
        verifs
            .iter()
            .all(|v| v.status != axiom::smt::VerifyStatus::ProofFailed),
        "unexpected Z3 failure on namespaced ws: {:?}",
        verifs
    );

    // 1. Interpreter -> 42 + 121 = 163
    let mut interp = Interpreter::new(&ws.merged, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(163)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v20_namespaces_bin");
    let built =
        compile_to_native(&ws.merged, &BTreeSet::new(), &bin, false).expect("build v20_namespaces");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_namespaces");
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 163"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&ws.merged).expect("x86_64 JIT v20_namespaces");
    assert!(!x64_jit.bytes.is_empty());
    let jit_res = jit_run_native(&ws.merged).expect("jit_run_native v20_namespaces");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(163));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v21_trait_bounded_generics_and_compile_time_bound_rejection() {
    // 1. Unsatisfied trait bound MUST be rejected with `TRAIT_BOUND_NOT_SATISFIED`!
    let bad_bound = r#"module v21_bad_bound
trait Area { fn area(self) -> u64; }
struct Point { x: u64, y: u64 }
fn double_area<T: Area>(x: T) -> u64 {
    x.area() * 2
}
fn main() -> u64 {
    let p = Point { x: 3, y: 4 };
    double_area(p)
}
"#;
    let bad_rep = acp::analyze_source(bad_bound).expect("analyze bad_bound");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_BOUND_NOT_SATISFIED"),
        "expected TRAIT_BOUND_NOT_SATISFIED: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Calling a method not in any bound on `T` MUST be rejected with `TRAIT_BOUND_MISSING_METHOD`!
    let bad_meth = r#"module v21_bad_meth
trait Area { fn area(self) -> u64; }
fn bad<T: Area>(x: T) -> u64 {
    x.perimeter()
}
"#;
    let bad_m_rep = acp::analyze_source(bad_meth).expect("analyze bad_meth");
    assert!(
        bad_m_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_BOUND_MISSING_METHOD"),
        "expected TRAIT_BOUND_MISSING_METHOD: {:?}",
        bad_m_rep.tier0.diagnostics
    );

    // 3. Valid multi-bound generic function (`T: Area + Scale`) compiles to 0-cost static calls!
    let src = r#"module v21_trait_bounds
trait Area { fn area(self) -> u64; }
trait Scale { fn scaled(self, k: u64) -> u64; }

struct Rect { w: u64, h: u64 }
impl Area for Rect { fn area(self) -> u64 { self.w * self.h } }
impl Scale for Rect { fn scaled(self, k: u64) -> u64 { (self.w + self.h) * k } }

struct Square { s: u64 }
impl Area for Square { fn area(self) -> u64 { self.s * self.s } }
impl Scale for Square { fn scaled(self, k: u64) -> u64 { self.s * k } }

fn score<T: Area + Scale>(x: T, k: u64) -> u64 {
    x.area() + x.scaled(k)
}

fn main() -> u64 {
    let r = Rect { w: 10, h: 5 };   // 50 + 15*4 = 110
    let sq = Square { s: 7 };       // 49 + 7*4 = 77
    score(r, 4) + score(sq, 4)      // 187
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_trait_bounds");
    assert!(
        !rep.tier0.has_errors(),
        "v21_trait_bounds Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_trait_bounds");

    // Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(187)
    );

    // LLVM Native
    let bin = std::env::temp_dir().join("axiom_v21_trait_bounds_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_trait_bounds");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_trait_bounds");
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 187"));
    let _ = std::fs::remove_file(&built.bin_path);

    // Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_trait_bounds");
    assert!(x64_jit.bytes.len() > 64);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_trait_bounds");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(187));
}

#[test]
fn v21_generic_impl_methods_on_option_result_pair_and_generic_fn_over_adts() {
    // 1. Generic struct NOT implementing Area MUST fail `TRAIT_BOUND_NOT_SATISFIED`!
    let bad_gen_bound = r#"module v21_bad_gen_bound
trait Area { fn area(self) -> u64; }
struct Pair<A, B> { first: A, second: B }
fn double_area<T: Area>(x: T) -> u64 { x.area() * 2 }
fn main() -> u64 {
    let p: Pair<u64, u64> = Pair<u64, u64> { first: 1, second: 2 };
    double_area(p)
}
"#;
    let bad_rep = acp::analyze_source(bad_gen_bound).expect("analyze bad_gen_bound");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_BOUND_NOT_SATISFIED"),
        "expected TRAIT_BOUND_NOT_SATISFIED on Pair<u64, u64>: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Generic `impl<T> Option<T>`, `impl<T, E> Result<T, E>`, `impl<T> Area for Box<T>`,
    //    AND generic function `fn unwrap_or_fn<T>(o: Option<T>, def: T) -> T`!
    let src = r#"module v21_generic_impls
trait Area { fn area(self) -> u64; }

struct Box<T> { val: T }
impl<T> Area for Box<T> {
    fn area(self) -> u64 { 100 }
}

enum Option<T> {
    Some { val: T },
    None,
}

impl<T> Option<T> {
    fn unwrap_or(self, def: T) -> T {
        match self {
            Option<T>.Some(s) => s.val,
            Option<T>.None => def,
        }
    }

    fn is_some(self) -> bool {
        match self {
            Option<T>.Some(_s) => true,
            Option<T>.None => false,
        }
    }
}

enum Result<T, E> {
    Ok { val: T },
    Err { err: E },
}

impl<T, E> Result<T, E> {
    fn unwrap_or(self, def: T) -> T {
        match self {
            Result<T, E>.Ok(ok) => ok.val,
            Result<T, E>.Err(_e) => def,
        }
    }
}

fn unwrap_generic<T>(o: Option<T>, fallback: T) -> T {
    o.unwrap_or(fallback)
}

fn double_area<T: Area>(x: T) -> u64 {
    x.area() * 2
}

fn main() -> u64 {
    let b: Box<u64> = Box<u64> { val: 7 };
    let ba: u64 = double_area(b); // 200
    let o1: Option<u64> = Option<u64>.Some { val: 42 };
    let o2: Option<u64> = Option<u64>.None;
    let r1: Result<u64, u64> = Result<u64, u64>.Ok { val: 58 };
    let r2: Result<u64, u64> = Result<u64, u64>.Err { err: 99 };
    let flag: u64 = if o1.is_some() && !o2.is_some() { 10 } else { 0 };
    // 200 + 42 + 13 + 58 + 7 + 10 = 330
    ba + unwrap_generic(o1, 0) + unwrap_generic(o2, 13) + r1.unwrap_or(0) + r2.unwrap_or(7) + flag
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_generic_impls");
    assert!(
        !rep.tier0.has_errors(),
        "v21_generic_impls Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_generic_impls");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(330)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v21_generic_impls_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_generic_impls");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_generic_impls");
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 330"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_generic_impls");
    assert!(x64_jit.bytes.len() > 64);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_generic_impls");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(330));
}

#[test]
fn v31_module_pub_priv_visibility_enforcement_and_multi_package_axiom_toml_deps() {
    let base = std::env::temp_dir().join(format!("axiom_v31_pkg_ws_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let math_dir = base.join("mathpkg").join("src");
    let app_dir = base.join("app");
    std::fs::create_dir_all(&math_dir).expect("mkdir mathpkg/src");
    std::fs::create_dir_all(&app_dir).expect("mkdir app");

    // External dependency package `mathpkg` with explicit `pub` and `priv` encapsulation!
    std::fs::write(
        math_dir.join("lib.ax"),
        r#"module mathpkg

priv fn secret_bias(x: u64) -> u64 {
    x + 17
}

fn unexported_helper(x: u64) -> u64 {
    x * 2
}

pub fn public_score(x: u64) -> u64 {
    secret_bias(unexported_helper(x))
}
"#,
    )
    .expect("write mathpkg/src/lib.ax");

    // Consumer `app/axiom.toml` declares `[dependencies]` pointing to `../mathpkg`!
    std::fs::write(
        app_dir.join("axiom.toml"),
        "[package]\nname = \"app\"\nversion = \"3.1.0\"\n\n[dependencies]\nmathpkg = { path = \"../mathpkg\" }\n",
    )
    .expect("write app/axiom.toml");

    // 1. Valid consumer calling `pub fn mathpkg::public_score` -> compiles & runs cleanly!
    let ok_app = app_dir.join("main.ax");
    std::fs::write(
        &ok_app,
        "module app\nimport mathpkg;\n\npub fn main() -> u64 {\n    mathpkg::public_score(25)\n}\n",
    )
    .expect("write app/main.ax");

    let ws_ok = axiom::workspace::load_workspace(&ok_app).expect("load multi-package workspace");
    let rep_ok = acp::analyze_module(&ws_ok.merged);
    assert!(
        !rep_ok.tier0.has_errors(),
        "valid pub dep call had Tier 0 errors: {:?}",
        rep_ok.tier0.diagnostics
    );
    let mut interp = Interpreter::new(&ws_ok.merged, 31);
    assert_eq!(
        interp
            .call_fn("main", &mut [])
            .expect("interp ok")
            .as_i128(),
        Some(67) // 25 * 2 + 17
    );
    let jit_ok = jit_run_native(&ws_ok.merged).expect("jit multi-package app");
    assert_eq!(jit_ok.value, axiom::codegen_arm64::JitValue::U64(67));

    // 2. Illegal consumer accessing `priv fn secret_bias` AND unexported `unexported_helper` -> REJECTED!
    let bad_app = app_dir.join("bad_main.ax");
    std::fs::write(
        &bad_app,
        "module bad_app\nimport mathpkg;\n\nfn main() -> u64 {\n    mathpkg::secret_bias(1) + mathpkg::unexported_helper(2)\n}\n",
    )
    .expect("write bad_main.ax");

    let ws_bad = axiom::workspace::load_workspace(&bad_app).expect("load bad workspace");
    let rep_bad = acp::analyze_module(&ws_bad.merged);
    let priv_errs: Vec<_> = rep_bad
        .tier0
        .diagnostics
        .iter()
        .filter(|d| d.code == "PRIVATE_SYMBOL_ACCESS")
        .collect();
    assert_eq!(
        priv_errs.len(),
        2,
        "expected 2 PRIVATE_SYMBOL_ACCESS errors (secret_bias + unexported_helper), got {:?}",
        rep_bad.tier0.diagnostics
    );
    assert!(
        priv_errs.iter().all(|d| !d.auto_patches.is_empty()),
        "expected executable AutoPatch on PRIVATE_SYMBOL_ACCESS diagnostics"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn v31_first_class_capturing_closures_zero_cost_monomorphized_across_all_backends() {
    let src = r#"module v31_closures_test

fn run_closures(scale: u64, bias: u64, x: u64) -> u64 {
    let linear = |v| v * scale + bias;
    let combine = |a, b| linear(a) + b * 3;
    let zero_arg = || scale + bias;
    combine(x, 4) + zero_arg()
}

fn run_f64_closure(gain: f64, x: f64) -> f64 {
    let amp = |v| v * gain + 0.5;
    amp(x)
}

fn main() -> u64 {
    let r1: u64 = run_closures(7, 5, 10); // (10*7+5) + 12 + (7+5) = 99
    let f1: f64 = run_f64_closure(2.5, 4.0); // 10.5
    let ok: u64 = if f1 > 10.49 && f1 < 10.51 { 1000 } else { 0 };
    r1 + ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v31_closures_test");
    assert!(
        !rep.tier0.has_errors(),
        "capturing closures Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v31_closures_test");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 31);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(1099)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v31_closures_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("LLVM v31_closures");
    let out = Command::new(&built.bin_path).output().expect("exec LLVM");
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1099"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Both x86_64 and Native JIT (zero-cost monomorphized + SSA inlined!)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v31_closures");
    assert!(x64.ssa_direct_fns >= 2);
    let jit = jit_run_native(&m).expect("jit_run_native v31_closures");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(1099));
}

#[test]
fn v32_inline_vec_heapsort_and_bsearch_csel() {
    let src = r#"
module v32_sort_bsearch
fn heapsort_sum(n: u64) -> u64 {
    let mut arr = Vec.new();
    let mut rng: u64 = 123456789;
    let mut i: u64 = 0;
    while i < n {
        rng = (rng * 48271) % 2147483647;
        arr.push(rng);
        i = i + 1;
    }
    let mut start: u64 = n / 2;
    while start > 0 {
        start = start - 1;
        let mut root: u64 = start;
        let mut done: u64 = 0;
        while done == 0 {
            let child: u64 = root * 2 + 1;
            if child >= n {
                done = 1;
            } else {
                let mut sw: u64 = root;
                let mut sw_val: u64 = arr.get(sw);
                let c_val: u64 = arr.get(child);
                if sw_val < c_val { sw = child; sw_val = c_val; }
                let right: u64 = child + 1;
                if right < n {
                    let r_val: u64 = arr.get(right);
                    if sw_val < r_val { sw = right; sw_val = r_val; }
                }
                if sw == root { done = 1; } else {
                    let rv: u64 = arr.get(root);
                    arr.set(root, sw_val);
                    arr.set(sw, rv);
                    root = sw;
                }
            }
        }
    }
    let mut end: u64 = n - 1;
    while end > 0 {
        let top: u64 = arr.get(0);
        let last: u64 = arr.get(end);
        arr.set(0, last);
        arr.set(end, top);
        let mut root: u64 = 0;
        let mut done: u64 = 0;
        while done == 0 {
            let child: u64 = root * 2 + 1;
            if child >= end { done = 1; } else {
                let mut sw: u64 = root;
                let mut sw_val: u64 = arr.get(sw);
                let c_val: u64 = arr.get(child);
                if sw_val < c_val { sw = child; sw_val = c_val; }
                let right: u64 = child + 1;
                if right < end {
                    let r_val: u64 = arr.get(right);
                    if sw_val < r_val { sw = right; sw_val = r_val; }
                }
                if sw == root { done = 1; } else {
                    let rv: u64 = arr.get(root);
                    arr.set(root, sw_val);
                    arr.set(sw, rv);
                    root = sw;
                }
            }
        }
        end = end - 1;
    }
    // Verify sorted via binary search for median
    let target: u64 = arr.get(n / 2);
    let mut lo: u64 = 0;
    let mut hi: u64 = n;
    while lo < hi {
        let mid: u64 = lo + ((hi - lo) >> 1);
        let mv: u64 = arr.get(mid);
        if mv < target { lo = mid + 1; } else { hi = mid; }
    }
    lo + (arr.get(0) ^ arr.get(n - 1))
}
fn main() -> u64 {
    heapsort_sum(48)
}
"#;
    let m = parse_module(src).expect("parse heapsort");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "heapsort check failed: {:?}",
        chk.diagnostics
    );

    // Verify Pruned SSA + Alpha-Renaming + If-Conversion (`Select`) lowered `heapsort_sum`!
    let hs_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            axiom::ast::Item::Fn(f) if f.name == "heapsort_sum" => Some(f),
            _ => None,
        })
        .expect("find heapsort_sum");
    let ssa = axiom::ssa::build_verified_ssa_fn_for_codegen(hs_fn, &m)
        .expect("heapsort_sum must lower to verified Pruned SSA!");
    let has_select = ssa.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.op, axiom::ssa::SsaOp::Select { .. }))
    });
    assert!(has_select, "expected If-Conversion to emit SsaOp::Select!");

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp heapsort")
        .as_i128()
        .unwrap() as u64;

    let jit = jit_run_native(&m).expect("jit heapsort");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_heapsort_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm heapsort");
    // Verify LLVM inline AxVec IR (zero `@axiom_vec_get` calls in hot sort/search!)
    assert!(
        !built.llvm_ir.contains("call i64 @axiom_vec_get("),
        "expected Vec.get to be inlined into LLVM IR!"
    );
    let out = Command::new(&built.bin_path).output().expect("exec llvm");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v32_packed_flat_hashmap_sentinels_and_growth() {
    let src = r#"
module v32_map_sentinels
fn main() -> u64 {
    let mut m = Map.new();
    let max_k: u64 = 0 -% 1;
    // Test sentinel keys 0 and u64::MAX alongside normal keys + growth + remove + re-insert!
    m.set(0, 100);
    m.set(max_k, 200);
    let mut i: u64 = 1;
    while i <= 500 {
        m.set(i * 17, i * 3);
        i = i + 1;
    }
    let ok1: u64 = if m.has(0) && m.has(max_k) && m.get(0) == 100 && m.get(max_k) == 200 && m.len() == 502 {
        1000
    } else {
        0
    };
    let rm0: bool = m.remove(0);
    let rmm: bool = m.remove(max_k);
    let rm1: bool = m.remove(17);
    let ok2: u64 = if rm0 && rmm && rm1 && !m.has(0) && !m.has(max_k) && !m.has(17) && m.len() == 499 {
        2000
    } else {
        0
    };
    m.set(0, 777);
    m.set(17, 888);
    ok1 + ok2 + m.get(0) + m.get(17) + m.get(500 * 17)
}
"#;
    let m = parse_module(src).expect("parse map sentinels");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "map sentinels check failed: {:?}",
        chk.diagnostics
    );

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp map")
        .as_i128()
        .unwrap() as u64;
    assert_eq!(expected, 1000 + 2000 + 777 + 888 + 1500);

    let jit = jit_run_native(&m).expect("jit map");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_map_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm map");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec llvm map");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn direction_a4_stdlib_option_result_try_propagation_smt_and_zero_leak_backends() {
    // 1. Standard library Option<T> / Result<T, E> (zero user enum defs!) + chained `?` +
    //    expression-level `?` + 0-leak deterministic MVS drop on early `?` return (verified via
    //    `Mem.live_allocs()` & `Mem.freed_allocs()`) + large >4-word `sret` struct carrying an
    //    owned `Vec` alongside 11-word overflow args!
    let src = r#"module direction_a4_e2e

struct BigPack {
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    buf: Vec,
}

fn make_big(seed: u64) -> BigPack {
    let mut v = Vec.new();
    v.push(seed);
    v.push(seed + 1);
    BigPack { a: seed, b: seed + 2, c: seed + 3, d: seed + 4, e: seed + 5, buf: v }
}

fn consume_big_and_many(p: BigPack, x1: u64, x2: u64, x3: u64, x4: u64, x5: u64) -> u64 {
    p.a + p.b + p.c + p.d + p.e + p.buf.get(0) + p.buf.get(1) + x1 + x2 + x3 + x4 + x5
}

fn safe_div_opt(a: u64, b: u64) -> Option<u64> {
    if b == 0 {
        return Option<u64>.None;
    }
    Option<u64>.Some { value: a / b }
}

fn safe_div_res(a: u64, b: u64) -> Result<u64, u64> {
    if b == 0 {
        return Result<u64, u64>.Err { error: 400 };
    }
    Result<u64, u64>.Ok { value: a / b }
}

// Formal Z3 SMT proof THROUGH `Option<u64>?` and `Result<u64, u64>?`!
fn verified_opt_chain(a: u64) -> Option<u64>
    requires { a <= 1000 }
    ensures |r| {
        match r {
            Option<u64>.Some(s) => s.value == a / 2 + 1,
            Option<u64>.None => false,
        }
    }
{
    let q: u64 = safe_div_opt(a, 2)?;
    Option<u64>.Some { value: q + 1 }
}

fn verified_res_chain(a: u64, d: u64) -> Result<u64, u64>
    requires { a <= 1000 }
    ensures |r| {
        match r {
            Result<u64, u64>.Ok(v) => d > 0 && v.value == a / d + 1,
            Result<u64, u64>.Err(e) => d == 0 && e.error == 400,
        }
    }
{
    let q: u64 = safe_div_res(a, d)?;
    Result<u64, u64>.Ok { value: q + 1 }
}

// Early `?` return with owned `Vec` + `JsonDoc` in scope — MUST drop cleanly with 0 leaks!
fn try_with_owned_cleanup(a: u64, d: u64) -> Result<u64, u64> {
    let mut tmp = Vec.new();
    tmp.push(a);
    let doc = Json.parse("{}");
    let q: u64 = safe_div_res(a, d)?;
    let extra: u64 = safe_div_res(q + 10, 2)?;
    let doc_ok: bool = doc.is_valid();
    let bonus: u64 = if doc_ok { 0 } else { 1 };
    Result<u64, u64>.Ok { value: tmp.get(0) + extra + bonus }
}

// Cross-type `?` propagation (`Option<u64>?` inside `-> Option<bool>`, and expression-level `?`)
fn sum_two_opts(a: u64, b: u64, c: u64, d: u64) -> Option<u64> {
    Option<u64>.Some { value: safe_div_opt(a, b)? + safe_div_opt(c, d)? }
}

fn opt_is_even(a: u64, b: u64) -> Option<bool> {
    let q: u64 = safe_div_opt(a, b)?;
    Option<bool>.Some { value: (q % 2) == 0 }
}

fn run_owned_work() -> u64 {
    let r_ok: Result<u64, u64> = try_with_owned_cleanup(10, 2);  // Ok(17)
    let r_err: Result<u64, u64> = try_with_owned_cleanup(10, 0); // Err(400) — early `?` drop!
    let bp: BigPack = make_big(10);
    let big_sum: u64 = consume_big_and_many(bp, 1, 2, 3, 4, 5);  // 100
    let r_ok_v: u64 = r_ok.unwrap_or(0);
    let r_err_v: u64 = match r_err {
        Result<u64, u64>.Ok(_) => 0,
        Result<u64, u64>.Err(e) => e.error,
    };
    let flags: u64 = if r_ok.is_ok() && r_err.is_err() { 1000 } else { 0 };
    r_ok_v + r_err_v + big_sum + flags
}

fn main() -> u64 {
    let o1: Option<u64> = sum_two_opts(20, 4, 30, 5); // Some(5 + 6 = 11)
    let o2: Option<u64> = sum_two_opts(20, 0, 30, 5); // None
    let o3: Option<bool> = opt_is_even(12, 3);        // Some(true)
    let o4: Option<bool> = opt_is_even(12, 0);        // None

    let init_live: u64 = Mem.live_allocs();
    let work: u64 = run_owned_work();
    let leaked: u64 = Mem.live_allocs() - init_live;
    let zero_leak_bonus: u64 = if leaked == 0 { 1000 } else { 0 };

    let v1: u64 = o1.unwrap_or(999);
    let v2: u64 = o2.unwrap_or(50);
    let b_score: u64 = if o1.is_some() && o2.is_none() && o3.unwrap_or(false) && o4.is_none() {
        100
    } else {
        0
    };
    v1 + v2 + b_score + work + zero_leak_bonus
}
"#;
    let m = parse_module(src).expect("parse direction_a4_e2e");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "direction_a4_e2e check failed: {:?}",
        chk.diagnostics
    );

    // 2. Verify Tier 1 Z3 SMT mathematically proves BOTH `verified_opt_chain` and `verified_res_chain`!
    let smt_res = axiom::smt::verify_module(&m);
    for fname in ["verified_opt_chain", "verified_res_chain"] {
        let fv = smt_res
            .iter()
            .find(|v| v.fn_name == fname)
            .unwrap_or_else(|| panic!("missing SMT result for {fname}"));
        assert_eq!(
            fv.status,
            axiom::smt::VerifyStatus::Proven,
            "expected Z3 Proven for {fname}, got {:?}",
            fv
        );
    }

    // Expected: 11 + 50 + 100 + (17 + 400 + 100 + 1000) + 1000 = 2678
    let expected: u64 = 11 + 50 + 100 + 1517 + 1000;

    // 3. Interpreter
    let mut interp = Interpreter::new(&m, 42);
    let got_interp = interp
        .call_fn("main", &mut [])
        .expect("interp a4")
        .as_i128()
        .unwrap() as u64;
    assert_eq!(got_interp, expected);

    // 4. ARM64 Native JIT (Option/Result `?` + 0-leak JsonDoc/Vec drop + >4-word sret + >8-word args!)
    let jit = jit_run_native(&m).expect("jit a4");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    // 5. x86_64 Native JIT codegen succeeds cleanly
    let _x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 jit compile a4");

    // 6. LLVM Native executable matches identically with 0 leaks!
    let out_bin = std::env::temp_dir().join("axiom_a4_e2e_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm a4");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec llvm a4");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {exp_line} in LLVM stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 7. Custom `impl Drop` side-effect count on early `?` return (Interpreter + LLVM Native)
    let drop_guard_src = r#"module a4_drop_guard
struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) -> unit uses { Out } { Out.str("D"); }
}
fn maybe(d: u64) -> Result<u64, u64> {
    if d == 0 { return Result<u64, u64>.Err { error: 1 }; }
    Result<u64, u64>.Ok { value: 42 / d }
}
fn step(d: u64) -> Result<u64, u64> uses { Out } {
    let g: Guard = Guard { id: d };
    let v: u64 = maybe(d)?;
    Result<u64, u64>.Ok { value: v + g.id }
}
fn main() -> u64 uses { Out } {
    Out.reset();
    let _a = step(2);
    let _b = step(0);
    Out.len()
}
"#;
    let gm = parse_module(drop_guard_src).expect("parse drop_guard_src");
    assert!(!axiom::check::check_module(&gm).has_errors());
    let mut gi = Interpreter::new(&gm, 1);
    assert_eq!(
        gi.call_fn("main", &mut [])
            .expect("interp guard")
            .as_i128()
            .unwrap(),
        2
    );
    let gbin = std::env::temp_dir().join("axiom_a4_guard_llvm");
    let gbuilt = compile_to_native(&gm, &BTreeSet::new(), &gbin, false).expect("llvm guard");
    let gout = Command::new(&gbuilt.bin_path).output().expect("exec guard");
    assert!(gout.status.success());
    assert!(String::from_utf8_lossy(&gout.stdout).contains("[Axiom Native] 2"));
    let _ = std::fs::remove_file(&gbuilt.bin_path);

    // 8. Tier 0 `TRY_RETURN_MISMATCH` negative checks!
    let bad_cases = [
        // Option? inside non-Option fn
        r#"module bad_try1
fn f(x: Option<u64>) -> u64 {
    let v: u64 = x?;
    v
}
"#,
        // Result<u64, str>? inside -> Result<u64, u64>
        r#"module bad_try2
fn f(x: Result<u64, str>) -> Result<u64, u64> {
    let v: u64 = x?;
    Result<u64, u64>.Ok { value: v }
}
"#,
        // Option<u64>? inside -> Result<u64, u64>
        r#"module bad_try3
fn f(x: Option<u64>) -> Result<u64, u64> {
    let v: u64 = x?;
    Result<u64, u64>.Ok { value: v }
}
"#,
    ];
    for (idx, bad) in bad_cases.iter().enumerate() {
        let bm = parse_module(bad).expect("parse bad try");
        let bchk = axiom::check::check_module(&bm);
        assert!(
            bchk.diagnostics
                .iter()
                .any(|d| d.code == "TRY_RETURN_MISMATCH"),
            "case #{idx} expected TRY_RETURN_MISMATCH, got: {:?}",
            bchk.diagnostics
        );
    }
}

#[test]
fn wave7_b1_pgo_smt_noalias_assume_and_proven_bounds_elision() {
    let src = r#"module wave7_b1_pgo
fn sum_u64_proven(v: Vec, n: u64) -> u64
    requires { n <= v.len() && n <= 10000 }
{
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < n
        invariant { i <= n }
        invariant { acc <= i * 1000 }
        decreases { n - i }
    {
        let x: u64 = v.get(i);
        if x <= 1000 {
            acc = acc + x;
        }
        i = i + 1;
    }
    acc
}

fn copy_f64_proven(mut dst: Vec<f64>, src: Vec<f64>, n: u64) -> u64
    requires { n <= dst.len() && n <= src.len() }
{
    let mut i: u64 = 0;
    while i < n
        invariant { i <= n }
        invariant { n <= dst.len() }
        decreases { n - i }
    {
        let x: f64 = src.get(i);
        dst.set(i, x + 1.0);
        i = i + 1;
    }
    n
}

fn consume_owned(take v: Vec) -> u64
    requires { v.len() > 0 }
{
    v.get(0)
}

fn main() -> u64 {
    let mut a: Vec = Vec.new();
    let mut i: u64 = 0;
    while i < 16 {
        a.push(i * 3);
        i = i + 1;
    }
    let s: u64 = sum_u64_proven(a, 16);

    let mut f_src: Vec<f64> = Vec<f64>.new();
    let mut f_dst: Vec<f64> = Vec<f64>.new();
    let mut j: u64 = 0;
    while j < 8 {
        f_src.push(2.5);
        f_dst.push(0.0);
        j = j + 1;
    }
    let copied: u64 = copy_f64_proven(mut f_dst, f_src, 8);
    let fsum_ok: u64 = if f_dst.sum() > 27.9 && f_dst.sum() < 28.1 { 1000 } else { 0 };

    let mut owned: Vec = Vec.new();
    owned.push(77);
    let first: u64 = consume_owned(take owned);

    s + copied + fsum_ok + first
}
"#;
    let m = parse_module(src).expect("parse wave7_b1");
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "b1 check errors: {:?}", chk.diagnostics);

    // 1. Z3 SMT proves all three contract functions (including Vec<f64> bounds!)
    let smt = axiom::smt::verify_module(&m);
    let mut proven = BTreeSet::new();
    for fname in ["sum_u64_proven", "copy_f64_proven", "consume_owned"] {
        let fv = smt
            .iter()
            .find(|r| r.fn_name == fname)
            .unwrap_or_else(|| panic!("missing SMT result for {fname}"));
        assert_eq!(
            fv.status,
            axiom::smt::VerifyStatus::Proven,
            "expected Proven for {fname}, got {:?}",
            fv
        );
        proven.insert(fname.to_string());
    }

    // 2. LLVM IR emits MVS `noalias` on `mut`/`take`, `@llvm.assume` from proven `requires`,
    //    and elides Vec bounds checks in all proven functions!
    let (ir, _elided, _guarded, _tables, opt_stats, _metal) =
        axiom::codegen_llvm::emit_llvm_ir_full(&m, &proven).expect("emit llvm ir b1");
    assert!(
        ir.contains("ptr noalias nonnull align 8 %arg_dst"),
        "expected MVS `noalias nonnull align 8` on `mut dst`, IR:\n{}",
        ir
    );
    assert!(
        ir.contains("ptr noalias %arg_v"),
        "expected MVS `noalias` on `take v`, IR:\n{}",
        ir
    );
    assert!(
        ir.contains("call void @llvm.assume(i1"),
        "expected `@llvm.assume(i1` from proven requires, IR:\n{}",
        ir
    );
    assert!(
        opt_stats.ssa_bounds_elided >= 3,
        "expected >= 3 Z3-proven bounds checks elided, got {}",
        opt_stats.ssa_bounds_elided
    );

    // Inspect each proven function body to verify zero OOB panics!
    for fname in ["sum_u64_proven", "copy_f64_proven", "consume_owned"] {
        let sig = format!("@axiom_fn_{fname}(");
        let start = ir.find(&sig).expect("proven fn in IR");
        let rest = &ir[start..];
        let end = rest.find("\n}\n").unwrap_or(rest.len());
        let fn_ir = &rest[..end];
        assert!(
            !fn_ir.contains("@__axiom_panic_oob"),
            "proven fn {fname} still had OOB panic:\n{fn_ir}"
        );
        assert!(
            !fn_ir.contains("@axiom_vec_get(") && !fn_ir.contains("@axiom_vec_set("),
            "proven fn {fname} still had checked vec call:\n{fn_ir}"
        );
    }

    // Expected: sum(0..16 of i*3) = 3 * 120 = 360; copied = 8; fsum_ok = 1000; first = 77 => 1445
    let expected: u64 = 360 + 8 + 1000 + 77;

    // 3. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("main", &mut [])
            .expect("interp b1")
            .as_i128()
            .unwrap() as u64,
        expected
    );

    // 4. ARM64 JIT with proofs
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jit = axiom::codegen_arm64::jit_run_arm64_with_proofs(&m, &proven).expect("jit b1");
        assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));
    }

    // 5. x86_64 JIT codegen with proofs
    let _x64 = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes_with_proofs(&m, &proven)
        .expect("x86_64 jit b1");

    // 6. LLVM Native execution
    let out_bin = std::env::temp_dir().join("axiom_wave7_b1_llvm");
    let built = compile_to_native(&m, &proven, &out_bin, false).expect("llvm b1");
    let out = Command::new(&built.bin_path).output().expect("exec b1");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {expected}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {exp_line}, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn wave7_b2_soa_neon_sse2_vec_map2_axpy_and_full_ssa_regalloc() {
    let src = r#"module wave7_b2_simd
struct Particle {
    x: f64,
    vx: f64,
}

fn vec_add_u64(mut out: Vec, a: Vec, b: Vec, n: u64) -> u64 {
    let mut i: u64 = 0;
    while i < n {
        out.set(i, a.get(i) + b.get(i));
        i = i + 1;
    }
    out.sum()
}

fn vec_xor_u64(mut out: Vec, a: Vec, b: Vec, n: u64) -> u64 {
    let mut i: u64 = 0;
    while i < n {
        out.set(i, a.get(i) ^ b.get(i));
        i = i + 1;
    }
    out.sum()
}

fn axpy_f64(mut y: Vec<f64>, x: Vec<f64>, dt: f64, n: u64) -> f64 {
    let mut i: u64 = 0;
    while i < n {
        y.set(i, y.get(i) + x.get(i) * dt);
        i = i + 1;
    }
    y.sum()
}

fn main() -> u64 {
    // Non-multiple-of-4 length exercises BOTH 4x64-bit NEON/SSE2 vector body AND 3-elem scalar tail!
    let n: u64 = 1003;
    let mut a: Vec = Vec.new();
    let mut b: Vec = Vec.new();
    let mut out_add: Vec = Vec.new();
    let mut out_xor: Vec = Vec.new();
    let mut i: u64 = 0;
    while i < n {
        a.push(i + 1);
        b.push(i * 2 + 3);
        out_add.push(0);
        out_xor.push(0);
        i = i + 1;
    }
    let s_add: u64 = vec_add_u64(mut out_add, a, b, n);
    let s_xor: u64 = vec_xor_u64(mut out_xor, a, b, n);

    // Direct Vec<f64> AXPY + SoA Vec<Particle> position integration
    let mut y: Vec<f64> = Vec<f64>.new();
    let mut x: Vec<f64> = Vec<f64>.new();
    let mut pts: Vec<Particle> = Vec<Particle>.new();
    let mut j: u64 = 0;
    while j < n {
        y.push(1.0);
        x.push(2.0);
        pts.push(Particle { x: 1.0, vx: 2.0 });
        j = j + 1;
    }
    let ax_sum: f64 = axpy_f64(mut y, x, 0.5, n);
    // Each element becomes 1.0 + 2.0 * 0.5 = 2.0 => exact sum = 2006.0
    let ax_ok: u64 = if ax_sum > 2005.999 && ax_sum < 2006.001 { 100000 } else { 0 };
    let mut psum: f64 = 0.0;
    for p in pts {
        psum = psum + p.x + p.vx * 0.5;
    }
    let soa_ok: u64 = if psum > 2005.999 && psum < 2006.001 { 200000 } else { 0 };

    s_add + s_xor + ax_ok + soa_ok
}
"#;
    let m = parse_module(src).expect("parse wave7_b2");
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "b2 check errors: {:?}", chk.diagnostics);

    // 1. Interpreter reference
    let mut interp = Interpreter::new(&m, 1);
    interp.world.max_steps = 500_000;
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp b2")
        .as_i128()
        .unwrap() as u64;
    assert!(
        expected >= 300_000,
        "expected both ax_ok and soa_ok flags set, got {expected}"
    );

    // 2. ARM64 Native JIT (must auto-vectorize VecMap2 + VecAxpy with NEON!)
    let jit = jit_run_native(&m).expect("jit b2");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));
    assert!(
        jit.simd_loops_vectorized >= 3,
        "expected >= 3 NEON vectorized loops (VecMap2 add/xor + VecAxpy), got {}",
        jit.simd_loops_vectorized
    );

    // 3. x86_64 Native JIT codegen (must auto-vectorize VecMap2 + VecAxpy with SSE2!)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 jit b2");
    assert!(
        x64.simd_loops_vectorized >= 3,
        "expected >= 3 SSE2 vectorized loops on x86_64, got {}",
        x64.simd_loops_vectorized
    );

    // 4. LLVM Native executable matches bit-for-bit
    let out_bin = std::env::temp_dir().join("axiom_wave7_b2_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm b2");
    let out = Command::new(&built.bin_path).output().expect("exec b2");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {expected}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {exp_line}, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn wave7_b3_option_result_owned_drop_glue_and_destructuring_move() {
    let src = r#"module wave7_b3_enum_drop
struct ErrPayload { code: u64, log: Vec }

fn make_opt_vec(ok: bool) -> Option<Vec> {
    if !ok {
        return Option<Vec>.None {};
    }
    let mut v: Vec = Vec.new();
    v.push(10);
    v.push(20);
    Option<Vec>.Some { value: v }
}

fn make_res_vec(ok: bool) -> Result<Vec, ErrPayload> {
    if !ok {
        let mut l: Vec = Vec.new();
        l.push(99);
        return Result<Vec, ErrPayload>.Err { error: ErrPayload { code: 7, log: l } };
    }
    let mut v: Vec = Vec.new();
    v.push(30);
    v.push(40);
    Result<Vec, ErrPayload>.Ok { value: v }
}

fn make_opt_bytes(ok: bool) -> Option<Bytes> {
    if !ok {
        return Option<Bytes>.None {};
    }
    Option<Bytes>.Some { value: Bytes.from_str("hello") }
}

fn try_chain_owned(ok: bool) -> Result<u64, ErrPayload> {
    let v: Vec = make_res_vec(ok)?;
    Result<u64, ErrPayload>.Ok { value: v.sum() }
}

fn drop_unused_enums() -> u64 {
    let _unused_opt: Option<Vec> = make_opt_vec(true);
    let _unused_bytes: Option<Bytes> = make_opt_bytes(true);
    let _unused_none: Option<Vec> = make_opt_vec(false);
    1
}

fn extract_from_owned_match() -> u64 {
    let opt_local: Option<Vec> = make_opt_vec(true);
    let v1: Vec = match opt_local {
        Option<Vec>.Some(s) => s.value,
        Option<Vec>.None => Vec.new(),
    };
    let b1: Bytes = match make_opt_bytes(true) {
        Option<Bytes>.Some(s) => s.value,
        Option<Bytes>.None => Bytes.new(),
    };
    v1.sum() + b1.len()
}

fn run_all() -> u64 {
    let d1: u64 = drop_unused_enums();
    let m1: u64 = extract_from_owned_match();
    let r_ok: Result<u64, ErrPayload> = try_chain_owned(true);
    let v_ok: u64 = match r_ok {
        Result<u64, ErrPayload>.Ok(o) => o.value,
        Result<u64, ErrPayload>.Err(e) => e.error.code,
    };
    let r_err: Result<u64, ErrPayload> = try_chain_owned(false);
    let v_err: u64 = match r_err {
        Result<u64, ErrPayload>.Ok(o) => o.value,
        Result<u64, ErrPayload>.Err(e) => e.error.code,
    };
    d1 + m1 + v_ok + v_err
}

fn main() -> u64 {
    let base_live: u64 = Mem.live_allocs();
    let ans: u64 = run_all();
    let leaked: u64 = Mem.live_allocs() - base_live;
    let leak_ok: u64 = if leaked == 0 { 1000 } else { 0 };
    ans + leak_ok
}
"#;
    let m = parse_module(src).expect("parse wave7_b3");
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "b3 check errors: {:?}", chk.diagnostics);

    // Expected: d1(1) + m1(30 + 5) + v_ok(70) + v_err(7) + leak_ok(1000) = 1113
    let expected: u64 = 1 + 35 + 70 + 7 + 1000;

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("main", &mut [])
            .expect("interp b3")
            .as_i128()
            .unwrap() as u64,
        expected
    );

    // 2. ARM64 Native JIT (0 leaks verified by `Mem.live_allocs()`!)
    let jit = jit_run_native(&m).expect("jit b3");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    // 3. x86_64 Native JIT codegen
    let _x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 jit b3");

    // 4. LLVM Native executable (0 leaks!)
    let out_bin = std::env::temp_dir().join("axiom_wave7_b3_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm b3");
    assert!(
        built.llvm_ir.contains("__ax_drop_glue_Option__Vec"),
        "expected synthesized recursive enum drop glue in LLVM IR"
    );
    let out = Command::new(&built.bin_path).output().expect("exec b3");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {expected}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {exp_line}, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 5. Verify exact ErrGuard Drop count on `?` Err propagation across Interpreter + LLVM Native
    let guard_src = r#"module wave7_b3_guard_count
struct ErrGuard { code: u64 }
impl Drop for ErrGuard {
    fn drop(self) -> unit uses { Out } { Out.str("E"); }
}
fn fail_owned() -> Result<Vec, ErrGuard> {
    Result<Vec, ErrGuard>.Err { error: ErrGuard { code: 9 } }
}
fn prop() -> Result<u64, ErrGuard> {
    let v: Vec = fail_owned()?;
    Result<u64, ErrGuard>.Ok { value: v.len() }
}
fn run_once() -> u64 uses { Out } {
    let r: Result<u64, ErrGuard> = prop();
    match r {
        Result<u64, ErrGuard>.Ok(o) => o.value,
        Result<u64, ErrGuard>.Err(e) => e.error.code,
    }
}
fn main() -> u64 uses { Out } {
    Out.reset();
    let c1: u64 = run_once();
    let c2: u64 = run_once();
    c1 + c2 + Out.len() * 100
}
"#;
    let gm = parse_module(guard_src).expect("parse b3 guard");
    assert!(!axiom::check::check_module(&gm).has_errors());
    // 2 calls => 2 ErrGuards dropped => 9 + 9 + 200 = 218 (0 double-drops, 0 leaks!)
    let mut gi = Interpreter::new(&gm, 1);
    assert_eq!(
        gi.call_fn("main", &mut [])
            .expect("interp b3 guard")
            .as_i128()
            .unwrap() as u64,
        218
    );
    let gbin = std::env::temp_dir().join("axiom_wave7_b3_guard_llvm");
    let gbuilt = compile_to_native(&gm, &BTreeSet::new(), &gbin, false).expect("llvm b3 guard");
    let gout = Command::new(&gbuilt.bin_path)
        .output()
        .expect("exec b3 guard");
    assert!(gout.status.success());
    assert!(String::from_utf8_lossy(&gout.stdout).contains("[Axiom Native] 218"));
    let _ = std::fs::remove_file(&gbuilt.bin_path);

    // 6. Negative Tier 0 ownership checks:
    //    - moving owned field out of BORROWED `Option<Vec>` via `match` -> MVS_MOVE_FROM_BORROW
    //    - `?` on BORROWED `Option<Vec>` -> MVS_MOVE_FROM_BORROW
    //    - use-after-move of owned `Option<Vec>` after destructuring match -> AFFINE_USE_AFTER_MOVE
    let borrow_match = r#"module b3_bad_borrow_match
fn f(opt: Option<Vec>) -> Vec {
    match opt {
        Option<Vec>.Some(s) => s.value,
        Option<Vec>.None => Vec.new(),
    }
}
"#;
    let bm = parse_module(borrow_match).unwrap();
    let bchk = axiom::check::check_module(&bm);
    assert!(
        bchk.diagnostics
            .iter()
            .any(|d| d.code == "MVS_MOVE_FROM_BORROW"),
        "expected MVS_MOVE_FROM_BORROW on borrowed match move, got: {:?}",
        bchk.diagnostics
    );

    let borrow_try = r#"module b3_bad_borrow_try
fn f(opt: Option<Vec>) -> Option<u64> {
    let v: Vec = opt?;
    Option<u64>.Some { value: v.len() }
}
"#;
    let bt = parse_module(borrow_try).unwrap();
    let btchk = axiom::check::check_module(&bt);
    assert!(
        btchk
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_MOVE_FROM_BORROW"),
        "expected MVS_MOVE_FROM_BORROW on borrowed `?` move, got: {:?}",
        btchk.diagnostics
    );

    let uam = r#"module b3_bad_uam
fn f() -> u64 {
    let opt: Option<Vec> = Option<Vec>.Some { value: Vec.new() };
    let v: Vec = match opt {
        Option<Vec>.Some(s) => s.value,
        Option<Vec>.None => Vec.new(),
    };
    let _again: Option<Vec> = opt;
    v.len()
}
"#;
    let um = parse_module(uam).unwrap();
    let uchk = axiom::check::check_module(&um);
    assert!(
        uchk.diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE after destructuring move, got: {:?}",
        uchk.diagnostics
    );
}

#[test]
fn wave7_b4_compact_numeric_types_and_packed_vec_u8_f32() {
    let src = r#"module wave7_b4_compact
struct Pixel {
    r: u8,
    g: u8,
    b: u8,
}

fn add_u8_safe(a: u8, b: u8) -> u8
    requires { a + b <= 255 }
{
    a + b
}

fn clamp_i32_safe(x: i32) -> i32
    requires { x >= -1000 && x <= 1000 }
{
    x + 50
}

fn sum_u8_proven(buf: Vec<u8>, n: u64) -> u64
    requires { n <= buf.len() && n <= 1000 }
{
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < n
        invariant { i <= n }
        invariant { acc <= i * 255 }
        decreases { n - i }
    {
        acc = acc + buf.get(i);
        i = i + 1;
    }
    acc
}

fn scale_f32_proven(mut buf: Vec<f32>, n: u64) -> u64
    requires { n <= buf.len() }
{
    let mut i: u64 = 0;
    while i < n
        invariant { i <= n }
        invariant { n <= buf.len() }
        decreases { n - i }
    {
        let x: f32 = buf.get(i);
        buf.set(i, x * 2.0);
        i = i + 1;
    }
    n
}

fn work() -> u64 {
    let bsum: u8 = add_u8_safe(100, 120);
    let _c32: i32 = clamp_i32_safe(-25);

    // Truly packed Vec<u8> (1 byte/elem) vs Vec<f32> (4 bytes/elem) vs Vec (8 bytes/elem)
    let mut v8: Vec<u8> = Vec<u8>.new();
    let mut vf: Vec<f32> = Vec<f32>.new();
    let mut v64: Vec = Vec.new();
    let mut i: u64 = 0;
    while i < 100 {
        v8.push(i);
        vf.push(0.5);
        v64.push(i);
        i = i + 1;
    }
    // Check true u8 wrap/truncation on push(300) => 44
    v8.push(300);
    let popped_u8: u64 = v8.pop();

    // Check true IEEE-754 f32 precision rounding (1.0/3.0 as f32 != 1.0/3.0 as f64!)
    let mut vf_prec: Vec<f32> = Vec<f32>.new();
    vf_prec.push(1.0 / 3.0);
    let f32_val: f64 = vf_prec.get(0);
    let diff: f64 = f32_val - (1.0 / 3.0);
    let abs_diff: f64 = if diff < 0.0 { 0.0 - diff } else { diff };
    // f32 rounding error for 1/3 is ~9.93e-9 (strictly > 1e-10 and < 1e-7)
    let f32_real: u64 = if abs_diff > 0.0000000001 && abs_diff < 0.0000001 { 1 } else { 0 };

    // Memory footprint checks: 100 bytes vs 400 bytes vs 800 bytes (8x / 2x reduction!)
    let bytes_ok: u64 = if v8.bytes() == 100 && vf.bytes() == 400 && v64.bytes() == 800 {
        1
    } else {
        0
    };

    let s8: u64 = sum_u8_proven(v8, 100);
    let _scaled: u64 = scale_f32_proven(mut vf, 100);
    // 100 * (0.5 * 2.0) = 100.0
    let f32_sum_ok: u64 = if vf.sum() > 99.99 && vf.sum() < 100.01 { 1 } else { 0 };

    // SoA Vec<Pixel> with packed u8 columns!
    let mut img: Vec<Pixel> = Vec<Pixel>.new();
    img.push(Pixel { r: 10, g: 20, b: 30 });
    img.push(Pixel { r: 40, g: 50, b: 60 });
    let mut pix_sum: u64 = 0;
    for p in img {
        pix_sum = pix_sum + p.r + p.g + p.b;
    }

    bsum + popped_u8 + s8 + pix_sum + f32_real * 10000 + bytes_ok * 20000 + f32_sum_ok * 40000
}

fn main() -> u64 {
    let base: u64 = Mem.live_allocs();
    let ans: u64 = work();
    let leaked: u64 = Mem.live_allocs() - base;
    let leak_ok: u64 = if leaked == 0 { 100000 } else { 0 };
    ans + leak_ok
}
"#;
    let m = parse_module(src).expect("parse wave7_b4");
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "b4 check errors: {:?}", chk.diagnostics);

    // 1. Z3 SMT proves compact numeric refinement functions AND Vec<u8>/Vec<f32> bounds!
    let smt = axiom::smt::verify_module(&m);
    let mut proven = BTreeSet::new();
    for fname in [
        "add_u8_safe",
        "clamp_i32_safe",
        "sum_u8_proven",
        "scale_f32_proven",
    ] {
        let fv = smt
            .iter()
            .find(|r| r.fn_name == fname)
            .unwrap_or_else(|| panic!("missing SMT result for {fname}"));
        assert_eq!(
            fv.status,
            axiom::smt::VerifyStatus::Proven,
            "expected Z3 Proven for {fname}, got {:?}",
            fv
        );
        proven.insert(fname.to_string());
    }

    // 2. Z3 SMT rejects out-of-range u8 / i32 arithmetic!
    let bad_compact = r#"module wave7_b4_bad
fn bad_u8(a: u8) -> u8 { a + 1 }
fn bad_i32(x: i32) -> i32 { x + 1 }
"#;
    let bm = parse_module(bad_compact).expect("parse bad_compact");
    assert!(!axiom::check::check_module(&bm).has_errors());
    let bsmt = axiom::smt::verify_module(&bm);
    for fname in ["bad_u8", "bad_i32"] {
        let fv = bsmt.iter().find(|r| r.fn_name == fname).unwrap();
        assert_eq!(
            fv.status,
            axiom::smt::VerifyStatus::ProofFailed,
            "expected Z3 ProofFailed for {fname}, got {:?}",
            fv
        );
    }

    // 3. LLVM IR inlines packed `i8` and `float` loads/stores for proven Vec<u8> & Vec<f32>!
    let (ir, _elided, _guarded, _tables, opt_stats, _metal) =
        axiom::codegen_llvm::emit_llvm_ir_full(&m, &proven).expect("llvm ir b4");
    assert!(
        ir.contains("getelementptr inbounds i8,") && ir.contains("load i8,"),
        "expected inline packed i8 GEP/load for proven Vec<u8>"
    );
    assert!(
        ir.contains("getelementptr inbounds float,")
            && ir.contains("load float,")
            && ir.contains("fptrunc double "),
        "expected inline packed float GEP/load/fptrunc for proven Vec<f32>"
    );
    assert!(
        opt_stats.ssa_bounds_elided >= 3,
        "expected >= 3 Z3-proven bounds elisions on Vec<u8>/Vec<f32>, got {}",
        opt_stats.ssa_bounds_elided
    );

    // Expected: bsum(220) + popped_u8(44) + s8(4950) + pix_sum(210) + 10000 + 20000 + 40000 + 100000
    let expected: u64 = 220 + 44 + 4950 + 210 + 70_000 + 100_000;

    // 4. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("main", &mut [])
            .expect("interp b4")
            .as_i128()
            .unwrap() as u64,
        expected
    );

    // 5. ARM64 Native JIT (with proofs, 0 leaks!)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jit = axiom::codegen_arm64::jit_run_arm64_with_proofs(&m, &proven).expect("jit b4");
        assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));
    }

    // 6. x86_64 Native JIT codegen (with proofs!)
    let _x64 = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes_with_proofs(&m, &proven)
        .expect("x86_64 jit b4");

    // 7. LLVM Native executable (0 leaks!)
    let out_bin = std::env::temp_dir().join("axiom_wave7_b4_llvm");
    let built = compile_to_native(&m, &proven, &out_bin, false).expect("llvm b4");
    let out = Command::new(&built.bin_path).output().expect("exec b4");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {expected}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {exp_line}, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn wave8_c1_work_stealing_pool_and_zero_cost_iterator_fusion() {
    let src = r#"module wave8_c1_ws_fusion
fn work_unit(seed: u64) -> u64 {
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < 64 {
        acc = acc + (seed + i);
        i = i + 1;
    }
    acc
}

fn test_work_stealing_nested_spawn() -> u64 {
    let ch: Channel<u64> = Channel<u64>.new();
    let mut w: u64 = 0;
    while w < 16 {
        let id: u64 = w + 1;
        spawn {
            // Nested spawn inside pool worker exercises helping-wait (zero deadlock!)
            spawn {
                ch.send(work_unit(id));
            }
            ch.send(id * 10);
        }
        w = w + 1;
    }
    Task.join_all();
    let mut total: u64 = 0;
    let mut k: u64 = 0;
    while k < 32 {
        total = total + ch.recv();
        k = k + 1;
    }
    total
}

fn test_fused_iterators() -> u64 {
    let mut v: Vec = Vec.new();
    let mut i: u64 = 0;
    while i < 50 {
        v.push(i + 1);
        i = i + 1;
    }
    let scale: u64 = 3;
    let bias: u64 = 1;
    let threshold: u64 = 25;

    // Measure allocations around 3-stage `.filter().map().filter().fold()` + `.filter().map().sum()`:
    // True stream fusion must allocate ZERO intermediate Vecs (0 live delta, 0 freed delta)!
    let live_before: u64 = Mem.live_allocs();
    let freed_before: u64 = Mem.freed_allocs();

    let folded: u64 = v
        .filter(|x| x % 2 == 0)
        .map(|x| x * scale + bias)
        .filter(|y| y > threshold)
        .fold(0, |acc, z| acc + z);

    let summed: u64 = v
        .filter(|x| x > 40)
        .map(|x| x * 2)
        .sum();

    let live_delta: u64 = Mem.live_allocs() - live_before;
    let freed_delta: u64 = Mem.freed_allocs() - freed_before;
    let zero_alloc_ok: u64 = if live_delta == 0 && freed_delta == 0 { 100000 } else { 0 };

    // Multi-stage collecting pipeline: 3 stages fused into 1 single output Vec allocation!
    let mapped: Vec = v
        .map(|x| x + 1)
        .filter(|y| y % 5 == 0)
        .map(|z| z * 2);
    let msum: u64 = mapped.sum();

    folded + summed + msum + zero_alloc_ok
}

fn main() -> u64 {
    let base: u64 = Mem.live_allocs();
    let ws: u64 = test_work_stealing_nested_spawn();
    let fi: u64 = test_fused_iterators();
    let leaked: u64 = Mem.live_allocs() - base;
    let leak_ok: u64 = if leaked == 0 { 1000000 } else { 0 };
    ws + fi + leak_ok
}
"#;
    let m = parse_module(src).expect("parse wave8_c1");
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "c1 check errors: {:?}", chk.diagnostics);

    // 1. Verify mono pass actually fuses all 3 chained iterator pipelines!
    let mut mono_probe = m.clone();
    let mstats = axiom::mono::specialize_module(&mut mono_probe);
    assert!(
        mstats.iterator_chains_fused >= 3,
        "expected >= 3 fused iterator chains, got {}",
        mstats.iterator_chains_fused
    );

    // 2. Interpreter reference
    let mut interp = Interpreter::new(&m, 1);
    interp.world.max_steps = 500_000;
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp c1")
        .as_i128()
        .unwrap() as u64;
    assert!(
        expected >= 1_100_000,
        "expected both zero_alloc_ok (100000) and leak_ok (1000000) flags, got {expected}"
    );

    // 3. ARM64 Native JIT: executes nested spawns on persistent Work-Stealing Pool + 0-alloc fused iterators!
    let workers = unsafe { axiom::backend::jit_rt::axiom_ws_pool_workers() };
    let exec_before = unsafe { axiom::backend::jit_rt::axiom_ws_pool_executed() };
    assert!(workers >= 2, "expected >= 2 work-stealing pool workers");

    let jit = jit_run_native(&m).expect("jit c1");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let exec_after = unsafe { axiom::backend::jit_rt::axiom_ws_pool_executed() };
    assert!(
        exec_after >= exec_before + 32,
        "expected >= 32 work-stealing tasks executed (before={exec_before}, after={exec_after})"
    );

    // 4. x86_64 Native JIT codegen succeeds cleanly
    let _x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 jit c1");

    // 5. LLVM Native executable matches bit-for-bit with 0 intermediate Vec allocations & 0 leaks!
    let out_bin = std::env::temp_dir().join("axiom_wave8_c1_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm c1");
    let out = Command::new(&built.bin_path).output().expect("exec c1");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {expected}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {exp_line}, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn wave8_c2_disk_csg_z3_proof_cache_and_production_c_bindgen() {
    // Part A: Persistent Disk-Backed CSG Z3 Proof Cache + Early Cutoff across reloads
    let build_mod = |helper_body: &str| {
        let mut s = format!(
            "module wave8_c2_cache\n\
             fn helper_add(a: u64, b: u64) -> u64\n\
                 requires {{ a <= 1000 && b <= 1000 }}\n\
                 ensures |r| {{ r == a + b }}\n\
             {{ {helper_body} }}\n\
             fn caller_top(x: u64) -> u64\n\
                 requires {{ x <= 500 }}\n\
                 ensures |r| {{ r == x + 10 }}\n\
             {{ helper_add(x, 10) }}\n\
             fn byte_safe(a: u8, b: u8) -> u8\n\
                 requires {{ a + b <= 255 }}\n\
             {{ a + b }}\n"
        );
        for i in 0..22 {
            s.push_str(&format!(
                "fn service_{i}(x: u64) -> u64\n\
                     requires {{ x <= 10000 }}\n\
                     ensures |r| {{ r == x + {i} }}\n\
                 {{ x + {i} }}\n"
            ));
        }
        parse_module(&s).expect("parse c2 cache module")
    };

    let cache_dir =
        std::env::temp_dir().join(format!("axiom_wave8_c2_cache_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache_dir);
    std::fs::create_dir_all(&cache_dir).unwrap();

    // Run 1: Cold cache — verifies all 25 functions and atomically writes `.axiom/proof_cache.tsv`
    let m1 = build_mod("a + b");
    let (t0_1, v1, st1) = axiom::incremental::verify_module_with_disk_cache(&m1, &cache_dir);
    assert!(!t0_1.has_errors());
    assert!(
        v1.iter()
            .all(|v| v.status == axiom::smt::VerifyStatus::Proven),
        "all 25 fns must be Proven on cold run: {:?}",
        v1
    );
    assert_eq!(st1.cache_hits, 0);
    assert_eq!(st1.z3_invocations, 25);
    assert!(cache_dir.join(".axiom").join("proof_cache.tsv").exists());

    // Run 2: Warm reload from disk — 0 Z3 invocations, 25/25 cache hits!
    let (t0_2, v2, st2) = axiom::incremental::verify_module_with_disk_cache(&m1, &cache_dir);
    assert!(!t0_2.has_errors());
    assert!(v2
        .iter()
        .all(|v| v.status == axiom::smt::VerifyStatus::Proven));
    assert_eq!(
        st2.z3_invocations, 0,
        "warm disk cache should run 0 Z3 queries"
    );
    assert_eq!(st2.cache_hits, 25, "warm disk cache should hit all 25 fns");

    // Run 3: Edit ONLY `helper_add` body (preserving its spec) -> Early Cutoff!
    // Only `helper_add` re-runs Z3; `caller_top` and all 23 other fns hit disk cache!
    let m2 = build_mod("let s: u64 = b + a; s");
    let (t0_3, v3, st3) = axiom::incremental::verify_module_with_disk_cache(&m2, &cache_dir);
    assert!(!t0_3.has_errors());
    assert!(v3
        .iter()
        .all(|v| v.status == axiom::smt::VerifyStatus::Proven));
    assert_eq!(
        st3.z3_invocations, 1,
        "early cutoff should re-verify ONLY edited callee, got {}",
        st3.z3_invocations
    );
    assert_eq!(st3.cache_hits, 24);
    assert!(
        st3.early_cutoffs >= 1,
        "expected >= 1 early cutoff event for caller_top"
    );
    let _ = std::fs::remove_dir_all(&cache_dir);

    // Part B: Production C Header Bindgen (`#define`, `enum`, `typedef`, `struct`, callbacks, RAII `impl Drop`, `pkg-config`)
    let real_c_header = r#"
#ifndef DEMO_SQLITE_ZLIB_H
#define DEMO_SQLITE_ZLIB_H

#include <stdint.h>
#include <stddef.h>

#define SQLITE_OK 0
#define SQLITE_ROW 100
#define SQLITE_ERR_NEG (-1)
#define ZLIB_MAGIC 0x1F8B

typedef enum {
    MODE_READ = 1,
    MODE_WRITE = 2,
    MODE_RDWR = 3
} OpenMode;

typedef struct {
    uint32_t id;
    float score;
    uint8_t flags;
} MetricRow;

typedef struct sqlite3 sqlite3;
typedef void* gzFile;
typedef int (*sqlite3_callback)(void*, int, char**, char**);

SQLITE_API sqlite3* sqlite3_open_handle(const char *filename, OpenMode mode);
SQLITE_API int sqlite3_exec_query(sqlite3 *db, const char *sql, sqlite3_callback cb);
SQLITE_API int sqlite3_close(sqlite3 *db);

ZEXTERN gzFile gzopen(const char *path, const char *mode);
ZEXTERN int32_t gzread(gzFile file, void *buf, uint32_t len);
ZEXTERN int gzclose(gzFile file);

#endif
"#;
    let rep =
        axiom::ai::bindgen::bindgen_c_header_with_opts(real_c_header, "demo_c_libs", Some("zlib"));
    assert!(
        rep.tier0_verified,
        "generated production C bindgen module MUST pass Tier 0 check with 0 errors:\n{}",
        rep.axiom_source
    );
    assert!(
        rep.constants_bound >= 7,
        "expected >= 7 #define + enum constants, got {}",
        rep.constants_bound
    );
    assert_eq!(rep.structs_bound, 1, "expected MetricRow struct bound");
    assert_eq!(
        rep.functions_bound, 6,
        "expected 6 extern C fns bound, got {}",
        rep.functions_bound
    );
    assert_eq!(
        rep.raii_wrappers_generated, 2,
        "expected 2 auto-synthesized RAII impl Drop wrappers (Sqlite3 + GzFile), got {:?}\n{}",
        rep.raii_wrappers, rep.axiom_source
    );
    assert!(rep.axiom_source.contains("pub struct MetricRow"));
    assert!(rep.axiom_source.contains("id: u32,"));
    assert!(rep.axiom_source.contains("score: f32,"));
    assert!(rep.axiom_source.contains("flags: u8,"));
    assert!(rep.axiom_source.contains("impl Drop for Sqlite3"));
    assert!(rep.axiom_source.contains("impl Drop for GzFile"));
    assert!(rep.axiom_source.contains("-> Tainted<i32> uses { Ffi }"));
    assert!(!rep.link_flags.is_empty());

    let js = axiom::ai::bindgen::render_bindgen_json(&rep);
    assert!(
        axiom::util::json::parse(&js).is_some(),
        "invalid bindgen JSON: {js}"
    );
    assert!(js.contains("\"raii_wrappers_generated\": 2"));
}

#[test]
fn wave8_c3_cross_language_benchmark_arena_checksum_verified() {
    let rep = axiom::bench::run_cross_language_arena(axiom::bench::ArenaConfig::quick())
        .expect("cross-language arena failed");
    assert_eq!(rep.workloads.len(), 7);
    assert!(
        rep.detected_tools.iter().any(|t| t == "axiom-llvm"),
        "expected axiom-llvm in detected tools: {:?}",
        rep.detected_tools
    );
    assert!(
        rep.detected_tools.iter().any(|t| t == "clang -O3"),
        "expected clang -O3 in detected tools: {:?}",
        rep.detected_tools
    );

    // Every workload must have checksum-verified results across Axiom + C (and Rust/Go/Python when present).
    for w in &rep.workloads {
        assert!(
            w.entries.len() >= 2,
            "workload {} had too few engines: {:?}",
            w.id,
            w.entries
        );
        for e in &w.entries {
            assert_eq!(
                e.checksum, w.expected_checksum,
                "checksum mismatch in {} for {}",
                w.id, e.engine
            );
        }
    }
    let proven_w = rep
        .workloads
        .iter()
        .find(|w| w.id == "proven_vec_sum")
        .unwrap();
    assert!(
        proven_w.z3_proven_fns >= 1,
        "expected Z3 proven fn in proven_vec_sum workload"
    );

    let human = axiom::bench::render_arena_human(&rep);
    assert!(human.contains("soa_particles"));
    assert!(human.contains("proven_vec_sum"));
    assert!(human.contains("fused_iter_pipeline"));
    assert!(human.contains("work_stealing_parallel"));
    assert!(human.contains("hash_map_heavy"));
    let js = axiom::bench::render_arena_json(&rep);
    assert!(
        axiom::util::json::parse(&js).is_some(),
        "invalid arena JSON: {js}"
    );
}

#[test]
fn wave9_vec_with_capacity_reserve_soa_prealloc_and_inline_push() {
    let src = r#"
module wave9_prealloc

struct Particle {
    id: u64,
    x: f64,
    vx: f64,
    flags: u8,
    weight: f32,
}

fn sum_prealloc_proven(n: u64) -> u64
    requires { n <= 10000 }
{
    let mut v: Vec = Vec.with_capacity(n);
    let mut i: u64 = 0;
    while i < n
        invariant { i <= n && v.len() == i }
        decreases { n - i }
    {
        v.push(i * 3 + 1);
        i = i + 1;
    }
    v.reserve(n + 16);
    let mut acc: u64 = 0;
    let mut k: u64 = 0;
    while k < n
        invariant { k <= n }
        decreases { n - k }
    {
        acc = acc +% v.get(k);
        k = k + 1;
    }
    acc
}

fn test_all_containers() -> u64 {
    // 1. Pre-allocated u64 Vec + Z3 proven sum
    let s_u64: u64 = sum_prealloc_proven(200);

    // 2. Pre-allocated Vec<f64> + reserve
    let mut vf: Vec<f64> = Vec<f64>.with_capacity(32);
    vf.reserve(64);
    let mut j: u64 = 0;
    while j < 50 {
        vf.push(1.5);
        j = j + 1;
    }
    let fsum_ok: u64 = if vf.sum() > 74.9 && vf.sum() < 75.1 { 1 } else { 0 };

    // 3. Packed Vec<u8> & Vec<f32> with_capacity + reserve
    let mut vu8: Vec<u8> = Vec<u8>.with_capacity(128);
    vu8.reserve(256);
    let mut b: u64 = 0;
    while b < 100 {
        vu8.push((b & 255));
        b = b + 1;
    }
    let u8_ok: u64 = if vu8.bytes() == 100 && vu8.sum() == 4950 { 1 } else { 0 };

    let mut vf32: Vec<f32> = Vec<f32>.with_capacity(64);
    vf32.reserve(128);
    let mut m: u64 = 0;
    while m < 80 {
        vf32.push(2.0);
        m = m + 1;
    }
    let f32_ok: u64 = if vf32.bytes() == 320 && vf32.sum() > 159.9 && vf32.sum() < 160.1 { 1 } else { 0 };

    // 4. Auto-SoA Vec<Particle>.with_capacity(n) + pts.reserve(n * 2) across all 5 heterogeneous columns!
    let mut pts: Vec<Particle> = Vec<Particle>.with_capacity(100);
    pts.reserve(200);
    let mut p: u64 = 0;
    while p < 150 {
        pts.push(Particle { id: p, x: 2.0, vx: 1.0, flags: 3, weight: 0.5 });
        p = p + 1;
    }
    let mut p_acc: f64 = 0.0;
    let mut p_flags: u64 = 0;
    for pt in pts {
        p_acc += pt.x + pt.vx * 0.5;
        p_flags = p_flags +% pt.flags;
    }
    // 150 * 2.5 = 375.0, 150 * 3 = 450
    let soa_ok: u64 = if p_acc > 374.9 && p_acc < 375.1 && p_flags == 450 { 1 } else { 0 };

    s_u64 + fsum_ok * 1000000 + u8_ok * 10000000 + f32_ok * 100000000 + soa_ok * 1000000000
}

fn main() -> u64 {
    let base: u64 = Mem.live_allocs();
    let res: u64 = test_all_containers();
    let after: u64 = Mem.live_allocs();
    let leaked: u64 = if after > base { after - base } else { 0 };
    res + leaked * 10000000000
}
"#;
    // Expected s_u64 = sum_{i=0..199} (3i + 1) = 3 * 199 * 200 / 2 + 200 = 59700 + 200 = 59900
    // All 4 ok flags = 1, leaked = 0 => 1_111_059_900
    let expected: u64 = 1_111_059_900;

    let m = parse_module(src).expect("parse wave9 module");
    let chk = axiom::check::check_module(&m);
    assert!(!chk.has_errors(), "check errors: {:?}", chk.diagnostics);

    // Z3 SMT proof must prove `sum_prealloc_proven` (requires + invariant + reserve preserves len!)
    let vrep = axiom::smt::verify_module(&m);
    let proven: std::collections::BTreeSet<String> = vrep
        .iter()
        .filter(|f| f.status == VerifyStatus::Proven)
        .map(|f| f.fn_name.clone())
        .collect();
    assert!(
        proven.contains("sum_prealloc_proven"),
        "expected sum_prealloc_proven to be Z3 Proven, got: {:?}",
        vrep
    );

    // 1. Interpreter parity
    let mut interp = Interpreter::new(&m, 0);
    let interp_val = interp.call_fn("main", &mut []).expect("interpreter wave9");
    assert_eq!(interp_val, Value::U64(expected), "interpreter mismatch");

    // 2. LLVM IR check (`noalias` allocators + pre-allocation + inline packed push) + native execution (0 leaks!)
    let (ir, _, _, _) = emit_llvm_ir(&m, &proven).expect("emit llvm ir wave9");
    assert!(
        ir.contains("declare noalias ptr @axiom_vec_with_capacity(i64)"),
        "expected noalias @axiom_vec_with_capacity in LLVM IR"
    );
    assert!(
        ir.contains("call ptr @axiom_vec_with_capacity(i64"),
        "expected call to @axiom_vec_with_capacity in LLVM IR"
    );
    assert!(
        ir.contains("call ptr @axiom_vec_u8_with_capacity(i64"),
        "expected call to @axiom_vec_u8_with_capacity in LLVM IR"
    );
    assert!(
        ir.contains("call ptr @axiom_vec_f32_with_capacity(i64"),
        "expected call to @axiom_vec_f32_with_capacity in LLVM IR"
    );
    assert!(
        ir.contains("vu8push_fast") && ir.contains("vf32push_fast"),
        "expected inline packed fast-path push in LLVM IR"
    );
    assert!(
        ir.contains("!tbaa !9") && ir.contains("!tbaa !10"),
        "expected AxVecHeader/AxVecElem TBAA metadata in LLVM IR"
    );
    // Verify proven-capacity `push_unchecked` elided the grow branch in `sum_prealloc_proven`!
    let sp_start = ir
        .find("define i64 @axiom_fn_sum_prealloc_proven")
        .expect("missing sum_prealloc_proven in LLVM IR");
    let sp_end = ir[sp_start..]
        .find("\n}\n")
        .map(|off| sp_start + off)
        .unwrap_or(ir.len());
    let sp_ir = &ir[sp_start..sp_end];
    assert!(
        !sp_ir.contains("vpush_grow"),
        "expected proven-capacity push_unchecked to elide vpush_grow in sum_prealloc_proven:\n{sp_ir}"
    );
    let out_dir = std::env::temp_dir().join(format!("axiom_wave9_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out_dir);
    let build = compile_to_native(&m, &proven, &out_dir, true).expect("llvm compile wave9");
    let out = std::process::Command::new(&build.bin_path)
        .output()
        .expect("run native wave9");
    assert!(
        out.status.success(),
        "native wave9 failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let native_val = stdout
        .split_whitespace()
        .last()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("unexpected native stdout: {stdout:?}"));
    assert_eq!(
        native_val, expected,
        "native LLVM result mismatch (or memory leak detected! stdout={stdout:?})"
    );
    let _ = std::fs::remove_dir_all(&out_dir);

    // 3. ARM64 & x86_64 JIT compilation & execution (validates inline 8-instruction fast-path Vec.push!)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jit = axiom::backend::codegen_arm64::jit_run_arm64_with_proofs(&m, &proven)
            .expect("ARM64 JIT wave9 failed");
        assert_eq!(
            jit.value,
            axiom::codegen_arm64::JitValue::U64(expected),
            "ARM64 JIT wave9 mismatch (or leak!)"
        );
    }
    let x86_art =
        axiom::backend::codegen_x86_64::compile_to_x86_64_jit_bytes_with_proofs(&m, &proven)
            .expect("x86_64 JIT codegen wave9 failed");
    assert!(!x86_art.bytes.is_empty());

    // 4. Strict IEEE-754 bit-exact `VecAxpyReduce` (NEON/SSE2 4-wide lane compute + exact left-to-right acc)
    let axpy_src = r#"
module wave9_axpy_reduce
struct Body { x: f64, vx: f64, mass: f64 }
fn run_exact() -> f64 {
    let n: u64 = 131; // non-multiple of 4 to exercise both NEON/SSE2 main loop + scalar tail
    let mut bs: Vec<Body> = Vec<Body>.with_capacity(n);
    let mut i: u64 = 0;
    while i < n {
        let fi: f64 = i * 0.1 + 0.3;
        let fv: f64 = (i % 7) * 0.17 - 0.11;
        bs.push(Body { x: fi, vx: fv, mass: 1.0 });
        i = i + 1;
    }
    let mut acc: f64 = 0.0;
    for b in bs {
        acc += b.x + b.vx * 0.37;
    }
    acc
}
fn main() -> f64 { run_exact() }
"#;
    let am = parse_module(axpy_src).expect("parse wave9_axpy_reduce");
    let achk = axiom::check::check_module(&am);
    assert!(
        !achk.has_errors(),
        "axpy check errors: {:?}",
        achk.diagnostics
    );
    let mut ainterp = Interpreter::new(&am, 0);
    let Value::F64(interp_f64) = ainterp.call_fn("main", &mut []).expect("interp axpy") else {
        panic!("expected F64 from axpy interpreter");
    };
    assert!(interp_f64.is_finite());
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let empty = std::collections::BTreeSet::new();
        let ajit = axiom::backend::codegen_arm64::jit_run_arm64_with_proofs(&am, &empty)
            .expect("ARM64 JIT axpy failed");
        assert!(
            ajit.simd_loops_vectorized >= 1,
            "expected strict IEEE-754 VecAxpyReduce SIMD loop to fire, got simd_loops_vectorized={}",
            ajit.simd_loops_vectorized
        );
        let axiom::codegen_arm64::JitValue::F64(jit_f64) = ajit.value else {
            panic!("expected F64 from ARM64 JIT axpy");
        };
        assert_eq!(
            jit_f64.to_bits(),
            interp_f64.to_bits(),
            "VecAxpyReduce MUST be 100% IEEE-754 bit-exact! jit={jit_f64} interp={interp_f64}"
        );
    }
    let empty_set = std::collections::BTreeSet::new();
    let ax86 =
        axiom::backend::codegen_x86_64::compile_to_x86_64_jit_bytes_with_proofs(&am, &empty_set)
            .expect("x86_64 JIT axpy failed");
    assert!(
        ax86.simd_loops_vectorized >= 1,
        "expected x86_64 SSE2 VecAxpyReduce SIMD loop to fire, got {}",
        ax86.simd_loops_vectorized
    );

    // 5. Mutability check: calling `.reserve()` on immutable Vec must be rejected!
    let bad_src = r#"
module bad_reserve
fn main() -> u64 {
    let v: Vec = Vec.with_capacity(10);
    v.reserve(20);
    v.len()
}
"#;
    let bad_m = parse_module(bad_src).expect("parse bad_reserve");
    let bad_chk = axiom::check::check_module(&bad_m);
    assert!(
        bad_chk
            .diagnostics
            .iter()
            .any(|d| d.code == "IMMUTABLE_MUTATION"),
        "expected IMMUTABLE_MUTATION for reserve on immutable Vec, got: {:?}",
        bad_chk.diagnostics
    );
}

#[test]
fn wave10_vrp_branchless_fast_obj_lockfree_swisstable_and_autofix() {
    // 1. Pillar 1 + 4 + 5: Local `let` inference + SSA VRP (`& 1023` -> branchless `Select`, zero ovf trap)
    //    + SwissTable 16B SIMD `Map.with_capacity` / `StrMap.with_capacity` / `reserve` + `arena` + 0 leaks!
    let src = r#"
module wave10_all
fn bench_vrp_and_swiss() -> u64 {
    let n = 128;
    let mut v = Vec.with_capacity(n);
    let mut i = 0;
    while i < n {
        v.push((i * 5 + 1) & 1023);
        i = i + 1;
    }
    // Fused iterator inlined + VRP proves `x * 3 + 1` overflow-free -> branchless `Select`!
    let iter_sum = v
        .filter(|x| x % 2 == 0)
        .map(|x| x * 3 + 1)
        .fold(0, |acc, y| acc +% y);

    // SwissTable Map with edge-case keys (0 and u64::MAX!) + reserve + remove
    let mut m = Map.with_capacity(64);
    m.reserve(256);
    m.set(0, 111);
    m.set(18446744073709551615, 222);
    let mut k = 1;
    while k <= 100 {
        m.set(k * 17, k * 3);
        k = k + 1;
    }
    let removed = m.remove(34);
    let map_ok = if m.get(0) == 111
        && m.get(18446744073709551615) == 222
        && m.has(0)
        && !m.has(34)
        && removed
        && m.get(51) == 9
        && m.len() == 101
    {
        1
    } else {
        0
    };

    // SwissTable StrMap with_capacity + reserve
    let mut sm = StrMap.with_capacity(16);
    sm.reserve(64);
    sm.set("alpha", 10);
    sm.set("beta", 20);
    sm.set("gamma", 30);
    let sm_ok = if sm.get("alpha") + sm.get("beta") + sm.get("gamma") == 60
        && sm.remove("beta")
        && !sm.has("beta")
        && sm.len() == 2
    {
        1
    } else {
        0
    };

    // Arena-scoped SwissTable Map (0 heap alloc leaks!)
    let mut arena_ok = 0;
    arena {
        let mut am = Map.with_capacity(32);
        am.set(7, 42);
        am.set(99, 58);
        if am.get(7) + am.get(99) == 100 {
            arena_ok = 1;
        }
    }

    // Lock-free Channel (including sending `0`!) + inline zero-malloc `spawn` (<= 4 captures)
    let ch = Channel<u64>.new();
    let a = 19;
    let b = 23;
    spawn {
        ch.send(0);
        ch.send(a + b);
    }
    Task.join_all();
    let r1 = ch.recv();
    let r2 = ch.recv();
    let chan_ok = if r1 + r2 == 42 { 1 } else { 0 };

    iter_sum + map_ok * 1000000 + sm_ok * 10000000 + arena_ok * 100000000 + chan_ok * 1000000000
}

fn main() -> u64 {
    let base = Mem.live_allocs();
    let res = bench_vrp_and_swiss();
    let after = Mem.live_allocs();
    let leaked = if after > base { after - base } else { 0 };
    res + leaked * 10000000000
}
"#;
    let m = parse_module(src).expect("parse wave10");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "wave10 check errors: {:?}",
        chk.diagnostics
    );

    // 1. Interpreter baseline
    let mut interp = Interpreter::new(&m, 0);
    let Value::U64(expected) = interp.call_fn("main", &mut []).expect("interp wave10") else {
        panic!("expected U64");
    };
    assert!(
        expected > 1_111_000_000 && expected < 2_000_000_000,
        "unexpected wave10 result: {expected}"
    );

    // 2. LLVM IR check: VRP eliminated overflow trap in fused filter/map/fold (select + nuw!)
    //    AND inline zero-malloc `axiom_spawn_task_inline` AND `noalias @axiom_map_with_capacity`!
    let empty = BTreeSet::new();
    let (ir, _, _, _) = emit_llvm_ir(&m, &empty).expect("emit llvm ir wave10");
    assert!(
        ir.contains("declare noalias ptr @axiom_map_with_capacity(i64)"),
        "expected noalias @axiom_map_with_capacity in LLVM IR"
    );
    assert!(
        ir.contains("call void @axiom_spawn_task_inline("),
        "expected zero-malloc @axiom_spawn_task_inline in LLVM IR"
    );
    assert!(
        ir.contains("select i1 "),
        "expected branchless VRP-enabled `select i1` for fused filter/map/fold in LLVM IR"
    );
    let out_dir = std::env::temp_dir().join(format!("axiom_wave10_llvm_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out_dir);
    let built = compile_to_native(&m, &empty, &out_dir, false).expect("llvm compile wave10");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("run llvm wave10");
    assert!(
        out.status.success(),
        "llvm wave10 failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let llvm_val = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .last()
        .and_then(|s| s.parse::<u64>().ok())
        .expect("parse llvm wave10 stdout");
    assert_eq!(llvm_val, expected, "LLVM wave10 mismatch (or leak!)");
    let _ = std::fs::remove_dir_all(&out_dir);

    // 3. ARM64 JIT + Direct Fast Mach-O `.o` Linked AOT Binary (Pillar 2 + 3 + 4!)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jit = axiom::backend::codegen_arm64::jit_run_arm64_with_proofs(&m, &empty)
            .expect("ARM64 JIT wave10 failed");
        assert_eq!(
            jit.value,
            axiom::codegen_arm64::JitValue::U64(expected),
            "ARM64 JIT wave10 mismatch (or leak!)"
        );

        let fast_bin =
            std::env::temp_dir().join(format!("axiom_wave10_fast_obj_{}", std::process::id()));
        let fast_res =
            axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&m, &empty, &fast_bin)
                .expect("ARM64 fast linked Mach-O `.o` build failed");
        assert!(fast_res.macho_bytes > 0);
        let fout = Command::new(&fast_res.bin_path)
            .output()
            .expect("run fast linked wave10");
        assert!(
            fout.status.success(),
            "fast linked wave10 failed: {}",
            String::from_utf8_lossy(&fout.stderr)
        );
        let fast_val = String::from_utf8_lossy(&fout.stdout)
            .split_whitespace()
            .last()
            .and_then(|s| s.parse::<u64>().ok())
            .expect("parse fast linked stdout");
        assert_eq!(fast_val, expected, "fast linked Mach-O `.o` mismatch!");
        let _ = std::fs::remove_file(&fast_bin);
    }

    // 4. x86_64 JIT codegen + ELF64 relocatable `.o` writer check
    let x86_art =
        axiom::backend::codegen_x86_64::compile_to_x86_64_jit_bytes_with_proofs(&m, &empty)
            .expect("x86_64 JIT wave10 failed");
    assert!(!x86_art.bytes.is_empty());
    let elf_obj = axiom::backend::native_obj::emit_x86_64_elf_object(
        &[0xe8, 0, 0, 0, 0, 0xc3],
        "main",
        &[(1, "axiom_vec_new".into())],
    );
    assert_eq!(&elf_obj[0..4], b"\x7fELF");
    assert_eq!(u16::from_le_bytes([elf_obj[16], elf_obj[17]]), 1); // ET_REL

    // 5. Pillar 5: AutoFix Tier 0 `IMMUTABLE_MUTATION` + Tier 1 Z3 `vec_oob` & `div_by_zero` repair!
    let broken_src = r#"
module wave10_autofix
fn safe_div(a: u64, b: u64) -> u64
    ensures |r| { r <= a }
{
    a / b
}
fn safe_read(v: Vec, idx: u64) -> u64
    ensures |r| { r >= 0 }
{
    v.get(idx)
}
fn push_item(x: u64) -> u64 {
    let v = Vec.with_capacity(4);
    v.push(x);
    v.len()
}
"#;
    let fix_rep = auto_fix_source(broken_src).expect("auto_fix_source wave10");
    assert!(
        fix_rep.fully_clean,
        "expected autofix to produce Tier 0 clean code, fixes={:?}, src:\n{}",
        fix_rep.applied_fixes, fix_rep.fixed_source
    );
    assert!(
        fix_rep.fully_proven,
        "expected autofix to Z3-prove repaired div0 + vec_oob + mut, fixes={:?}, src:\n{}",
        fix_rep.applied_fixes, fix_rep.fixed_source
    );
    assert!(fix_rep.fixed_source.contains("let mut v"));
    assert!(fix_rep.fixed_source.contains("b != 0"));
    assert!(fix_rep.fixed_source.contains("idx < v.len()"));
}

#[test]
fn wave11_vrp_fill_scalarize_direct_ld_chase_lev_par_reduce_simd_strbuf_and_autofix2() {
    let src = r#"
module wave11_all
fn test_fill_and_vrp() -> u64 {
    let n = 1024;
    let mut v = Vec.with_capacity(n);
    for i in 0..n {
        v.push((i * 7 + 3) & 1023);
    }
    let mut s = 0;
    for j in 0..n {
        s = s +% v.get(j);
    }
    s
}

fn test_par_reduce() -> u64 {
    let mut sum = 0;
    par_for i in 0..4096 reduce(+%: sum) {
        sum = sum +% ((i *% 2654435761) >> 16);
    }
    let mut xr = 0;
    par_for k in 0..2048 reduce(^: xr) {
        xr = xr ^ (k * 3 + 1);
    }
    (sum & 65535) + (xr & 65535)
}

fn test_strbuf_and_simd() -> u64 {
    let mut sb = StrBuf.with_capacity(256);
    for i in 0..40 {
        sb.push_str("{\"id\":");
        sb.push_u64(i);
        sb.push_str(",\"v\":");
        sb.push_u64(i * 11 + 2);
        sb.push_str("}\n");
    }
    let doc = sb.as_str();
    let lines = Str.count_byte(doc, 10);
    let mut acc = 0;
    let mut pos: i64 = 0;
    while pos >= 0 {
        let c = Str.find_byte(doc, 44, pos);
        if c < 0 {
            pos = -1;
        } else {
            acc = acc + Str.parse_u64_at(doc, c + 5);
            let nl = Str.find_byte(doc, 10, c + 5);
            pos = if nl < 0 { -1 } else { nl + 1 };
        }
    }
    let has_v = if Str.contains(doc, "\"v\":") && !Str.contains(doc, "\"nope\":") {
        1
    } else {
        0
    };
    let mut arena_len = 0;
    arena {
        let mut asb = StrBuf.with_capacity(64);
        asb.push_str("hello ");
        asb.push_slice("world!!", 0, 5);
        asb.push_byte(33);
        arena_len = asb.len();
    }
    lines * 100000 + acc + has_v * 10000000 + arena_len
}

fn main() -> u64 {
    let base = Mem.live_allocs();
    let a = test_fill_and_vrp();
    let b = test_par_reduce();
    let c = test_strbuf_and_simd();
    let after = Mem.live_allocs();
    let leaked = if after > base { after - base } else { 0 };
    (a & 1048575) + (b & 1048575) + c + leaked * 10000000000
}
"#;
    let m = parse_module(src).expect("parse wave11");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "wave11 check errors: {:?}",
        chk.diagnostics
    );

    // 1. Interpreter baseline (0 leaks!)
    let mut interp = Interpreter::new(&m, 0);
    interp.world.max_steps = 500_000;
    let Value::U64(expected) = interp.call_fn("main", &mut []).expect("interp wave11") else {
        panic!("expected U64");
    };
    assert!(
        expected > 10_000_000 && expected < 1_000_000_000,
        "unexpected wave11 result (or leak): {expected}"
    );

    // 2. Pillar 1 & 3 & 4 LLVM IR assertions:
    //    - Fill-loop scalarization (`store i64 1024, ptr ... !tbaa !9` + 0 overflow traps in `test_fill_and_vrp`!)
    //    - `@axiom_ws_parallel_for` + `@axiom_atomic_add_u64` + `@axiom_atomic_xor_u64`
    //    - `@axiom_strbuf_with_capacity` + `@axiom_str_find_byte` + `@axiom_str_count_byte`
    let empty = BTreeSet::new();
    let (ir, _, _, _) = emit_llvm_ir(&m, &empty).expect("emit llvm ir wave11");
    let f_start = ir.find("define i64 @axiom_fn_test_fill_and_vrp").unwrap();
    let f_end = ir[f_start..].find("\n}\n").unwrap();
    let fill_ir = &ir[f_start..f_start + f_end];
    assert!(
        !fill_ir.contains("@__axiom_panic_overflow"),
        "expected VRP to eliminate ALL overflow traps in fill loop:\n{fill_ir}"
    );
    assert!(
        fill_ir.contains("store i64 1024, ptr"),
        "expected fill-loop len scalarization (`__set_len`) in LLVM IR:\n{fill_ir}"
    );
    assert!(ir.contains("call void @axiom_ws_parallel_for("));
    assert!(ir.contains("call void @axiom_atomic_add_u64("));
    assert!(ir.contains("call void @axiom_atomic_xor_u64("));
    assert!(ir.contains("call ptr @axiom_strbuf_with_capacity("));
    assert!(ir.contains("call i64 @axiom_str_find_byte("));

    // LLVM Native execution (0 leaks!)
    let out_dir = std::env::temp_dir().join(format!("axiom_wave11_llvm_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out_dir);
    let built = compile_to_native(&m, &empty, &out_dir, false).expect("llvm compile wave11");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("run llvm wave11");
    assert!(
        out.status.success(),
        "llvm wave11 failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let llvm_val = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .last()
        .and_then(|s| s.parse::<u64>().ok())
        .expect("parse llvm wave11 stdout");
    assert_eq!(llvm_val, expected, "LLVM wave11 mismatch (or leak!)");
    let _ = std::fs::remove_dir_all(&out_dir);

    // 3. ARM64 JIT + Direct `/usr/bin/ld` Mach-O `.o` Linked AOT Binary (macOS ARM64 only!)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jit = axiom::backend::codegen_arm64::jit_run_arm64_with_proofs(&m, &empty)
            .expect("ARM64 JIT wave11 failed");
        assert_eq!(
            jit.value,
            axiom::codegen_arm64::JitValue::U64(expected),
            "ARM64 JIT wave11 mismatch (or leak!)"
        );

        let fast_bin =
            std::env::temp_dir().join(format!("axiom_wave11_fast_ld_{}", std::process::id()));
        let fast_res =
            axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&m, &empty, &fast_bin)
                .expect("ARM64 direct ld Mach-O `.o` build failed");
        let fout = Command::new(&fast_res.bin_path)
            .output()
            .expect("run fast ld wave11");
        assert!(
            fout.status.success(),
            "fast ld wave11 failed: {}",
            String::from_utf8_lossy(&fout.stderr)
        );
        let fast_val = String::from_utf8_lossy(&fout.stdout)
            .split_whitespace()
            .last()
            .and_then(|s| s.parse::<u64>().ok())
            .expect("parse fast ld stdout");
        assert_eq!(fast_val, expected, "ARM64 direct ld Mach-O `.o` mismatch!");
        let _ = std::fs::remove_file(&fast_bin);
    }

    // 4. Pillar 2: x86_64 Direct ELF64 `.o` object emission for full-runtime module
    let (x64_obj, x64_exts, _, _, _) =
        axiom::backend::codegen_x86_64::compile_to_x86_64_obj_bytes(&m, &empty)
            .expect("x86_64 ELF64 `.o` wave11 failed");
    assert_eq!(&x64_obj[0..4], b"\x7fELF");
    assert_eq!(u16::from_le_bytes([x64_obj[16], x64_obj[17]]), 1); // ET_REL
    assert!(x64_exts.iter().any(|(_, s)| s == "axiom_ws_parallel_for"));
    assert!(x64_exts
        .iter()
        .any(|(_, s)| s == "axiom_strbuf_with_capacity"));

    // 5. Pillar 5: AutoFix 2.0 (`UNSUPPORTED_MAP_KEY` + `par_for reduce` immutable accumulator)
    let broken_src = r#"
module wave11_autofix2
fn build_str_map() -> u64 {
    let mut m: Map<str, u64> = Map.with_capacity(16);
    m.set("k", 7);
    let total = 0;
    par_for i in 0..16 reduce(+%: total) {
        total = total +% i;
    }
    m.get("k") + total
}
"#;
    let fix_rep = auto_fix_source(broken_src).expect("auto_fix_source wave11");
    assert!(
        fix_rep.fully_clean,
        "expected autofix2 to produce clean code, fixes={:?}, src:\n{}",
        fix_rep.applied_fixes, fix_rep.fixed_source
    );
    assert!(
        fix_rep.fixed_source.contains("Map<str,u64>.with_capacity")
            || fix_rep.fixed_source.contains("Map<str, u64>.with_capacity")
    );
    assert!(fix_rep.fixed_source.contains("let mut total"));
}

#[test]
fn wave12_soa_dce_pure_licm_strbuf_inline_fast_ssa_auto_arena_break_range_wasm_autofix3() {
    // 1. Pillar 1A: Auto-SoA Dead-Column Elimination (8 fields -> only 2 live columns!) + FMA `contract` + `align 8`
    let soa_dce_src = r#"
module wave12_soa_dce
struct Particle {
    id: u64,
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    mass: f64,
}
fn bench_soa() -> u64 {
    let n = 100;
    let mut pts = Vec<Particle>.with_capacity(n);
    for i in 0..n {
        pts.push(Particle { id: i, x: 1.5, y: 2.0, z: 3.0, vx: 0.5, vy: 0.25, vz: 0.125, mass: 4.0 });
    }
    let mut acc = 0.0;
    for pt in pts {
        acc += pt.x + pt.vx * 0.5;
    }
    if acc > 174.9 && acc < 175.1 { 175 } else { 0 }
}
fn main() -> u64 { bench_soa() }
"#;
    let soa_m = parse_module(soa_dce_src).expect("parse wave12 soa_dce");
    let (soa_ir, _, _, _) =
        axiom::backend::codegen_llvm::emit_llvm_ir(&soa_m, &BTreeSet::new()).expect("llvm soa_dce");
    let bench_start = soa_ir
        .find("define i64 @axiom_fn_bench_soa")
        .expect("bench_soa in IR");
    let bench_ir = &soa_ir[bench_start..];
    let bench_end = bench_ir.find("\n}\n").unwrap_or(bench_ir.len());
    let bench_fn_ir = &bench_ir[..bench_end];
    let cap_calls = bench_fn_ir.matches("@axiom_vec_with_capacity(").count();
    assert_eq!(
        cap_calls, 2,
        "SoA Dead-Column Elimination must allocate ONLY the 2 read columns (`x`, `vx`), found {cap_calls} calls!\n{bench_fn_ir}"
    );
    assert!(
        bench_fn_ir.contains("fmul contract double")
            || bench_fn_ir.contains("fadd contract double"),
        "expected IEEE-754 FMA `contract` flag in LLVM IR"
    );
    assert!(
        bench_fn_ir.contains("align 8"),
        "expected explicit 8-byte alignment in LLVM IR"
    );

    // 2. Pillar 1A/1B + 2 + 3 + 4: Pure-Call LICM + StrBuf/Str inline LLVM IR + Auto-Arena +
    //    `break`/`continue` + `*=`/`/=`/`+%=` + Range Iterator Fusion + `--fast` SSA-Direct!
    let full_src = r#"
module wave12_full

fn sum_pure(v: Vec, n: u64) -> u64
    requires { n <= v.len() && n <= 10000 }
{
    let mut i = 0;
    let mut acc = 0;
    while i < n
        invariant { i <= n }
        decreases { n - i }
    {
        acc +%= v.get(i);
        i = i + 1;
    }
    acc
}

fn scratch_worker(k: u64) -> u64 {
    let mut tmp = Vec.with_capacity(16);
    for i in 0..8 {
        tmp.push(i + k);
    }
    let mut s = 0;
    for i in 0..8 {
        s +%= tmp.get(i);
    }
    s
}

fn multi_loop_fast(n: u64) -> u64 {
    let mut v = Vec.with_capacity(n);
    for i in 0..n {
        v.push(i * 3 + 1);
    }
    let mut acc = 0;
    for i in 0..n {
        acc +%= v.get(i);
    }
    acc
}

fn test_break_continue_compound() -> u64 {
    let mut acc = 0;
    for i in 0..20 {
        if (i & 1) == 0 { continue; }
        if i > 11 { break; }
        let mut x = i;
        x *= 2;
        x /= 2;
        acc +%= x;
    }
    // odd numbers <= 11: 1 + 3 + 5 + 7 + 9 + 11 = 36
    let mut w = 0;
    let mut j = 0;
    while j < 100 {
        j += 1;
        if j == 3 { continue; }
        if j == 6 { break; }
        w +%= j;
    }
    // j = 1, 2, 4, 5 -> 12
    acc + w
}

fn test_range_fusion() -> u64 {
    let s = (0..10).filter(|x| (x & 1) == 1).map(|x| x * 2).sum();
    // odd in 0..10: 1,3,5,7,9 -> *2 = 2,6,10,14,18 -> sum = 50
    let c = (0..10).filter(|x| x >= 4).count();
    // 4,5,6,7,8,9 -> count = 6
    let v = (1..5).map(|x| x * 3).collect();
    // [3, 6, 9, 12] -> sum = 30
    s + c + v.sum()
}

fn test_strbuf_inline() -> u64 {
    let mut sb = StrBuf.with_capacity(256);
    for i in 0..6 {
        sb.push_str("{\"k\":");
        sb.push_u64(i * 10 + 7);
        sb.push_str("}\n");
    }
    let doc = sb.as_str();
    let lines = Str.count_byte(doc, 10);
    let mut pos: i64 = 0;
    let mut sum = 0;
    while pos >= 0 {
        let colon = Str.find_byte(doc, 58, pos);
        if colon < 0 { break; }
        sum +%= Str.parse_u64_at(doc, colon + 1);
        let nl = Str.find_byte(doc, 10, colon + 1);
        if nl < 0 { break; }
        pos = nl + 1;
    }
    // values: 7, 17, 27, 37, 47, 57 -> sum = 192; lines = 6 -> 198
    sum + lines
}

fn main() -> u64 {
    let mut v = Vec.with_capacity(16);
    for i in 0..16 {
        v.push(i);
    }
    let mut licm_sum = 0;
    for p in 0..5 {
        licm_sum +%= sum_pure(v, 16);
    }
    // sum(0..16) = 120; * 5 = 600
    let mut arena_sum = 0;
    for k in 0..4 {
        arena_sum +%= scratch_worker(k);
    }
    // k=0..3: sum(0..8)=28, + 8*k => 28 + 36 + 44 + 52 = 160
    let ml = multi_loop_fast(10);
    // sum_{i=0..9} (3i+1) = 3*45 + 10 = 145
    let bc = test_break_continue_compound(); // 48
    let rf = test_range_fusion(); // 86
    let sb = test_strbuf_inline(); // 198
    licm_sum + arena_sum + ml + bc + rf + sb
}
"#;
    let m = parse_module(full_src).expect("parse wave12_full");
    let chk = axiom::verify::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "wave12_full check errors: {:?}",
        chk.diagnostics
    );
    let expected: u64 = 600 + 160 + 145 + 48 + 86 + 198;

    // Verify Auto-Arena escape analysis promoted `scratch_worker`!
    let mut m_spec = m.clone();
    let mono_stats = axiom::opt::mono::specialize_module(&mut m_spec);
    assert!(
        mono_stats.auto_arenas_promoted >= 1,
        "expected Auto-Arena to promote loop-called `scratch_worker`, stats={:?}",
        mono_stats
    );

    // Verify Interpreter matches exact expected value
    let mut interp = Interpreter::new(&m, 42);
    let iv = interp.call_fn("main", &mut []).expect("interp wave12_full");
    assert_eq!(iv, Value::U64(expected));

    // Verify LLVM IR uses inline StrBuf/Str helpers + Effect purity attr on `sum_pure`
    let mut proven = BTreeSet::new();
    proven.insert("sum_pure".to_string());
    let (ir, _, _, _) =
        axiom::backend::codegen_llvm::emit_llvm_ir(&m, &proven).expect("emit llvm wave12_full");
    assert!(
        ir.contains("@__ax_strbuf_push_bytes_inline")
            && ir.contains("@__ax_strbuf_push_u64_inline")
            && ir.contains("@__ax_str_parse_u64_at_inline")
            && ir.contains("@__ax_str_find_byte_inline"),
        "expected inline StrBuf/Str LLVM helpers in wave12_full IR"
    );
    assert!(
        ir.contains("define i64 @axiom_fn_sum_pure(") && ir.contains("memory(argmem: read)"),
        "expected Effect+MVS-proven `memory(argmem: read)` on `sum_pure`"
    );

    // Native LLVM -O3 execution
    let llvm_bin = std::env::temp_dir().join(format!("axiom_wave12_llvm_{}", std::process::id()));
    let _ = axiom::backend::codegen_llvm::compile_to_native(&m, &proven, &llvm_bin, false)
        .expect("llvm compile wave12_full");
    let lout = Command::new(&llvm_bin).output().expect("run llvm wave12");
    assert!(lout.status.success());
    let llvm_val = String::from_utf8_lossy(&lout.stdout)
        .split_whitespace()
        .last()
        .and_then(|s| s.parse::<u64>().ok())
        .expect("parse llvm wave12 stdout");
    assert_eq!(llvm_val, expected, "LLVM wave12_full mismatch");
    let _ = std::fs::remove_file(&llvm_bin);

    // ARM64 JIT + `--fast` linked Mach-O `.o` (verifying SSA-Direct & multi-loop unroll in `--fast`!)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jit = jit_run_native(&m).expect("jit wave12_full");
        assert_eq!(
            jit.value,
            axiom::codegen_arm64::JitValue::U64(expected),
            "ARM64 JIT wave12_full mismatch"
        );

        let fast_bin =
            std::env::temp_dir().join(format!("axiom_wave12_fast_{}", std::process::id()));
        let fast_res =
            axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&m, &proven, &fast_bin)
                .expect("ARM64 --fast wave12_full failed");
        assert!(
            fast_res.ssa_direct_fns >= 1,
            "expected `--fast` `obj_mode` to engage SSA-Direct register allocation, got {}",
            fast_res.ssa_direct_fns
        );
        assert!(
            fast_res.ssa_loops_unrolled >= 2,
            "expected multi-loop unrolling (`>= 2`) in `--fast`, got {}",
            fast_res.ssa_loops_unrolled
        );
        let fout = Command::new(&fast_res.bin_path)
            .output()
            .expect("run fast wave12");
        assert!(fout.status.success());
        let fast_val = String::from_utf8_lossy(&fout.stdout)
            .split_whitespace()
            .last()
            .and_then(|s| s.parse::<u64>().ok())
            .expect("parse fast wave12 stdout");
        assert_eq!(fast_val, expected, "ARM64 --fast wave12_full mismatch");
        let _ = std::fs::remove_file(&fast_bin);
    }

    // 3. Pillar 4: WASM parity (`Vec.with_capacity`, `Map.with_capacity`, `Str.find_byte`, `count_byte`, `parse_u64_at`, `break`/`continue`)
    let wasm_src = r#"
module wave12_wasm
fn run_wasm() -> u64 {
    let mut v = Vec.with_capacity(8);
    for i in 0..8 {
        if i == 5 { break; }
        if i == 2 { continue; }
        v.push(i);
    }
    let mut mp = Map.with_capacity(8);
    mp.set(1, 42);
    let s = "a:123,b:456";
    let p = Str.find_byte(s, 58, 0);
    let val = Str.parse_u64_at(s, p + 1);
    let cnt = Str.count_byte(s, 58);
    v.sum() + mp.get(1) + val + cnt
}
"#;
    let wm = parse_module(wasm_src).expect("parse wave12_wasm");
    let wres = axiom::backend::codegen_wasm::emit_wasm_module(&wm, &BTreeMap::new())
        .expect("wasm wave12 failed");
    assert_eq!(&wres.bytes[0..4], b"\0asm", "expected valid WASM binary");

    // 4. Pillar 5: AutoFix 3.0 (`TYPE_MISMATCH` int->f64, cross-fn contract propagation, `decreases` synthesis) + MCP `axiom_autofix_and_bench`
    let af3_src = r#"
module wave12_autofix3
fn safe_div(a: u64, b: u64) -> u64
    requires { b != 0 }
{
    a / b
}
fn caller(x: u64, y: u64) -> u64
    requires { x <= 1000 }
{
    safe_div(x, y)
}
fn float_init() -> f64 {
    let x: f64 = 0;
    x + 1.5
}
fn count_down(n: u64) -> u64
    requires { n <= 1000 }
{
    let mut i = n;
    while i > 0
        invariant { i <= n }
    {
        i = i - 1;
    }
    i
}
"#;
    let af3 = auto_fix_source(af3_src).expect("autofix3 run");
    assert!(
        af3.fully_clean && af3.fully_proven,
        "expected AutoFix 3.0 to produce clean + Z3-proven module, fixes={:?}\nsrc:\n{}",
        af3.applied_fixes,
        af3.fixed_source
    );
    assert!(
        af3.applied_fixes
            .iter()
            .any(|s| s.contains("Contract Propagation")),
        "expected cross-fn contract propagation fix: {:?}",
        af3.applied_fixes
    );
    assert!(
        af3.applied_fixes.iter().any(|s| s.contains("Termination")),
        "expected loop decreases synthesis fix: {:?}",
        af3.applied_fixes
    );
    assert!(
        af3.fixed_source.contains("0.0") || af3.fixed_source.contains("0_f64"),
        "expected int-to-f64 literal promotion in fixed_source:\n{}",
        af3.fixed_source
    );

    // Verify MCP single-turn `axiom_autofix_and_bench` tool!
    let mut mcp = axiom::ai::acp::McpState::default();
    let mcp_req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":42,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_autofix_and_bench\",\"arguments\":{{\"source\":{}}}}}}}",
        axiom::util::json::esc(
            "module mcp_af3\nfn main() -> u64 {\n  let x = 0;\n  x = x + 41;\n  x + 1\n}\n"
        )
    );
    let resp = axiom::ai::acp::handle_mcp_message(&mut mcp, &mcp_req)
        .expect("mcp autofix_and_bench response");
    assert!(
        resp.contains("fully_clean") && resp.contains("true") && resp.contains("42"),
        "unexpected MCP axiom_autofix_and_bench reply: {resp}"
    );
}

#[test]
fn wave13_fast_math_gcd_parfor_ssa_strbuf_map_lit_wasm_simd128_infer_specs() {
    // 1. Pillar 1: `@fast_math` opt-in LLVM `fast` + ARM64 4-way NEON FMLA vs strict IEEE-754 default
    let fm_src = r#"
module wave13_fast_math
@fast_math
fn axpy_fast(y: Vec<f64>, x: Vec<f64>, s: f64) -> f64 {
    let mut acc: f64 = 0.0;
    for i in 0..y.len() {
        acc = acc + (y.get_unchecked(i) + x.get_unchecked(i) * s);
    }
    acc
}
fn axpy_strict(y: Vec<f64>, x: Vec<f64>, s: f64) -> f64 {
    let mut acc: f64 = 0.0;
    for i in 0..y.len() {
        acc = acc + (y.get_unchecked(i) + x.get_unchecked(i) * s);
    }
    acc
}
fn main() -> u64 {
    let mut y = Vec.with_capacity_f64(64);
    let mut x = Vec.with_capacity_f64(64);
    for i in 0..64 {
        y.push(1.5);
        x.push(2.0);
    }
    let a = axpy_fast(y, x, 0.25);
    let b = axpy_strict(y, x, 0.25);
    // 64 * (1.5 + 2.0 * 0.25) = 64 * 2.0 = 128.0
    if a > 127.99 && a < 128.01 && b > 127.99 && b < 128.01 { 128 } else { 0 }
}
"#;
    let fm_mod = parse_module(fm_src).expect("parse wave13_fast_math");
    assert!(
        axiom::fmt::format_module(&fm_mod).contains("@fast_math"),
        "expected formatter to preserve @fast_math"
    );
    let chk = axiom::check::check_module(&fm_mod);
    assert!(
        !chk.has_errors(),
        "fast_math check errors: {:?}",
        chk.diagnostics
    );
    let (fm_ir, _, _, _) = emit_llvm_ir(&fm_mod, &BTreeSet::new()).expect("emit llvm fast_math");
    assert!(
        fm_ir.contains("fadd fast double") && fm_ir.contains("fmul fast double"),
        "expected LLVM fast-math flags in @fast_math fn:\n{fm_ir}"
    );
    assert!(
        fm_ir.contains("fadd contract double"),
        "expected strict IEEE-754 contract flags in default fn:\n{fm_ir}"
    );
    // Verify Interpreter, LLVM, and ARM64 JIT (`4-way NEON FMLA`) all return exact 128!
    let mut interp = Interpreter::new(&fm_mod, 0);
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(128));
    let tmp = std::env::temp_dir().join("axiom_wave13_test");
    let _ = std::fs::create_dir_all(&tmp);
    let fm_bin = tmp.join("fast_math_llvm");
    let built =
        compile_to_native(&fm_mod, &BTreeSet::new(), &fm_bin, false).expect("llvm fast_math");
    let out = std::process::Command::new(&built.bin_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jr = axiom::codegen_arm64::jit_run_arm64_with_proofs(&fm_mod, &BTreeSet::new())
            .expect("jit fast_math");
        assert_eq!(jr.value, axiom::codegen_arm64::JitValue::U64(128));
    }

    // 2. Pillar 2 & 3: Zero-alloc `sb.push_str(f"...")` fusion + `Map { ... }` literals + inline ARM64 parse_u64_at + `--fast` cache
    let ergo_src = r#"
module wave13_ergo
fn main() -> u64 {
    let mut sb = StrBuf.with_capacity(256);
    for i in 0..10 {
        sb.push_str(f"{{\"k\":{i},\"v\":{i * 3 + 1}}}\n");
    }
    let doc = sb.as_str();
    let lines = Str.count_byte(doc, 10);
    let mut sum: u64 = 0;
    let mut pos: i64 = 0;
    while pos >= 0 {
        let c1 = Str.find_byte(doc, 44, pos);
        if c1 < 0 { break; }
        sum = sum + Str.parse_u64_at(doc, c1 + 5);
        let nl = Str.find_byte(doc, 10, c1 + 5);
        if nl < 0 { break; }
        pos = nl + 1;
    }
    let m1 = Map { "alpha": 100, "beta": 200 };
    let m2 = Map { 1: 7, 2: 8 };
    let mf = Map<str, f64> { "half": 0.5 };
    let half_ok: u64 = if mf.get("half") > 0.49 && mf.get("half") < 0.51 { 1 } else { 0 };
    // lines=10, sum=sum_{0..10}(3i+1)=145, m1=300, m2=15, half_ok=1 => 471
    lines + sum + m1.get("alpha") + m1.get("beta") + m2.get(1) + m2.get(2) + half_ok
}
"#;
    let em = parse_module(ergo_src).expect("parse wave13_ergo");
    let echk = axiom::check::check_module(&em);
    assert!(
        !echk.has_errors(),
        "ergo check errors: {:?}",
        echk.diagnostics
    );
    // Verify zero `axiom_str_concat` inside LLVM IR (format string fully fused into StrBuf!)
    let (e_ir, _, _, _) = emit_llvm_ir(&em, &BTreeSet::new()).expect("emit llvm ergo");
    assert!(
        !e_ir.contains("call ptr @axiom_str_concat"),
        "expected sb.push_str(f\"...\") to fuse with ZERO axiom_str_concat calls:\n{e_ir}"
    );
    let mut e_interp = Interpreter::new(&em, 0);
    assert_eq!(e_interp.call_fn("main", &mut []).unwrap(), Value::U64(471));
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let ejr = axiom::codegen_arm64::jit_run_arm64_with_proofs(&em, &BTreeSet::new())
            .expect("jit ergo");
        assert_eq!(ejr.value, axiom::codegen_arm64::JitValue::U64(471));
        // Build twice with `--fast` linked mode to exercise content-addressed linked-binary cache!
        let f1 = tmp.join("ergo_fast_1");
        let f2 = tmp.join("ergo_fast_2");
        let b1 = axiom::codegen_arm64::compile_to_arm64_fast_linked(&em, &BTreeSet::new(), &f1)
            .expect("fast ergo 1");
        let b2 = axiom::codegen_arm64::compile_to_arm64_fast_linked(&em, &BTreeSet::new(), &f2)
            .expect("fast ergo 2");
        let o1 = std::process::Command::new(&b1.bin_path).output().unwrap();
        let o2 = std::process::Command::new(&b2.bin_path).output().unwrap();
        assert!(o1.status.success() && o2.status.success());
        assert_eq!(
            String::from_utf8_lossy(&o1.stdout).trim(),
            "[Axiom Native] 471",
            "fast linked 1 stdout mismatch"
        );
        assert_eq!(
            String::from_utf8_lossy(&o2.stdout).trim(),
            "[Axiom Native] 471",
            "fast linked 2 stdout mismatch"
        );
    }

    // 3. Pillar 4: WASM linear-memory `StrBuf` + `sb.push_str(f"...")` + `Map { ... }` + SIMD128 `Vec.sum` in live V8/Node!
    let wasm_src = r#"
module wave13_wasm
pub fn compute(n: u64) -> u64 {
    let mut v = Vec.with_capacity(n);
    for i in 0..n {
        v.push(i + 1);
    }
    let mut sb = StrBuf.with_capacity(64);
    sb.push_str(f"id={n},sum={v.sum()}");
    sb.push_byte(33);
    let s = sb.as_str();
    let eq_pos = Str.find_byte(s, 61, 0);
    let parsed_n = Str.parse_u64_at(s, eq_pos + 1);
    let mp = Map { "k": 100 };
    // For n=11 (odd to test SIMD128 + odd tail!): v.sum()=66, sb.len()=13 ("id=11,sum=66!"), parsed_n=11, mp=100 => 190
    v.sum() + sb.len() + parsed_n + mp.get("k")
}
"#;
    let wm = parse_module(wasm_src).expect("parse wave13_wasm");
    let wres = axiom::backend::codegen_wasm::emit_wasm_module(&wm, &BTreeMap::new())
        .expect("emit wave13 wasm");
    assert_eq!(&wres.bytes[0..4], b"\0asm");
    // Confirm SIMD128 opcode (`0xFD 0xCE 0x01` = `i64x2.add`) is emitted in binary!
    assert!(
        wres.bytes.windows(3).any(|w| w == [0xFD, 0xCE, 0x01]),
        "expected WASM SIMD128 i64x2.add opcode in emitted .wasm"
    );
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
    {
        let wp = tmp.join("wave13_wasm.wasm");
        std::fs::write(&wp, &wres.bytes).unwrap();
        let js = format!(
            "const fs=require('fs');const m=new WebAssembly.Module(fs.readFileSync({:?}));const i=new WebAssembly.Instance(m,{{env:{{rpc_call:()=>0n,clock_now:()=>1n,console_i64:()=>{{}}}}}});console.log(i.exports.compute(11n).toString());",
            wp.to_string_lossy()
        );
        let nout = std::process::Command::new("node")
            .args(["-e", &js])
            .output()
            .unwrap();
        assert!(
            nout.status.success(),
            "node wasm exec failed: {}",
            String::from_utf8_lossy(&nout.stderr)
        );
        let stdout = String::from_utf8_lossy(&nout.stdout).trim().to_string();
        assert_eq!(
            stdout, "190",
            "WASM StrBuf + SIMD128 + Map literal result mismatch"
        );
    }

    // 4. Pillar 5: AI-Native 4.0 `axiom infer-specs` + MCP `axiom_infer_specs`
    let unannotated = r#"
module wave13_infer
fn div_safe(a: u64, b: u64) -> u64 {
    a / b
}
fn max2(a: u64, b: u64) -> u64 {
    if a >= b { a } else { b }
}
fn clamp(x: u64, lo: u64, hi: u64) -> u64 {
    if x < lo { lo } else { if x > hi { hi } else { x } }
}
fn mod_bucket(x: u64) -> u64 {
    x % 64
}
fn count_rec(n: u64) -> u64 {
    if n == 0 { 0 } else { count_rec(n - 1) }
}
"#;
    let irep = axiom::infer_specs::infer_specs_source(unannotated).expect("infer_specs_source");
    assert!(
        irep.proven_after >= 5,
        "expected all 5 functions Z3-proven after infer-specs, got {}/{}, inferred={:?}\n{}",
        irep.proven_after,
        irep.total_fns,
        irep.inferred,
        irep.annotated_source
    );
    assert!(
        irep.inferred
            .iter()
            .any(|c| c.fn_name == "div_safe" && c.kind == "requires" && c.clause == "b != 0"),
        "expected div_safe requires b != 0: {:?}",
        irep.inferred
    );
    assert!(
        irep.inferred
            .iter()
            .any(|c| c.fn_name == "max2" && c.kind == "ensures" && c.clause == "res >= a"),
        "expected max2 ensures res >= a: {:?}",
        irep.inferred
    );
    assert!(
        irep.inferred
            .iter()
            .any(|c| c.fn_name == "clamp" && c.kind == "ensures" && c.clause == "res <= hi"),
        "expected clamp ensures res <= hi: {:?}",
        irep.inferred
    );
    assert!(
        irep.inferred
            .iter()
            .any(|c| c.fn_name == "mod_bucket" && c.kind == "ensures" && c.clause == "res < 64"),
        "expected mod_bucket ensures res < 64: {:?}",
        irep.inferred
    );
    assert!(
        irep.inferred
            .iter()
            .any(|c| c.fn_name == "count_rec" && c.kind == "decreases" && c.clause == "n"),
        "expected count_rec decreases n: {:?}",
        irep.inferred
    );

    // Also verify MCP `axiom_infer_specs` tool works over JSON-RPC!
    let mut mcp = axiom::ai::acp::McpState::default();
    let list_resp = axiom::ai::acp::handle_mcp_message(
        &mut mcp,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .expect("mcp tools/list");
    assert!(list_resp.contains("axiom_infer_specs"));
    let call_req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_infer_specs\",\"arguments\":{{\"source\":{}}}}}}}",
        axiom::util::json::esc("module m\nfn div_only(a: u64, b: u64) -> u64 { a / b }\n")
    );
    let call_resp =
        axiom::ai::acp::handle_mcp_message(&mut mcp, &call_req).expect("mcp infer_specs");
    assert!(
        call_resp.contains("b != 0") && call_resp.contains("z3_proven"),
        "unexpected MCP axiom_infer_specs reply: {call_resp}"
    );
}

#[test]
fn wave14_on_demand_metal_loop_auto_arena_soa_bind_dce_llvm_select() {
    let tmp = std::env::temp_dir().join("axiom_wave14_test");
    let _ = std::fs::create_dir_all(&tmp);

    // 1. On-demand Metal/Foundation linking: pure-CPU LLVM binary must NOT link Metal/Foundation!
    let cpu_src = r#"
module wave14_cpu
fn main() -> u64 {
    let mut s: u64 = 0;
    for i in 0..100 { s +%= i; }
    s
}
"#;
    let cpu_mod = parse_module(cpu_src).expect("parse cpu_src");
    let cpu_bin = tmp.join("cpu_only_llvm");
    let built = compile_to_native(&cpu_mod, &BTreeSet::new(), &cpu_bin, false).expect("build cpu");
    let out = std::process::Command::new(&built.bin_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("4950"));
    #[cfg(target_os = "macos")]
    {
        let ot = std::process::Command::new("otool")
            .args(["-L", &built.bin_path.to_string_lossy()])
            .output()
            .unwrap();
        let libs = String::from_utf8_lossy(&ot.stdout);
        assert!(
            !libs.contains("Metal.framework") && !libs.contains("Foundation.framework"),
            "pure-CPU LLVM binary should not link Metal/Foundation:\n{libs}"
        );
    }

    // 2. Per-iteration Loop Auto-Arena: temp `Str.concat` loop gets wrapped in `arena { ... }`!
    let loop_arena_src = r#"
module wave14_loop_arena
fn main() -> u64 {
    let mut tot: u64 = 0;
    for i in 0..2000 {
        let s = Str.concat("abc_", "defghij");
        tot +%= Str.len(s);
    }
    tot
}
"#;
    let mut la_mod = parse_module(loop_arena_src).expect("parse loop_arena");
    let promoted = axiom::opt::auto_arena::promote_non_escaping_arenas(&mut la_mod);
    assert!(
        promoted >= 1,
        "expected per-iteration loop auto-arena promotion, got {promoted}"
    );
    let la_mod2 = parse_module(loop_arena_src).expect("parse loop_arena 2");
    let (la_ir, _, _, _) = emit_llvm_ir(&la_mod2, &BTreeSet::new()).expect("emit loop_arena ir");
    assert!(
        la_ir.contains("@axiom_arena_enter") && la_ir.contains("@axiom_arena_exit"),
        "expected @axiom_arena_enter/exit inside loop IR:\n{la_ir}"
    );
    let la_bin = tmp.join("loop_arena_llvm");
    let la_built =
        compile_to_native(&la_mod2, &BTreeSet::new(), &la_bin, false).expect("build loop_arena");
    let la_out = std::process::Command::new(&la_built.bin_path)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&la_out.stdout).contains("22000"));

    // 3. Auto-SoA DCE for local bindings (`let p = ps.get_unchecked(i); p.x + p.vx`):
    // Only 2 live columns (`x`, `vx`) allocated out of 8 struct fields!
    let soa_bind_src = r#"
module wave14_soa_bind
struct Particle {
    x: f64, y: f64, z: f64,
    vx: f64, vy: f64, vz: f64,
    mass: f64, energy: f64,
}
fn main() -> u64 {
    let mut ps = Vec<Particle>.with_capacity(128);
    for i in 0..128 {
        ps.push(Particle {
            x: 1.5, y: 2.0, z: 3.0,
            vx: 0.5, vy: 0.25, vz: 0.1,
            mass: 9.0, energy: 7.0,
        });
    }
    let mut sum: f64 = 0.0;
    for i in 0..ps.len() {
        let p = ps.get_unchecked(i);
        sum = sum + (p.x + p.vx);
    }
    if sum > 255.99 && sum < 256.01 { 256 } else { 0 }
}
"#;
    let soa_mod = parse_module(soa_bind_src).expect("parse soa_bind");
    let (soa_ir, _, _, _) = emit_llvm_ir(&soa_mod, &BTreeSet::new()).expect("emit soa_bind ir");
    let wc_calls = soa_ir.matches("call ptr @axiom_vec_with_capacity(").count();
    assert_eq!(
        wc_calls, 2,
        "expected Auto-SoA DCE to keep only 2 live columns (x, vx), got {wc_calls}:\n{soa_ir}"
    );
    let soa_bin = tmp.join("soa_bind_llvm");
    let soa_built =
        compile_to_native(&soa_mod, &BTreeSet::new(), &soa_bin, false).expect("build soa_bind");
    let soa_out = std::process::Command::new(&soa_built.bin_path)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&soa_out.stdout).contains("256"));

    // 4. Branchless LLVM `select i1` in SSA-Direct `fused_iter_pipeline` (`filter().map().fold()`)
    let fused_src = r#"
module wave14_fused_select
fn bench() -> u64 {
    let mut v = Vec.with_capacity(1024);
    for i in 0..1024 {
        v.push((i * 5 + 1) & 1023);
    }
    v.filter(|x| x % 2 == 0)
     .map(|x| x * 3 + 1)
     .fold(0, |acc, y| acc +% y)
}
fn main() -> u64 { bench() }
"#;
    let fm = parse_module(fused_src).expect("parse fused_select");
    let (f_ir, _, _, _) = emit_llvm_ir(&fm, &BTreeSet::new()).expect("emit fused_select ir");
    assert!(
        f_ir.contains(" = select i1 "),
        "expected branchless LLVM `select i1` in SSA-Direct fused iterator:\n{f_ir}"
    );
    let mut fi = Interpreter::new(&fm, 0);
    let expected = fi.call_fn("main", &mut []).unwrap();
    let f_bin = tmp.join("fused_select_llvm");
    let f_built =
        compile_to_native(&fm, &BTreeSet::new(), &f_bin, false).expect("build fused_select");
    let f_out = std::process::Command::new(&f_built.bin_path)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&f_out.stdout).contains(&expected.display()));
}

#[test]
fn wave15_tuples_map_iter_sort_split_mem_profile_lsp_wasi_simd128() {
    let tmp = std::env::temp_dir().join("axiom_wave15_test");
    let _ = std::fs::create_dir_all(&tmp);

    // 1. Reduction-split `select i1 %cond, i64 %delta, i64 0` in LLVM IR + lazy 2048-slot Channel
    let red_src = r#"
module wave15_red_select
fn bench() -> u64 {
    let mut v = Vec.with_capacity(512);
    for i in 0..512 {
        v.push((i * 7 + 3) & 511);
    }
    v.filter(|x| x % 2 == 0)
     .map(|x| x * 3 + 1)
     .fold(0, |acc, y| acc +% y)
}
fn main() -> u64 { bench() }
"#;
    let red_mod = parse_module(red_src).expect("parse red_src");
    let (red_ir, _, _, _) = emit_llvm_ir(&red_mod, &BTreeSet::new()).expect("emit red_ir");
    assert!(
        red_ir.contains("select i1 ") && red_ir.contains(", i64 0"),
        "expected reduction-split `select i1 ..., i64 0` in LLVM IR:\n{red_ir}"
    );
    let mut ri = Interpreter::new(&red_mod, 0);
    let red_expected = ri.call_fn("main", &mut []).unwrap();
    let red_jit = jit_run_native(&red_mod).expect("jit red_mod");
    assert_eq!(red_jit.value.display(), red_expected.display());

    // Lazy Channel + zero-leak drop
    let chan_src = r#"
module wave15_chan
fn main() -> u64 {
    let idle: Channel = Channel.new();
    let active: Channel = Channel.new();
    for i in 0..32 {
        active.send(i + 1);
    }
    let mut sum: u64 = 0;
    for i in 0..32 {
        sum = sum + active.recv();
    }
    sum + idle.len()
}
"#;
    let chan_mod = parse_module(chan_src).expect("parse chan_src");
    let chan_jit = jit_run_native(&chan_mod).expect("jit chan_mod");
    assert_eq!(chan_jit.value.display(), "528");

    // 2. Tuples (Z3-proven + nested + destructuring), `for (k, v) in map`, `Map.keys/values`,
    //    `Vec.sort()`, `Vec<f64>.sort()`, `Vec<str>.sort()`, and `Str.split()` across ALL 5 engines!
    let lang_src = r#"
module wave15_lang

fn swap_pair(a: u64, b: str) -> (str, u64) {
    (b, a)
}

fn swap_u64(a: u64, b: u64) -> (u64, u64)
    ensures |r| { r.0 == b && r.1 == a }
{
    (b, a)
}

fn triple_sum(t: (u64, u64, u64)) -> u64 {
    t.0 + t.1 + t.2
}

fn main() -> u64 {
    let p = swap_pair(42, "axiom");
    let (s, n) = p;
    let (x, y) = swap_u64(10, 25);
    let nested = ((10, 20), 30);
    let nsum = nested.0.0 + nested.0.1 + nested.1;

    let t3: (u64, u64, u64) = (1, 2, 3);
    let ts = triple_sum(t3);

    let mut v = [50, 10, 40, 20, 30];
    v.sort();
    let sorted_ok = if v.get(0) == 10 && v.get(2) == 30 && v.get(4) == 50 { 1 } else { 0 };

    let mut vf = Vec.new_f64();
    vf.push(3.5);
    vf.push(1.5);
    vf.push(2.5);
    vf.sort();
    let f_ok = if vf.get(0) < vf.get(1) && vf.get(1) < vf.get(2) { 1 } else { 0 };

    let mut parts = Str.split("pear,apple,banana", ",");
    let plen = parts.len();
    parts.sort();
    let s_ok = if Str.eq(parts.get(0), "apple") && Str.eq(parts.get(2), "pear") { 1 } else { 0 };

    let m = Map { "alpha": 100, "beta": 200, "gamma": 300 };
    let mut msum: u64 = 0;
    let mut klen: u64 = 0;
    for (k, val) in m {
        klen = klen + Str.len(k);
        msum = msum + val;
    }

    let im = Map { 1: 10, 2: 20, 3: 30 };
    let mut ik_sum: u64 = 0;
    let mut iv_sum: u64 = 0;
    for (k, val) in im {
        ik_sum = ik_sum + k;
        iv_sum = iv_sum + val;
    }

    // 5 + 42 + 25 + 10 + 60 + 6 + 1 + 1 + 3 + 1 + 600 + 14 + 6 + 60 = 834
    Str.len(s) + n + x + y + nsum + ts + sorted_ok + f_ok + plen + s_ok + msum + klen + ik_sum + iv_sum
}
"#;
    let lang_mod = parse_module(lang_src).expect("parse lang_src");
    let chk = axiom::check::check_module(&lang_mod);
    assert!(
        !chk.has_errors(),
        "wave15 lang_src check failed: {:?}",
        chk.diagnostics
    );
    let ver = axiom::smt::verify_module(&lang_mod);
    assert!(
        ver.iter()
            .any(|v| v.fn_name == "swap_u64" && v.status == axiom::smt::VerifyStatus::Proven),
        "expected Z3 proof on tuple-returning `swap_u64`: {:?}",
        ver
    );

    // Engine 1: Interpreter
    let mut li = Interpreter::new(&lang_mod, 0);
    assert_eq!(li.call_fn("main", &mut []).unwrap(), Value::U64(834));

    // Engine 2: Native JIT + 0-leak check
    let live_before = unsafe { axiom::jit_rt::axiom_mem_live_allocs() };
    let lj = jit_run_native(&lang_mod).expect("jit lang_mod");
    let live_after = unsafe { axiom::jit_rt::axiom_mem_live_allocs() };
    assert_eq!(lj.value.display(), "834");
    assert_eq!(
        live_after, live_before,
        "expected 0 heap leaks after tuples + sort + split + map iter"
    );

    // Engine 3: LLVM Native binary
    let l_bin = tmp.join("wave15_lang_llvm");
    let l_built = compile_to_native(&lang_mod, &BTreeSet::new(), &l_bin, false).expect("llvm");
    let l_out = std::process::Command::new(&l_built.bin_path)
        .output()
        .unwrap();
    assert!(l_out.status.success());
    assert!(String::from_utf8_lossy(&l_out.stdout).contains("834"));

    // Engine 4: WASM 1.0 + WASI preview1
    let wasm_res =
        axiom::codegen_wasm::emit_wasm_module(&lang_mod, &BTreeMap::new()).expect("wasm lang");
    let wasi_res = axiom::codegen_wasm::emit_wasi_module(&lang_mod).expect("wasi lang");
    assert!(wasi_res.exported_fns.iter().any(|e| e == "_start"));
    let wasi_path = tmp.join("wave15_lang.wasi.wasm");
    let wasm_path = tmp.join("wave15_lang.wasm");
    std::fs::write(&wasi_path, &wasi_res.bytes).unwrap();
    std::fs::write(&wasm_path, &wasm_res.bytes).unwrap();
    if let Ok(node_ok) = std::process::Command::new("node").arg("--version").output() {
        if node_ok.status.success() {
            let wasm_run = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'); WebAssembly.instantiate(fs.readFileSync({:?}), {{env:{{rpc_call:()=>0n,clock_now:()=>0n,console_i64:()=>{{}}}}}}).then(r=>console.log(r.instance.exports.main().toString()))",
                        wasm_path
                    ),
                ])
                .output()
                .unwrap();
            assert!(
                wasm_run.status.success()
                    && String::from_utf8_lossy(&wasm_run.stdout).trim() == "834",
                "WASM lang run failed: stdout={} stderr={}",
                String::from_utf8_lossy(&wasm_run.stdout),
                String::from_utf8_lossy(&wasm_run.stderr)
            );
            let wasi_run = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'),{{WASI}}=require('node:wasi'); const w=new WASI({{version:'preview1'}}); WebAssembly.instantiate(fs.readFileSync({:?}), w.getImportObject()).then(r=>w.start(r.instance))",
                        wasi_path
                    ),
                ])
                .output()
                .unwrap();
            assert!(
                wasi_run.status.success()
                    && String::from_utf8_lossy(&wasi_run.stdout).trim() == "834",
                "WASI lang run failed: stdout={} stderr={}",
                String::from_utf8_lossy(&wasi_run.stdout),
                String::from_utf8_lossy(&wasi_run.stderr)
            );
        }
    }

    // Immutable `Vec.sort()` must be rejected by Tier 0 checker
    let immut_sort = parse_module("module m\nfn f() -> u64 { let v = [3, 1, 2]; v.sort(); 0 }\n")
        .expect("parse immut_sort");
    let immut_chk = axiom::check::check_module(&immut_sort);
    assert!(
        immut_chk
            .diagnostics
            .iter()
            .any(|d| d.code == "IMMUTABLE_MUTATION"),
        "expected IMMUTABLE_MUTATION on immutable v.sort(): {:?}",
        immut_chk.diagnostics
    );

    // 3. AI-Native 4.5: Memory Profiler + MCP `axiom_profile_mem` + LSP `infer-specs` CodeAction/CodeLens
    let prof_src = r#"
module wave15_prof
struct Body {
    x: f64, y: f64, z: f64,
    mass: f64,
}
fn main() -> u64 {
    let mut bs = Vec<Body>.with_capacity(64);
    for i in 0..64 {
        bs.push(Body { x: 1.0, y: 2.0, z: 3.0, mass: 4.0 });
    }
    let mut v = Vec.new();
    for i in 0..64 {
        v.push(i);
    }
    let mut s: f64 = 0.0;
    for i in 0..bs.len() {
        let b = bs.get_unchecked(i);
        s = s + b.x;
    }
    if s > 63.5 { v.len() } else { 0 }
}
"#;
    let prep = axiom::mem_profile::profile_memory_source(prof_src, true).expect("mem profile");
    assert!(prep.soa_vecs_lowered >= 1);
    assert_eq!(prep.soa_dead_cols_eliminated, 3);
    assert!(!prep.metal_linked);
    assert!(
        prep.hints.iter().any(|h| h.contains("with_capacity")),
        "expected Vec.with_capacity hint: {:?}",
        prep.hints
    );
    let live = prep.live.as_ref().expect("live memory sample");
    assert!(live.exit_ok && live.binary_bytes > 0);
    assert_eq!(live.jit_live_allocs_delta, Some(0));

    let mut mcp = axiom::ai::acp::McpState::default();
    let list_resp = axiom::ai::acp::handle_mcp_message(
        &mut mcp,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .expect("mcp tools/list");
    assert!(list_resp.contains("axiom_profile_mem"));
    let prof_req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_profile_mem\",\"arguments\":{{\"source\":{},\"live\":false}}}}}}",
        axiom::util::json::esc(prof_src)
    );
    let prof_resp =
        axiom::ai::acp::handle_mcp_message(&mut mcp, &prof_req).expect("mcp profile_mem");
    assert!(
        prof_resp.contains("soa_dead_cols_eliminated") && prof_resp.contains("with_capacity"),
        "unexpected MCP axiom_profile_mem reply: {prof_resp}"
    );

    // LSP CodeLens + CodeAction for `infer-specs`
    let mut lsp = axiom::lsp::LspState::default();
    let uri = "file:///wave15_infer.ax";
    let infer_src = "module m\nfn div_safe(a: u64, b: u64) -> u64 { a / b }\n";
    let _ = axiom::lsp::handle_lsp_message(
        &mut lsp,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
            axiom::util::json::esc(uri),
            axiom::util::json::esc(infer_src)
        ),
    );
    let lenses = axiom::lsp::handle_lsp_message(
        &mut lsp,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"textDocument/codeLens\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
            axiom::util::json::esc(uri)
        ),
    );
    assert!(
        lenses[0].contains("axiom.inferSpecs") && lenses[0].contains("Infer Z3 specs"),
        "expected inferSpecs CodeLens: {}",
        lenses[0]
    );
    let actions = axiom::lsp::handle_lsp_message(
        &mut lsp,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"textDocument/codeAction\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
            axiom::util::json::esc(uri)
        ),
    );
    assert!(
        actions[0].contains("Infer Z3-proven specs") && actions[0].contains("b != 0"),
        "expected inferSpecs CodeAction with `b != 0`: {}",
        actions[0]
    );

    // 4. WASM SIMD128 `f64x2.add` (`@fast_math` only; strict IEEE-754 default stays scalar!)
    let simd_f64_src = r#"
module wave15_f64x2
@fast_math
fn fast_sum(n: u64) -> f64 {
    let mut v = Vec.with_capacity_f64(n);
    for i in 0..n { v.push(0.5); }
    v.sum()
}
fn strict_sum(n: u64) -> f64 {
    let mut v = Vec.with_capacity_f64(n);
    for i in 0..n { v.push(0.5); }
    v.sum()
}
"#;
    let sf_mod = parse_module(simd_f64_src).expect("parse simd_f64");
    let sf_wasm =
        axiom::codegen_wasm::emit_wasm_module(&sf_mod, &BTreeMap::new()).expect("emit simd_f64");
    assert!(
        sf_wasm.bytes.windows(3).any(|w| w == [0xFD, 0xF0, 0x01]),
        "expected WASM SIMD128 `f64x2.add` (0xFD 0xF0 0x01) in @fast_math Vec<f64>.sum"
    );
    let strict_only = parse_module(
        "module m\nfn s(n: u64) -> f64 { let mut v = Vec.with_capacity_f64(n); for i in 0..n { v.push(0.5); } v.sum() }\n",
    )
    .unwrap();
    let strict_wasm =
        axiom::codegen_wasm::emit_wasm_module(&strict_only, &BTreeMap::new()).expect("strict wasm");
    assert!(
        !strict_wasm
            .bytes
            .windows(3)
            .any(|w| w == [0xFD, 0xF0, 0x01]),
        "default non-@fast_math Vec<f64>.sum must remain strict IEEE-754 scalar"
    );

    let sf_path = tmp.join("wave15_f64x2.wasm");
    std::fs::write(&sf_path, &sf_wasm.bytes).unwrap();
    if let Ok(node_ok) = std::process::Command::new("node").arg("--version").output() {
        if node_ok.status.success() {
            let run = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'); WebAssembly.instantiate(fs.readFileSync({:?}), {{env:{{rpc_call:()=>0n,clock_now:()=>0n,console_i64:()=>{{}}}}}}).then(r=>console.log(r.instance.exports.fast_sum(101n)+','+r.instance.exports.strict_sum(101n)))",
                        sf_path
                    ),
                ])
                .output()
                .unwrap();
            assert!(
                run.status.success() && String::from_utf8_lossy(&run.stdout).trim() == "50.5,50.5",
                "WASM f64x2.add execution failed: stdout={} stderr={}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }
}

#[test]
fn wave16_waitfree_channel_simd_select_match_str_tuple_closures_wasi2_workspace_infer_audit_mem() {
    let tmp = std::env::temp_dir().join("axiom_wave16_e2e");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1A. Pillar 1: LLVM IR `!llvm.loop !11` NEON SIMD hint on branchless `VecGet` + `Select` reduction
    let select_red_src = r#"
module wave16_sel_red
fn red(n: u64) -> u64 {
    let mut v = Vec.with_capacity(n);
    for i in 0..n { v.push(i); }
    v.map(|x| x *% 3 +% 1).filter(|y| y % 2 == 0).fold(0, |acc, y| acc +% y)
}
fn main() -> u64 { red(100) }
"#;
    let mut sel_mod = parse_module(select_red_src).expect("parse select_red");
    let _ = axiom::mono::specialize_module(&mut sel_mod);
    let sel_ir = axiom::codegen_llvm::emit_llvm_ir(&sel_mod, &BTreeSet::new())
        .expect("llvm select_red")
        .0;
    assert!(
        sel_ir.contains("select i1 ") && sel_ir.contains("!llvm.loop !11"),
        "expected branchless `select i1` with `!llvm.loop !11` SIMD hint in LLVM IR"
    );
    assert!(
        sel_ir.contains("llvm.loop.vectorize.width")
            && sel_ir.contains("llvm.loop.interleave.count"),
        "expected SIMD vectorize/interleave loop metadata in LLVM IR"
    );

    // 1B. Pillar 1: Wait-Free Segmented MPMC Channel across multiple 4096-slot segments (4 producers x 5000 msgs)
    let chan_src = r#"
module wave16_chan
fn main() -> u64 {
    let ch = Channel<u64>.new();
    let per: u64 = 5000;
    spawn { for i in 0..per { ch.send(i); } }
    spawn { for i in 0..per { ch.send(5000 + i); } }
    spawn { for i in 0..per { ch.send(10000 + i); } }
    spawn { for i in 0..per { ch.send(15000 + i); } }
    let mut sum: u64 = 0;
    for _i in 0..(per * 4) {
        sum = sum + ch.recv();
    }
    Task.join_all();
    // Sum of 0..20000 = 19999 * 20000 / 2 = 199990000
    sum
}
"#;
    let mut chan_mod = parse_module(chan_src).expect("parse chan");
    let _ = axiom::mono::specialize_module(&mut chan_mod);
    let chan_jit = jit_run_native(&chan_mod).expect("jit chan");
    assert_eq!(
        chan_jit.value.display(),
        "199990000",
        "wait-free segmented channel sum mismatch"
    );

    // 2. Pillar 2: Typed capturing closures (inline & named), `match` on `str` & Tuple (Z3-proven!),
    //    `Vec.reverse/clear/contains`, `Str.join/to_lower/to_upper` across ALL 5 engines!
    let lang_src = r#"
module wave16_lang;

fn tuple_score(a: u64, b: u64) -> u64
    requires { a <= 1000 && b <= 1000 }
    ensures |r| { r >= a && r >= b }
{
    let p = (a, b);
    match p {
        (0, y) => y,
        (x, 0) => x,
        (x, y) => x + y,
    }
}

fn route(cmd: str) -> u64 {
    match cmd {
        "get" => 10,
        "set" => 20,
        "del" => 30,
        _ => 99,
    }
}

fn main() -> u64 {
    let mut v = Vec.new();
    v.push(1);
    v.push(2);
    v.push(3);
    v.push(4);
    let k: u64 = 10;
    let bias: u64 = 5;
    let scale = |x| x * k + bias;
    let mapped = v.map(scale);
    let thresh: u64 = 20;
    let filtered = mapped.filter(|x| x > thresh);
    let sum = filtered.fold(0, |acc, x| acc + x + bias);

    let r = route("get") + route("set") + route("other");
    let t1 = tuple_score(0, 7);
    let t2 = tuple_score(9, 0);
    let t3 = tuple_score(4, 5);

    v.reverse();
    let rev_ok: u64 = if v.get(0) == 4 && v.get(3) == 1 && v.contains(3) && !v.contains(99) {
        1
    } else {
        0
    };
    v.clear();
    let clr_ok: u64 = if v.len() == 0 { 1 } else { 0 };

    let mut vf = Vec.new_f64();
    vf.push(1.5);
    vf.push(2.5);
    vf.reverse();
    let vf_ok: u64 = if vf.contains(2.5) && !vf.contains(9.0) { 1 } else { 0 };
    vf.clear();

    let mut vs = Vec.new_str();
    vs.push("Alpha");
    vs.push("Beta");
    vs.push("Gamma");
    vs.reverse();
    let joined = Str.join(vs, "-");
    let lo = Str.to_lower(joined);
    let hi = Str.to_upper("hi!");
    let str_ok: u64 = if vs.contains("Beta")
        && !vs.contains("Delta")
        && Str.eq(lo, "gamma-beta-alpha")
        && Str.eq(hi, "HI!")
    {
        1
    } else {
        0
    };
    vs.clear();

    sum + r + t1 + t2 + t3 + rev_ok + clr_ok + vf_ok + str_ok
}
"#;
    let lang_mod = parse_module(lang_src).expect("parse wave16_lang");
    let chk = axiom::check::check_module(&lang_mod);
    assert!(
        chk.diagnostics.iter().all(|d| d.severity != "ERROR"),
        "Tier 0 errors: {:?}",
        chk.diagnostics
    );
    let verifs = axiom::smt::verify_module(&lang_mod);
    let ts_verif = verifs
        .iter()
        .find(|v| v.fn_name == "tuple_score")
        .expect("tuple_score verif");
    assert_eq!(
        ts_verif.status,
        axiom::smt::VerifyStatus::Proven,
        "expected Z3 to prove tuple pattern match postcondition: {:?}",
        ts_verif
    );

    // Engine 1: Interpreter
    let mut interp = Interpreter::new(&lang_mod, 0x16);
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(278));

    // Engine 2: Native ARM64/x86_64 JIT + 0-leak check
    let live_before = unsafe { axiom::jit_rt::axiom_mem_live_allocs() };
    let jit_val = jit_run_native(&lang_mod).expect("jit wave16_lang");
    let live_after = unsafe { axiom::jit_rt::axiom_mem_live_allocs() };
    assert_eq!(jit_val.value.display(), "278");
    assert_eq!(
        live_after, live_before,
        "expected 0 heap leaks after closures + str/tuple match + Vec/Str methods"
    );

    // Engine 3: LLVM -O3 Native Binary
    let llvm_bin = tmp.join("wave16_lang_llvm");
    let l_built =
        compile_to_native(&lang_mod, &BTreeSet::new(), &llvm_bin, false).expect("llvm wave16");
    let llvm_out = std::process::Command::new(&l_built.bin_path)
        .output()
        .unwrap();
    assert!(
        llvm_out.status.success()
            && String::from_utf8_lossy(&llvm_out.stdout).contains("[Axiom Native] 278"),
        "LLVM wave16_lang mismatch: {}",
        String::from_utf8_lossy(&llvm_out.stdout)
    );

    // Engine 4: WASM 1.0
    let wasm_res =
        axiom::codegen_wasm::emit_wasm_module(&lang_mod, &BTreeMap::new()).expect("wasm wave16");
    let wasm_path = tmp.join("wave16_lang.wasm");
    std::fs::write(&wasm_path, &wasm_res.bytes).unwrap();
    if let Ok(node_ok) = std::process::Command::new("node").arg("--version").output() {
        if node_ok.status.success() {
            let run = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'); WebAssembly.instantiate(fs.readFileSync({:?}), {{env:{{rpc_call:()=>0n,clock_now:()=>0n,console_i64:()=>{{}}}}}}).then(r=>console.log(r.instance.exports.main().toString()))",
                        wasm_path
                    ),
                ])
                .output()
                .unwrap();
            assert!(
                run.status.success() && String::from_utf8_lossy(&run.stdout).trim() == "278",
                "WASM wave16_lang failed: stdout={} stderr={}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }

    // Immutable `Vec.reverse()` & `Vec.clear()` rejected by Tier 0
    for meth in ["reverse", "clear"] {
        let immut = parse_module(&format!(
            "module m\nfn f() -> u64 {{ let v = [1, 2, 3]; v.{meth}(); 0 }}\n"
        ))
        .unwrap();
        let ichk = axiom::check::check_module(&immut);
        assert!(
            ichk.diagnostics
                .iter()
                .any(|d| d.code == "IMMUTABLE_MUTATION"),
            "expected IMMUTABLE_MUTATION on immutable v.{meth}(): {:?}",
            ichk.diagnostics
        );
    }

    // 3. Pillar 3: WASI 2.0 (`args_sizes_get`, `args_get`, `clock_time_get`, `random_get`) +
    //    General WASM SIMD128 Loops (`VecMap2`, `VecStream`, `VecAxpy`)
    let wasi2_src = r#"
module wave16_wasi2;

@fast_math
fn simd_loops_kernel(n: u64) -> u64 {
    let mut a = Vec.with_capacity(n);
    let mut b = Vec.with_capacity(n);
    let mut out = Vec.with_capacity(n);
    let mut fa = Vec.with_capacity_f64(n);
    let mut fb = Vec.with_capacity_f64(n);
    let mut fout = Vec.with_capacity_f64(n);
    for i in 0..n {
        a.push(i + 1);
        b.push(2);
        out.push(0);
        fa.push(1.5);
        fb.push(2.0);
        fout.push(0.0);
    }
    for i in 0..n {
        // SIMD128 i64x2.add is a wrapping operation.
        out.set_unchecked(i, a.get_unchecked(i) +% b.get_unchecked(i));
    }
    let mut isum: u64 = 0;
    for i in 0..n {
        isum = isum +% out.get_unchecked(i);
    }
    let dt: f64 = 0.5;
    for i in 0..n {
        fout.set_unchecked(i, fa.get_unchecked(i) + fb.get_unchecked(i) * dt);
    }
    let fsum = fout.sum();
    let fsum_ok: u64 = if fsum > 27.49 && fsum < 27.51 { 100 } else { 0 };
    isum + fsum_ok
}

fn main() -> u64 uses { Io, Clock, Rand } {
    let argc = Io.argc();
    let a1 = Io.arg(1);
    let a2 = Io.arg(2);
    let arg_ok: u64 = if argc == 3 && Str.eq(a1, "hello") && Str.eq(a2, "42") { 1000 } else { 0 };
    let t0 = Time.now_ns();
    let simd_res = simd_loops_kernel(11);
    let t1 = Time.now_ns();
    let ms = Time.now_ms();
    let clk = Clock.now();
    let time_ok: u64 = if t0 > 0 && t1 >= t0 && ms > 0 && clk >= t0 { 10000 } else { 0 };
    let r1 = Rand.next_u64();
    let r2 = Rand.next_u64();
    let rand_ok: u64 = if r1 != r2 || r1 != 0 { 100000 } else { 0 };
    rand_ok + time_ok + arg_ok + simd_res
}
"#;
    let wasi2_mod = parse_module(wasi2_src).expect("parse wasi2");
    let wasi2_res = axiom::codegen_wasm::emit_wasi_module(&wasi2_mod).expect("emit wasi2");
    assert!(
        wasi2_res.simd_loops_vectorized >= 3,
        "expected >= 3 WASM SIMD128 vectorized loops, got {}",
        wasi2_res.simd_loops_vectorized
    );
    assert!(
        wasi2_res.bytes.windows(3).any(|w| w == [0xFD, 0xCE, 0x01])
            && wasi2_res.bytes.windows(3).any(|w| w == [0xFD, 0xF2, 0x01]),
        "expected WASM SIMD128 `i64x2.add` and `f64x2.mul` in WASI binary"
    );
    let wasi2_path = tmp.join("wave16_wasi2.wasm");
    std::fs::write(&wasi2_path, &wasi2_res.bytes).unwrap();
    if let Ok(node_ok) = std::process::Command::new("node").arg("--version").output() {
        if node_ok.status.success() {
            let run = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'),{{WASI}}=require('node:wasi'); const w=new WASI({{version:'preview1',args:['prog','hello','42']}}); WebAssembly.instantiate(fs.readFileSync({:?}), w.getImportObject()).then(r=>w.start(r.instance))",
                        wasi2_path
                    ),
                ])
                .output()
                .unwrap();
            assert!(
                run.status.success() && String::from_utf8_lossy(&run.stdout).trim() == "111188",
                "WASI 2.0 + SIMD128 execution failed: stdout={} stderr={}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }

    // 4A. Pillar 4: Workspace-level bottom-up `infer-specs` + MCP `axiom_infer_specs(root)`
    let ws_dir = tmp.join("ws_infer");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::write(
        ws_dir.join("math.ax"),
        "module math;\nfn safe_div(a: u64, b: u64) -> u64 { a / b }\n",
    )
    .unwrap();
    std::fs::write(
        ws_dir.join("main.ax"),
        "module main;\nimport math;\nfn ratio(x: u64, y: u64) -> u64 { safe_div(x, y) }\nfn main() -> u64 { ratio(20, 4) }\n",
    )
    .unwrap();
    let wrep = axiom::infer_specs::infer_specs_workspace(&ws_dir).expect("workspace infer-specs");
    assert_eq!(wrep.files.len(), 2);
    let sd_pos = wrep
        .topo_order
        .iter()
        .position(|n| n == "safe_div")
        .expect("safe_div in topo");
    let rt_pos = wrep
        .topo_order
        .iter()
        .position(|n| n == "ratio")
        .expect("ratio in topo");
    assert!(
        sd_pos < rt_pos,
        "leaf `safe_div` must be inferred before caller `ratio`: {:?}",
        wrep.topo_order
    );
    assert!(
        wrep.report
            .inferred
            .iter()
            .any(|c| c.fn_name == "ratio" && c.kind == "requires" && c.clause == "y != 0"),
        "expected cross-file propagated `requires {{ y != 0 }}` on `ratio`: {:?}",
        wrep.report.inferred
    );
    assert!(
        wrep.report.proven_after >= 2,
        "expected both leaf and caller Z3-proven: before={} after={}",
        wrep.report.proven_before,
        wrep.report.proven_after
    );
    let mut mcp = axiom::ai::acp::McpState::default();
    let ws_mcp_req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_infer_specs\",\"arguments\":{{\"root\":{}}}}}}}",
        axiom::util::json::esc(&ws_dir.display().to_string())
    );
    let ws_mcp_resp =
        axiom::ai::acp::handle_mcp_message(&mut mcp, &ws_mcp_req).expect("mcp workspace infer");
    assert!(
        ws_mcp_resp.contains("topo_order") && ws_mcp_resp.contains("y != 0"),
        "unexpected MCP workspace infer-specs response: {ws_mcp_resp}"
    );

    // 4B. Pillar 4: `audit-diff --mem` & MCP `axiom_audit_diff(check_mem: true)` regression gate
    let mem_old = r#"
module mem_gate;
struct Particle { x: f64, y: f64, z: f64 }
fn sum_x(n: u64) -> f64 {
    let mut ps = Vec<Particle>.with_capacity(n);
    for i in 0..n { ps.push(Particle { x: 1.0, y: 2.0, z: 3.0 }); }
    let mut s: f64 = 0.0;
    for i in 0..n {
        let p = ps.get_unchecked(i);
        s = s + p.x;
    }
    s
}
fn main() -> u64 { if sum_x(10) > 9.5 { 1 } else { 0 } }
"#;
    let mem_new = r#"
module mem_gate;
struct Particle { x: f64, y: f64, z: f64 }
fn sum_x(n: u64) -> f64 {
    let mut ps = Vec<Particle>.with_capacity(n);
    for i in 0..n { ps.push(Particle { x: 1.0, y: 2.0, z: 3.0 }); }
    let mut s: f64 = 0.0;
    for i in 0..n {
        let p = ps.get_unchecked(i);
        s = s + p.x + p.y * 0.0 + p.z * 0.0;
    }
    s
}
fn main() -> u64 { if sum_x(10) > 9.5 { 1 } else { 0 } }
"#;
    let base_diff = axiom::ai::acp::audit_diff_modules(mem_old, mem_new).expect("base audit diff");
    assert!(base_diff.passed, "without --mem, refactor should pass");
    let mem_diff = axiom::ai::acp::audit_diff_modules_with_opts(mem_old, mem_new, true, false)
        .expect("mem audit diff");
    assert!(
        !mem_diff.passed && !mem_diff.mem_regressions.is_empty(),
        "with --mem, Auto-SoA dead-column DCE regression must be flagged: {:?}",
        mem_diff
    );
    let mem_mcp_req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_audit_diff\",\"arguments\":{{\"old_source\":{},\"new_source\":{},\"check_mem\":true}}}}}}",
        axiom::util::json::esc(mem_old),
        axiom::util::json::esc(mem_new)
    );
    let mem_mcp_resp =
        axiom::ai::acp::handle_mcp_message(&mut mcp, &mem_mcp_req).expect("mcp audit_diff mem");
    assert!(
        mem_mcp_resp.contains("AXIOM_LOCK_VIOLATED") && mem_mcp_resp.contains("mem_regressions"),
        "unexpected MCP axiom_audit_diff(check_mem) reply: {mem_mcp_resp}"
    );
}

#[test]
fn wave17_arm64_jit_sweep_match_ranges_or_hof_wasi2_fs_env_inlay_heal() {
    let tmp = std::env::temp_dir().join(format!("axiom_wave17_e2e_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1 & 2. Pillar 1 (ARM64 JIT PureCompute + Inline Str/StrBuf + Fused Select LDP) +
    //        Pillar 2 (match ranges/or-patterns + Z3, enumerate, Vec.slice/any/all/find,
    //                  Map.get_or/clear, zero-cost HOF fn(...) -> ...) across all engines!
    let lang_src = r#"
module wave17_lang;

fn classify(x: i64) -> u64
    ensures |res| { res >= 1 && res <= 4 }
{
    match x {
        -10..=0 => 1,
        1..=9 => 2,
        10..20 => 3,
        20 | 30 | 40 => 4,
        _ => 4,
    }
}

fn classify_verb(v: str) -> u64 {
    match v {
        "get" | "head" => 10,
        "post" | "put" => 20,
        _ => 0,
    }
}

fn double_u64(x: u64) -> u64 {
    return x * 2;
}

fn apply_twice(x: u64, f: fn(u64) -> u64) -> u64 {
    return f(f(x));
}

fn pure_compute_kernel(n: u64) -> u64 {
    let mut acc: u64 = 0;
    for i in 0..n {
        acc = acc +% ((i *% 2654435761) ^ (i >> 3));
    }
    return acc & 65535;
}

fn strbuf_pipeline_kernel() -> u64 {
    let mut sb = StrBuf.with_capacity(256);
    for i in 0..12 {
        sb.push_str("{\"v\":");
        sb.push_u64(i * 5 + 3);
        sb.push_str("}\n");
    }
    let s = sb.as_str();
    let mut pos: i64 = 0;
    let mut total: u64 = 0;
    while pos >= 0 {
        let c = Str.find_byte(s, 58, pos);
        if c < 0 {
            break;
        }
        total = total +% Str.parse_u64_at(s, c + 1);
        let nl = Str.find_byte(s, 10, c + 1);
        if nl < 0 {
            break;
        }
        pos = nl + 1;
    }
    return total;
}

fn fused_select_kernel(n: u64) -> u64 {
    let mut v = Vec.with_capacity(n);
    for i in 0..n {
        v.push(i + 1);
    }
    return v.filter(|x| (x & 1) == 0).map(|x| x *% 3 +% 1).fold(0, |acc, x| acc +% x);
}

fn run_lang_suite() -> u64 {
    let mut score: u64 = 0;
    score = score + classify(-5) + classify(0) + classify(7) + classify(15) + classify(30);
    // 1 + 1 + 2 + 3 + 4 = 11
    score = score + classify_verb("head") + classify_verb("put") + classify_verb("del");
    // + 30 => 41

    let k: u64 = 3;
    score = score + apply_twice(5, double_u64); // 20 => 61
    score = score + apply_twice(5, |x| x + 2);  // 9 => 70
    score = score + apply_twice(5, |x| x + k);  // 11 => 81

    let mut v = Vec.with_capacity(6);
    v.push(10);
    v.push(20);
    v.push(30);
    v.push(40);
    v.push(50);
    let doubled = v.map(double_u64);
    let mut enum_sum: u64 = 0;
    for (i, x) in doubled.enumerate() {
        enum_sum = enum_sum + i + x;
    }
    // indices 0+1+2+3+4=10, doubled 20+40+60+80+100=300 => 310
    let sub = v.slice(1, 4); // [20, 30, 40] -> sum 90
    let has_big: u64 = if sub.any(|x| x >= 40) { 10 } else { 0 };
    let all_pos: u64 = if sub.all(|x| x >= 20) { 10 } else { 0 };
    let idx30 = sub.find(|x| x == 30); // 1
    let idx99 = sub.find(|x| x == 99); // -1
    let find_ok: u64 = if idx30 == 1 && idx99 == -1 { 10 } else { 0 };

    let mut mp = Map.new();
    mp.set(1, 77);
    let g1 = mp.get_or(1, 5); // 77
    let g2 = mp.get_or(2, 5); // 5
    mp.clear();
    let g3 = mp.get_or(1, 9); // 9
    let mut sm = Map<str, u64>.new();
    sm.set("k", 12);
    let sg1 = sm.get_or("k", 1); // 12
    sm.clear();
    let sg2 = sm.get_or("k", 3); // 3

    return score + enum_sum + sub.sum() + has_big + all_pos + find_ok + g1 + g2 + g3 + sg1 + sg2
        + pure_compute_kernel(128) + strbuf_pipeline_kernel() + fused_select_kernel(65);
}

fn main() -> u64 {
    let base = Mem.live_allocs();
    let ans = run_lang_suite();
    let after = Mem.live_allocs();
    let leaked = if after > base { after - base } else { 0 };
    return ans + leaked * 1000000000;
}
"#;
    let lang_mod = parse_module(lang_src).expect("parse wave17_lang");
    let chk = axiom::check::check_module(&lang_mod);
    assert!(
        !chk.has_errors(),
        "wave17_lang Tier-0 errors: {:?}",
        chk.diagnostics
    );

    // Z3 proves `classify` with match ranges & or-patterns!
    let verifs = axiom::smt::verify_module(&lang_mod);
    assert!(
        verifs
            .iter()
            .any(|v| v.fn_name == "classify" && v.status == axiom::smt::VerifyStatus::Proven),
        "expected Z3 Proven on `classify` (match ranges + or-patterns): {:?}",
        verifs
    );

    // Engine 1: Interpreter baseline
    let mut interp = Interpreter::new(&lang_mod, 0);
    let Value::U64(expected) = interp.call_fn("main", &mut []).expect("interp wave17_lang") else {
        panic!("expected U64");
    };
    assert!(
        expected > 600 && expected < 1_000_000_000,
        "unexpected wave17_lang result (or leak): {expected}"
    );

    // Engine 2: Native ARM64 JIT + Direct `--fast` Mach-O AOT (macOS ARM64)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let jit =
            axiom::backend::codegen_arm64::jit_run_arm64_with_proofs(&lang_mod, &BTreeSet::new())
                .expect("ARM64 JIT wave17_lang");
        assert_eq!(
            jit.value,
            axiom::codegen_arm64::JitValue::U64(expected),
            "ARM64 JIT wave17_lang mismatch (or leak!)"
        );

        let fast_bin = tmp.join("wave17_fast");
        let fast_res = axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(
            &lang_mod,
            &BTreeSet::new(),
            &fast_bin,
        )
        .expect("ARM64 --fast wave17_lang");
        let fout = Command::new(&fast_res.bin_path)
            .output()
            .expect("run fast wave17_lang");
        assert!(fout.status.success());
        let fast_val = String::from_utf8_lossy(&fout.stdout)
            .split_whitespace()
            .last()
            .and_then(|s| s.parse::<u64>().ok())
            .expect("parse fast stdout");
        assert_eq!(fast_val, expected, "ARM64 --fast wave17_lang mismatch");
    }

    // Engine 3: LLVM Native `-O3`
    let llvm_bin = tmp.join("wave17_llvm");
    let _ = compile_to_native(&lang_mod, &BTreeSet::new(), &llvm_bin, false)
        .expect("llvm compile wave17_lang");
    let lout = Command::new(&llvm_bin).output().expect("run llvm wave17");
    assert!(lout.status.success());
    let llvm_val = String::from_utf8_lossy(&lout.stdout)
        .split_whitespace()
        .last()
        .and_then(|s| s.parse::<u64>().ok())
        .expect("parse llvm stdout");
    assert_eq!(llvm_val, expected, "LLVM wave17_lang mismatch");

    // Engine 4: WASM + SIMD128 `v128.bitselect` (native `Mem.live_allocs` telemetry stripped for WASM)
    let wasm_lang_src = lang_src.replace(
        "let base = Mem.live_allocs();\n    let ans = run_lang_suite();\n    let after = Mem.live_allocs();\n    let leaked = if after > base { after - base } else { 0 };\n    return ans + leaked * 1000000000;",
        "return run_lang_suite();",
    );
    let wasm_lang_mod = parse_module(&wasm_lang_src).expect("parse wasm wave17");
    let wasm_res = axiom::codegen_wasm::emit_wasm_module(&wasm_lang_mod, &BTreeMap::new())
        .expect("wasm wave17");
    assert!(
        wasm_res.simd_loops_vectorized >= 1 && wasm_res.bytes.windows(2).any(|w| w == [0xFD, 0x52]),
        "expected WASM SIMD128 v128.bitselect in wave17_lang (simd_loops={})",
        wasm_res.simd_loops_vectorized
    );
    let wasm_path = tmp.join("wave17_lang.wasm");
    std::fs::write(&wasm_path, &wasm_res.bytes).unwrap();
    if let Ok(node_ok) = std::process::Command::new("node").arg("--version").output() {
        if node_ok.status.success() {
            let run = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'); WebAssembly.instantiate(fs.readFileSync({:?}), {{env:{{rpc_call:()=>0n,clock_now:()=>0n,console_i64:()=>{{}}}}}}).then(r=>console.log(r.instance.exports.run_lang_suite().toString()))",
                        wasm_path
                    ),
                ])
                .output()
                .unwrap();
            assert!(
                run.status.success()
                    && String::from_utf8_lossy(&run.stdout).trim() == expected.to_string(),
                "WASM wave17_lang mismatch: stdout={} stderr={} expected={}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr),
                expected
            );
        }
    }

    // Immutable `Map.clear()` must be rejected by Tier 0
    let immut_map =
        parse_module("module m\nfn f() -> u64 { let mp = Map.new(); mp.clear(); 0 }\n").unwrap();
    let im_chk = axiom::check::check_module(&immut_map);
    assert!(
        im_chk
            .diagnostics
            .iter()
            .any(|d| d.code == "IMMUTABLE_MUTATION"),
        "expected IMMUTABLE_MUTATION on immutable mp.clear(): {:?}",
        im_chk.diagnostics
    );

    // 3. Pillar 3: WASI 2.0 (`Io.env`, `Fs.write_text`, `Fs.read_text`, `Io.read_file`, `Io.exit`) +
    //    WASM SIMD128 `v128.bitselect` live in Node.js `node:wasi`!
    let wasi_src = r#"
module wave17_wasi2;

fn simd_filter_map_fold(n: u64) -> u64 {
    let mut v = Vec.with_capacity(n);
    for i in 0..n {
        v.push(i + 1);
    }
    return v.filter(|x| (x & 1) == 0).map(|x| x *% 3 +% 1).fold(0, |acc, x| acc +% x);
}

fn main() -> u64 uses { Io, Fs } {
    let env_v = Io.env("AXIOM_W17_ENV");
    let miss_v = Io.env("AXIOM_W17_MISSING");
    let ok_env: u64 = if Str.eq(env_v, "ok-wasi") && Str.len(miss_v) == 0 { 100 } else { 0 };
    let wrote = Fs.write_text("w17.txt", "wasi2-live-io");
    let r1 = Fs.read_text("w17.txt");
    let r2 = Io.read_file("w17.txt");
    let ok_fs: u64 = if wrote && Str.eq(r1, "wasi2-live-io") && Str.eq(r2, r1) { 27 } else { 0 };
    return simd_filter_map_fold(100) + simd_filter_map_fold(101) + ok_env + ok_fs;
}
"#;
    let wasi_mod = parse_module(wasi_src).expect("parse wave17_wasi2");
    let wasi_res = axiom::codegen_wasm::emit_wasi_module(&wasi_mod).expect("emit wave17_wasi2");
    assert!(
        wasi_res.simd_loops_vectorized >= 1 && wasi_res.bytes.windows(2).any(|w| w == [0xFD, 0x52]),
        "expected WASM SIMD128 v128.bitselect in WASI binary (simd_loops={})",
        wasi_res.simd_loops_vectorized
    );
    let wasi_wasm = tmp.join("wave17_wasi2.wasm");
    let wasi_dir = tmp.join("wasi_preopen");
    std::fs::create_dir_all(&wasi_dir).unwrap();
    std::fs::write(&wasi_wasm, &wasi_res.bytes).unwrap();

    let exit_mod =
        parse_module("module m;\nfn main() -> u64 uses { Io } { Io.exit(42); 0 }\n").unwrap();
    let exit_res = axiom::codegen_wasm::emit_wasi_module(&exit_mod).expect("emit wasi exit");
    let exit_wasm = tmp.join("wave17_exit.wasm");
    std::fs::write(&exit_wasm, &exit_res.bytes).unwrap();

    if let Ok(node_ok) = std::process::Command::new("node").arg("--version").output() {
        if node_ok.status.success() {
            let run = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'),{{WASI}}=require('node:wasi'); const w=new WASI({{version:'preview1',args:['prog'],env:{{AXIOM_W17_ENV:'ok-wasi'}},preopens:{{'.':{:?}}},returnOnExit:true}}); const inst=new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync({:?})), w.getImportObject()); const ec=w.start(inst); console.log('EC='+ec);",
                        wasi_dir, wasi_wasm
                    ),
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&run.stdout);
            assert!(
                run.status.success() && stdout.contains("15527") && stdout.contains("EC=0"),
                "WASI 2.0 I/O + SIMD128 Select failed: stdout={stdout} stderr={}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                std::fs::read_to_string(wasi_dir.join("w17.txt")).unwrap(),
                "wasi2-live-io"
            );

            let erun = std::process::Command::new("node")
                .args([
                    "-e",
                    &format!(
                        "const fs=require('fs'),{{WASI}}=require('node:wasi'); const w=new WASI({{version:'preview1',returnOnExit:true}}); const inst=new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync({:?})), w.getImportObject()); console.log(w.start(inst));",
                        exit_wasm
                    ),
                ])
                .output()
                .unwrap();
            assert!(
                erun.status.success() && String::from_utf8_lossy(&erun.stdout).trim() == "42",
                "WASI Io.exit(42) failed: stdout={} stderr={}",
                String::from_utf8_lossy(&erun.stdout),
                String::from_utf8_lossy(&erun.stderr)
            );
        }
    }

    // 4A. Pillar 4: LSP `textDocument/inlayHint` with Z3 Proven + Auto-SoA dead cols + Auto-Arena badges
    let lsp_src = r#"module lsp_w17;
struct Particle { x: f64, y: f64, z: f64 }
fn proven_add(a: u64, b: u64) -> u64
    requires { a <= 100, b <= 100 }
    ensures |r| { r == a + b }
{
    let sum = a + b;
    sum
}
fn soa_worker(n: u64) -> f64 {
    let mut ps = Vec<Particle>.with_capacity(n);
    for i in 0..n { ps.push(Particle { x: 1.0, y: 2.0, z: 3.0 }); }
    let mut acc: f64 = 0.0;
    for i in 0..n {
        let p = ps.get_unchecked(i);
        acc = acc + p.x;
    }
    acc
}
fn main() -> u64 {
    let mut t: f64 = 0.0;
    for i in 0..3 { t = t + soa_worker(4); }
    proven_add(1, 2)
}
"#;
    let mut lsp_state = axiom::lsp::LspState::default();
    let uri = "file:///wave17_inlay.ax";
    let _ = axiom::lsp::handle_lsp_message(
        &mut lsp_state,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
            axiom::util::json::esc(uri),
            axiom::util::json::esc(lsp_src)
        ),
    );
    let hints_resp = axiom::lsp::handle_lsp_message(
        &mut lsp_state,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":42,\"method\":\"textDocument/inlayHint\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":30,\"character\":0}}}}}}}}",
            axiom::util::json::esc(uri)
        ),
    );
    let hints_joined = hints_resp.join("\n");
    assert!(
        hints_joined.contains("Z3 Proven") && hints_joined.contains("Auto-SoA"),
        "expected Z3 Proven & Auto-SoA badges in LSP inlayHint: {hints_joined}"
    );

    // 4B. Pillar 4: Workspace `infer-specs --write` + `axiom heal --write --mem` + MCP `axiom_heal_workspace`
    let heal_dir = tmp.join("ws_heal");
    std::fs::create_dir_all(&heal_dir).unwrap();
    std::fs::write(
        heal_dir.join("math.ax"),
        "module math;\npub fn safe_div(a: u64, b: u64) -> u64 { a / b }\n",
    )
    .unwrap();
    std::fs::write(
        heal_dir.join("main.ax"),
        "module main;\nimport math;\nfn ratio(x: u64, y: u64) -> u64 { safe_div(x, y) }\nfn main() -> u64 { ratio(20, 4) }\n",
    )
    .unwrap();

    // First verify MCP `axiom_heal_workspace` in dry-run mode
    let mut mcp = axiom::ai::acp::McpState::default();
    let heal_mcp_req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":77,\"method\":\"tools/call\",\"params\":{{\"name\":\"axiom_heal_workspace\",\"arguments\":{{\"root\":{},\"write\":false,\"check_mem\":true}}}}}}",
        axiom::util::json::esc(&heal_dir.display().to_string())
    );
    let heal_mcp_resp =
        axiom::ai::acp::handle_mcp_message(&mut mcp, &heal_mcp_req).expect("mcp heal workspace");
    assert!(
        heal_mcp_resp.contains("audit_gate_passed\\\":true")
            && heal_mcp_resp.contains("b != 0")
            && heal_mcp_resp.contains("y != 0"),
        "unexpected MCP axiom_heal_workspace reply: {heal_mcp_resp}"
    );

    // Now persist healed specs to disk and verify `pub fn` preserved + workspace Z3 Proven!
    let hrep = axiom::heal::heal_workspace(&heal_dir, true, true).expect("heal_workspace write");
    assert!(hrep.audit_gate_passed);
    assert!(hrep.proven_after >= 2 && hrep.written_files.len() == 2);
    let healed_math = std::fs::read_to_string(heal_dir.join("math.ax")).unwrap();
    assert!(
        healed_math.contains("pub fn safe_div") && healed_math.contains("requires"),
        "expected `pub fn safe_div` + inferred requires preserved on disk:\n{healed_math}"
    );
    let ws_after = axiom::workspace::load_workspace(&heal_dir).expect("reload healed workspace");
    let check_after = axiom::acp::analyze_module(&ws_after.merged);
    assert!(!check_after.tier0.has_errors());
    assert!(
        check_after
            .tier1
            .iter()
            .filter(|v| v.status == axiom::smt::VerifyStatus::Proven)
            .count()
            >= 2,
        "expected >= 2 Z3 Proven fns after workspace heal writeback: {:?}",
        check_after.tier1
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
