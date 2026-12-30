//! The interpreter runs tasks, deep calls and the memory counters like a native program.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{runs, ENGINES};
use support::cli;

const REC: &str = "module m
fn rec(n: u64) -> u64 { if n == 0 { 0 } else { rec(n - 1) + 1 } }";

/// Runs `source`, which ends with a fault in the interpreter.
fn faults(source: &str, fault: &str) {
    let (out, err) = cli(source, &["run"], 2);
    let output = out + &err;
    assert!(output.contains(fault), "{source}\n{output}");
}

#[test]
fn the_examples_run_alike() {
    runs(
        include_str!("../examples/v22_ssa_concurrent_ownership.ax"),
        ENGINES,
        "2722",
    );
    runs(
        include_str!("../examples/v30_apex_singularity.ax"),
        ENGINES,
        "1037645",
    );
    // Its recursion is only fast in the form that the native backends find for it.
    faults(
        include_str!("../examples/v14_zero_latency_jit.ax"),
        "deterministic step fuel exhausted",
    );
}

#[test]
fn a_task_waits_for_a_message_that_comes_later() {
    for (body, value) in [
        // The two sides answer each other.
        (
            "let q = Channel<u64>.new(); let r = Channel<u64>.new();
             spawn { for _i in 0..5 { let x = q.recv(); r.send(x * 2); } }
             let mut s: u64 = 0;
             for i in 0..5 { q.send(i + 1); s = s * 10 + r.recv(); }
             Task.join_all(); s",
            "24690",
        ),
        // One task feeds the next.
        (
            "let a = Channel<u64>.new(); let b = Channel<u64>.new(); let c = Channel<u64>.new();
             spawn { for _i in 0..3 { b.send(a.recv() + 1); } }
             spawn { for _i in 0..3 { c.send(b.recv() * 10); } }
             for i in 0..3 { a.send(i); }
             let mut s: u64 = 0; for _i in 0..3 { s = s + c.recv(); } s",
            "60",
        ),
        // A task starts another one.
        (
            "let a = Channel<u64>.new(); let b = Channel<u64>.new();
             spawn { spawn { b.send(a.recv() + 1); } let x = b.recv(); a.send(x * 2); }
             a.send(4); Task.join_all(); a.recv()",
            "10",
        ),
        (
            "let a = Channel<u64>.new(); let b = Channel<u64>.new();
             spawn { b.send(rec(a.recv())); }
             a.send(1000); Task.join_all(); b.recv()",
            "1000",
        ),
    ] {
        runs(
            &format!("{REC}\nfn main() -> u64 {{ {body} }}"),
            ENGINES,
            value,
        );
    }
    runs(
        "module m
         fn work(n: u64, out: Channel) { spawn { out.send(n * n); } }
         fn main() -> u64 {
           let out = Channel<u64>.new(); for i in 0..10 { work(i, out); }
           Task.join_all(); let mut s: u64 = 0; for _i in 0..10 { s = s + out.recv(); } s
         }",
        ENGINES,
        "285",
    );
}

/// Without a checked entry a receiver sleeps with no time limit, so that a lost wakeup is a hang.
/// Compiled programs look for a fault every 10 ms, which would hide it.
#[test]
fn every_message_wakes_a_receiver() {
    use axiom::jit_rt::{axiom_chan_drop, axiom_chan_new, axiom_chan_recv, axiom_chan_send};
    use std::sync::mpsc;
    use std::time::Duration;
    const RECEIVERS: u64 = 8;
    const ROUNDS: u64 = 400;
    let channel = unsafe { axiom_chan_new() } as usize;
    let (done, received) = mpsc::channel();
    for _ in 0..RECEIVERS {
        let done = done.clone();
        std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                let value = unsafe { axiom_chan_recv(channel as *mut _) };
                done.send(value).unwrap();
            }
        });
    }
    // Concurrent senders can finish publishing in a different order than they reserved slots.
    let (start, rounds) = mpsc::sync_channel::<u64>(0);
    let producer = std::thread::spawn(move || {
        for round in rounds {
            for i in (0..RECEIVERS).step_by(2) {
                unsafe { axiom_chan_send(channel as *mut _, round * RECEIVERS + i) };
            }
        }
    });
    let mut sum = 0;
    for round in 0..ROUNDS {
        // Some of the rounds start before the receivers are asleep.
        std::thread::sleep(Duration::from_micros(round % 4 * 50));
        start.send(round).unwrap();
        for i in (1..RECEIVERS).step_by(2) {
            unsafe { axiom_chan_send(channel as *mut _, round * RECEIVERS + i) };
        }
        for _ in 0..RECEIVERS {
            sum += received
                .recv_timeout(Duration::from_secs(20))
                .expect("a receiver sleeps although there is a message");
        }
    }
    drop(start);
    producer.join().unwrap();
    let messages = ROUNDS * RECEIVERS;
    assert_eq!(sum, messages * (messages - 1) / 2);
    unsafe { axiom_chan_drop(channel as *mut _) };
}

/// More tasks wait than there are cores, and the last ones have to start all the same.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn waiting_tasks_do_not_keep_a_new_task_from_starting() {
    runs(
        "module m
         fn main() -> u64 {
             let a = Channel<u64>.new(); let b = Channel<u64>.new();
             for _i in 0..40 { spawn { b.send(a.recv() + 1); } }
             for i in 0..40 { spawn { a.send(i); } }
             Task.join_all();
             let mut s: u64 = 0; for _i in 0..40 { s = s + b.recv(); } s
         }",
        ENGINES,
        "820",
    );
}

#[test]
fn a_message_that_never_comes_is_a_fault() {
    for body in [
        "let c = Channel<u64>.new(); c.recv()",
        "let a = Channel<u64>.new(); spawn { let _x = a.recv(); } Task.join_all(); 5",
        "let a = Channel<u64>.new(); let b = Channel<u64>.new(); spawn { b.send(a.recv()); } b.recv()",
    ] {
        faults(
            &format!("module m\nfn main() -> u64 {{ {body} }}"),
            "deadlock: every task waits",
        );
    }
    faults(
        "module m
         fn main() -> u64 {
           let a = Channel<u64>.new(); spawn { let x = a.recv(); assert(x == 2); }
           a.send(1); Task.join_all(); 5
         }",
        "assertion failed: (x == 2)",
    );
    // The end of `main` ends the tasks that still wait.
    runs(
        "module m
         fn main() -> u64 { let a = Channel<u64>.new(); spawn { let _x = a.recv(); } 5 }",
        &[&["run"]],
        "5",
    );
}

#[test]
fn a_deep_recursion_does_not_need_a_deep_stack() {
    for (body, value) in [
        ("rec(3000)", "3000"),
        // The arena stays the same when the calls go on in another thread.
        (
            "let b0 = Arena.freed_bytes(); let l0 = Mem.live_allocs(); let mut x: u64 = 0;
             arena { x = make(3000); }
             if Arena.freed_bytes() > b0 + 1000 && Mem.live_allocs() == l0 { x } else { 1 }",
            "3001",
        ),
    ] {
        let source = format!(
            "{REC}
             fn make(n: u64) -> u64 {{
               if n == 0 {{ let t = Tensor.fill(20, 20, 1.0); 1 }} else {{ make(n - 1) + 1 }}
             }}
             fn main() -> u64 {{ {body} }}"
        );
        runs(&source, ENGINES, value);
    }
    let source = format!("{REC}\ntest \"deep\" {{ assert(rec(3000) == 3000); }}");
    cli(&source, &["test"], 0);
}

#[test]
fn a_task_recurses_as_deep_as_the_main_program() {
    // With so many tasks, some of them run in another thread.
    for (body, value) in [
        (
            "for i in 0..40 { spawn { b.send(rec(20000 + i)); } }
             Task.join_all();
             let mut s: u64 = 0; for _i in 0..40 { s = s + b.recv(); }
             s",
            "800780",
        ),
        (
            "par_for i in 0..4096 { b.send(rec(20000 + i)); }
             let mut s: u64 = 0; for _i in 0..4096 { s = s + b.recv(); }
             s",
            "90306560",
        ),
        // The thread of a task takes part in the loop that the task starts.
        (
            "let c = Channel<u64>.new();
             for k in 0..12 { spawn { c.send(spread(b, k)); } }
             Task.join_all();
             let mut s: u64 = 0; for _i in 0..12 { s = s + c.recv(); }
             s * 100000 + b.len()",
            "481523449152",
        ),
    ] {
        // The interpreter stops before that, because the steps of a program are limited.
        runs(
            &format!(
                "{REC}
                 fn spread(b: Channel<u64>, k: u64) -> u64 {{
                     let v = [k, k + 1, k + 2]; let x = k * 7 + 1; let y = k * 11 + 2;
                     par_for i in 0..4096 {{ b.send(rec(50)); }}
                     x * 10000 + y * 100 + v.sum()
                 }}
                 fn main() -> u64 {{ let b = Channel<u64>.new(); {body} }}"
            ),
            &ENGINES[1..],
            value,
        );
    }
}

#[test]
fn join_all_waits_for_the_tasks_after_a_parallel_loop() {
    runs(
        "module m
         fn work(n: u64) -> u64 { let mut s: u64 = 0; for i in 0..n { s = (s * 31 + i) % 1000003; } s }
         fn main() -> u64 {
             let b = Channel<u64>.new(); let c = Channel<u64>.new();
             for k in 0..8 { spawn { c.send(work(3000000 + k)); } }
             par_for i in 0..4096 { b.send(i); }
             Task.join_all();
             c.len() * 10000 + b.len()
         }",
        // The interpreter stops before that, because the steps of a program are limited.
        &ENGINES[1..],
        "84096",
    );
}

/// On Linux, a thread that waits for the tasks runs some of them itself.
#[test]
fn a_task_does_not_use_the_arena_of_the_thread_that_waits() {
    for (wait, junk) in [
        // The functions can make their containers in an arena, because they are called in a loop.
        ("n = n + finish();", "n = n + fill();"),
        ("arena { Task.join_all(); }", "arena { n = n + fill(); }"),
    ] {
        runs(
            &format!(
                "module m
                 fn wait() -> u64 {{ Task.join_all(); 0 }}
                 fn finish() -> u64 {{ let v = [1, 2]; wait() + v.len() }}
                 fn fill() -> u64 {{ let v = [7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7]; v.len() }}
                 fn main() -> u64 {{
                     let c: Channel<Vec> = Channel.new(); let mut n = 0;
                     for r in 0..5 {{
                         for i in 0..100 {{ spawn {{ c.send([i, i + 1, i + 2]); }} }}
                         {wait} {junk}
                     }}
                     let mut s = 0; for i in 0..500 {{ let v: Vec = c.recv(); s = s + v.sum(); }}
                     s
                 }}"
            ),
            ENGINES,
            "75750",
        );
    }
}

#[test]
fn a_recursion_without_an_end_is_a_fault() {
    faults(
        "module m
         fn f(n: u64) -> u64 { f(n + 1) + 1 }
         fn main() -> u64 { f(0) }",
        "more than 10000 calls deep",
    );
}

#[test]
fn the_memory_counters_agree() {
    for (items, value) in [
        (
            "fn mk(n: u64) -> u64 {
               let mut v = Vec.new(); v.push(n);
               let mut m = Map<str, u64>.new(); m.set(\"a\", n);
               let c = Channel<u64>.new(); c.send(n);
               let t = Tensor.fill(2, 2, 1.0);
               let mut w = Vec<f64>.new(); w.push(1.5);
               v.len() + m.len() + w.len()
             }
             fn main() -> u64 {
               let l0 = Mem.live_allocs(); let f0 = Mem.freed_allocs(); let a = mk(3);
               (Mem.live_allocs() - l0) * 1000 + (Mem.freed_allocs() - f0) * 10 + a
             }",
            "53",
        ),
        (
            "struct S { v: Vec, m: Map<u64, u64> }
             fn mk(n: u64) -> S { let mut s = S { v: Vec.new(), m: Map.new() }; s.v.push(n); s }
             fn main() -> u64 {
               let l0 = Mem.live_allocs(); let a = mk(3); let b = mk(4);
               (Mem.live_allocs() - l0) * 10 + a.v.len() + b.v.len()
             }",
            "42",
        ),
        (
            "fn main() -> u64 {
               let l0 = Mem.live_allocs(); arena { let mut v = Vec.new(); v.push(3); }
               (Mem.live_allocs() - l0) * 10 + Mem.freed_allocs()
             }",
            "0",
        ),
        (
            "fn f(take v: Vec) -> u64 { v.len() }
             fn main() -> u64 {
               let l0 = Mem.live_allocs(); let mut v = Vec.new(); v.push(3); let a = f(take v);
               (Mem.live_allocs() - l0) * 100 + Mem.freed_allocs() * 10 + a
             }",
            "11",
        ),
    ] {
        runs(&format!("module m\n{items}"), ENGINES, value);
    }
}
