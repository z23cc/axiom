#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::codegen_arm64::{compile_to_arm64_jit_words, JitValue};
use axiom::codegen_x86_64::compile_to_x86_64_jit_bytes;
use axiom::daemon::AxiomDaemonEngine;
use axiom::inc_jit::IncrementalJitEngine;
use axiom::parser::parse_module;
use engines::{runs, ALL};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("axiom-fast-tables-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn fast(&self, source: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
        cmd.current_dir(&self.0)
            .env("TMPDIR", &self.0)
            .env("PATH", "/nonexistent")
            .args(["build", source, "--fast", "-o", "./app"]);
        cmd
    }

    fn build(&self, source: &str) {
        let out = self.fast(source).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("built-in linker"),
            "{out:?}"
        );
    }

    fn run(&self) -> Command {
        let mut cmd = Command::new(self.0.join("app"));
        cmd.current_dir(&self.0).env("PATH", "/nonexistent");
        cmd
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn wide_rows_and_column_operations_without_external_tools() {
    let source = r#"module wide
        table Rows {
            id: u64, title: str, active: bool, amount: i64, rate: f64,
            a: u64, b: u64, c: u64, d: u64, total: u64,
        }
        fn main() -> u64 uses { Rows } {
            Rows.reserve(1);
            if Rows.len() != 0 { return 1; }
            let first = Rows.insert(11, "alpha", true, -17, 2.5, 6, 7, 8, 9, 10);
            let second = Rows.insert(22, "b", false, -3, 0.5, 16, 17, 18, 19, 20);
            Rows.reserve(32);
            if Rows.len() != 2 || Rows[first].id != 11 || Rows[second].id != 22 { return 2; }
            if Str.len(Rows[first].title) != 5 || !Rows[first].active { return 3; }
            if Rows[first].amount != -17 || Rows[first].rate != 2.5 { return 4; }
            if Rows[first].a != 6 || Rows[first].b != 7 || Rows[first].c != 8 { return 5; }
            if Rows[first].d != 9 || Rows[first].total != 10 || Rows[second].total != 20 { return 6; }
            Rows[second].title = "beta";
            Rows[second].active = true;
            Rows[second].amount = -31;
            Rows[second].rate = 3.25;
            Rows[second].total = Rows[first].total + 1;
            if Str.len(Rows[second].title) != 4 || !Rows[second].active { return 7; }
            if Rows[second].amount != -31 || Rows[second].rate != 3.25 { return 8; }
            if Rows.sum(total) != 21 { return 9; }

            Rows.fill_seq(4, 3);
            if Rows.len() != 6 || Rows[5].id != 6 || Rows[2].total != 3 { return 10; }
            if Rows[first].title != "alpha" || !Rows[first].active || Rows[first].rate != 2.5 { return 11; }
            if Rows[second].title != "beta" || !Rows[second].active || Rows[second].rate != 3.25 { return 12; }
            if Rows[2].title != "" || Rows[2].active || Rows[2].rate != 0.0 { return 13; }
            if Rows[5].title != "" || Rows[5].active || Rows[5].rate != 0.0 { return 14; }
            Rows.add_all(total, 6);
            if Rows.sum(id) != 51 || Rows[5].total != 12 { return 15; }
            let result = Rows.sum(total);
            Rows.clear();
            if Rows.len() != 0 || Rows.sum(total) != 0 { return 16; }
            result
        }"#;
    let dir = TestDir::new("wide");
    fs::write(dir.0.join("main.ax"), source).unwrap();
    dir.build("main.ax");
    let out = dir.run().output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "[Axiom Native] 75"
    );
}

#[test]
fn table_columns_of_every_type_keep_their_values_as_they_grow() {
    // The direct backends refuse a column of a struct.
    let ends = [ALL[0], ALL[ALL.len() - 1]];
    let decls = "module columns
        struct P { a: u64, b: u64, c: u64 }
        enum E { None, One { v: u64 }, Two { v: u64, w: u64 } }
        table Row { p: P, e: E, on: bool, x: f64 }
        fn number(e: E) -> u64 {
            match e { E.None => 0, E.One(one) => one.v, E.Two(two) => two.v * 10000 + two.w }
        }";
    let read_back = format!(
        "{decls}
        fn shape(i: u64) -> E {{
            if i % 3 == 0 {{ E.None }}
            else if i % 3 == 1 {{ E.One {{ v: i }} }}
            else {{ E.Two {{ v: i, w: i + 1 }} }}
        }}
        fn main() -> u64 uses {{ Row }} {{
            Row.reserve(2000);
            for i in 0..3000 {{
                let _k = Row.insert(P {{ a: i, b: i + 1, c: i + 2 }}, shape(i), i % 2 == 0, 0.5);
            }}
            let mut x = 0.0;
            for i in 0..3000 {{
                let p = Row[i].p;
                if p.a != i || p.b != i + 1 || p.c != i + 2 {{ return 1; }}
                if number(Row[i].e) != number(shape(i)) {{ return 2; }}
                if Row[i].on != (i % 2 == 0) {{ return 3; }}
                x = x + Row[i].x;
            }}
            if x != 1500.0 {{ return 4; }}
            Row[2999].p = P {{ a: 7, b: 8, c: 9 }};
            Row[1500].e = E.Two {{ v: 5, w: 6 }};
            Row[0].on = false;
            Row[1].x = 2.5;
            if Row[2999].p.c != 9 || Row[2998].p.c != 3000 {{ return 5; }}
            if number(Row[1500].e) != 50006 || number(Row[1499].e) != number(shape(1499)) {{ return 6; }}
            if Row[0].on || !Row[2].on || Row[1].x != 2.5 || Row[2].x != 0.5 {{ return 7; }}
            42
        }}"
    );
    runs(&read_back, &ends, "42");

    // Not on the interpreter, where `fill_seq` puts its number into a struct or an enum column, too.
    let filled = format!(
        "{decls}
        fn main() -> u64 uses {{ Row }} {{
            let _k = Row.insert(P {{ a: 2, b: 3, c: 4 }}, E.Two {{ v: 5, w: 6 }}, true, 0.5);
            Row.reserve(5000);
            Row.fill_seq(2000, 10);
            if Row.len() != 2001 {{ return 1; }}
            if Row[0].p.c != 4 || number(Row[0].e) != 50006 || !Row[0].on || Row[0].x != 0.5 {{
                return 2;
            }}
            let p = Row[2000].p;
            if p.a != 0 || p.c != 0 || number(Row[2000].e) != 0 {{ return 3; }}
            if Row[2000].on || Row[2000].x != 0.0 {{ return 4; }}
            42
        }}"
    );
    runs(&filled, &ends[1..], "42");

    let floats = "module floats
        table Row { x: f64 }
        fn main() -> u64 uses { Row } {
            for _i in 0..3000 { let _k = Row.insert(0.25); }
            let mut x = 0.0;
            for i in 0..3000 { x = x + Row[i].x; }
            Row[2999].x = 2.5;
            if x == 750.0 && Row[2999].x == 2.5 && Row[2998].x == 0.25 { 42 } else { 1 }
        }";
    runs(floats, ALL, "42");
}

#[test]
fn native_and_jit_report_bounds_and_capacity_faults() {
    for (name, op, expected) in [
        ("load", "T[1].x", "table index out of bounds"),
        ("store", "T[1].x = 2; 0", "table index out of bounds"),
        (
            "reserve",
            "T.reserve(18446744073709551615); 0",
            "table capacity exceeded",
        ),
    ] {
        let source = format!(
            "module bounds
            table T {{ x: u64, }}
            fn main() -> u64 uses {{ T }} {{
                T.reserve(8);
                let _k = T.insert(1);
                {op}
            }}"
        );
        let dir = TestDir::new(name);
        fs::write(dir.0.join("main.ax"), &source).unwrap();
        dir.build("main.ax");
        let out = dir.run().output().unwrap();
        assert_eq!(out.status.code(), Some(101), "{name}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{name}: {out:?}"
        );
        let err = AxiomDaemonEngine::new().run_source(&source).unwrap_err();
        assert!(err.contains(expected), "{name}: {err}");
    }
}

fn rows(body: &str) -> String {
    format!(
        "module rows
         table T {{ x: u64, on: bool, rate: f64, name: str, }}
         fn row(n: u64) uses {{ T }} {{ let _key = T.insert(n, true, 1.5, \"a\"); }}
         fn main() -> u64 uses {{ T }} {{ row(1); {body} }}"
    )
}

#[test]
fn every_engine_stops_at_a_key_that_is_not_a_row() {
    for (key, body) in [
        (1, "T[1].x"),
        (1, "if T[1].on { 1 } else { 0 }"),
        (1, "if T[1].rate > 1.0 { 1 } else { 0 }"),
        (1, "Str.len(T[1].name)"),
        (1, "T[1].x = 2; 0"),
        (1, "T[1].on = false; 0"),
        (1, "T[1].rate = 2.5; 0"),
        (1, "T[1].name = \"b\"; 0"),
        (1, "T[1].x += 1; 0"),
        (0, "T.clear(); T[0].x"),
        (u64::MAX, "T[18446744073709551615].x"),
        (u64::MAX, "T[18446744073709551615].x = 2; 0"),
        (3, "row(2); row(3); for i in 0..4 { T[i].x = 7; } 0"),
    ] {
        let source = rows(body);
        for args in ALL {
            let exit = if args[0] == "run" { 1 } else { 101 };
            let fault = if *args == ["run"] {
                format!("table 'T' index {key} out of bounds")
            } else {
                "table index out of bounds".to_string()
            };
            let (out, err) = support::cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains(&fault),
                "{args:?}: {source}\n{out}{err}"
            );
        }
    }
}

#[test]
fn a_loop_over_all_rows_reads_and_writes_each_one() {
    for limit in ["T.len()", "3"] {
        let body = format!(
            "row(2); row(3);
             let mut sum = 0;
             for i in 0..{limit} {{ T[i].x += 10; }}
             for i in 0..{limit} {{ if T[i].on && T[i].rate == 1.5 {{ sum += T[i].x; }} }}
             sum"
        );
        runs(&rows(&body), ALL, "36");
    }
}

#[test]
fn a_table_that_cannot_grow_ends_the_program() {
    for op in [
        // The size of a column in bytes wraps to 8.
        "reserve(2305843009213693953)",
        "fill_seq(2305843009213693953, 0)",
        // The size fits in 64 bits, but no host can allocate it.
        "reserve(400000000000000)",
        "fill_seq(400000000000000, 0)",
    ] {
        let source = format!(
            "module capacity
             table T {{ x: u64, }}
             fn main() -> u64 uses {{ T }} {{ let _k = T.insert(1); T.{op}; T.len() }}"
        );
        for args in ALL {
            let exit = if args[0] == "run" { 1 } else { 101 };
            let (out, err) = support::cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains("table capacity exceeded"),
                "{args:?} {op}: {out}{err}"
            );
        }
    }
}

#[test]
fn fill_seq_appends_rows_with_empty_columns() {
    // After `clear`, the new rows reuse the memory of the old ones.
    let program = |column: &str, value: &str, empty: &str| {
        format!(
            "module fill
             table T {{ id: u64, {column}, }}
             fn main() -> u64 uses {{ T }} {{
                 let _k = T.insert(77, {value});
                 T.fill_seq(3, 10);
                 if T.len() != 4 || T[0].id != 77 || T[1].id != 10 || T[3].id != 12 {{ return 1; }}
                 if T[0].v != {value} {{ return 2; }}
                 for i in 1..4 {{ if T[i].v != {empty} {{ return 3; }} }}
                 T.clear();
                 for i in 0..4 {{ let _j = T.insert(i, {value}); }}
                 T.clear();
                 T.fill_seq(4, 5);
                 if T.len() != 4 || T[0].id != 5 || T[3].id != 8 {{ return 4; }}
                 for i in 0..4 {{ if T[i].v != {empty} {{ return 5; }} }}
                 42
             }}"
        )
    };
    runs(&program("v: str", "\"old\"", "\"\""), ALL, "42");
    runs(&program("v: bool", "true", "false"), ALL, "42");
    // The interpreter still numbers an f64 column in fill_seq (Lane N); all native engines zero it.
    runs(&program("v: f64", "2.5", "0.0"), &ALL[1..], "42");
}

#[test]
fn cached_jit_image_starts_with_empty_tables_each_run() {
    let source = "module isolated
        table A { x: u64, }
        table B { x: u64, }
        fn main() -> u64 uses { A, B } {
            let _a = A.insert(40);
            let _b = B.insert(2);
            A[0].x + B[0].x + A.len() + B.len()
        }";
    let mut engine = AxiomDaemonEngine::new();
    assert_eq!(engine.run_source(source).unwrap().value, JitValue::U64(44));
    let warm = engine.run_source(source).unwrap();
    assert_eq!(warm.cache_hits, 1);
    assert_eq!(warm.value, JitValue::U64(44));
}

const ROUTE_INSERT: &str = r#"module route_insert
    table Rows { x: u64, }
    fn respond(_param: str, _body: str) -> str uses { Rows } {
        let _k = Rows.insert(1);
        "inserted"
    }
    fn main() -> u64 uses { Net, Rows } {
        let mut r = HttpRouter.new();
        r.route_fn("GET", "/add/:id", respond);
        let port = r.serve(0);
        let reply = sanitize(Net.http_get("127.0.0.1", port, "/add/1"));
        if Str.eq(reply, "inserted") && Rows.len() == 1 { 42 } else { 0 }
    }"#;

const ROUTE_LOOKUP: &str = r#"module route_lookup
    table Names { s: str, }
    fn lookup() -> str uses { Names } { Names[0].s }
    fn respond(_param: str, _body: str) -> str uses { Names } { lookup() }
    fn main() -> u64 uses { Net, Names } {
        let _k = Names.insert("axiom");
        let mut r = HttpRouter.new();
        r.route_fn("GET", "/name/:id", respond);
        let port = r.serve(0);
        let reply = sanitize(Net.http_get("127.0.0.1", port, "/name/0"));
        if Str.eq(reply, "axiom") { 42 } else { 0 }
    }"#;

#[test]
fn fast_http_handlers_share_tables_with_main_without_external_tools() {
    for (name, source) in [("insert", ROUTE_INSERT), ("lookup", ROUTE_LOOKUP)] {
        let dir = TestDir::new(name);
        fs::write(dir.0.join("main.ax"), source).unwrap();
        dir.build("main.ax");
        let out = dir.run().output().unwrap();
        assert!(out.status.success(), "{name}: {out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            "[Axiom Native] 42",
            "{name}"
        );
    }
}

#[test]
fn jit_rejects_direct_and_transitive_table_access_in_http_handlers() {
    let mut daemon = AxiomDaemonEngine::new();
    for source in [ROUTE_INSERT, ROUTE_LOOKUP] {
        let module = parse_module(source).unwrap();
        for (backend, err) in [
            ("arm64", compile_to_arm64_jit_words(&module).unwrap_err()),
            ("x86_64", compile_to_x86_64_jit_bytes(&module).unwrap_err()),
            ("daemon", daemon.run_source(source).unwrap_err()),
        ] {
            for part in ["HttpRouter.route_fn", "table", "--fast", "--target native"] {
                assert!(err.contains(part), "{backend} {}: {err}", module.name);
            }
        }
    }

    // Register the safe callback without leaving a detached server in the test process.
    let safe = r#"module route_safe
        table Rows { x: u64, }
        fn respond(_param: str, _body: str) -> str { "ok" }
        fn main() -> u64 uses { Net, Rows } {
            let mut r = HttpRouter.new();
            r.route_fn("GET", "/ok", respond);
            let k = Rows.insert(42);
            Rows[k].x
        }"#;
    let module = parse_module(safe).unwrap();
    compile_to_arm64_jit_words(&module).unwrap();
    compile_to_x86_64_jit_bytes(&module).unwrap();
    assert_eq!(daemon.run_source(safe).unwrap().value, JitValue::U64(42));
}

#[test]
fn preceding_unrelated_table_invalidates_embedded_table_id() {
    let source = "module shifted
        table Rows { x: u64, }
        fn main() -> u64 uses { Rows } { Rows.len() }";
    let before = parse_module(source).unwrap();
    let after =
        parse_module(&source.replace("table Rows", "table Other { y: u64, }\ntable Rows")).unwrap();

    macro_rules! compare {
        ($compile:ident) => {{
            let mut engine = IncrementalJitEngine::new();
            let old = engine.$compile(&before).unwrap().unwrap();
            let warm = engine.$compile(&after).unwrap().unwrap();
            let cold = IncrementalJitEngine::new()
                .$compile(&after)
                .unwrap()
                .unwrap();
            assert_ne!(
                old.0,
                cold.0,
                "table ID unchanged on {}",
                stringify!($compile)
            );
            assert_eq!(warm.0, cold.0, "stale table ID on {}", stringify!($compile));
        }};
    }
    compare!(compile_arm64_incremental);
    compare!(compile_x86_64_incremental);
}

#[test]
fn a_compiled_table_refuses_a_column_that_it_cannot_keep() {
    let types = "struct P { a: u64, b: u64 } type Pair = P; \
        struct Q { s: Secret<owner, u64>, p: Pair } struct O { n: u64, v: Vec } \
        struct D { n: u64 } impl Drop for D { fn drop(self) { } } struct W { n: u64, d: D }";
    // LLVM keeps a whole struct or enum, if a row that owns nothing can have it.
    for (ty, value, get, llvm) in [
        ("Vec", "[42]", "v.get(0)", false),
        ("Map", "one()", "v.get(1)", false),
        ("P", "P { a: 42, b: 1 }", "v.a", true),
        (
            "Q",
            "Q { s: secret(1), p: P { a: 42, b: 1 } }",
            "v.p.a",
            true,
        ),
        ("O", "O { n: 42, v: [1] }", "v.n", false),
        ("D", "D { n: 42 }", "v.n", false),
        ("W", "W { n: 42, d: D { n: 1 } }", "v.n", false),
    ] {
        let column = if ty == "Map" { "Map<u64, u64>" } else { ty };
        let source = format!(
            "module m
{types}
table T {{
    k: u64,
    v: {column},
}}
fn one() -> Map<u64, u64> {{ let mut m = Map<u64, u64>.new(); m.set(1, 42); m }}
fn add() uses {{ T }} {{ T.insert(1, {value}); }}
fn main() -> u64 uses {{ T }} {{ add(); T[0].{get} }}"
        );
        runs(&source, &ALL[..1], "42");
        let message = format!(
            "line 5: a compiled program cannot keep a `{ty}` in the table column T.v; a column holds"
        );
        let refuse = if llvm { ALL.len() - 1 } else { ALL.len() };
        runs(&source, &ALL[refuse..], "42");
        for args in &ALL[1..refuse] {
            let (_, err) = support::cli(&source, args, 1);
            assert!(err.contains(&message), "{args:?}: {source}\n{err}");
        }
    }
}

/// A compiled program has no way to look into a `u64 | bool`.
#[test]
fn a_table_column_can_be_a_union_of_words() {
    let source = "module m
table T { a: u64, x: u64 | bool, n: u64 }
fn word(n: u64) -> u64 | bool { if n < 9 { return n; } n == 10 }
fn seen(x: u64 | bool) -> u64 { 20 }
fn main() -> u64 uses { T } {
    T.insert(1, word(4), 2); T.insert(3, word(10), 4); T.insert(5, true, 6);
    T[0].x = word(9);
    let x = T[1].x;
    let row = T[0].a * 100000 + T[0].n * 10000 + T[1].a * 1000 + T[1].n * 100;
    row + seen(T[0].x) + seen(x) + T[2].a + T[2].n + T.len()
}";
    runs(source, ALL, "123454");
}

#[test]
fn fast_rejects_gpu_table_operations() {
    let dir = TestDir::new("gpu");
    let out = dir
        .fast(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/systems/silicon_10m_gpu.ax"
        ))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("does not support GPU table operations"),
        "{out:?}"
    );
    assert!(!dir.0.join("app").exists());
}

#[test]
fn fast_and_llvm_stage_one_emit_identical_sample_ir() {
    const COMPILER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bootstrap/axiomc_self.ax");
    const SAMPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/bootstrap/bootstrap_target.ax"
    );
    let dir = TestDir::new("stage1");
    // Provide only `z3` on PATH (no clang/cc/ld/codesign) so bootstrap contracts can be verified
    // on a cold proof cache while still proving zero-Clang built-in linking.
    let z3_path = std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|p| p.join("z3"))
                .find(|p| p.is_file())
        })
        .expect("z3 must be on PATH to verify bootstrap/axiomc_self.ax contracts");
    let z3_only_bin = dir.0.join("z3-only-bin");
    fs::create_dir(&z3_only_bin).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&z3_path, z3_only_bin.join("z3")).unwrap();

    let compiler_copy = dir.0.join("axiomc_self.ax");
    fs::copy(COMPILER, &compiler_copy).unwrap();
    let out = dir
        .fast(compiler_copy.to_str().unwrap())
        .env("PATH", &z3_only_bin)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("built-in linker"),
        "{out:?}"
    );
    let fast = dir.run().args([SAMPLE, "fast.ll"]).output().unwrap();
    assert!(fast.status.success(), "{fast:?}");
    let ir = fs::read_to_string(dir.0.join("fast.ll")).unwrap();
    assert!(ir.contains("define i64 @s1_fn_fib("), "{fast:?}");

    let build = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&dir.0)
        .env("TMPDIR", &dir.0)
        .args(["build", COMPILER, "--target", "native", "-o", "./llvm"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let llvm = Command::new(dir.0.join("llvm"))
        .current_dir(&dir.0)
        .args([SAMPLE, "llvm.ll"])
        .output()
        .unwrap();
    assert!(llvm.status.success(), "{llvm:?}");
    assert_eq!(ir, fs::read_to_string(dir.0.join("llvm.ll")).unwrap());
}
