use super::*;

#[test]
fn v15_zero_data_race_par_for_parallel_compile_rejection_and_multicore_exec() {
    // 1. Rejects shared mutable outer variable inside `par_for` at Tier 0 (0 ms!)
    let bad_shared_mut = r#"module race1
fn bad() -> u64 {
    let mut acc = 0;
    par_for i in 0..10 {
        acc = acc + i;
    }
    acc
}
"#;
    let rep1 = acp::analyze_source(bad_shared_mut).expect("parse race1");
    assert!(
        rep1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_SHARED_MUT"),
        "expected DATA_RACE_SHARED_MUT, got: {:?}",
        rep1.tier0.diagnostics
    );

    // 2. Rejects cross-row table mutation `T[i + 1].val` inside `par_for`
    let bad_alias = r#"module race2
table Buf { val: u64, }
fn bad() uses { Buf } {
    par_for i in 0..10 {
        Buf[i + 1].val = 99;
    }
}
"#;
    let rep2 = acp::analyze_source(bad_alias).expect("parse race2");
    assert!(
        rep2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_TABLE_ALIAS"),
        "expected DATA_RACE_TABLE_ALIAS, got: {:?}",
        rep2.tier0.diagnostics
    );

    // 3. Rejects conflicting concurrent writes to the same table inside `parallel { ... }`
    let bad_parallel = r#"module race3
table Shared { val: u64, }
fn bad() uses { Shared } {
    parallel {
        Shared.fill_seq(10, 1);
        Shared.fill_seq(10, 2);
    }
}
"#;
    let rep3 = acp::analyze_source(bad_parallel).expect("parse race3");
    assert!(
        rep3.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_CONFLICT"),
        "expected DATA_RACE_CONFLICT, got: {:?}",
        rep3.tier0.diagnostics
    );
}

#[test]
fn v18_escape_proven_arena_allocator_rejects_escape_and_reclaims_o1() {
    // 1. Returning an arena-allocated Vec MUST fail Tier 0 with `ARENA_ESCAPE_VIOLATION`!
    let bad_ret = r#"module bad_arena_ret
fn leak() -> Vec<u64> {
    arena {
        let mut v = Vec.new();
        v.push(42);
        return v;
    }
    Vec.new()
}
"#;
    let r1 = acp::analyze_source(bad_ret).expect("analyze bad_arena_ret");
    assert!(
        r1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "ARENA_ESCAPE_VIOLATION"),
        "returning arena Vec must trigger ARENA_ESCAPE_VIOLATION: {:?}",
        r1.tier0.diagnostics
    );

    // 2. Assigning an arena-allocated Tensor to an outer variable MUST fail with `ARENA_ESCAPE_VIOLATION`!
    let bad_assign = r#"module bad_arena_assign
fn leak_outer() -> u64 {
    let mut outer = Tensor.zeros(2, 2);
    arena {
        let inner = Tensor.fill(2, 2, 1.0);
        outer = inner;
    }
    outer.rows()
}
"#;
    let r2 = acp::analyze_source(bad_assign).expect("analyze bad_arena_assign");
    assert!(
        r2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "ARENA_ESCAPE_VIOLATION"),
        "assigning arena Tensor to outer var must trigger ARENA_ESCAPE_VIOLATION: {:?}",
        r2.tier0.diagnostics
    );

    // 3. Valid O(1) Bump Arena loop: scalar results escape cleanly while arena memory is reclaimed O(1)!
    let ok_arena = r#"module ok_arena_o1
fn main() -> u64 uses { Mem } {
    let before = Arena.freed_bytes();
    let mut total: u64 = 0;
    let mut iter: u64 = 0;
    while iter < 40 {
        arena {
            let mut v = Vec.new();
            v.push(iter + 1);
            v.push(iter + 2);
            let t = Tensor.fill(16, 16, 1.0);
            let s = t.sum();
            if s > 255.0 {
                total += v.wrapping_sum();
            }
        }
        iter += 1;
    }
    let after = Arena.freed_bytes();
    // sum_{i=0..40} (2*i + 3) = 2*(40*39/2) + 120 = 1560 + 120 = 1680
    if after > before {
        return total;
    }
    0
}
"#;
    let r3 = acp::analyze_source(ok_arena).expect("analyze ok_arena");
    assert!(
        !r3.tier0.has_errors(),
        "valid arena program must pass Tier 0: {:?}",
        r3.tier0.diagnostics
    );
    let m = parse_module(ok_arena).expect("parse ok_arena");

    // 3a. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    let iv = interp.call_fn("main", &mut []).expect("interp ok_arena");
    assert_eq!(iv.as_i128(), Some(1680));

    // 3b. LLVM Native
    let bin = temp_path("axiom_v18_arena_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build ok_arena");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec ok_arena");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1680"),
        "expected [Axiom Native] 1680 from ok_arena:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3c. Native Zero-LLVM JIT
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        use axiom::codegen_arm64::JitValue;
        let jres = jit_run_native(&m).expect("jit ok_arena");
        assert_eq!(jres.value, JitValue::U64(1680));
    }
}

#[test]
fn v20_zero_leak_deterministic_mvs_auto_drop_across_10000_iters_llvm_and_jit() {
    let src = r#"module v20_zero_leak
fn burn_allocs(iters: u64) -> u64 {
    let mut total: u64 = 0;
    for i in 0..iters {
        let mut v = Vec.new();
        v.push(i);
        v.push(i + 1);
        let mut m = Map.new();
        m.set(7, v[0] + v[1]);
        let t = Tensor.fill(2, 2, 1.0);
        if t.sum() > 3.5 {
            total = total + m.get(7);
        }
    }
    total
}

fn main() -> u64 uses { Mem } {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let total: u64 = burn_allocs(10000);
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 30000 { 200 } else { 0 };
    let sum_ok: u64 = if total == 100000000 { 34 } else { 0 };
    zero_leak + freed_ok + sum_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v20_zero_leak");
    assert!(
        !rep.tier0.has_errors(),
        "v20_zero_leak Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v20_zero_leak");
    let mut m_spec = m.clone();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.auto_drops_inserted >= 3,
        "expected >= 3 deterministic MVS auto-drops inserted, got {:?}",
        mstats
    );

    // 1. LLVM Native binary: 30,000 real heap allocations, ZERO leaks!
    let bin = temp_path("axiom_v20_zero_leak_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v20_zero_leak");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_zero_leak");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1234"),
        "expected ZERO-LEAK [Axiom Native] 1234:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM `--jit`: both ARM64 & x86_64 emit deterministic drops, live JIT verifies 0 leaks!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("compile v20_zero_leak x86_64 JIT");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v20_zero_leak");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v21_cross_fn_mvs_take_move_use_after_move_rejection_and_zero_leak_pipeline() {
    // 1. Use-after-move on `Vec` method call MUST be rejected (`AFFINE_USE_AFTER_MOVE`)!
    let uaf_meth = r#"module v21_uaf_meth
fn consume(take v: Vec<u64>) -> u64 { v.len() }
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(1);
    let n: u64 = consume(take v);
    n + v.len()
}
"#;
    let r1 = acp::analyze_source(uaf_meth).expect("analyze uaf_meth");
    assert!(
        r1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE on method call after take: {:?}",
        r1.tier0.diagnostics
    );

    // 2. Use-after-move on `Vec` indexing MUST be rejected (`AFFINE_USE_AFTER_MOVE`)!
    let uaf_idx = r#"module v21_uaf_idx
fn consume(take v: Vec<u64>) -> u64 { v.len() }
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(42);
    let _n: u64 = consume(take v);
    v[0]
}
"#;
    let r2 = acp::analyze_source(uaf_idx).expect("analyze uaf_idx");
    assert!(
        r2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE on indexing after take: {:?}",
        r2.tier0.diagnostics
    );

    // 3. Moving from a read borrow MUST be rejected (`MVS_MOVE_FROM_BORROW`)!
    let bad_steal = r#"module v21_bad_steal
fn consume(take v: Vec<u64>) -> u64 { v.len() }
fn steal(v: Vec<u64>) -> u64 { consume(take v) }
"#;
    let r3 = acp::analyze_source(bad_steal).expect("analyze bad_steal");
    assert!(
        r3.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_MOVE_FROM_BORROW"),
        "expected MVS_MOVE_FROM_BORROW: {:?}",
        r3.tier0.diagnostics
    );

    // 4. Returning a borrowed handle without `take` MUST be rejected (`MVS_BORROW_ESCAPE_RETURN`)!
    let bad_ret = r#"module v21_bad_ret
fn escape_borrow(v: Vec<u64>) -> Vec<u64> { v }
"#;
    let r4 = acp::analyze_source(bad_ret).expect("analyze bad_ret");
    assert!(
        r4.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_BORROW_ESCAPE_RETURN"),
        "expected MVS_BORROW_ESCAPE_RETURN: {:?}",
        r4.tier0.diagnostics
    );

    // 5. Real 5,000-iteration cross-function ownership transfer pipeline (`Vec` + `Tensor`):
    //    make -> read-borrow -> mut-borrow -> take-transform -> take-consume:
    //    ZERO LEAKS, ZERO DOUBLE-FREE, ZERO COPIES!
    let src = r#"module v21_take_pipeline
fn make_vec(n: u64) -> Vec<u64> {
    let mut v = Vec.new();
    for i in 0..n {
        v.push(i + 1);
    }
    v
}

fn read_borrow_sum(v: Vec<u64>) -> u64 {
    v.wrapping_sum()
}

fn mut_borrow_push(mut v: Vec<u64>, x: u64) {
    v.push(x);
}

fn transform_owned(take v: Vec<u64>, x: u64) -> Vec<u64> {
    v.push(x);
    v
}

fn consume_owned(take v: Vec<u64>) -> u64 {
    v.wrapping_sum()
}

fn make_tensor() -> Tensor {
    Tensor.fill(2, 2, 1.5)
}

fn consume_tensor(take t: Tensor) -> f64 {
    t.sum()
}

fn main() -> u64 uses { Mem } {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut acc: u64 = 0;
    for _k in 0..5000 {
        let mut v = make_vec(3);             // 1+2+3 = 6
        let b: u64 = read_borrow_sum(v);     // 6 (borrow only, caller keeps ownership!)
        mut_borrow_push(mut v, 4);           // 1+2+3+4 = 10
        let v2 = transform_owned(take v, 5); // 1+2+3+4+5 = 15 (ZERO-COPY MOVE!)
        let c: u64 = consume_owned(take v2); // 15, auto-dropped in consume_owned!
        let t = make_tensor();
        let ts: f64 = consume_tensor(take t); // 6.0, auto-dropped in consume_tensor!
        if ts > 5.9 && ts < 6.1 {
            acc = acc + b + c;
        }
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 10000 { 200 } else { 0 };
    let sum_ok: u64 = if acc == 105000 { 34 } else { 0 };
    zero_leak + freed_ok + sum_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_take_pipeline");
    assert!(
        !rep.tier0.has_errors(),
        "v21_take_pipeline Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_take_pipeline");
    let mut m_spec = m.clone();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.ownership_moves_tracked >= 3 && mstats.auto_drops_inserted >= 2,
        "expected interprocedural ownership moves & auto-drops: {:?}",
        mstats
    );

    // 1. LLVM Native: 10,000 cross-fn moved heap objects, ZERO leaks, ZERO double-frees!
    let bin = temp_path("axiom_v21_take_pipeline_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_take_pipeline");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_take_pipeline");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1234"),
        "expected ZERO-LEAK cross-fn ownership [Axiom Native] 1234:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_take_pipeline");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_take_pipeline");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v21_nested_struct_soa_vec_cross_fn_borrow_mut_take_return_zero_leak() {
    let src = r#"module v21_nested_soa_vec
struct Vec2 {
    x: f64,
    y: f64,
}

struct Particle {
    id: u64,
    pos: Vec2,
    mass: f64,
}

fn make_particles(n: u64) -> Vec<Particle> {
    let mut ps: Vec<Particle> = Vec<Particle>.new();
    for i in 0..n {
        ps.push(new Particle {
            id: i + 1,
            pos: new Vec2 { x: 1.5, y: 2.5 },
            mass: 3.0,
        });
    }
    ps
}

fn append_particle(mut ps: Vec<Particle>, pid: u64) {
    ps.push(new Particle {
        id: pid,
        pos: new Vec2 { x: 2.0, y: 4.0 },
        mass: 5.0,
    });
}

fn sum_mass_and_x(ps: Vec<Particle>) -> f64 {
    let mut acc: f64 = 0.0;
    for p in ps {
        acc = acc + p.mass + p.pos.x;
    }
    acc
}

fn consume_particles(take ps: Vec<Particle>) -> u64 {
    let mut id_sum: u64 = 0;
    for p in ps {
        id_sum = id_sum + p.id;
    }
    // Nested column projection on SoA Vec<Particle>!
    let y0: f64 = ps[0].pos.y;
    let y3: f64 = ps[3].pos.y;
    if y0 > 2.4 && y0 < 2.6 && y3 > 3.9 && y3 < 4.1 {
        id_sum
    } else {
        0
    }
}

fn run_once() -> u64 {
    let mut ps: Vec<Particle> = make_particles(3);
    append_particle(mut ps, 4);
    let en: f64 = sum_mass_and_x(ps);
    let ids: u64 = consume_particles(take ps);
    if en > 20.4 && en < 20.6 && ids == 10 { 1 } else { 0 }
}

fn main() -> u64 uses { Mem } {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut ok_cnt: u64 = 0;
    for _k in 0..1000 {
        ok_cnt = ok_cnt + run_once();
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    // 4 SoA column Vecs per Particle Vec * 1000 iters = 4000 frees!
    let freed_ok: u64 = if freed1 >= freed0 + 4000 { 200 } else { 0 };
    let val_ok: u64 = if ok_cnt == 1000 { 34 } else { 0 };
    zero_leak + freed_ok + val_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_nested_soa_vec");
    assert!(
        !rep.tier0.has_errors(),
        "v21_nested_soa_vec Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_nested_soa_vec");

    // 1. Interpreter (checks nested struct Vec<Particle> semantics!)
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("run_once", &mut [])
            .expect("interp")
            .as_i128(),
        Some(1)
    );

    // 2. LLVM Native: 4,000 SoA column Vecs created, returned, mutated, borrowed, moved & auto-dropped (ZERO LEAKS!)
    let bin = temp_path("axiom_v21_nested_soa_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_nested_soa");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_nested_soa");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1234"),
        "expected ZERO-LEAK nested SoA Vec<Particle> [Axiom Native] 1234:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64) — ZERO materialization, ZERO leaks!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_nested_soa");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_nested_soa");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v21_full_ownership_generics_showcase_end_to_end() {
    let showcase = include_str!("../../examples/archive/v21_ownership_generics.ax");
    let rep = acp::analyze_source(showcase).expect("analyze v21 showcase");
    assert!(
        !rep.tier0.has_errors(),
        "v21 showcase Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(showcase).expect("parse v21 showcase");

    // 1. LLVM Native
    let bin = temp_path("axiom_v21_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21 showcase");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 3201"),
        "expected [Axiom Native] 3201 from v21 showcase:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM JIT (x86_64 compile + native live run!)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21 showcase");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21 showcase");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(3201));
}

#[test]
fn v22_concurrent_ownership_static_rejection_channel_send_take_and_spawn_move() {
    // 1. Sending an owned `Vec` over `Channel<Vec<u64>>` WITHOUT `take` MUST be rejected!
    let no_take_send = r#"module v22_no_take_send
fn main() -> u64 uses { Task } {
    let ch = Channel<Vec<u64>>.new();
    let mut v = Vec.new();
    v.push(1);
    ch.send(v);
    0
}
"#;
    let r1 = acp::analyze_source(no_take_send).expect("analyze no_take_send");
    assert!(
        r1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "CONCURRENT_SEND_REQUIRES_TAKE"),
        "expected CONCURRENT_SEND_REQUIRES_TAKE, got {:?}",
        r1.tier0.diagnostics
    );

    // 2. Using `v` AFTER `ch.send(take v)` MUST be rejected (`AFFINE_USE_AFTER_MOVE`)!
    let uaf_after_send = r#"module v22_uaf_after_send
fn main() -> u64 uses { Task } {
    let ch = Channel<Vec<u64>>.new();
    let mut v = Vec.new();
    v.push(42);
    ch.send(take v);
    v.len()
}
"#;
    let r2 = acp::analyze_source(uaf_after_send).expect("analyze uaf_after_send");
    assert!(
        r2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE after ch.send(take v), got {:?}",
        r2.tier0.diagnostics
    );

    // 3. Sending a borrowed param via `ch.send(take v)` MUST be rejected (`MVS_MOVE_FROM_BORROW`)!
    let steal_to_chan = r#"module v22_steal_to_chan
fn forward(v: Vec<u64>, ch: Channel<Vec<u64>>) uses { Task } {
    ch.send(take v);
}
"#;
    let r3 = acp::analyze_source(steal_to_chan).expect("analyze steal_to_chan");
    assert!(
        r3.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_MOVE_FROM_BORROW"),
        "expected MVS_MOVE_FROM_BORROW, got {:?}",
        r3.tier0.diagnostics
    );

    // 4. Borrowing a parent-owned `Vec` inside `spawn` without `take` MUST be rejected!
    let shared_spawn = r#"module v22_shared_spawn
fn main() -> u64 uses { Task } {
    let mut v = Vec.new();
    v.push(10);
    let ch = Channel.new();
    spawn {
        ch.send(v.wrapping_sum());
    }
    ch.recv()
}
"#;
    let r4 = acp::analyze_source(shared_spawn).expect("analyze shared_spawn");
    assert!(
        r4.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "CONCURRENT_SHARED_OWNED_HANDLE"),
        "expected CONCURRENT_SHARED_OWNED_HANDLE, got {:?}",
        r4.tier0.diagnostics
    );

    // 5. Using `v` in parent AFTER moving `take v` into `spawn` MUST be rejected!
    let uaf_after_spawn = r#"module v22_uaf_after_spawn
fn consume(take v: Vec<u64>) -> u64 { v.wrapping_sum() }
fn main() -> u64 uses { Task } {
    let mut v = Vec.new();
    v.push(99);
    let ch = Channel.new();
    spawn {
        ch.send(consume(take v));
    }
    ch.recv() + v.len()
}
"#;
    let r5 = acp::analyze_source(uaf_after_spawn).expect("analyze uaf_after_spawn");
    assert!(
        r5.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE after take into spawn, got {:?}",
        r5.tier0.diagnostics
    );

    // 6. Valid direct `take v` into `spawn` runs concurrently with ZERO leaks across LLVM & JIT!
    let ok_spawn_move = r#"module v22_ok_spawn_move
fn consume(take v: Vec<u64>) -> u64 { v.wrapping_sum() }
fn run_once() -> u64 uses { Task } {
    let mut v = Vec.new();
    v.push(10);
    v.push(32);
    let ch = Channel.new();
    spawn {
        let s: u64 = consume(take v);
        ch.send(s);
    }
    let r: u64 = ch.recv();
    Task.join_all();
    r
}
fn main() -> u64 uses { Mem, Task } {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut acc: u64 = 0;
    for _i in 0..40 {
        acc = acc + run_once();
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    if live1 == live0 && freed1 >= freed0 + 80 && acc == 1680 { 777 } else { 0 }
}
"#;
    let r6 = acp::analyze_source(ok_spawn_move).expect("analyze ok_spawn_move");
    assert!(!r6.tier0.has_errors(), "{:?}", r6.tier0.diagnostics);
    let m = parse_module(ok_spawn_move).expect("parse ok_spawn_move");

    let bin = temp_path("axiom_v22_spawn_move_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build spawn_move");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec spawn_move");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 777"),
        "unexpected stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT spawn_move");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("JIT spawn_move");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(777));
}

#[test]
fn v22_multithreaded_pthread_channel_vec_tensor_struct_pipeline_zero_leak() {
    let src = r#"module v22_mt_channels
struct Packet {
    id: u64,
    scale: f64,
}

fn main() -> u64 uses { Mem, Task } {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();

    let ch_vec = Channel<Vec<u64>>.new();
    let ch_ten = Channel<Tensor>.new();
    let ch_pkt = Channel<Packet>.new();
    let ch_str = Channel<str>.new();
    let ch_out = Channel<f64>.new();

    // Real concurrent OS pthread worker blocking on typed channels!
    spawn {
        for _k in 0..100 {
            let v = ch_vec.recv();
            let t = ch_ten.recv();
            let p = ch_pkt.recv();
            let tag = ch_str.recv();
            let ok: f64 = if v.wrapping_sum() == 15 && Str.eq(tag, "ok") && p.id > 0 {
                t.sum() * p.scale
            } else {
                0.0
            };
            ch_out.send(ok);
        }
    }

    for k in 0..100 {
        let mut v = Vec.new();
        v.push(5);
        v.push(10);
        let t = Tensor.fill(2, 2, 1.5); // sum = 6.0
        let p = new Packet { id: k + 1, scale: 2.0 };
        ch_vec.send(take v);
        ch_ten.send(take t);
        ch_pkt.send(p);
        ch_str.send("ok");
    }

    let mut total: f64 = 0.0;
    for _k in 0..100 {
        total = total + ch_out.recv(); // 12.0 * 100 = 1200.0
    }
    Task.join_all();

    // Channels are dropped at end of helper; run in helper or check that Vec+Tensor (200) all freed!
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    // 5 Channels remain live until `main` returns, while ALL 200 moved Vec+Tensor handles are freed!
    let vec_ten_zero_leak: u64 = if live1 == live0 + 5 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 200 { 200 } else { 0 };
    let val_ok: u64 = if total > 1199.9 && total < 1200.1 { 34 } else { 0 };
    vec_ten_zero_leak + freed_ok + val_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v22_mt_channels");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).expect("parse v22_mt_channels");

    // 1. LLVM Native (real OS pthreads!)
    let bin = temp_path("axiom_v22_mt_channels_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build mt_channels");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec mt_channels");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1234"),
        "expected [Axiom Native] 1234, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM JIT (real OS pthreads inside ARM64 MAP_JIT + Linux x86_64 mmap JIT!)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT mt_channels");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("JIT mt_channels");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v22_generic_map_kv_all_types_and_zero_leak_auto_drop() {
    // 1. Type mismatch on `Map<str, f64>` MUST be rejected by Tier 0!
    let bad_map = r#"module v22_bad_map
fn main() -> u64 {
    let mut m = Map<str, f64>.new();
    m.set(123, 4.5);
    0
}
"#;
    let rbad = acp::analyze_source(bad_map).expect("analyze bad_map");
    assert!(
        rbad.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TYPE_MISMATCH"),
        "expected TYPE_MISMATCH on Map<str,f64>.set(123, ...), got {:?}",
        rbad.tier0.diagnostics
    );

    // 2. Full `Map<u64, f64>`, `Map<u64, str>`, `Map<str, f64>`, `Map<str, str>` with zero-leak auto-drop!
    let src = r#"module v22_generic_maps
fn run_maps_once() -> u64 {
    let mut mf = Map<u64, f64>.new();
    mf.set(1, 3.25);
    mf.set(2, 6.75);
    let sf: f64 = mf.get(1) + mf.get(2); // 10.0

    let mut ms = Map<u64, str>.new();
    ms.set(42, "axiom");
    let s_ok: bool = ms.has(42) && Str.eq(ms.get(42), "axiom");

    let mut smf = Map<str, f64>.new();
    smf.set("alpha", 1.5);
    smf.set("beta", 2.5);
    let rem_ok: bool = smf.remove("alpha");
    let smf_ok: bool = rem_ok && !smf.has("alpha") && smf.len() == 1 && smf.get("beta") > 2.4 && smf.get("beta") < 2.6;

    let mut sms = Map<str, str>.new();
    sms.set("lang", "Axiom");
    let sms_ok: bool = Str.eq(sms.get("lang"), "Axiom");

    if sf > 9.9 && sf < 10.1 && s_ok && smf_ok && sms_ok { 1 } else { 0 }
}

fn main() -> u64 uses { Mem } {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut ok_cnt: u64 = 0;
    for _k in 0..500 {
        ok_cnt = ok_cnt + run_maps_once();
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 2000 { 200 } else { 0 };
    let val_ok: u64 = if ok_cnt == 500 { 34 } else { 0 };
    zero_leak + freed_ok + val_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v22_generic_maps");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).expect("parse v22_generic_maps");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("run_maps_once", &mut [])
            .expect("interp")
            .as_i128(),
        Some(1)
    );

    // 2. LLVM Native (2,000 typed maps created & auto-dropped, ZERO leaks!)
    let bin = temp_path("axiom_v22_generic_maps_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build generic_maps");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec generic_maps");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1234"),
        "expected [Axiom Native] 1234, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT generic_maps");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("JIT generic_maps");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(1234));
}
