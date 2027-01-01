use crate::support;

use axiom::check::{Diagnostic, check_module};
use axiom::parser::parse_module;
use axiom::verify::builtins::{OPS, Op, TABLE, TEXT};

fn errors(items: &str) -> Vec<Diagnostic> {
    let m =
        parse_module(&format!("module m\n{items}")).unwrap_or_else(|e| panic!("{items}\n{e:?}"));
    check_module(&m)
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == "ERROR")
        .collect()
}

fn accepts(items: &str) {
    let errors = errors(items);
    assert!(errors.is_empty(), "{items}\n{errors:?}");
}

fn rejects(items: &str, code: &str) -> Diagnostic {
    let errors = errors(items);
    errors
        .iter()
        .find(|d| d.code == code)
        .unwrap_or_else(|| panic!("{items}\nexpected {code}, got {errors:?}"))
        .clone()
}

#[test]
fn unknown_methods_suggest_an_operation_on_the_receiver() {
    for (items, expected) in [
        (
            "fn f() uses { Clock } { Clock.monotonic_mss(); }",
            "monotonic_ms",
        ),
        ("fn f() { Tensor.zeross(1, 1); }", "zeros"),
        ("fn f() { let mut v: Vec<u64> = []; v.pushh(1); }", "push"),
    ] {
        let d = rejects(items, "UNKNOWN_METHOD");
        assert!(
            d.suggestions.iter().any(|s| s.contains(expected)),
            "{items}\n{d:?}"
        );
    }
}

#[test]
fn only_integer_vectors_offer_wrapping_sum() {
    for ty in ["u64", "u8"] {
        accepts(&format!("fn f(v: Vec<{ty}>) -> u64 {{ v.wrapping_sum() }}"));
        let d = rejects(
            &format!("fn f(v: Vec<{ty}>) {{ v.sum(); }}"),
            "UNKNOWN_METHOD",
        );
        assert!(d.suggestions.iter().any(|s| s.contains("wrapping_sum()")));
    }
    for ty in ["f32", "f64"] {
        accepts(&format!("fn f(v: Vec<{ty}>) -> f64 {{ v.sum() }}"));
        rejects(
            &format!("fn f(v: Vec<{ty}>) {{ v.wrapping_sum(); }}"),
            "UNKNOWN_METHOD",
        );
    }
    for body in [
        "[1, 2].sum()",
        "v.slice(0, 1).sum()",
        "v.map(|x| x).collect().sum()",
        "let w = v.filter(|x| x > 0); w.sum()",
    ] {
        rejects(
            &format!("fn f(v: Vec<u64>) {{ {body}; }}"),
            "UNKNOWN_METHOD",
        );
    }
    rejects(
        "struct S { a: u64 }
         impl S { fn map(self, x: u64) -> Vec<u64> { [self.a, x] } }
         fn f(s: S) -> u64 { s.map(3).sum() }",
        "UNKNOWN_METHOD",
    );
    accepts("fn f(v: Vec<u64>) -> u64 { v.map(|x| x).sum() + (1..4).sum() }");
}

#[test]
fn incorrect_argument_counts_are_rejected() {
    for items in [
        "fn f() uses { Clock } { Clock.monotonic_ms(1); }",
        "fn f() { Tensor.zeros(1); }",
        "fn f() { let mut v: Vec<u64> = []; v.push(1, 2); }",
        "fn f() uses { Task } { Channel.new(1, 2); }",
        "fn f() uses { Net } { Net.send(1, 2); }",
        "fn f() uses { Net } { Net.send(1, 2, 3, 4, 5); }",
    ] {
        rejects(items, "ARG_COUNT_MISMATCH");
    }
    accepts(
        "fn f() uses { Task, Net, Console } {
        let c = Channel.new();
        Net.send(1, 2, 3, 4);
        Console.print(1, 2, 3);
    }",
    );
}

#[test]
fn unknown_effects_are_rejected_in_signatures() {
    for items in [
        "fn f() uses { Clok } {}",
        "trait Read { fn read(self) uses { Clok }; }",
        "struct S { n: u64 } impl S { fn read(self) uses { Clok } {} }",
        "fn f(callback: fn() uses { Clok }) {}",
        "extern fn external() -> u64 uses { Clok };",
    ] {
        rejects(items, "UNKNOWN_EFFECT");
    }
}

#[test]
fn operations_require_their_effects_even_when_the_result_is_discarded() {
    for (params, call, effect) in [
        ("", "Task.join_all()", "Task"),
        ("", "Mem.live_allocs()", "Mem"),
        ("", "Arena.freed_bytes()", "Mem"),
        ("", "Clock.monotonic_ms()", "Clock"),
        ("", "Clock.monotonic_ns()", "Clock"),
        ("", "Clock.monotonic_us()", "Clock"),
        ("", "Gpu.matmul_f32(1)", "Gpu"),
        ("", "Net.node_id()", "Net"),
        ("", "Net.send(1, 2, 3)", "Net"),
        ("", "Channel.new()", "Task"),
        ("c: Channel", "c.send(1)", "Task"),
        ("c: Channel", "c.recv()", "Task"),
        ("c: Channel<u64>", "c.len()", "Task"),
        ("", r#"Tensor.load_gguf("")"#, "Fs"),
        ("t: Tensor", r#"t.save_gguf("")"#, "Fs"),
    ] {
        let d = rejects(
            &format!("fn f({params}) {{ {call}; }}"),
            "UNDECLARED_EFFECT",
        );
        assert!(d.message.contains(effect), "{call}\n{d:?}");
        accepts(&format!("fn f({params}) uses {{ {effect} }} {{ {call}; }}"));
    }
}

#[test]
fn tensor_writes_require_a_mutable_receiver() {
    for call in ["t.set(0, 0, 1.0)", "t.sgd_step(Tensor.zeros(1, 1), 0.1)"] {
        rejects(
            &format!("fn f() {{ let t = Tensor.zeros(1, 1); {call}; }}"),
            "IMMUTABLE_MUTATION",
        );
        accepts(&format!(
            "fn f() {{ let mut t = Tensor.zeros(1, 1); {call}; }}"
        ));
    }
    accepts("fn f() -> f64 { let t = Tensor.zeros(1, 1); t.get(0, 0) }");
}

#[test]
fn tests_can_call_functions_with_all_effects() {
    accepts(
        r#"table Rows { n: u64 }
        effect Trace { fn tick() -> u64; }
        fn exercise() uses { Task, Mem, Clock, Gpu, Net, Fs, Io, Out, Console, AuditLog, Rand, Ffi, Trace, Rows } {}
        test "exercise" { exercise(); }
    "#,
    );
}

#[test]
fn seeded_clock_replays_in_the_interpreter_and_jit() {
    let source = "module m
        fn main() -> u64 uses { Clock } {
            let ms = Clock.monotonic_ms();
            let ns = Clock.monotonic_ns();
            if ns / 1000000 == ms { ns } else { 0 }
        }";
    let engines: &[&[&str]] = &[
        &["run", "--seed", "0x7"],
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        &["run", "--jit", "--seed", "0x7"],
    ];
    for args in engines {
        for _ in 0..2 {
            let (out, _) = support::cli(source, args, 0);
            // Both calls advance the same virtual clock by one microsecond.
            let (_, value) = out.trim_end().rsplit_once("=> ").unwrap();
            assert_eq!(
                value.parse::<u64>().unwrap(),
                1_700_000_007_000_002_000,
                "{args:?}\n{out}"
            );
        }
    }
}

fn program(op: &Op) -> String {
    let mut decl = "";
    let mut prelude = "";
    let mut receiver = if op.module { op.owner } else { "v" };
    if !op.module {
        prelude = match op.owner {
            // Exercise terminal stages on an actual pipeline.
            "Vec" if matches!(op.name, "count" | "collect") => {
                receiver = "v.map(|x| x + 1).filter(|x| x > 0)";
                "let v = [0];"
            }
            "Vec" => "let mut v = Vec.new(); v.push(0);",
            "Vec<f64>" => "let mut v = Vec.new_f64(); v.push(0.0);",
            "Vec<f32>" => "let mut v = Vec.new_f32(); v.push(0.0);",
            "Vec<u8>" => "let mut v = Vec.new_u8(); v.push(0);",
            "Vec<str>" => r#"let mut v = Vec.new_str(); v.push("");"#,
            "Vec<T>" => {
                decl = "struct Cell { value: u64 }";
                "let mut v = Vec<Cell>.new(); v.push(new Cell { value: 0 });"
            }
            "Map" => "let mut v = Map.new(); v.set(0, 0);",
            "Channel" => "let v = Channel.new(); v.send(0);",
            "Tensor" => "let mut v = Tensor.zeros(2, 2);",
            "StrBuf" => "let mut v = StrBuf.new();",
            "str" => r#"let v = "a";"#,
            TABLE => {
                receiver = "Rows";
                decl = match op.name {
                    "gpu_apply" => "table Rows { a: u64 } @gpu fn kernel(x: u64) -> u64 { x }",
                    "gpu_apply2" => {
                        "table Rows { a: u64, b: u64 } @gpu fn kernel(x: u64, y: u64) -> u64 { x }"
                    }
                    _ => "table Rows { a: u64 }",
                };
                ""
            }
            owner => panic!("missing receiver for {owner}"),
        };
    }
    let args = op
        .params
        .iter()
        .enumerate()
        .filter(|(_, ty)| !ty.ends_with('?'))
        .map(|(i, ty)| match *ty {
            // A range that is not empty.
            "u64" if op.owner == "Rand" && i == 1 => "1",
            "u64" | "K" | "V" | "Row..." | "..." => "0",
            "i64" => "-1",
            // `split` and `replace` need a text to look for.
            "str" if matches!(op.owner, "Str" | "str") => "\"a\"",
            "str" => "\"\"",
            "f64" => "0.0",
            "A" => "0",
            "T" if matches!(op.owner, "Vec" | "Channel") => "0",
            "T" => "new Cell { value: 0 }",
            "Tensor" => "Tensor.zeros(2, 2)",
            "Vec<str>" => "Vec.new_str()",
            "Column" if i == 0 => "a",
            "Column" => "b",
            "GpuFn" => "kernel",
            "Fn" => match op.name {
                "map" => "|x| x",
                "fold" => "|a, x| a + x",
                _ if op.owner == "Vec<str>" => "|x| x == \"\"",
                _ if matches!(op.owner, "Vec<f64>" | "Vec<f32>") => "|x| x == 0.0",
                _ if op.owner == "Vec<T>" => "|x| x.value == 0",
                _ => "|x| x == 0",
            },
            ty => panic!("missing argument for {ty}"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let effect = if op.effect == TABLE {
        "Rows"
    } else {
        op.effect
    };
    let suffix = if op.owner == "Range" { ".count()" } else { "" };
    format!(
        "module m\n{decl}\nfn main() -> u64 uses {{ {effect} }} {{ {prelude} {receiver}.{}({args}){suffix}; 0 }}",
        op.name
    )
}

#[test]
fn each_builtin_has_interpreter_and_native_dispatch() {
    // HTTP calls must stay inside the virtual network. File operations get empty paths.
    let _hal = axiom::jit_rt::VirtualHalGuard::enter(7);
    // The operations of `TEXT` have no name in a program: the methods of `str` become them.
    for op in OPS.iter().filter(|op| op.owner != TEXT) {
        let source = program(op);
        let m = parse_module(&source).unwrap_or_else(|e| panic!("{source}\n{e:?}"));
        // Only the library can call an operation whose name starts with `__`.
        if !op.name.starts_with("__") {
            let result = check_module(&m);
            assert!(!result.has_errors(), "{source}\n{:?}", result.diagnostics);
        }
        match axiom::runtime::Interpreter::new(&m, 7).call_fn("main", &mut []) {
            Err(axiom::runtime::RuntimeFault::Exit(0)) if op.name == "exit" => {}
            result => {
                result.unwrap_or_else(|e| panic!("{source}\n{e:?}"));
            }
        }

        let native = axiom::codegen_llvm::emit_llvm_ir(&m, &Default::default()).map(|_| ());
        if matches!((op.owner, op.name), ("Net", "send" | "node_id")) {
            assert!(native.is_err(), "unexpected native support:\n{source}");
        } else {
            native.unwrap_or_else(|e| panic!("{source}\n{e}"));
        }
    }
}
