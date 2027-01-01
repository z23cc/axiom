use super::*;
use axiom::ast::Item;
use axiom::codegen_metal::{CompiledGpuKernel, GpuKernelBody, compile_gpu_fn};
use std::path::PathBuf;

fn kernel(signature: &str, columns: usize) -> CompiledGpuKernel {
    let module = parse_module(&format!("module m\n@gpu fn probe{signature}")).unwrap();
    let Item::Fn(f) = &module.items[0] else {
        panic!()
    };
    compile_gpu_fn(f, columns).unwrap()
}

#[test]
fn classifies_faults_and_short_kernels() {
    for (expr, kind, short) in [
        ("x / 3", "direct", true),
        ("x / 0", "checked", true),
        ("x % x", "checked", true),
        ("x *% x +% 1", "direct", true),
        ("x * x + 1", "checked", true),
        ("x *% x +% 1 -% x", "direct", false),
        (
            "let mut v = x; for i in 0..4 { v += i; } v",
            "checked",
            false,
        ),
        ("let f: f64 = 0.5; x", "f64", false),
        ("helper(x)", "call", false),
    ] {
        let k = kernel(&format!("(x: u64) -> u64 {{ {expr} }}"), 1);
        let actual = match k.body {
            GpuKernelBody::Direct(_) => "direct",
            GpuKernelBody::Checked(_) => "checked",
            GpuKernelBody::CpuOnly(reason) => reason,
        };
        assert_eq!((actual, k.short), (kind, short), "{expr}");
    }
}

#[cfg(target_os = "macos")]
fn has_metal() -> bool {
    use std::ffi::c_void;
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_release(object: *mut c_void);
        fn MTLCreateSystemDefaultDevice() -> *mut c_void;
    }
    // Probe independently so a broken runtime cannot pass by reporting "unavailable".
    unsafe {
        let device = MTLCreateSystemDefaultDevice();
        objc_release(device);
        !device.is_null()
    }
}

#[cfg(not(target_os = "macos"))]
fn has_metal() -> bool {
    false
}

fn build(name: &str, source: &str) -> PathBuf {
    let bin = std::env::temp_dir().join(format!("axiom_gpu_{name}_{}", std::process::id()));
    let module = parse_module(source).unwrap();
    compile_to_native(&module, &BTreeSet::new(), &bin, false)
        .unwrap()
        .bin_path
}

fn run(
    bin: &Path,
    mode: &str,
    arg: u64,
    rows: u64,
    maps: &[(&str, &str, u64)],
    panic: Option<&str>,
) -> String {
    let output = Command::new(bin)
        .arg(arg.to_string())
        .env("AXIOM_GPU_DEVICE", mode)
        .env("AXIOM_GPU_TRACE", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        output.status.code(),
        Some(if panic.is_some() { 101 } else { 0 }),
        "{mode}: {stderr}"
    );
    let panics: Vec<_> = stderr
        .lines()
        .filter(|l| l.starts_with("[Axiom Panic]"))
        .collect();
    assert_eq!(
        panics,
        panic.map(|p| format!("[Axiom Panic] {p}")).as_slice(),
        "{mode}: {stderr}"
    );
    let metal = has_metal();
    let mut lines = stderr.lines().filter(|l| l.starts_with("[axiom-gpu]"));
    for &(name, reason, from) in maps {
        let line = lines.next().expect(&stderr);
        let fields: BTreeMap<_, _> = line
            .split_whitespace()
            .filter_map(|s| s.split_once('='))
            .collect();
        assert_eq!(fields["kernel"], format!("axiom_kernel{name}"), "{line}");
        assert_eq!(fields["rows"], rows.to_string(), "{line}");
        let (device, reason, from) = match mode {
            _ if !cfg!(target_os = "macos") => ("cpu", "portable", None),
            "cpu" => ("cpu", "forced", Some(0)),
            "auto" if rows < 65536 => ("cpu", "threshold", Some(0)),
            _ if !metal && matches!(reason, "completed" | "replay") => {
                ("cpu", "unavailable", Some(0))
            }
            _ if reason == "completed" => ("metal", reason, Some(rows)),
            _ if from > 0 => ("mixed", reason, Some(from)),
            _ => ("cpu", reason, Some(0)),
        };
        assert_eq!(
            (fields["device"], fields["reason"]),
            (device, reason),
            "{mode}: {line}"
        );
        assert_eq!(
            fields.get("cpu_from").copied(),
            from.map(|n| n.to_string()).as_deref(),
            "{line}"
        );
    }
    assert!(lines.next().is_none(), "{mode}: {stderr}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn safe_maps_complete_and_match_cpu() {
    let kernels = r#"
module m
table D { a: u64, b: u64 }
@gpu fn identity(x: bool) -> bool { x }
@gpu fn flag(x: bool, k: bool) -> bool { x && k }
@gpu fn checked(x: u64, k: u64) -> u64 { x * k + k }
@gpu fn pair(x: u64, y: u64, k: u64) -> u64 { x * 2 + y + k }
@gpu fn wrap(x: u64, k: u64) -> u64 { (x *% 11400714819323198485 +% k) -% (x *% x) }
@gpu fn shifts(x: u64, k: u64) -> u64 { (x << k) ^ (x >> (x & 63)) }
@gpu fn divneg(x: i64, k: i64) -> i64 { (0 -% x) / k }
@gpu fn modneg(x: i64, k: i64) -> i64 { (0 -% x) % k }
@gpu fn shrneg(x: i64) -> i64 { (0 -% x) >> 3 }
@gpu fn mixed(x: i64) -> bool { let y = x -% 50000; let z = y / 7; z < 0 }
@gpu fn minneg(x: i64, k: i64) -> i64 {
    let m = (1 << 63) *% k;
    if x > 5 { m / (1 -% k) } else { m % (1 -% k) }
}
@gpu fn shadow(x: u64) -> u64 {
    let x = x +% 1;
    if x > 5 { let x = x *% 3; return x; }
    x
}
@gpu fn keyword(device: u64, half: u64) -> u64 { let kernel = device ^ half; let float = kernel | 1; float }
@gpu fn branch(x: u64) -> u64 {
    let y = if x > 500 { let z = x - 500; z ^ 5 } else { let z = 500 - x; z | 1 };
    y ^ x
}
@gpu fn bound(x: u64, k: u64) -> u64 {
    let mut n = k; let mut v = x;
    for i in 0..n { n = 1; v = v * 3 + i; }
    v + n
}
@gpu fn skip_first(x: u64) -> u64 {
    let mut first = true;
    let mut remaining = 100003 - x;
    for i in 0..4 {
        let step = if first { first = false; continue; } else { remaining -= 1; };
    }
    remaining
}
@gpu fn guard_and(x: u64, k: u64) -> bool { k != 0 && x / k > 3 }
@gpu fn guard_or(x: u64, k: u64) -> bool { k == 0 || x / k > 3 }
@gpu fn untaken(x: u64, k: u64) -> u64 { if x > 100000 { x / k } else { x } }
fn main() -> u64 uses { D, Gpu, Console } {
    D.fill_seq(100000, 4294917296);
    D.gpu_apply(a, identity);
    Console.print("BOOL", D.sum(a));
    D.gpu_apply(a, flag, true);
    Console.print("FLAG", D.sum(a));
    D.gpu_apply2(a, b, pair, 7);
    Console.print("PAIR", D.sum(a));
"#;
    let mut src = kernels.to_owned();
    let mut maps = vec![
        ("_identity", "completed", 0),
        ("_flag", "completed", 0),
        ("2_pair", "completed", 0),
    ];
    for (name, extra) in [
        ("_checked", ", 3"),
        ("_wrap", ", 9223372036854775807"),
        ("_shifts", ", 3"),
        ("_divneg", ", -3"),
        ("_modneg", ", -3"),
        ("_shrneg", ""),
        ("_mixed", ""),
        ("_minneg", ", 3"),
        ("_shadow", ""),
        ("_keyword", ", 3"),
        ("_branch", ""),
        ("_bound", ", 9"),
        ("_skip_first", ""),
        ("_guard_and", ", 0"),
        ("_guard_or", ", 0"),
        ("_untaken", ", 0"),
    ] {
        maps.push((name, "completed", 0));
        let f = &name[1..];
        src.push_str(&format!("D.clear(); D.fill_seq(100000, 1); D.gpu_apply(a, {f}{extra}); Console.print(\"{f}\", D.sum(a));\n"));
    }
    src.push_str("0 }");
    let bin = build("safe", &src);
    let cpu = run(&bin, "cpu", 0, 100000, &maps, None);
    assert_eq!(run(&bin, "metal", 0, 100000, &maps, None), cpu);
    assert!(
        cpu.lines()
            .any(|line| line.split_whitespace().eq(["skip_first", "4999950000"])),
        "{cpu}"
    );
    for label in ["BOOL", "FLAG"] {
        assert!(
            cpu.lines()
                .any(|l| l.starts_with(label) && l.split_whitespace().last() == Some("50000")),
            "{cpu}"
        );
    }
    let _ = std::fs::remove_file(bin);
}

#[test]
fn replay_traps_at_first_fault() {
    let bin = build(
        "faults",
        r#"
module m
table D { a: u64, b: u64 }
@gpu fn add(x: u64, k: u64) -> u64 { x + k }
@gpu fn sub(x: u64, k: u64) -> u64 { k - x }
@gpu fn signed_add(x: i64, k: i64) -> i64 { k + x }
@gpu fn signed_mul(x: i64, k: i64) -> i64 { (0 -% x) * k }
@gpu fn divide(x: u64, k: u64) -> u64 { x / (k -% x) }
@gpu fn looped(x: u64, k: u64) -> u64 { let mut v = k - x; for i in 0..3 { v -= 1; } v }
@gpu fn pair(x: u64, y: u64, k: u64) -> u64 { k - x - y }
@gpu fn shl(x: u64, k: u64) -> u64 { x << (x / k) }
@gpu fn shr(x: i64, k: i64) -> i64 { k >> (x - 70000) }
@gpu fn smallest(x: i64, k: i64) -> i64 { I64.MIN / (x - k) }
@gpu fn rest(x: i64, k: i64) -> i64 { I64.MIN % (x - k) }
@gpu fn negative(x: i64, k: i64) -> i64 { -(x +% k) }
fn main() -> u64 uses { D, Gpu, Io } {
    let i = Io.arg(1).unwrap_or("").parse_u64_at(0).unwrap_or(0);
    D.fill_seq(100000, 1);
    if i == 1 { D.gpu_apply(a, add, 18446744073709551615 - 60000); }
    if i == 2 { D.gpu_apply(a, sub, 69999); }
    if i == 3 { D.gpu_apply(a, signed_add, 9223372036854705807); }
    if i == 4 { D.gpu_apply(a, signed_mul, 140737488355328); }
    if i == 5 { D.gpu_apply(a, divide, 70000); }
    if i == 6 { D.gpu_apply(a, sub, 99999); }
    if i == 7 { D.gpu_apply(a, looped, 70003); }
    if i == 8 { D.gpu_apply2(a, b, pair, 140000); }
    if i == 9 { D.gpu_apply(a, divide, 1); }
    if i == 10 { D.gpu_apply(a, shl, 1000); }
    if i == 11 { D.gpu_apply(a, shr, 5); }
    if i == 12 { D.gpu_apply(a, smallest, 70001); }
    if i == 13 { D.gpu_apply(a, rest, 70001); }
    if i == 14 { D.gpu_apply(a, negative, 9223372036854705808); }
    D.sum(a)
}"#,
    );
    for (i, name, row, panic) in [
        (1, "_add", 60000, "arithmetic overflow"),
        (2, "_sub", 69999, "arithmetic underflow"),
        (3, "_signed_add", 70000, "arithmetic overflow"),
        (4, "_signed_mul", 65536, "arithmetic overflow"),
        (5, "_divide", 69999, "division by zero"),
        (6, "_sub", 99999, "arithmetic underflow"),
        (7, "_looped", 70000, "arithmetic underflow"),
        (8, "2_pair", 70000, "arithmetic underflow"),
        (9, "_divide", 0, "division by zero"),
        (10, "_shl", 63999, "arithmetic overflow"),
        (11, "_shr", 0, "arithmetic overflow"),
        (12, "_smallest", 69999, "arithmetic overflow"),
        (13, "_rest", 69999, "arithmetic overflow"),
        (14, "_negative", 69999, "arithmetic overflow"),
    ] {
        let maps = [(name, "replay", row)];
        for mode in ["cpu", "metal"] {
            run(&bin, mode, i, 100000, &maps, Some(panic));
        }
    }
    let _ = std::fs::remove_file(bin);
}

#[test]
fn cpu_only_maps_report_reason_in_priority_order() {
    let bin = build(
        "fallback",
        r#"
module m
table D { a: u64, b: i64 }
@gpu fn helper(x: u64) -> u64 { x ^ 3 }
@gpu fn local(x: u64) -> u64 { let k: f64 = 0.1; if k * 3.0 > 0.3 { x + 1 } else { x } }
@gpu fn extra(x: u64, k: f64) -> u64 { if k == 1.5 { x + 1 } else { 0 } }
@gpu fn param(x: f64) -> u64 { if x > 5.5 { 1 } else { 0 } }
@gpu fn scale(x: f64) -> f64 { x * 1.5 }
@gpu fn constant(x: u64) -> f64 { 2.5 }
@gpu fn saturate(x: f64) -> f64 { (x - 6.0) * 1000000000000000000000000.0 }
@gpu fn caller(x: u64) -> u64 { helper(x) }
fn main() -> u64 uses { D, Gpu, Io, Console } {
    let n = Io.arg(1).unwrap_or("").parse_u64_at(0).unwrap_or(0);
    D.fill_seq(n, 5);
    D.gpu_apply(a, local);
    Console.print("LOCAL", D.sum(a));
    D.gpu_apply(a, extra, 1.5);
    Console.print("EXTRA", D.sum(a));
    D.clear();
    D.fill_seq(n, 5);
    D.gpu_apply(a, param);
    Console.print("PARAM", D.sum(a));
    D.clear();
    D.fill_seq(n, 5);
    D.gpu_apply(a, scale);
    Console.print("SCALE", D.sum(a));
    D.clear();
    D.fill_seq(n, 5);
    D.gpu_apply(a, constant);
    Console.print("CONSTANT", D.sum(a));
    D.clear();
    D.fill_seq(n, 5);
    D.gpu_apply(a, saturate);
    D.gpu_apply(b, saturate);
    Console.print("UNSIGNED", D[0].a, D[1].a, D[2].a);
    Console.print("SIGNED", D[0].b, D[1].b, D[2].b);
    D.gpu_apply(a, caller);
    D.sum(a)
}"#,
    );
    let maps = [
        ("_local", "f64", 0),
        ("_extra", "f64", 0),
        ("_param", "f64", 0),
        ("_scale", "f64", 0),
        ("_constant", "f64", 0),
        ("_saturate", "f64", 0),
        ("_saturate", "f64", 0),
        ("_caller", "call", 0),
    ];
    let cpu = run(&bin, "cpu", 3, 3, &maps, None);
    for mode in ["auto", "metal"] {
        assert_eq!(run(&bin, mode, 3, 3, &maps, None), cpu);
    }
    for expected in [
        "LOCAL 21",
        "EXTRA 24",
        "PARAM 2",
        "SCALE 26",
        "CONSTANT 6",
        "UNSIGNED 0 0 18446744073709551615",
        "SIGNED -9223372036854775808 0 9223372036854775807",
    ] {
        assert!(
            cpu.lines().any(|line| line == expected),
            "{expected} missing from {cpu}"
        );
    }
    let _ = std::fs::remove_file(bin);
}

#[test]
fn replay_preserves_original_inputs_and_only_commits_the_prefix() {
    use std::cell::RefCell;
    use std::ffi::{CString, c_char};

    #[repr(C)]
    struct AxGpuKernel {
        name: *const c_char,
        source: *const c_char,
        cpu_reason: *const c_char,
        flags: u64,
    }

    unsafe extern "C" {
        fn axiom_gpu_run_custom_msl(
            a: *mut u64,
            len: u64,
            arg: u64,
            kernel: *const AxGpuKernel,
            fallback: extern "C" fn(u64, u64) -> u64,
        );
        fn axiom_gpu_run_custom_msl2(
            a: *mut u64,
            b: *mut u64,
            len: u64,
            arg: u64,
            kernel: *const AxGpuKernel,
            fallback: extern "C" fn(u64, u64, u64) -> u64,
        );
    }

    thread_local! {
        static CALLS: RefCell<Vec<(u64,u64,u64)>> = const { RefCell::new(Vec::new()) };
    }
    extern "C" fn record(x: u64, y: u64, k: u64) -> u64 {
        CALLS.with_borrow_mut(|calls| calls.push((x, y, k)));
        u64::MAX
    }
    extern "C" fn single(x: u64, k: u64) -> u64 {
        record(x, 0, k)
    }

    const LEN: usize = 65536;
    const FAULT: usize = 60001;
    const PAGE: usize = 16384;
    fn aligned(buf: &mut [u64]) -> &mut [u64] {
        let start = buf.as_ptr().align_offset(PAGE);
        &mut buf[start..start + LEN]
    }

    let metal = has_metal() && std::env::var("AXIOM_GPU_DEVICE").as_deref() != Ok("cpu");
    let from = if metal { FAULT } else { 0 };
    for (cols, alias) in [(1, false), (2, false), (2, true)] {
        let signature = if cols == 1 {
            "(x: u64, k: u64) -> u64 { if x == k { 0 - x } else { x * 3 + 7 } }"
        } else {
            "(x: u64, y: u64, k: u64) -> u64 { if x == k { 0 - x } else { x * 3 + y + 7 } }"
        };
        let compiled = kernel(signature, cols);
        let GpuKernelBody::Checked(msl) = compiled.body else {
            panic!("{signature}")
        };
        let name = CString::new(compiled.kernel_name).unwrap();
        let source = CString::new(msl).unwrap();
        let descriptor = AxGpuKernel {
            name: name.as_ptr(),
            source: source.as_ptr(),
            cpu_reason: std::ptr::null(),
            flags: 1 | (u64::from(compiled.short) << 1),
        };

        // Whole 16 KiB pages for newBufferWithBytesNoCopy, plus alignment slack.
        let mut first = vec![0; LEN + PAGE / 8];
        let mut second = vec![0; LEN + PAGE / 8];
        let a = aligned(&mut first);
        let b = aligned(&mut second);
        for i in 0..LEN {
            a[i] = i as u64;
            b[i] = i as u64 + 10;
        }
        // Both allocations and C strings outlive the synchronous dispatch.
        unsafe {
            let p = a.as_mut_ptr();
            if cols == 1 {
                axiom_gpu_run_custom_msl(p, LEN as u64, FAULT as u64, &descriptor, single);
            } else {
                let q = if alias { p } else { b.as_mut_ptr() };
                axiom_gpu_run_custom_msl2(p, q, LEN as u64, FAULT as u64, &descriptor, record);
            }
        }
        let calls = CALLS.take();
        assert_eq!(calls.len(), LEN - from, "cols={cols} alias={alias}");
        for i in 0..LEN {
            let x = i as u64;
            let y = if cols == 1 {
                0
            } else if alias {
                x
            } else {
                x + 10
            };
            assert_eq!(b[i], x + 10);
            if i < from {
                assert_eq!(a[i], x * 3 + y + 7, "row {i}");
            } else {
                assert_eq!(calls[i - from], (x, y, FAULT as u64), "row {i}");
                assert_eq!(a[i], u64::MAX, "row {i}");
            }
        }
    }
}
