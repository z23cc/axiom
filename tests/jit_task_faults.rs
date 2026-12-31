#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

#[path = "support/engines.rs"]
#[allow(dead_code)] // Only `ALL` is used here.
mod engines;
mod support;

use axiom::codegen_arm64::JitValue;
use axiom::codegen_x86_64::jit_run_native;
use axiom::jit_rt::{axiom_arena_enter, axiom_arena_exit, axiom_arena_freed_bytes, JitError};
use axiom::parser::parse_module;
use std::ffi::c_void;

fn run(body: &str) -> Result<JitValue, JitError> {
    let source = format!("module workers\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
    let module = parse_module(&source).unwrap();
    jit_run_native(&module).map(|r| r.value)
}

#[test]
fn task_faults_are_returned_to_the_embedding_caller() {
    for (body, fault) in [
        (
            "let ch = Channel<u64>.new(); let x: u64 = 18446744073709551615;
             spawn { ch.send(x + 1); } Task.join_all(); 0",
            "arithmetic overflow",
        ),
        // Even a task without an explicit join must finish before the
        // entry's code mapping and fault record can be released.
        ("spawn { let x = 1 / 0; } 42", "division by zero"),
        (
            "spawn { arena { let mut v = Vec.new(); v.push(2); let z = 1 - v.get(0); } }
             Task.join_all(); 0",
            "arithmetic underflow",
        ),
        (
            "par_for i in 0..4096 { let z = 10 / (i % 7); } 0",
            "division by zero",
        ),
        (
            "let x: u64 = 18446744073709551615;
             par_for i in 0..4096 { let z = i + x; } 0",
            "arithmetic overflow",
        ),
    ] {
        assert_eq!(run(body), Err(JitError::Fault(fault.into())), "{body}");
        let next =
            run("let c = Channel<u64>.new(); spawn { c.send(42); } Task.join_all(); c.recv()");
        assert_eq!(next.unwrap(), JitValue::U64(42));
    }
}

#[test]
fn a_failed_sender_releases_a_blocked_receiver_in_either_direction() {
    // Use the CLI helper's timeout so a regression cannot hang the test suite.
    for body in [
        "spawn { c.send(1 / 0); } c.recv()",
        "spawn { let unused = c.recv(); } 1 / 0",
    ] {
        let source =
            format!("module channels\nfn main() -> u64 uses {{ Task }} {{ let c = Channel<u64>.new(); {body} }}");
        let (_, err) = support::cli(&source, &["run", "--jit"], 1);
        assert!(err.contains("JIT error: division by zero"), "{err}");
    }
}

#[test]
fn a_pending_fault_does_not_leave_a_worker_waiting_for_itself() {
    for body in [
        "spawn { Task.join_all(); } 1 / 0",
        "spawn { spawn { let x = 1 / 0; } Task.join_all(); } Task.join_all(); 0",
    ] {
        let source = format!("module nested\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        let (_, err) = support::cli(&source, &["run", "--jit"], 1);
        assert!(err.contains("JIT error: division by zero"), "{err}");
    }
}

#[test]
fn arena_unwind_keeps_the_enclosing_frame_and_reclaims_inner_slabs() {
    extern "C" {
        fn axiom_thread_work_get(work: *mut *mut c_void);
    }
    fn current_arena() -> *mut c_void {
        let mut work = [std::ptr::null_mut(); 3];
        // Same three-slot snapshot used by the interpreter.
        unsafe { axiom_thread_work_get(work.as_mut_ptr()) };
        work[0]
    }
    let before = current_arena();
    unsafe { axiom_arena_enter() };
    let outer = current_arena();
    assert_ne!(before, outer);
    let freed = unsafe { axiom_arena_freed_bytes() };
    let result = run("arena {
             let mut v = Vec.new(); v.push(18446744073709551615);
             arena { let unused = v.get(0) + 1; }
         } 42");
    assert_eq!(result, Err(JitError::Fault("arithmetic overflow".into())));
    assert_eq!(current_arena(), outer);
    assert!(unsafe { axiom_arena_freed_bytes() } > freed);
    unsafe { axiom_arena_exit() };
    assert_eq!(current_arena(), before);
    assert_eq!(run("42").unwrap(), JitValue::U64(42));
}

#[test]
fn a_fault_reclaims_a_backlogged_channel_with_a_pending_sender() {
    use axiom::backend::inc_jit::IncrementalJitEngine;
    use axiom::jit_rt::axiom_mem_live_allocs;
    use std::sync::mpsc::{channel, RecvTimeoutError};

    let (done, completion) = channel();
    let worker = std::thread::spawn(move || {
        let base = unsafe { axiom_mem_live_allocs() };
        let mut engine = IncrementalJitEngine::new();
        // The sender must fill the queue before the fault and cannot finish until cancellation.
        let bad = parse_module(
            "module cleanup
             fn main() -> u64 uses { Task } {
                 let ch = Channel<u64>.new();
                 let ready = Channel<u64>.new();
                 let gate = Channel<u64>.new();
                 spawn {
                     for i in 0..30000 { ch.send(i); }
                     ready.send(0);
                     ch.send(gate.recv());
                 }
                 42 / ready.recv()
             }",
        )
        .unwrap();
        let good = parse_module(
            "module cleanup
             fn main() -> u64 uses { Task } {
                 let ch = Channel<u64>.new();
                 spawn { ch.send(42); }
                 ch.recv()
             }",
        )
        .unwrap();
        let msg = engine.run_incremental(&bad).unwrap_err();
        assert_eq!(msg, JitError::Fault("division by zero".into()));
        assert_eq!(unsafe { axiom_mem_live_allocs() }, base);
        assert_eq!(
            engine.run_incremental(&good).unwrap().value,
            JitValue::U64(42)
        );
        assert_eq!(unsafe { axiom_mem_live_allocs() }, base);
        done.send(()).unwrap();
    });
    if let Err(RecvTimeoutError::Timeout) =
        completion.recv_timeout(std::time::Duration::from_secs(20))
    {
        panic!("the pending sender did not finish after the fault");
    }
    worker.join().unwrap();
}

#[test]
fn every_fault_returns_from_the_incremental_engine() {
    use axiom::backend::inc_jit::IncrementalJitEngine;
    let mut engine = IncrementalJitEngine::new();
    for (body, fault) in [
        ("assert(false); 0", "assertion failed"),
        ("let v: Vec<u64> = Vec.new(); v.get(3)", "out of bounds"),
        ("fail Odd(\"odd\"); 0", "declared failure"),
    ] {
        let source = format!("module faults\nfn main() -> u64 fails {{ Odd }} {{ {body} }}");
        let error = engine
            .run_incremental(&parse_module(&source).unwrap())
            .unwrap_err();
        assert!(
            matches!(&error, JitError::Fault(text) if text.contains(fault)),
            "{body}: {error:?}"
        );
        let next = parse_module("module faults\nfn main() -> u64 { 42 }").unwrap();
        assert_eq!(
            engine.run_incremental(&next).unwrap().value,
            JitValue::U64(42)
        );
    }
}

#[test]
fn the_incremental_engine_agrees_with_the_interpreter() {
    use axiom::backend::inc_jit::IncrementalJitEngine;
    for (body, value) in [
        (
            "let v: Vec<f64> = [1.5, 2.5]; if v.get(1) == 2.5 { 42 } else { 0 }",
            42,
        ),
        (
            "let from: i64 = -2; let to: u64 = 3; let mut n = 0; for i in from..to { n = n + 1; } n",
            5,
        ),
    ] {
        let source = format!("module plain\nfn main() -> u64 {{ {body} }}");
        let (out, _) = support::cli(&source, &["run"], 0);
        assert!(out.trim_end().ends_with(&format!(" {value}")), "{out}");
        let run = IncrementalJitEngine::new().run_incremental(&parse_module(&source).unwrap());
        assert_eq!(run.unwrap().value, JitValue::U64(value), "{body}");
    }
}

#[test]
fn test_jit_reports_each_failure_and_runs_the_other_tests() {
    for (body, passes) in [
        ("assert(main() == 42);", true),
        ("assert(false)", false),
        ("for i in 0..3 { assert(i < 2); }", false),
        ("helper(1);", false),
        ("if main() == 42 { assert(false); }", false),
        ("if true { assert(false) }", false),
        ("let v: Vec<u64> = Vec.new(); let x = v.get(3);", false),
    ] {
        // One suite for each body, so that a crash in one does not hide the others.
        let source = format!(
            "module suite
             fn main() -> u64 {{ 42 }}
             fn helper(n: u64) -> unit {{ assert(n == 0); }}
             test \"first\" {{ assert(true); }}
             test \"case\" {{ {body} }}
             test \"later\" {{ assert(1 + 1 == 2); }}"
        );
        let (out, _) = support::cli(&source, &["test", "--jit"], i32::from(!passes));
        let (case, total) = if passes {
            ("test \"case\" [JIT] ... ok", "3 passed; 0 failed")
        } else {
            ("test \"case\" ... FAILED", "2 passed; 1 failed")
        };
        for text in [case, total, "test \"later\" [JIT] ... ok"] {
            assert!(out.contains(text), "{body}: {out}");
        }
    }
}

#[test]
fn a_test_that_ends_the_program_fails() {
    let source = "module suite
        fn done() -> u64 uses { Io } { Io.exit(0); 1 }
        test \"case\" { assert_eq(done(), 1); }
        test \"later\" { assert(1 + 1 == 2); }";
    for args in [&["test"][..], &["test", "--jit"]] {
        let (out, _) = support::cli(source, args, 1);
        for text in ["test \"case\" ... FAILED", "1 passed; 1 failed"] {
            assert!(out.contains(text), "{args:?}: {out}");
        }
    }
}

#[test]
fn arithmetic_faults_reclaim_live_collections_after_workers_join() {
    use axiom::backend::inc_jit::IncrementalJitEngine;
    use axiom::jit_rt::axiom_mem_live_allocs;
    let base = unsafe { axiom_mem_live_allocs() };
    let mut engine = IncrementalJitEngine::new();
    let vectors = (0..12)
        .map(|i| format!("let mut v{i} = Vec.new(); v{i}.push(1);\n"))
        .collect::<String>();
    let source = format!(
        "module cleanup
        fn main() -> u64 uses {{ Task }} {{
            {vectors}
            let mut m = Map.new();
            m.set(1, 1);
            let mut buf = StrBuf.new();
            buf.push_u64(7);
            let ch = Channel<u64>.new();
            spawn {{ ch.send(33); }}
            let x = 18446744073709551615 + v0.get(0);
            x
        }}"
    );
    let bad = parse_module(&source).unwrap();
    let good = parse_module("module cleanup\nfn main() -> u64 { 42 }").unwrap();
    for _ in 0..3 {
        let msg = engine.run_incremental(&bad).unwrap_err();
        assert_eq!(msg, JitError::Fault("arithmetic overflow".into()));
        assert_eq!(unsafe { axiom_mem_live_allocs() }, base);
        assert_eq!(
            engine.run_incremental(&good).unwrap().value,
            JitValue::U64(42)
        );
    }
}

#[test]
fn a_run_that_ends_early_leaves_nothing_for_the_next_one() {
    use axiom::backend::inc_jit::IncrementalJitEngine;
    use std::sync::mpsc::{channel, RecvTimeoutError};

    let (done, completion) = channel();
    let worker = std::thread::spawn(move || {
        let mut engine = IncrementalJitEngine::new();
        let mut run = |body: &str| {
            let source = format!("module early\nfn main() -> u64 {{ {body} }}");
            let run = engine.run_incremental(&parse_module(&source).unwrap());
            run.map(|r| r.value)
        };
        for body in [
            r#"let doc = Json.parse("{\"a\": 1}"); assert(false); 0"#,
            "let t = Tensor.fill(2, 2, 1.5); assert(false); 0",
            "let k = KvCache.new(4, 2); assert(false); 0",
            r#"let g = Gguf.new(); g.add_tensor("w", Tensor.fill(2, 2, 1.0)); assert(false); 0"#,
        ] {
            let fault = JitError::Fault("assertion failed".into());
            assert_eq!(run(body), Err(fault), "{body}");
            let memory = run("Mem.live_allocs() * 100 + Mem.freed_allocs()");
            assert_eq!(memory, Ok(JitValue::U64(0)), "after {body}");
        }
        assert_eq!(run("Io.exit(7); 0"), Err(JitError::Exit(7)));
        assert_eq!(
            run("let c = Channel<u64>.new(); spawn { Io.exit(5); } c.recv()"),
            Err(JitError::Exit(5))
        );
        let arena = "arena { let v = [10, 20, 30, 40]; } Arena.freed_bytes()";
        let first = run(arena);
        assert!(matches!(first, Ok(JitValue::U64(1..))), "{first:?}");
        assert_eq!(run(arena), first);
        done.send(()).unwrap();
    });
    if let Err(RecvTimeoutError::Timeout) =
        completion.recv_timeout(std::time::Duration::from_secs(20))
    {
        panic!("a run did not end");
    }
    worker.join().unwrap();
}

#[test]
fn main_does_not_go_on_after_an_http_handler_ends_the_program() {
    for (mode, method, ask) in [
        ("serve", "GET", r#"http_get("127.0.0.1", port, "/end")"#),
        (
            "serve_async",
            "POST",
            r#"http_post("127.0.0.1", port, "/end", "x")"#,
        ),
    ] {
        for (end, text, native_exit, jit_exit) in [
            ("let z = 1 / n;", "division by zero", 101, 1),
            ("assert(n == 1);", "assertion failed", 102, 1),
            ("Io.exit(7);", "", 7, 7),
        ] {
            let source = format!(
                r#"module m
                fn handler(_param: str, body: str) -> str uses {{ Io }} {{
                    let n = Str.len(body) - Str.len(body);
                    {end}
                    "reply"
                }}
                fn main() -> u64 uses {{ Net, Io, Console }} {{
                    let r = HttpRouter.new();
                    r.route_fn("{method}", "/end", handler);
                    let port: u64 = r.{mode}(0);
                    Console.print("before");
                    let reply = sanitize(Net.{ask});
                    Console.print("after");
                    reply.len()
                }}"#
            );
            // The interpreter answers with an error page, and goes on.
            for args in &engines::ALL[1..] {
                let jit = args[0] == "run";
                let exit = if jit { jit_exit } else { native_exit };
                let (out, err) = support::cli(&source, args, exit);
                let output = out + &err;
                assert!(output.contains("before"), "{args:?}: {output}");
                assert!(output.contains(text), "{args:?}: {output}");
                assert!(!output.contains("after"), "{args:?}: {output}");
            }
        }
    }
}

#[test]
fn incremental_jit_compares_multi_field_variants() {
    let module = parse_module(
        "module wide
         enum Reply { Empty, Found { n: u64, score: u64 } }
         fn found(n: u64) -> Reply { new Reply.Found { n: n, score: 1 } }
         fn main() -> u64 { if found(1) == found(2) { 1 } else { 0 } }",
    )
    .unwrap();
    let run = axiom::backend::inc_jit::IncrementalJitEngine::new()
        .run_incremental(&module)
        .unwrap();
    assert_eq!(run.value, JitValue::U64(0));
}

#[test]
fn a_module_that_the_jit_does_not_support_is_not_a_fault() {
    let module = parse_module(
        "module unsupported
         enum R { A { n: u64 }, B }
         enum U { X, Y }
         fn main() -> u64 uses { Task } {
             let c = Channel<R | U>.new();
             c.send(new R.A { n: 5 });
             c.recv();
             1
         }",
    )
    .unwrap();
    let error = axiom::backend::inc_jit::IncrementalJitEngine::new()
        .run_incremental(&module)
        .unwrap_err();
    assert!(matches!(error, JitError::Unsupported(_)), "{error:?}");
}
