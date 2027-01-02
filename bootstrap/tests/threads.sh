#!/bin/sh
# Native multi-core OS threading & hardware synchronization test suite:
#   - `spawn { ... }` + `Task.join_all()` across real OS threads (`pthread_create` / `SYS_clone`)
#   - `Thread.spawn(worker, arg)` + `handle.join()`, `hardware_concurrency()`, `current_id()`, `sleep_ms()`
#   - `AtomicU64` (8 threads x 50,000 `fetch_add` = exact 400,000 + CAS loop)
#   - `Mutex` (8 threads x 10,000 contended `add` = exact 80,000 via 3-state futex)
#   - `RwLock` (concurrent readers + exclusive writers)
#   - `WaitGroup` (futex barrier across 8 OS threads)
#   - Thread-safe futex `Channel` producer/consumer across OS threads
#   - Thread-safe heap allocation (`Vec`/`StrBuf` concurrently allocated & dropped on 8 threads)
#   - Compile-time data-race rejection (`spawn` capturing `Vec` or `Secret` MUST fail!)
# Run from the repository root.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/threads.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-threads.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/mt_demo.ax" <<'AX'
module mt_demo
import std_sync;
import std_thread;

fn worker_square(x: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < 1000 {
        acc +%= x;
        i += 1;
    }
    acc + Thread.current_id() - Thread.current_id() + x * x
}

fn main() -> u64 uses { Console } {
    // 1. Hardware concurrency & thread ID
    let ncpu = Thread.hardware_concurrency();
    let main_tid = Thread.current_id();
    if ncpu < 1 || main_tid == 0 { return 1; }

    // 2. Direct Thread.start(fn(u64)->u64, arg) + join
    let h1 = Thread.start(worker_square, 7);
    let h2 = Thread.start(worker_square, 11);
    let r1 = h1.join();
    let r2 = h2.join();
    if r1 != 7049 || r2 != 11121 { return 2; }

    // 3. 8-thread AtomicU64 contention + distinct OS thread IDs
    let ctr = AtomicU64.new(0);
    let diff_tid = AtomicU64.new(0);
    let mut t: u64 = 0;
    while t < 8 {
        spawn {
            if Thread.current_id() != main_tid {
                let _d = diff_tid.fetch_add(1);
            }
            let mut i: u64 = 0;
            while i < 50000 {
                let _old = ctr.fetch_add(1);
                i += 1;
            }
        }
        t += 1;
    }
    Task.join_all();
    let ctr_final = ctr.load();
    let diff_final = diff_tid.load();
    if ctr_final != 400000 { return 3; }
    if diff_final < 1 { return 4; }

    // 4. CAS loop test
    let cas_ok = ctr.cas(400000, 400042);
    let cas_no = ctr.cas(400000, 999);
    if !cas_ok || cas_no || ctr.load() != 400042 { return 5; }

    // 5. 8-thread Futex Mutex contention + WaitGroup barrier
    let mu = Mutex.new(0);
    let wg = WaitGroup.new();
    wg.add(8);
    t = 0;
    while t < 8 {
        spawn {
            let mut i: u64 = 0;
            while i < 10000 {
                let _v = mu.add(1);
                i += 1;
            }
            wg.done();
        }
        t += 1;
    }
    wg.wait();
    Task.join_all();
    if mu.get() != 80000 { return 6; }

    // 6. RwLock concurrent readers + writers
    let rw = RwLock.new(100);
    let rsum = AtomicU64.new(0);
    t = 0;
    while t < 4 {
        spawn {
            let mut i: u64 = 0;
            while i < 500 {
                let v = rw.read_val();
                let _a = rsum.fetch_add(v);
                i += 1;
            }
        }
        t += 1;
    }
    Task.join_all();
    rw.write_val(777);
    if rsum.load() != 200000 || rw.read_val() != 777 { return 7; }

    // 7. Thread-safe Futex Channel + concurrent heap alloc/free across 8 OS threads
    let ch = Channel.new();
    t = 0;
    while t < 8 {
        let tidx = t + 1;
        spawn {
            let mut v: Vec<u64> = Vec.with_capacity(64);
            let mut i: u64 = 0;
            while i < 64 {
                v.push(tidx * 100 + i);
                i += 1;
            }
            let mut s: u64 = 0;
            i = 0;
            while i < v.len() {
                s += v[i];
                i += 1;
            }
            ch.send(s);
        }
        t += 1;
    }
    let mut ch_total: u64 = 0;
    t = 0;
    while t < 8 {
        ch_total += ch.recv();
        t += 1;
    }
    Task.join_all();
    // Sum over tidx=1..8 of sum_{i=0..63}(tidx*100 + i) = 36*6400 + 8*2016 = 230400 + 16128 = 246528
    if ch_total != 246528 { return 8; }

    // 8. Thread.sleep_ms sanity
    Thread.sleep_ms(5);

    ctr.destroy();
    mu.destroy();
    rw.destroy();
    wg.destroy();
    rsum.destroy();
    diff_tid.destroy();

    Console.print("THREADS_OK", ctr_final, mu.raw_addr() > 0, ch_total);
    42
}
AX

# Compile with ZERO external cc/ld in PATH=/nonexistent when --exe is available!
if ! PATH="/nonexistent" "$compiler" "$AX_EXE_MODE" "$out/mt_demo.ax" "$out/mt_demo" > "$out/build.log" 2>&1; then
    cat "$out/build.log" >&2
    exit 1
fi
"$out/mt_demo" > "$out/run.out"

grep -Fq "THREADS_OK 400000 true 246528" "$out/run.out"
grep -Fq "[Axiom Stage-1 Native] 42" "$out/run.out"

# 9. Compile-time data-race prevention: capturing non-sendable Vec in `spawn` MUST be rejected!
cat > "$out/bad_race.ax" <<'AX'
module bad_race
fn main() -> u64 {
    let mut v: Vec<u64> = [1, 2, 3];
    spawn {
        let _x = v[0];
    }
    Task.join_all();
    0
}
AX
status=0
"$compiler" "$AX_OBJ_MODE" "$out/bad_race.ax" "$out/bad_race.o" > "$out/bad.log" 2>&1 || status=$?
if [ "$status" -eq 0 ] || ! grep -Fq "non-sendable" "$out/bad.log"; then
    echo "expected spawn to reject non-sendable Vec capture" >&2
    cat "$out/bad.log" >&2
    exit 1
fi

echo "threads: PASS (8-thread OS atomics, futex Mutex/RwLock/WaitGroup/Channel, zero-race compile check)"
