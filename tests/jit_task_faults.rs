#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

mod support;

use axiom::codegen_arm64::JitValue;
use axiom::codegen_x86_64::jit_run_native;
use axiom::jit_rt::{axiom_arena_enter, axiom_arena_exit, axiom_arena_freed_bytes};
use axiom::parser::parse_module;
use std::ffi::c_void;

fn run(body: &str) -> Result<JitValue, String> {
    let source = format!("module workers\nfn main() -> u64 {{ {body} }}");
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
        assert_eq!(run(body).unwrap_err(), fault, "{body}");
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
            format!("module channels\nfn main() -> u64 {{ let c = Channel<u64>.new(); {body} }}");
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
        let source = format!("module nested\nfn main() -> u64 {{ {body} }}");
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
    assert_eq!(result.unwrap_err(), "arithmetic overflow");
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
             fn main() -> u64 {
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
             fn main() -> u64 {
                 let ch = Channel<u64>.new();
                 spawn { ch.send(42); }
                 ch.recv()
             }",
        )
        .unwrap();
        let msg = engine.run_incremental(&bad).unwrap_err();
        assert!(msg.contains("division by zero"), "{msg}");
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
        fn main() -> u64 {{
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
        assert!(msg.contains("overflow"), "{msg}");
        assert_eq!(unsafe { axiom_mem_live_allocs() }, base);
        assert_eq!(
            engine.run_incremental(&good).unwrap().value,
            JitValue::U64(42)
        );
    }
}
