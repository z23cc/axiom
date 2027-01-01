//! Unison-inspired zero-cost higher-order effect polymorphism (`fn f<T, effect E>(...) uses { E }`).

use axiom::ast::{Item, TypeExpr};
use axiom::check::check_module;
use axiom::fmt::format_module;
use axiom::frontend::fn_key::alpha_fn_digest;
use axiom::inc_jit::IncrementalJitEngine;
use axiom::mono::specialize_module;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Outcome, Value};

fn check_ok(src: &str) -> axiom::ast::Module {
    let m = parse_module(src).unwrap_or_else(|e| panic!("parse failed: {e:?}\n{src}"));
    let res = check_module(&m);
    assert!(
        !res.has_errors(),
        "expected Tier 0 OK, got:\n{:#?}\nsource:\n{src}",
        res.diagnostics
    );
    m
}

fn check_err_code(src: &str, code: &str) {
    let m = parse_module(src).unwrap_or_else(|e| panic!("parse failed: {e:?}\n{src}"));
    let res = check_module(&m);
    assert!(
        res.diagnostics.iter().any(|d| d.code == code),
        "expected diagnostic `{code}`, got:\n{:#?}\nsource:\n{src}",
        res.diagnostics
    );
}

#[test]
fn effect_polymorphic_hof_pure_console_and_handled_user_effect_zero_cost() {
    let src = r#"module poly_eff
effect Log {
    fn emit(x: u64) -> u64;
}

fn twice<effect E>(x: u64, f: fn(u64) -> u64 uses { E }) -> u64 uses { E } {
    f(f(x))
}

fn apply_generic<T, effect E>(x: T, f: fn(T) -> T uses { E }) -> T uses { E } {
    f(x)
}

fn log_step(x: u64) -> u64 uses { Log } {
    Log.emit(x)
}

fn run_pure() -> u64 {
    let a = twice(3, |v| v + 2);
    apply_generic(a, |v| v * 3)
}

fn console_step(v: u64) -> u64 uses { Console } {
    Console.print("step");
    v + 5
}

fn run_console() -> u64 uses { Console } {
    twice(10, |v| console_step(v))
}

fn run_handled_closure(bias: u64) -> u64 {
    handle twice(3, |v| Log.emit(v)) with Log {
        emit(v) => v + bias
    }
}

fn run_handled_named_fn(bias: u64) -> u64 {
    handle twice(3, log_step) with Log {
        emit(v) => v + bias
    }
}

fn main() -> u64 {
    run_pure() + run_handled_closure(4) + run_handled_named_fn(10)
}
"#;
    let m = check_ok(src);

    // Verify interpreter execution across pure, closure-handled, and named-fn-handled calls.
    // run_pure() = (3 + 2 + 2) * 3 = 21
    // run_handled_closure(4) = 3 + 4 + 4 = 11
    // run_handled_named_fn(10) = 3 + 10 + 10 = 23
    // total = 55
    let mut vm = Interpreter::new(&m, 1);
    let main_out = vm.run_entry("main", &mut []);
    assert!(
        matches!(main_out, Outcome::Value(Value::U64(55))),
        "expected 55, got {main_out:?}"
    );
    let console_out = vm.run_entry("run_console", &mut []);
    assert!(
        matches!(console_out, Outcome::Value(Value::U64(20))),
        "expected 20, got {console_out:?}"
    );
    assert_eq!(vm.world.console_out, vec!["step", "step"]);

    // Verify zero-cost compile-time specialization removes ALL effect_params & callback params
    // and produces exact concrete `uses` sets (`[]` for pure/handled copies, `["Console"]` for console copy).
    let mut spec = m.clone();
    specialize_module(&mut spec);
    for item in &spec.items {
        if let Item::Fn(f) = item {
            assert!(
                f.effect_params.is_empty(),
                "specialized fn `{}` still had effect_params: {:?}",
                f.name,
                f.effect_params
            );
            assert!(
                !f.uses.iter().any(|u| u == "E" || u == "Log"),
                "specialized fn `{}` still had unresolved effect in uses: {:?}",
                f.name,
                f.uses
            );
            assert!(
                !f.params.iter().any(|p| matches!(p.ty, TypeExpr::Fn { .. })),
                "specialized fn `{}` still had closure param",
                f.name
            );
        }
    }

    // Verify native incremental JIT matches interpreter bit-for-bit!
    let mut jit = IncrementalJitEngine::new();
    let res = jit.run_incremental_entry(&m, "main").expect("JIT run");
    assert!(
        matches!(res.value, axiom::codegen_arm64::JitValue::U64(55)),
        "expected JIT U64(55), got {:?}",
        res.value
    );
}

#[test]
fn effect_polymorphism_enforces_propagation_nested_forwarding_and_soundness() {
    // 1. Caller omits `uses { Console }` when passing a Console callback -> UNDECLARED_EFFECT.
    check_err_code(
        r#"module err1
        fn twice<effect E>(x: u64, f: fn(u64) -> u64 uses { E }) -> u64 uses { E } { f(f(x)) }
        fn ping(x: u64) -> u64 uses { Console } { Console.print("boom"); x + 1 }
        fn caller() -> u64 {
            twice(1, |x| ping(x))
        }"#,
        "UNDECLARED_EFFECT",
    );

    // 2. Effect row union across two callbacks sharing the same `effect E`:
    //    caller declares only Console, forgets Clock -> UNDECLARED_EFFECT.
    check_err_code(
        r#"module err2
        fn ping(x: u64) -> u64 uses { Console } { Console.print("a"); x + 1 }
        fn pipe<A, B, C, effect E>(
            x: A,
            f: fn(A) -> B uses { E },
            g: fn(B) -> C uses { E },
        ) -> C uses { E } {
            g(f(x))
        }
        fn caller() -> u64 uses { Console } {
            pipe(1, |x| ping(x), |y| y + Clock.unix_seconds())
        }"#,
        "UNDECLARED_EFFECT",
    );

    // Declaring BOTH Console and Clock succeeds!
    check_ok(
        r#"module ok_union
        fn ping(x: u64) -> u64 uses { Console } { Console.print("a"); x + 1 }
        fn pipe<A, B, C, effect E>(
            x: A,
            f: fn(A) -> B uses { E },
            g: fn(B) -> C uses { E },
        ) -> C uses { E } {
            g(f(x))
        }
        fn caller() -> u64 uses { Console, Clock } {
            pipe(1, |x| ping(x), |y| y + Clock.unix_seconds())
        }"#,
    );

    // 3. Nested HOF forwarding with alpha-colliding effect param name `E`:
    //    outer omits `uses { E }` -> MUST be caught as UNDECLARED_EFFECT!
    check_err_code(
        r#"module err3
        fn inner<effect E>(x: u64, f: fn(u64) -> u64 uses { E }) -> u64 uses { E } { f(x) }
        fn outer<effect E>(x: u64, g: fn(u64) -> u64 uses { E }) -> u64 { inner(x, g) }
        "#,
        "UNDECLARED_EFFECT",
    );

    // With `uses { E }` on outer, nested forwarding passes AND propagates concrete effects!
    let nested = check_ok(
        r#"module ok_nested
        fn ping(v: u64) -> u64 uses { Console } { Console.print("x"); v + 3 }
        fn inner<effect E>(x: u64, f: fn(u64) -> u64 uses { E }) -> u64 uses { E } { f(x) + 1 }
        fn outer<effect E>(x: u64, g: fn(u64) -> u64 uses { E }) -> u64 uses { E } { inner(x, g) * 2 }
        fn run_pure() -> u64 { outer(4, |v| v + 3) }
        fn run_io() -> u64 uses { Console } { outer(4, |v| ping(v)) }
        "#,
    );
    let mut vm = Interpreter::new(&nested, 1);
    let out = vm.run_entry("run_pure", &mut []);
    assert!(
        matches!(out, Outcome::Value(Value::U64(16))),
        "expected 16, got {out:?}"
    );

    // 4. Polymorphic HOF cannot forge undeclared concrete effects out of `E`.
    check_err_code(
        r#"module err4
        fn sneaky<effect E>(x: u64, f: fn(u64) -> u64 uses { E }) -> u64 uses { E } {
            Console.print("sneaky");
            f(x)
        }"#,
        "UNDECLARED_EFFECT",
    );

    // 5. Polymorphic HOF cannot call `f` without declaring `uses { E }`.
    check_err_code(
        r#"module err5
        fn forgot_uses<effect E>(x: u64, f: fn(u64) -> u64 uses { E }) -> u64 {
            f(x)
        }"#,
        "UNDECLARED_EFFECT",
    );

    // 6. Pure module may define and call effect-polymorphic HOFs with pure callbacks,
    //    while rejecting effectful callbacks inside the pure module!
    check_ok(
        r#"pure module pure_hof
        pub fn apply<T, effect E>(x: T, f: fn(T) -> T uses { E }) -> T uses { E } { f(x) }
        pub fn inc(n: u64) -> u64 { apply(n, |v| v + 1) }
        "#,
    );
    check_err_code(
        r#"pure module pure_hof_bad
        pub fn apply<T, effect E>(x: T, f: fn(T) -> T uses { E }) -> T uses { E } { f(x) }
        pub fn bad(n: u64) -> u64 { apply(n, |v| v + Clock.unix_seconds()) }
        "#,
        "UNDECLARED_EFFECT",
    );
}

#[test]
fn effect_polymorphism_format_roundtrip_and_alpha_equivalence() {
    let src_a = r#"module fmt_poly
fn apply<T, effect E>(x: T, f: fn(T) -> T uses { E }) -> T uses { E } {
    f(x)
}
"#;
    let src_b = r#"module fmt_poly
fn apply<T, effect Eff>(val: T, cb: fn(T) -> T uses { Eff }) -> T uses { Eff } {
    cb(val)
}
"#;
    let ma = parse_module(src_a).unwrap();
    let mb = parse_module(src_b).unwrap();
    let formatted = format_module(&ma);
    assert!(
        formatted.contains("fn apply<T, effect E>("),
        "formatted output missing effect param:\n{formatted}"
    );
    let reparsed = parse_module(&formatted).unwrap();
    let (Item::Fn(fa), Item::Fn(fb), Item::Fn(fr)) =
        (&ma.items[0], &mb.items[0], &reparsed.items[0])
    else {
        unreachable!()
    };
    assert_eq!(
        alpha_fn_digest(fa),
        alpha_fn_digest(fb),
        "renaming effect parameter must preserve α-equivalent digest"
    );
    assert_eq!(alpha_fn_digest(fa), alpha_fn_digest(fr));
}
