//! The interpreter runs tasks, deep calls and the memory counters like a native program.
use crate::engines;
use crate::support;
use engines::{ALL, ENGINES, runs};
use support::cli;

const REC: &str = "module m
fn rec(n: u64) -> u64 { if n == 0 { 0 } else { rec(n - 1) + 1 } }";

/// Runs `source`, which ends with a fault in the interpreter.
fn faults(source: &str, fault: &str) {
    let (out, err) = cli(source, &["run"], 1);
    let output = out + &err;
    assert!(output.contains(fault), "{source}\n{output}");
}

/// Runs `source`, which ends with a fault on every engine and never reports a value.
fn stops(source: &str, fault: &str, native_exit: i32) {
    for args in ALL {
        let exit = match *args {
            ["run", ..] => 1,
            _ => native_exit,
        };
        let (out, err) = cli(source, args, exit);
        let output = out + &err;
        assert!(output.contains(fault), "{args:?}: {source}\n{output}");
        assert!(
            !output.contains("[Axiom Native]"),
            "{args:?}: {source}\n{output}"
        );
    }
}

#[test]
fn the_examples_run_alike() {
    runs(
        include_str!("../examples/archive/v22_ssa_concurrent_ownership.ax"),
        ENGINES,
        "2722",
    );
    runs(
        include_str!("../examples/archive/v30_apex_singularity.ax"),
        ENGINES,
        "1037645",
    );
    // Its recursion is only fast in the form that the native backends find for it.
    faults(
        include_str!("../examples/archive/v14_zero_latency_jit.ax"),
        "more than 10000 calls deep",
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
             let mut s: u64 = 0; for _i in 0..3 { s += c.recv(); } s",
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
            &format!("{REC}\nfn main() -> u64 uses {{ Task }} {{ {body} }}"),
            ENGINES,
            value,
        );
    }
    runs(
        "module m
         fn work(n: u64, out: Channel) uses { Task } { spawn { out.send(n * n); } }
         fn main() -> u64 uses { Task } {
           let out = Channel<u64>.new(); for i in 0..10 { work(i, out); }
           Task.join_all(); let mut s: u64 = 0; for _i in 0..10 { s += out.recv(); } s
         }",
        ENGINES,
        "285",
    );
}

#[test]
fn a_spawn_can_be_in_the_tail_of_a_function() {
    runs(
        "module m
         fn go(k: u64, c: Channel<u64>) -> u64 uses { Task } { if k == 2 { spawn { c.send(5); } 1 } else { 0 } }
         fn main() -> u64 uses { Task } { let c = Channel<u64>.new(); go(2, c) + c.recv() }",
        ALL,
        "6",
    );
}

#[test]
fn a_spawn_can_be_in_the_block_of_any_expression() {
    for (body, value) in [
        (
            "let r = if k == 3 { spawn { c.send(k * 2); } 1 } else { 0 }; r + c.recv()",
            "7",
        ),
        (
            "id(if k == 3 { spawn { c.send(k * 2); } 1 } else { 0 }, c.recv())",
            "16",
        ),
        (
            "if k == 3 { spawn { c.send(k); } c.recv() } else { 0 }",
            "3",
        ),
        (
            "let mut v = [0, 0]; v[if k == 3 { spawn { c.send(k); } 1 } else { 0 }] = 7;
             v[1] + c.recv()",
            "10",
        ),
        (
            "let mut n: u64 = 0;
             while if n < 3 { spawn { c.send(n); } true } else { false } { n += 1; }
             c.recv() + c.recv() + c.recv()",
            "3",
        ),
    ] {
        runs(
            &format!(
                "module m
                 fn id(x: u64, y: u64) -> u64 {{ x * 10 + y }}
                 fn main() -> u64 uses {{ Task }} {{ let c = Channel<u64>.new(); let k = 3; {body} }}"
            ),
            ALL,
            value,
        );
    }
}

#[test]
fn a_task_gets_what_a_match_arm_binds_with_its_type() {
    for (key, arms, value) in [
        ("i64", "0 => 0, let x =>", "-8"),
        ("(i64, u64)", "(0, _) => 0, (let x, _) =>", "(-8, 1)"),
    ] {
        runs(
            &format!(
                "module m
                 fn go(k: {key}, c: Channel<i64>) -> u64 uses {{ Task }} {{
                     match k {{ {arms} if x < 0 {{ spawn {{ c.send(x / 2); }} 1 }} else {{ 0 }} }}
                 }}
                 fn main() -> u64 uses {{ Task }} {{
                     let c = Channel<i64>.new(); let r = go({value}, c);
                     if c.recv() == -4 {{ r }} else {{ 99 }}
                 }}"
            ),
            ALL,
            "1",
        );
    }
}

#[test]
fn a_task_gets_the_fields_that_a_struct_has_at_the_spawn() {
    runs(
        "module m
         struct S { a: u64, b: f64, c: bool, d: i64, e: u64, f: u64 }
         fn main() -> u64 uses { Task } {
             let c = Channel<u64>.new();
             let mut s = new S { a: 1, b: 2.5, c: true, d: -3, e: 4, f: 5 };
             let r = if s.c {
                 spawn { if s.b > 1.0 && s.d / 3 == -1 { c.send(s.a + s.e + s.f); } else { c.send(0); } }
                 1
             } else { 0 };
             s.a = 50; s.d = 9;
             r * 100 + c.recv()
         }",
        ALL,
        "110",
    );
}

#[test]
fn a_task_can_spawn_in_an_expression() {
    runs(
        "module m
         fn go(c: Channel<u64>, k: u64) -> u64 uses { Task } {
             if k > 0 {
                 spawn { let r = if k == 2 { spawn { c.send(k + 1); } 4 } else { 0 }; c.send(r); }
                 1
             } else { 0 }
         }
         fn main() -> u64 uses { Task } { let c = Channel<u64>.new(); go(c, 2) * 100 + c.recv() + c.recv() }",
        ALL,
        "107",
    );
}

#[test]
fn a_task_keeps_its_channel_alive_after_the_function_returns() {
    // One allocation is live when `go` has returned, and none when the task has ended.
    runs(
        "module m
         fn go(k: u64, gate: Channel<u64>, out: Channel<u64>) -> u64 uses { Task } {
             let c = Channel<u64>.new();
             if k == 2 { spawn { gate.recv(); c.send(k + 6); out.send(c.recv()); } 1 } else { 0 }
         }
         fn main() -> u64 uses { Task, Mem } {
             let gate = Channel<u64>.new(); let out = Channel<u64>.new();
             let l0 = Mem.live_allocs(); let r = go(2, gate, out); let held = Mem.live_allocs() - l0;
             gate.send(0); Task.join_all();
             r * 1000 + held * 100 + (Mem.live_allocs() - l0) * 10 + out.recv()
         }",
        ALL,
        "1108",
    );
}

#[test]
fn a_task_keeps_a_channel_alive_that_a_match_arm_binds() {
    let send = "spawn { gate.recv(); d.send(k + 6); out.send(d.recv()); }";
    for code in [
        "match c { let d => if k == 2 { SEND 1 } else { 0 } }",
        "match (k, c) { (0, _) => 0, (let n, let d) => if n == 2 { SEND 1 } else { 0 } }",
        "match (k, c) { (let n, let d) if n == 2 => if n > 0 { SEND 1 } else { 0 }, _ => 0 }",
        "match (new H { c, n: k }).c { let d => if k == 2 { SEND 1 } else { 0 } }",
        "match c { let e => match e { let d => if k == 2 { SEND 1 } else { 0 } } }",
        "match c { let e => if k == 2 { let d = e; SEND 1 } else { 0 } }",
        "match c { let d => if k == 2 { SEND return 1; } else { 0 } }",
        "match c { let d => if k == 2 { spawn { SEND } 1 } else { 0 } }",
    ] {
        let code = code.replace("SEND", send);
        // One allocation is live while the task waits, and none when it has ended.
        runs(
            &format!(
                "module m
                 struct H {{ c: Channel<u64>, n: u64 }}
                 fn go(k: u64, gate: Channel<u64>, out: Channel<u64>) -> u64 uses {{ Task }} {{
                     let c = Channel<u64>.new(); {code}
                 }}
                 fn main() -> u64 uses {{ Task, Mem }} {{
                     let gate = Channel<u64>.new(); let out = Channel<u64>.new();
                     let l0 = Mem.live_allocs(); let r = go(2, gate, out);
                     let held = Mem.live_allocs() - l0;
                     gate.send(0); Task.join_all();
                     r * 1000 + held * 100 + (Mem.live_allocs() - l0) * 10 + out.recv()
                 }}"
            ),
            ALL,
            "1108",
        );
    }
}

#[test]
fn a_task_gets_a_variable_of_every_type_that_the_compiler_can_find() {
    for (items, body, value) in [
        (
            "",
            "let c = Channel<u64>.new(); let mut m = Map<i64, u64>.with_capacity(4);
             m[-1] = 42; let x = m.get_or(-1, 0); spawn { c.send(x); } c.recv()",
            "42",
        ),
        (
            "",
            "let c = Channel<u64>.new(); let mut v: Vec<i64> = []; v.push(-8);
             for x in v { v[0] = -1; spawn { if x == -8 { c.send(1); } else { c.send(0); } } }
             c.recv()",
            "1",
        ),
        (
            "fn go(first: bool) -> u64 uses { Task } {
                 let x = if first { return 1; } else { return 2; }; spawn { let y = x; } 0
             }",
            "go(true) * 10 + go(false)",
            "12",
        ),
        // The bounds of the loop are i64, so `/` is signed.
        (
            "",
            "let c = Channel<i64>.new(); let mut m = Map<u64, i64>.with_capacity(4); m[0] = 0;
             let lo = -4 + m.get_or(0, 0); let hi = -3 + m.get_or(0, 0);
             for x in lo..hi { spawn { c.send(x / 2); } }
             if c.recv() == -2 { 1 } else { 0 }",
            "1",
        ),
    ] {
        let source = format!("module m\n{items}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        runs(&source, ALL, value);
    }
}

#[test]
fn a_loop_with_a_spawn_reads_the_elements_from_before_the_loop() {
    runs(
        "module m
         struct P { a: u64, b: u64 }
         fn main() -> u64 uses { Task } {
             let c = Channel<u64>.new(); let mut n: u64 = 0;
             let mut v: Vec<i64> = []; v.push(-8); v.push(-3);
             for x in v {
                 v[1] = 8; spawn { if x / 2 < 0 { c.send(1); } else { c.send(100); } } n += c.recv();
             }
             let mut ps: Vec<P> = []; ps.push(new P { a: 1, b: 2 });
             for p in ps {
                 ps[0] = new P { a: 9, b: 9 }; let b = p.b; spawn { c.send(b); } n += c.recv() * 10;
             }
             n * 100 + v.len() * 10 + ps.len()
         }",
        ALL,
        "2221",
    );
}

#[test]
fn a_spawn_in_a_server_block_can_take_a_vector_of_the_function() {
    for (block, body, value) in [
        (
            "if k == 2 { spawn { eat(take v, c); } 1 } else { 0 }",
            "for i in 0..50 { s += go(2, c) + c.recv() + go(3, c); }",
            "150",
        ),
        (
            "let w = mk(k); spawn { eat(take v, c); } w[0]",
            "for i in 0..200 { s += go(2, c) + c.recv(); }",
            "800",
        ),
    ] {
        runs(
            &format!(
                "module m
                 fn mk(n: u64) -> Vec<u64> {{ let mut v: Vec<u64> = []; v.push(n); v }}
                 fn eat(take v: Vec<u64>, c: Channel<u64>) uses {{ Task }} {{ c.send(v[0]); }}
                 @client fn go(k: u64, c: Channel<u64>) -> u64 uses {{ Net, Task }} {{ let v = mk(k); @server {{ {block} }} }}
                 fn main() -> u64 uses {{ Net, Task }} {{ let c = Channel<u64>.new(); let mut s: u64 = 0; {body} s }}"
            ),
            ALL,
            value,
        );
    }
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
    let _alone = RAW_CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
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

/// Outside a program, all threads of the process share the memory counters.
static RAW_CHANNELS: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Raw receives have no deadline. Keep the channel alive if a worker gets stuck.
fn check_channel_progress(check: fn()) {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let _alone = RAW_CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    let (done, completion) = channel();
    let worker = std::thread::spawn(move || {
        check();
        done.send(()).unwrap();
    });
    if let Err(RecvTimeoutError::Timeout) =
        completion.recv_timeout(std::time::Duration::from_secs(20))
    {
        panic!("channel operations did not finish");
    }
    worker.join().unwrap();
}

#[test]
fn channel_delivers_each_message_once_in_sender_order() {
    use axiom::jit_rt::{
        axiom_chan_drop, axiom_chan_len, axiom_chan_new, axiom_chan_recv, axiom_chan_send,
    };
    const N: usize = 50_000;
    check_channel_progress(|| {
        for round in 0..4 {
            let channel = unsafe { axiom_chan_new() } as usize;
            assert_ne!(channel, 0);
            let base = round * 4 * N;
            let mut seen = vec![false; 4 * N];
            std::thread::scope(|scope| {
                let mut receivers = Vec::new();
                for _ in 0..4 {
                    receivers.push(scope.spawn(move || {
                        (0..N)
                            .map(|_| unsafe { axiom_chan_recv(channel as *mut _) })
                            .collect::<Vec<_>>()
                    }));
                }
                for sender in 0..4 {
                    scope.spawn(move || {
                        for i in 0..N {
                            let id = base + sender * N + i;
                            unsafe { axiom_chan_send(channel as *mut _, id as u64) };
                        }
                    });
                }
                for receiver in receivers {
                    let mut last = [None; 4];
                    for id in receiver.join().unwrap() {
                        let index = id as usize - base;
                        assert!(!seen[index], "duplicate message {id}");
                        seen[index] = true;
                        let sender = index / N;
                        assert!(last[sender] < Some(id), "out of order message {id}");
                        last[sender] = Some(id);
                    }
                }
            });
            assert!(seen.iter().all(|&s| s));
            assert_eq!(unsafe { axiom_chan_len(channel as *mut _) }, 0);
            unsafe { axiom_chan_drop(channel as *mut _) };
        }
    });
}

#[test]
fn channel_can_refill_after_draining_a_large_backlog() {
    use axiom::jit_rt::{
        axiom_chan_drop, axiom_chan_len, axiom_chan_new, axiom_chan_recv, axiom_chan_send,
    };
    check_channel_progress(|| unsafe {
        let ch = axiom_chan_new();
        assert!(!ch.is_null());
        let mut first = 0;
        for count in [131_072, 1, 65_537, 4_094, 262_144] {
            for i in first..first + count {
                axiom_chan_send(ch, i);
            }
            for i in first..first + count {
                assert_eq!(axiom_chan_recv(ch), i);
            }
            assert_eq!(axiom_chan_len(ch), 0);
            first += count;
        }
        axiom_chan_drop(ch);
    });
}

#[test]
fn channel_drop_after_partial_and_complete_reads() {
    use axiom::jit_rt::{
        axiom_chan_drop, axiom_chan_len, axiom_chan_new, axiom_chan_recv, axiom_chan_send,
        axiom_mem_live_allocs,
    };
    check_channel_progress(|| unsafe {
        let base = axiom_mem_live_allocs();
        for (rounds, sent, read) in [(16, 32_000, 13_000), (1_000, 1, 1)] {
            for round in 0..rounds {
                let channel = axiom_chan_new();
                assert!(!channel.is_null());
                for i in 0..sent {
                    axiom_chan_send(channel, round * sent + i);
                }
                for i in 0..read {
                    assert_eq!(axiom_chan_recv(channel), round * sent + i);
                }
                assert_eq!(axiom_chan_len(channel), sent - read);
                axiom_chan_drop(channel);
                assert_eq!(axiom_mem_live_allocs(), base);
            }
        }
    });
}

/// More tasks wait than there are workers, and the last ones have to start all the same.
#[test]
fn waiting_tasks_do_not_keep_a_new_task_from_starting() {
    runs(
        "module m
         fn main() -> u64 uses { Task } {
             let a = Channel<u64>.new(); let b = Channel<u64>.new();
             for _i in 0..100 { spawn { b.send(a.recv() + 1); } }
             for i in 0..100 { spawn { a.send(i); } }
             Task.join_all();
             let mut s: u64 = 0; for _i in 0..100 { s += b.recv(); } s
         }",
        ALL,
        "5050",
    );
}

#[test]
fn a_task_can_join_the_tasks_that_it_started() {
    // The interpreter takes the caller for one of the tasks that it waits for.
    runs(
        "module m
         fn both(out: Channel<u64>) -> u64 uses { Task } {
             let c = Channel<u64>.new();
             for i in 0..4 { spawn { c.send(i + 1); } }
             Task.join_all();
             let n = c.len(); out.send(n); n
         }
         fn main() -> u64 uses { Task } {
             let out = Channel<u64>.new();
             for _i in 0..3 { spawn { let _n = both(out); } }
             Task.join_all();
             out.len() * 1000 + out.recv() * 100 + out.recv() * 10 + out.recv()
         }",
        &ALL[1..],
        "3444",
    );
}

#[test]
fn join_all_waits_for_the_tasks_that_a_parallel_loop_started() {
    // `main` allocates nothing before the loop. The interpreter has too few steps for the work.
    let source = "module m
        fn main() -> u64 uses { Console, Task } {
            par_for i in 0..4096 {
                if i % 256 == 255 {
                    spawn {
                        let mut n = i; for k in 0..1000000 { n = (n * 31 + k) % 1000003; }
                        if n < 1000003 { Console.print(\"done\"); }
                    }
                }
            }
            Task.join_all(); Console.print(\"joined\"); 5
        }";
    for args in &ALL[1..] {
        let (out, _) = cli(source, args, 0);
        let (before, after) = out.split_once("joined").unwrap();
        assert_eq!(before.matches("done").count(), 16, "{args:?}: {out}");
        assert!(!after.contains("done"), "{args:?}: {out}");
    }
}

#[test]
fn the_end_of_main_waits_for_the_tasks_that_run() {
    let task = |end: &str| {
        format!(
            "module m
             fn main() -> u64 uses {{ Console, Task }} {{
                 spawn {{
                     let mut n = 0; for k in 0..2000 {{ n = (n * 31 + k) % 1000003; }}
                     {end}
                 }}
                 5
             }}"
        )
    };
    for args in ALL {
        let (out, _) = cli(&task("Console.print(\"late\", n);"), args, 0);
        let line = out.find("late 689634\n");
        assert!(line.is_some() && line < out.rfind(" 5"), "{args:?}: {out}");
    }
    stops(&task("let v = [1]; let _x = v[n];"), "out of bounds", 102);
    stops(&task("assert(n == 0);"), "assertion failed", 102);
    // A task that waits for a message ends with `main`, and is not a fault.
    runs(
        "module m
         fn main() -> u64 uses { Task } { let a = Channel<u64>.new(); spawn { let _x = a.recv(); } 5 }",
        ALL,
        "5",
    );
}

#[test]
fn the_branches_of_a_parallel_block_run_at_the_same_time() {
    for branches in [
        "b.send(a.recv() + 1); a.send(41);",
        "a.send(41); b.send(a.recv() + 1);",
        // Each branch waits for the other one.
        "ask(a, b, c); answer(a, b);",
        "answer(a, b); ask(a, b, c);",
    ] {
        // The interpreter runs one branch after the other.
        runs(
            &format!(
                "module m
                 fn ask(a: Channel<u64>, b: Channel<u64>, c: Channel<u64>) uses {{ Task }} {{
                     a.send(20); let x = b.recv(); a.send(x + 1); c.send(b.recv());
                 }}
                 fn answer(a: Channel<u64>, b: Channel<u64>) uses {{ Task }} {{
                     b.send(a.recv() * 2); b.send(a.recv() + 1);
                 }}
                 fn main() -> u64 uses {{ Task }} {{
                     let a = Channel<u64>.new(); let b = Channel<u64>.new();
                     let c = Channel<u64>.new();
                     parallel {{ {branches} }}
                     if c.len() == 1 {{ c.recv() }} else {{ b.recv() }}
                 }}"
            ),
            &ALL[1..],
            "42",
        );
    }
}

#[test]
fn two_branches_can_grow_vectors_of_one_arena() {
    // The channels are used at the end, because a last use before the second count drops them.
    runs(
        "module m
         fn grow(mut v: Vec<u64>, first: u64, mine: Channel<u64>, other: Channel<u64>) uses { Task } {
             mine.send(1); let _go = other.recv();
             for i in 0..4000 { v.push(first + i); }
         }
         fn main() -> u64 uses { Task, Mem } {
             let c = Channel<u64>.new(); let d = Channel<u64>.new();
             let live = Mem.live_allocs(); let mut wrong = 0;
             for _r in 0..200 {
                 arena {
                     let mut a: Vec<u64> = []; let mut b: Vec<u64> = [];
                     parallel { grow(mut a, 100000, c, d); grow(mut b, 500000, d, c); }
                     for k in 0..4000 {
                         if a[k] != 100000 + k { wrong += 1; }
                         if b[k] != 500000 + k { wrong += 1; }
                     }
                 }
             }
             let same = Mem.live_allocs() == live;
             if same && c.len() + d.len() == 0 { wrong } else { 1000000 }
         }",
        // The interpreter runs one branch after the other.
        &ALL[1..],
        "0",
    );
}

#[test]
fn a_part_of_a_parallel_loop_can_wait_for_another_task() {
    for (functions, body, value) in [
        (
            "fn go(i: u64, c: Channel<u64>) uses { Task } {
                 spawn { c.send(work(100000 + i)); } Task.join_all();
             }",
            "par_for i in 0..2048 { if i % 128 == 0 { go(i, a); } } a.len()",
            "16",
        ),
        (
            "",
            "par_for i in 0..2048 {
                 if i == 0 { a.send(work(1000000)); }
                 if i == 2047 { wait(a, b); }
             }
             b.len()",
            "1",
        ),
        // The last part of the loop, which sends, has no iteration that waits.
        (
            "fn give(a: Channel<u64>) uses { Task } { for i in 0..64 { a.send(i); } }",
            "par_for i in 0..4096 {
                 if i < 2048 && i % 32 == 0 { wait(a, b); }
                 if i == 4095 { give(a); }
             }
             b.len()",
            "64",
        ),
    ] {
        // The interpreter runs the loop in order, and has too few steps for the work.
        runs(
            &format!(
                "module m
                 fn work(n: u64) -> u64 {{
                     let mut s = 1; for k in 0..n {{ s = (s *% 31 +% k) % 1000003; }} s
                 }}
                 fn wait(a: Channel<u64>, b: Channel<u64>) uses {{ Task }} {{ b.send(a.recv()); }}
                 {functions}
                 fn main() -> u64 uses {{ Task }} {{
                     let a = Channel<u64>.new(); let b = Channel<u64>.new(); {body}
                 }}"
            ),
            &ALL[1..],
            value,
        );
    }
}

#[test]
fn a_recursive_parallel_block_needs_no_thread_for_each_branch() {
    runs(
        "module m
         fn fib(n: u64, out: Channel<u64>) uses { Task } {
             if n < 2 { out.send(n); } else {
                 let c = Channel<u64>.new();
                 parallel { fib(n - 1, c); fib(n - 2, c); }
                 out.send(c.recv() + c.recv());
             }
         }
         fn main() -> u64 uses { Task } { let out = Channel<u64>.new(); fib(24, out); out.recv() }",
        &ALL[1..],
        "46368",
    );
}

#[test]
fn main_can_end_while_the_parts_of_a_task_wait() {
    for (count, task) in [
        (1, "par_for i in 0..4096 { c.send(a.recv() + 1); }"),
        (
            4,
            "par_for i in 0..1024 { if i % 64 == 0 { c.send(a.recv()); } }",
        ),
        (
            4,
            "parallel { c.send(a.recv()); a.send(c.recv()); c.send(a.recv()); }",
        ),
    ] {
        runs(
            &format!(
                "module m
                 fn main() -> u64 uses {{ Task }} {{
                     let a = Channel<u64>.new(); let c = Channel<u64>.new();
                     for _i in 0..{count} {{ spawn {{ {task} }} }}
                     5
                 }}"
            ),
            ALL,
            "5",
        );
    }
    let source = "module m
        fn first(a: Channel<u64>) uses { Console, Task } { Console.print(\"got\", a.recv()); }
        fn last(a: Channel<u64>) uses { Task } {
            let mut n = 1; for k in 0..20000000 { n = (n *% 31 +% k) % 1000003; }
            if n < 1000003 { a.send(7); }
        }
        fn go(a: Channel<u64>) uses { Console, Task } {
            par_for i in 0..4096 { if i == 0 { first(a); } if i == 4095 { last(a); } }
        }
        fn main() -> u64 uses { Console, Task } {
            let a = Channel<u64>.new(); spawn { go(a); } 5
        }";
    for args in &ALL[1..] {
        let (out, err) = cli(source, args, 0);
        let got: Vec<_> = out.lines().filter(|l| l.starts_with("got")).collect();
        assert_eq!(got, ["got 7"], "{args:?}: {out}{err}");
    }
}

#[test]
fn too_many_waiting_tasks_are_a_fault() {
    for body in [
        "for _i in 0..3000 { spawn { b.send(a.recv() + 1); } }
         for i in 0..3000 { spawn { a.send(i); } }
         Task.join_all();
         b.len()",
        "let r = HttpRouter.new(); r.route_fn(\"GET\", \"/\", page); let _port = r.serve(0);
         for _i in 0..1100 { spawn { hold(a, b); } }
         for i in 0..1100 { spawn { a.send(i); } }
         let mut s = 0; for _i in 0..1100 { s += b.recv(); }
         s",
    ] {
        let source = format!(
            "module m
             fn page(_p: str, _b: str) -> str {{ \"x\" }}
             fn hold(a: Channel<u64>, b: Channel<u64>) uses {{ Task }} {{ b.send(a.recv()); }}
             fn main() -> u64 uses {{ Net, Task }} {{
                 let a = Channel<u64>.new(); let b = Channel<u64>.new();
                 {body}
             }}"
        );
        // The interpreter needs no thread for a task that waits.
        for args in &ALL[1..] {
            let exit = if args.contains(&"--jit") { 1 } else { 102 };
            let (out, err) = cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains("too many tasks wait at the same time"),
                "{args:?}: {source}\n{out}{err}"
            );
        }
    }
}

#[test]
fn tasks_that_wait_for_a_reply_leave_their_threads_to_the_server() {
    runs(
        "module m
         fn answer(_p: str, _b: str) -> str uses { Task } {
             let c = Channel<u64>.new(); spawn { c.send(5); }
             if c.recv() == 5 { \"answer!\" } else { \"\" }
         }
         fn get(port: u64, out: Channel<u64>) uses { Net, Task } {
             let r = sanitize(Net.http_get(\"127.0.0.1\", port, \"/a\")); out.send(r.len());
         }
         fn main() -> u64 uses { Net, Task } {
             let out = Channel<u64>.new();
             let r = HttpRouter.new(); r.route_fn(\"GET\", \"/a\", answer);
             let port: u64 = r.serve(0);
             for _i in 0..40 { spawn { get(port, out); } }
             let mut s = 0; for _i in 0..40 { s += out.recv(); }
             s
         }",
        &ALL[1..],
        "280",
    );
}

#[test]
fn a_message_that_never_comes_is_a_fault() {
    for body in [
        "let c = Channel<u64>.new(); c.recv()",
        "let a = Channel<u64>.new(); spawn { let _x = a.recv(); } Task.join_all(); 5",
        "let a = Channel<u64>.new(); let b = Channel<u64>.new(); spawn { b.send(a.recv()); } b.recv()",
    ] {
        stops(
            &format!("module m\nfn main() -> u64 uses {{ Task }} {{ {body} }}"),
            "deadlock: every task waits",
            102,
        );
    }
    faults(
        "module m
         fn main() -> u64 uses { Task } {
           let a = Channel<u64>.new(); spawn { let x = a.recv(); assert(x == 2); }
           a.send(1); Task.join_all(); 5
         }",
        "assertion failed: (x == 2)",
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
             fn main() -> u64 uses {{ Mem }} {{ {body} }}"
        );
        runs(&source, ENGINES, value);
    }
    let source = format!("{REC}\ntest \"deep\" {{ assert(rec(3000) == 3000); }}");
    cli(&source, &["test"], 0);
}

#[test]
fn an_arena_can_follow_one_at_the_end_of_a_deep_recursion() {
    runs(
        "module m
         fn deep(n: u64) -> u64 {
             if n == 0 {
                 let mut s: u64 = 0; arena { let mut v: Vec<u64> = []; v.push(7); s = v[0]; }
                 return s;
             }
             1 + deep(n - 1)
         }
         fn main() -> u64 {
             let mut t: u64 = deep(1500);
             arena { let mut v: Vec<u64> = []; v.push(3); t += v[0]; }
             t
         }",
        ALL,
        "1510",
    );
}

#[test]
fn a_task_recurses_as_deep_as_the_main_program() {
    // With so many tasks, some of them run in another thread.
    for (body, value) in [
        (
            "for i in 0..40 { spawn { b.send(rec(20000 + i)); } }
             Task.join_all();
             let mut s: u64 = 0; for _i in 0..40 { s += b.recv(); }
             s",
            "800780",
        ),
        (
            "par_for i in 0..4096 { b.send(rec(20000 + i)); }
             let mut s: u64 = 0; for _i in 0..4096 { s += b.recv(); }
             s",
            "90306560",
        ),
        // The thread of a task takes part in the loop that the task starts.
        (
            "let c = Channel<u64>.new();
             for k in 0..12 { spawn { c.send(spread(b, k)); } }
             Task.join_all();
             let mut s: u64 = 0; for _i in 0..12 { s += c.recv(); }
             s * 100000 + b.len()",
            "481523449152",
        ),
    ] {
        // The interpreter stops before that, because the steps of a program are limited.
        runs(
            &format!(
                "{REC}
                 fn spread(b: Channel<u64>, k: u64) -> u64 uses {{ Task }} {{
                     let v = [k, k + 1, k + 2]; let x = k * 7 + 1; let y = k * 11 + 2;
                     par_for i in 0..4096 {{ b.send(rec(50)); }}
                     x * 10000 + y * 100 + v.wrapping_sum()
                 }}
                 fn main() -> u64 uses {{ Task }} {{ let b = Channel<u64>.new(); {body} }}"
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
         fn main() -> u64 uses { Task } {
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

/// In native code, a join still waits for every task of the program.
#[test]
fn a_task_joins_only_the_tasks_that_it_has_started() {
    for (source, value) in [
        (
            "module m
             fn twice(k: u64) -> u64 uses { Task } {
                 let c = Channel<u64>.new(); spawn { c.send(k * 2); } Task.join_all(); c.recv()
             }
             fn main() -> u64 uses { Task } {
                 let d = Channel<u64>.new(); spawn { d.send(twice(3)); } d.recv()
             }",
            "6",
        ),
        // The join waits for a task of a task, and not for the one behind the gate.
        (
            "module m
             fn main() -> u64 uses { Task } {
                 let c = Channel<u64>.new(); let d = Channel<u64>.new();
                 let gate = Channel<u64>.new(); let go = Channel<u64>.new();
                 spawn { gate.recv(); c.send(9); }
                 spawn {
                     spawn { spawn { go.recv(); c.send(5); } }
                     spawn { go.recv(); c.send(7); }
                     go.send(1); go.send(1);
                     Task.join_all();
                     d.send(c.len() * 100 + c.recv() + c.recv());
                 }
                 let r = d.recv(); gate.send(1); Task.join_all();
                 r * 10 + c.recv()
             }",
            "2129",
        ),
    ] {
        runs(source, &ENGINES[..1], value);
    }
}

const PARALLEL: &str = "module m
struct P { x: u64, y: u64 }
struct D { p: P, t: (u64, u64), v: Vec<u64> }
enum E { A { n: u64 }, B }
impl P { fn add(mut self, n: u64) { self.x += n; } fn sum(self) -> u64 { self.x + self.y } }
fn inc(mut x: u64) { x += 5; }
fn put(mut p: P, n: u64) { p.x = n; }";

#[test]
fn an_outer_variable_keeps_what_a_parallel_branch_gives_it() {
    for (body, value) in [
        (
            "let mut a = 0; let mut b = 0;
             parallel { for i in 0..10 { a += i; } for i in 0..10 { b += i * 2; } }
             a * 1000 + b",
            45090,
        ),
        (
            "let mut a: i64 = 0; let mut b = true;
             parallel { for i in 0..3 { a -= 5; } if b { b = false; } }
             if a == -15 && !b { 42 } else { 0 }",
            42,
        ),
        // Only a loop with more than 1024 turns is split.
        (
            "let mut a = 0; let mut b = 0;
             parallel {
                 par_for i in 0..3000 reduce(+: a) { a += i; }
                 par_for i in 0..10 reduce(+: b) { b += i * 2; }
             }
             a * 1000 + b",
            4498500090,
        ),
        (
            "let mut a = 1; let mut b = 0;
             for k in 0..5 { parallel { if k < 9 { a *= 2; } if k < 9 { b += k; } } }
             a * 100 + b",
            3210,
        ),
        // The condition of the loop reads what a branch sets.
        (
            "let mut a = 0; let mut b = 0;
             while a < 10 { parallel { if b < 99 { b += 2; } if a < 50 { a += 1; } } }
             a * 100 + b",
            1020,
        ),
        (
            "let mut a = 0; let mut b = 0; let mut c = 0;
             parallel {
                 parallel { if a == 0 { a = 1; } if b == 0 { b = 2; } }
                 if c == 0 { c = 3; }
             }
             a * 100 + b * 10 + c",
            123,
        ),
        (
            "let mut a = 0.5; let mut b = \"b\";
             parallel { if a < 1.0 { a = 2.25; } if b == \"b\" { b = f\"{b}cd\"; } }
             if a == 2.25 && b == \"bcd\" { 42 } else { 0 }",
            42,
        ),
        (
            "let mut a = 0; let mut b = 1; parallel { inc(mut a); inc(mut b); } a * 100 + b",
            506,
        ),
        (
            "let mut p = new P { x: 1, y: 2 }; let mut q = new P { x: 3, y: 4 };
             parallel { if p.x == 1 { p = new P { x: 7, y: 8 }; } for i in 0..3 { q.y += 1; } }
             p.x * 1000 + p.y * 100 + q.x * 10 + q.y",
            7837,
        ),
        (
            "let mut p = new P { x: 1, y: 2 }; let mut q = new P { x: 3, y: 4 };
             parallel { inc(mut p.y); q.add(6); }
             p.x * 1000 + p.y * 100 + q.x * 10 + q.y",
            1794,
        ),
        (
            "let k = 1; let mut a: Option<u64> = None; let mut b: E = new E.A { n: 2 };
             parallel { if k == 1 { a = Some(7); } if k == 1 { b = E.B; } }
             let x = match a { Some(n) => n, None => 0 };
             let y = match b { E.A as s => s.n, E.B => 5 };
             x * 10 + y",
            75,
        ),
        (
            "let mut n = 0;
             for r in 0..50 { arena {
                 let mut a = [1]; let mut b = [2];
                 parallel { if a.len() == 1 { a = [r, 2, 3]; } if b.len() == 1 { b = [1, r]; } }
                 let other = [9, 9, 9, 9];
                 n += a.wrapping_sum() + b.wrapping_sum() + other.len();
             } }
             n",
            2950,
        ),
        // The block is itself in a worker.
        (
            "let mut s = 0;
             par_for i in 0..1500 reduce(+: s) {
                 let mut a = 0; let mut b = 0;
                 parallel { if i < 9999 { a = i; } if i < 9999 { b = 1; } }
                 s += a + b;
             }
             s",
            1125750,
        ),
        // The loop adds nothing.
        (
            "let mut t = 5; let mut y = 1;
             parallel { par_for i in 0..10 reduce(+: t) {} y = 2; }
             t + y",
            7,
        ),
        // The function has a value that is not a number.
        (
            "let p = new P { x: 1, y: 2 }; let mut a = 0; let mut b = 0;
             parallel { a = 5; b = 6; }
             a * 100 + b * 10 + p.x",
            561,
        ),
    ] {
        let source = format!("{PARALLEL}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        engines::agree(&source, value);
    }

    let each = |text: fn(u64) -> String| (0..20).map(text).collect::<String>();
    let source = format!(
        "module m fn main() -> u64 uses {{ Task }} {{ {} parallel {{ {} }} 0 {} }}",
        each(|i| format!("let mut v{i} = {i}; ")),
        each(|i| format!("if v{i} < 99 {{ v{i} = v{i} * 2 + 1; }} ")),
        each(|i| format!("+ v{i} * {} ", i + 1)),
    );
    engines::agree(&source, 5530);
}

#[test]
fn branches_that_change_the_same_container_run_one_after_another() {
    // Each program has 20 blocks with 3000 changes in each of two branches.
    for (start, first, second, end, value) in [
        (
            "let mut b = new Bag { v: [] };",
            "b.v.push(i);",
            "b.v.push(i);",
            "b.v.len()",
            120000,
        ),
        (
            "let mut o = new Outer { b: new Bag { v: [] } };",
            "o.b.v.push(i);",
            "o.b.v.push(i);",
            "o.b.v.len()",
            120000,
        ),
        (
            "let mut t: (Vec<u64>, u64) = ([], 1);",
            "t.0.push(i);",
            "t.0.push(i);",
            "t.0.len()",
            120000,
        ),
        (
            "let mut s = StrBuf.new();",
            "s.push_str(\"ab\");",
            "s.push_str(\"c\");",
            "s.len()",
            180000,
        ),
        (
            "let mut b = new Bag { v: [] };",
            "b.add(i);",
            "b.add(i);",
            "b.v.len()",
            120000,
        ),
        // The second branch reads what the first one has added.
        (
            "let mut b = new Bag { v: [] }; let mut n = 0;",
            "b.v.push(i);",
            "n += b.v.len();",
            "n",
            1890000000,
        ),
    ] {
        let source = format!(
            "module m
             struct Bag {{ v: Vec<u64> }}
             struct Outer {{ b: Bag }}
             impl Bag {{ fn add(mut self, x: u64) {{ self.v.push(x); }} }}
             fn main() -> u64 uses {{ Task }} {{
                 {start}
                 for k in 0..20 {{
                     parallel {{
                         for i in 0..3000 {{ {first} }}
                         for i in 0..3000 {{ {second} }}
                     }}
                 }}
                 {end}
             }}"
        );
        engines::agree(&source, value);
    }
}

/// On the engines of `--jit` and `--fast`, the branches of these programs still wait forever.
#[test]
fn a_branch_waits_for_a_message_of_another_branch() {
    const LLVM: &[&str] = ALL[ALL.len() - 1];
    for (body, value) in [
        (
            "parallel { d.send(c.recv() + 1); c.send(6); } d.recv()",
            "7",
        ),
        ("parallel { pass(c, d); six(c); } d.recv()", "7"),
        // Each one waits for the next one.
        (
            "let e = Channel<u64>.new();
             parallel { e.send(d.recv() * 2); pass(c, d); c.send(6); }
             e.recv()",
            "14",
        ),
        (
            "parallel { parallel { pass(c, d); if d.len() > 9 { d.recv(); } } c.send(6); } d.recv()",
            "7",
        ),
        (
            "let mut s = 0;
             parallel {
                 for i in 0..5 { d.send(c.recv() * 2); }
                 for i in 0..5 { c.send(i); s = s * 10 + d.recv(); }
             }
             s",
            "2468",
        ),
    ] {
        runs(&talk(body), &[ENGINES[0], LLVM], value);
    }
    // The join waits for the task of its branch, and not for the other branch.
    let join = "parallel {
            pass(c, d);
            if c.len() == 0 { spawn { d.send(5); } Task.join_all(); c.send(d.len()); }
        }
        d.recv() * 10 + d.recv()";
    runs(&talk(join), &ENGINES[..1], "52");
}

#[test]
fn a_spawn_in_parallel_can_wait_for_a_message_after_the_block() {
    // Only join_all waits for the spawned task. Check the reply before recv can wait for it.
    runs(
        &talk(
            "let mut signal = 0;
             parallel {
                 spawn { pass(c, d); }
                 signal = 41;
             }
             c.send(signal);
             Task.join_all();
             if d.len() == 1 { d.recv() } else { 0 }",
        ),
        ALL,
        "42",
    );
}

fn talk(body: &str) -> String {
    format!(
        "module m
         fn pass(from: Channel<u64>, to: Channel<u64>) uses {{ Task }} {{ to.send(from.recv() + 1); }}
         fn six(to: Channel<u64>) uses {{ Task }} {{ to.send(6); }}
         fn main() -> u64 uses {{ Task }} {{
             let c = Channel<u64>.new(); let d = Channel<u64>.new(); {body}
         }}"
    )
}

#[test]
fn a_fault_in_a_branch_ends_the_program() {
    faults(
        &talk("parallel { d.send(c.recv()); c.send(d.recv()); } 1"),
        "deadlock: every task waits",
    );
    // The first branch waits when the second one faults.
    faults(
        &talk(
            "let v = [1]; let mut a = 0;
             parallel { pass(c, d); for i in 0..3 { a += v[i]; } }
             a",
        ),
        "Vec index 1 out of bounds",
    );
}

#[test]
fn a_parallel_block_runs_often_and_deep() {
    for (body, value) in [
        (
            "let mut a = 0; let mut b = 0;
             for i in 0..3000 { parallel { if i < 9999 { a += 1; } if i < 9999 { b += 2; } } }
             a * 10 + b",
            36000,
        ),
        ("fib(15)", 610),
        ("down(300)", 300),
    ] {
        let source = format!("{DEEP}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        engines::agree(&source, value);
    }
    // A branch counts the calls around its block, so these few blocks are too deep.
    faults(
        &format!("{DEEP}\nfn main() -> u64 uses {{ Task }} {{ calls(9800) }}"),
        "more than 10000 calls deep",
    );
    runs(
        "module m
         fn main() -> u64 uses { Task } {
             let c = Channel<u64>.new();
             parallel { spawn { c.send(4); } c.send(5); }
             c.recv() + c.recv()
         }",
        ALL,
        "9",
    );
    // The task gets its share of the channel before it can drop it.
    runs(
        "module m
         fn main() -> u64 uses { Task } {
             let mut s = 0;
             for i in 0..500 {
                 let c = Channel<u64>.new();
                 parallel { spawn { c.send(i); } }
                 s += c.recv();
             }
             s
         }",
        ALL,
        "124750",
    );
    // The fields of a struct get their values in order.
    runs(
        "module m
         struct P { x: u64, y: u64 }
         fn late(c: Channel<u64>) -> u64 uses { Task } {
             let mut h = c.len();
             for i in 0..3000 { h = (h ^ i) *% 6364136223846793005; }
             if h == 1 { 0 } else { c.recv() }
         }
         fn main() -> u64 uses { Task } {
             let c = Channel<u64>.new(); let mut v: Vec<P> = []; let mut s = 0;
             for i in 0..50 {
                 c.send(1); c.send(2);
                 parallel { v.push(new P { x: late(c), y: c.recv() }); }
                 s += v[i].x * 10 + v[i].y;
             }
             s
         }",
        ALL,
        "600",
    );
}

const DEEP: &str = "module m
fn fib(n: u64) -> u64 uses { Task } {
    if n < 2 { return n; }
    let mut a = 0; let mut b = 0;
    parallel { a = fib(n - 1); b = fib(n - 2); }
    a + b
}
fn down(n: u64) -> u64 uses { Task } {
    if n == 0 { return 0; }
    let mut a = 0; let mut b = 0;
    parallel { a = down(n - 1); b = 1; }
    a + b
}
fn calls(n: u64) -> u64 uses { Task } { if n == 0 { down(300) } else { calls(n - 1) + 1 } }";

#[test]
fn a_parallel_body_reads_every_kind_of_value_of_its_parent() {
    for (body, value) in [
        (
            "let d = new D { p: new P { x: 1, y: 2 }, t: (3, 4), v: [1, 2] }; let mut s = 0;
             par_for i in 0..1500 reduce(+: s) {
                 let (a, b) = d.t; s += d.p.x + d.p.y + a + b + d.v.len();
             }
             s",
            18000,
        ),
        (
            "let t = (3, 4); let e: E = new E.A { n: 4 }; let mut s = 0;
             par_for i in 0..1500 reduce(+: s) {
                 let (a, b) = t; s += a * b + match e { E.A as v => v.n, E.B => 0 };
             }
             s",
            24000,
        ),
        (
            "let p = new P { x: 3, y: 4 }; let o: Option<u64> = Some(5); let mut s = 0;
             par_for i in 0..1500 reduce(+: s) { s += p.sum() + match o { Some(n) => n, None => 0 }; }
             s",
            18000,
        ),
        // Each loop sees the value of its time.
        (
            "let mut p = new P { x: 0, y: 4 }; let mut s = 0;
             for k in 0..2 { p.x = k; par_for i in 0..1100 reduce(+: s) { s += p.x * 10 + p.y; } }
             s",
            19800,
        ),
        (
            "let p = new P { x: 3, y: 4 }; let t = (6, 7);
             let e: E = new E.A { n: 4 }; let o: Option<u64> = Some(5);
             let k = 1; let mut a = 0; let mut b = 0; let mut c = 0; let mut d = 0;
             parallel {
                 if k == 1 { a = p.x + p.y; }
                 if k == 1 { b = match e { E.A as v => v.n, E.B => 0 }; }
                 if k == 1 { c = match o { Some(n) => n, None => 0 }; }
                 if k == 1 { let (x, y) = t; d = x + y; }
             }
             a * 10000 + b * 1000 + c * 100 + d",
            74513,
        ),
    ] {
        let source = format!("{PARALLEL}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        engines::agree(&source, value);
    }
}

#[test]
fn the_value_at_the_end_of_a_parallel_block_runs() {
    for (body, value) in [
        (
            "let mut a = 0; let mut b = 0; let mut p = new P { x: 1, y: 2 };
             parallel { if a == 0 { a = 5; } if b == 0 { b = 6; } put(mut p, 30) }
             a * 1000 + b * 100 + p.x * 10 + p.y",
            5902,
        ),
        (
            "let mut a = 0; let mut p = new P { x: 1, y: 2 };
             parallel { a = 5; put(mut p, 30) }
             a * 1000 + p.x * 10 + p.y",
            5302,
        ),
        // It runs after the `let` that it reads, and the outer `n` stays as it is.
        (
            "let n = 1; let mut a = 0; let mut p = new P { x: 1, y: 2 };
             parallel { let n = 30; if a == 0 { a = 4; } put(mut p, n) }
             a * 10000 + p.x * 100 + n",
            43001,
        ),
    ] {
        let source = format!("{PARALLEL}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        engines::agree(&source, value);
    }
    runs(
        "module m fn main() -> u64 uses { Task } {
             let c = Channel<u64>.new(); parallel { c.send(1); c.send(2); c.send(4) } c.len()
         }",
        engines::ALL,
        "3",
    );
}

const CHANNELS: &str = "module m
struct P { x: u64, y: u64 }
fn got(c: Channel<u64>) -> u64 uses { Task } { c.recv() + 1 }
fn give(c: Channel<u64>, n: u64) -> u64 uses { Task } { c.send(n); n }
fn sum(v: Vec<u64>) -> u64 { let mut s = 0; for x in v { s += x; } s }";

/// The other engines run the branches in order, and there the first one waits without an end.
#[test]
fn each_let_of_a_parallel_block_is_a_branch_on_llvm() {
    for (branches, value) in [
        ("let a = d.send(got(c)); let b = give(c, i);", "1275"),
        // Each branch waits for the next one.
        (
            "let p = new P { x: give(d, got(c)), y: i };
             let v: Vec<u64> = [got(e), give(c, i)];
             let b = give(e, i);",
            "1275",
        ),
    ] {
        let source = format!(
            "{CHANNELS}
             fn main() -> u64 uses {{ Task }} {{
                 let c = Channel<u64>.new(); let d = Channel<u64>.new(); let e = Channel<u64>.new();
                 let mut s = 0;
                 for i in 0..50 {{ parallel {{ {branches} }} s += d.recv(); }}
                 s
             }}"
        );
        runs(&source, &ALL[ALL.len() - 1..], value);
    }
}

#[test]
fn a_let_in_a_parallel_block_keeps_its_effects_and_its_value() {
    let sends = format!(
        "{CHANNELS}
         fn main() -> u64 uses {{ Task }} {{
             let c = Channel<u64>.new(); let d = Channel<u64>.new();
             let e = Channel<u64>.new(); let f = Channel<u64>.new();
             let mut s = 0;
             for i in 0..50 {{
                 parallel {{
                     let a = give(c, i);
                     let p = new P {{ x: give(d, i * 2), y: i }};
                     let v: Vec<u64> = [give(e, i * 3), i, give(e, 7)];
                     let b = f.send(sum([i, i + 1, i + 2]));
                 }}
                 s += c.recv() * 1000000 + d.recv() * 10000 + e.recv() * e.recv() + f.recv();
             }}
             s + c.len() + d.len() + e.len() + f.len()
         }}"
    );
    runs(&sends, ALL, "1249529550");
    // The value at the end of the block reads them, and the outer names keep their values.
    let values = "module m
         struct P { x: u64, y: u64 }
         fn made(k: u64) -> Vec<u64> { [k, k * 2, k * 3] }
         fn put(mut p: P, n: u64) { p.x = n; }
         fn main() -> u64 uses { Task } {
             let k = 3; let p = new P { x: 9, y: 8 }; let v: Vec<u64> = [1];
             let mut out = new P { x: 0, y: 4 }; let mut n = 0;
             parallel {
                 let p = new P { x: k, y: k + 1 };
                 let v = made(k);
                 for i in 0..5 { n += i; }
                 put(mut out, p.x * 100 + p.y * 10 + v[2])
             }
             out.x * 100000 + out.y * 10000 + n * 100 + p.x * 10 + v.len()
         }";
    engines::agree(values, 34941091);
}

#[test]
fn a_parallel_block_can_end_the_function_or_the_loop_around_it() {
    for (body, main, value) in [
        (
            "parallel { if k > 2 { return 5; } if k > 100 { return 6; } } 9",
            "f(3) * 10 + f(1)",
            59,
        ),
        (
            "let mut a = 0; parallel { if k > 5 { return 99; } a = 4; } a",
            "f(6) * 10 + f(1)",
            994,
        ),
        (
            "let mut b = 0;
             parallel { for i in 0..9 { if i == k { return i + 20; } } if b == 0 { b = 3; } }
             b",
            "f(4) * 10 + f(50)",
            243,
        ),
        (
            "let mut b = 0; let mut c = 0;
             parallel {
                 parallel { if k == 4 { return 24; } if c == 0 { c = 2; } }
                 if b == 0 { b = 1; }
             }
             b + c",
            "f(4) * 10 + f(50)",
            243,
        ),
    ] {
        let source = format!(
            "module m
             fn f(k: u64) -> u64 uses {{ Task }} {{ {body} }}
             fn main() -> u64 uses {{ Task }} {{ {main} }}"
        );
        engines::agree(&source, value);
    }

    for (exit, value) in [("break", 84), ("continue", 189)] {
        let source = format!(
            "module m
             fn main() -> u64 uses {{ Task }} {{
                 let mut a = 0; let mut b = 0;
                 for i in 0..10 {{
                     parallel {{ if i == 4 {{ {exit}; }} if i < 99 {{ a += 2; }} }}
                     b += 1;
                 }}
                 a * 10 + b
             }}"
        );
        engines::agree(&source, value);
    }

    let source = format!(
        "{PARALLEL}
         fn point(k: u64) -> P uses {{ Task }} {{
             let mut b = 0;
             parallel {{ if k == 4 {{ return new P {{ x: 3, y: k }}; }} if b == 0 {{ b = 1; }} }}
             new P {{ x: 1, y: b }}
         }}
         fn text(k: u64) -> str uses {{ Task }} {{
             let mut b = 0; parallel {{ if k == 4 {{ return \"four\"; }} if b == 0 {{ b = 1; }} }} \"no\"
         }}
         fn main() -> u64 uses {{ Task }} {{
             let p = point(4); let q = point(2);
             (p.x * 1000 + p.y * 100 + q.x * 10 + q.y) * 100 + text(4).len() * 10 + text(2).len()
         }}"
    );
    engines::agree(&source, 341142);
}

#[test]
fn a_return_in_a_par_for_ends_the_turn() {
    for (body, value) in [
        (
            "par_for i in 0..4004 reduce(+: n) { if i % 4 == 0 { return; } n += 1; } n",
            3003,
        ),
        (
            "par_for i in 0..1500 reduce(+: n) { n += if i % 4 == 0 { return; } else { 1 }; } n",
            1125,
        ),
        (
            "par_for i in 0..1100 reduce(+: n) {
                 let mut k = 0;
                 while true { k += 1; if i % 4 == 0 { return; } if k == 2 { break; } }
                 n += k;
             }
             n",
            1650,
        ),
        (
            "par_for i in 0..1500 reduce(+: n) {
                 arena {
                     let v = [i, 2];
                     arena { let w = [1]; if i % 4 == 0 { let ignored = v.len() + w.len(); return; } }
                     n += v.len();
                 }
             }
             n",
            2250,
        ),
        (
            "par_for i in 0..1100 reduce(+: n) {
                 par_for j in 0..4 reduce(+: n) { if j == 1 { return; } n += 1; }
                 if i % 2 == 0 { return; }
                 n += 10;
             }
             n",
            8800,
        ),
        (
            "par_for i in 0..1100 reduce(+: n) {
                 let mut a = 0; let mut b = 0;
                 parallel { if i < 9999 { a = 1; } if i < 9999 { b = 2; } }
                 if i % 4 == 0 { return; }
                 n += a + b;
             }
             n",
            2475,
        ),
        (
            "par_for i in 0..1100 reduce(+: n) {
                 let mut b = 0;
                 parallel { if i % 4 == 0 { return; } if i < 9999 { b = 2; } }
                 n += b;
             }
             n",
            1650,
        ),
        // The branch goes on after its loop, and the function after the block.
        (
            "let mut k = 0;
             parallel {
                 par_for i in 0..1500 reduce(+: n) { if i % 4 == 0 { return; } n += 1; }
                 if k == 0 { k = 5; }
             }
             n * 10 + k",
            11255,
        ),
    ] {
        let source =
            format!("module m fn main() -> u64 uses {{ Task }} {{ let mut n = 0; {body} }}");
        engines::agree(&source, value);
    }
}

#[test]
fn a_return_without_a_value_in_a_par_for_ends_only_the_turn() {
    for (body, printed) in [
        (
            "par_for i in 0..n reduce(+: t) { if i == 2 { return; } t += i; }
             Console.print(t);",
            "8",
        ),
        (
            "par_for i in 0..100 reduce(+: t) {
                 for j in 0..5 { if j == i % 7 { return; } t += 1; }
                 arena { let v = [i, i]; if v[0] % 2 == 0 { return; } t += 10; }
                 t += 100;
             }
             Console.print(t);",
            "1821",
        ),
        (
            "let mut k = 0;
             while k < 3 { par_for i in 0..n reduce(+: t) { if i == 2 { return; } t += i; } k += 1; }
             Console.print(t + 1000);",
            "1024",
        ),
    ] {
        let source = format!(
            "module m
             fn w(n: u64) uses {{ Task, Console }} {{ let mut t = 0; {body} }}
             fn main() -> u64 uses {{ Task, Console }} {{ w(5); 42 }}"
        );
        for args in ALL {
            let (out, _) = cli(&source, args, 0);
            assert!(
                out.lines().any(|line| line == printed) && out.trim_end().ends_with(" 42"),
                "{args:?}: {source}\n{out}"
            );
        }
    }
}

/// On Linux, a thread that waits for the tasks runs some of them itself.
#[test]
fn a_task_does_not_use_the_arena_of_the_thread_that_waits() {
    for (wait, junk) in [
        // The functions can make their containers in an arena, because they are called in a loop.
        ("n += finish();", "n += fill();"),
        ("arena { Task.join_all(); }", "arena { n += fill(); }"),
    ] {
        runs(
            &format!(
                "module m
                 fn wait() -> u64 uses {{ Task }} {{ Task.join_all(); 0 }}
                 fn finish() -> u64 uses {{ Task }} {{ let v = [1, 2]; wait() + v.len() }}
                 fn fill() -> u64 {{ let v = [7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7]; v.len() }}
                 fn main() -> u64 uses {{ Task }} {{
                     let c: Channel<Vec<u64>> = Channel.new(); let mut n = 0;
                     for r in 0..5 {{
                         for i in 0..100 {{ spawn {{ c.send([i, i + 1, i + 2]); }} }}
                         {wait} {junk}
                     }}
                     let mut s = 0; for i in 0..500 {{ let v: Vec<u64> = c.recv(); s += v.wrapping_sum(); }}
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
    for (items, uses, body) in [
        ("fn f(n: u64) -> u64 { f(n + 1) + 1 }", "", "f(0)"),
        // The stack can also end in the runtime, which allocates here.
        (
            "fn f(n: u64) -> u64 { let v = [n, n + 1]; f(v[1]) + v[0] }",
            "uses { Console }",
            "Console.print(\"first\"); f(0)",
        ),
        // Each thread has a stack.
        (
            "fn f(n: u64) -> u64 { f(n + 1) + 1 }",
            "uses { Task }",
            "let c = Channel<u64>.new();
             for i in 0..8 { spawn { c.send(f(i)); } }
             c.recv()",
        ),
    ] {
        let source = format!("module m\n{items}\nfn main() -> u64 {uses} {{ {body} }}");
        for args in &ALL[1..] {
            let (status, out, err) = support::outcome(&source, &[], args);
            // A JIT invocation that ends in the runtime takes the tool with it.
            let as_expected = match status.code() {
                Some(1) => args[0] == "run",
                code => code == Some(102),
            };
            let output = out + &err;
            assert!(as_expected, "{args:?}: {source}\n{status}\n{output}");
            let fault = "the calls are too deep for the stack";
            assert!(output.contains(fault), "{args:?}: {source}\n{output}");
            let printed = output.contains("first\n");
            assert_eq!(printed, body.contains("first"), "{args:?}: {output}");
        }
    }
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn a_tool_goes_on_after_a_recursion_without_an_end() {
    use axiom::codegen_arm64::JitValue;
    use axiom::codegen_x86_64::jit_run_native_entry;

    let module = axiom::parser::parse_module(
        "module m
         fn f(n: u64) -> u64 { f(n + 1) + 1 }
         fn deep() -> u64 { f(0) }
         fn main() -> u64 { 42 }",
    )
    .unwrap();
    for _ in 0..3 {
        let err = jit_run_native_entry(&module, "deep").unwrap_err();
        assert_eq!(err.to_string(), "the calls are too deep for the stack");
        let result = jit_run_native_entry(&module, "main").unwrap();
        assert_eq!(result.value, JitValue::U64(42));
    }
}

#[test]
fn the_memory_counters_agree() {
    for (items, value) in [
        (
            "fn mk(n: u64) -> u64 uses { Task } {
               let mut v: Vec<u64> = []; v.push(n);
               let mut m = Map<str, u64>.new(); m[\"a\"] = n;
               let c = Channel<u64>.new(); c.send(n);
               let t = Tensor.fill(2, 2, 1.0);
               let mut w: Vec<f64> = []; w.push(1.5);
               v.len() + m.len() + w.len()
             }
             fn main() -> u64 uses { Task, Mem } {
               let l0 = Mem.live_allocs(); let f0 = Mem.freed_allocs(); let a = mk(3);
               (Mem.live_allocs() - l0) * 1000 + (Mem.freed_allocs() - f0) * 10 + a
             }",
            "53",
        ),
        (
            "struct S { v: Vec<u64>, m: Map<u64, u64> }
             fn mk(n: u64) -> S { let mut s = new S { v: [], m: Map<u64, u64>.new() }; s.v.push(n); s }
             fn main() -> u64 uses { Mem } {
               let l0 = Mem.live_allocs(); let a = mk(3); let b = mk(4);
               (Mem.live_allocs() - l0) * 10 + a.v.len() + b.v.len()
             }",
            "42",
        ),
        (
            "fn main() -> u64 uses { Mem } {
               let l0 = Mem.live_allocs(); arena { let mut v: Vec<u64> = []; v.push(3); }
               (Mem.live_allocs() - l0) * 10 + Mem.freed_allocs()
             }",
            "0",
        ),
        (
            "fn f(take v: Vec<u64>) -> u64 { v.len() }
             fn main() -> u64 uses { Mem } {
               let l0 = Mem.live_allocs(); let mut v: Vec<u64> = []; v.push(3); let a = f(take v);
               (Mem.live_allocs() - l0) * 100 + Mem.freed_allocs() * 10 + a
             }",
            "11",
        ),
    ] {
        runs(&format!("module m\n{items}"), ENGINES, value);
    }
}
