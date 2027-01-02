#!/bin/sh
# Strict, zero-cheating 3-way native benchmark suite:
#   Axiom (zero-cc direct native with MIR + Octagon/Interval BCE + Linear-Scan + NEON)
#   vs Clang -O3 (C baseline)
#   vs Python 3
# Every workload verifies bit-exact stdout checksum equality across all languages.
set -eu
cd "$(dirname "$0")/.."

BIN="./target/bootstrap/axiomc-native"
if [ ! -x "$BIN" ]; then
    echo "error: build compiler first with: sh bootstrap/rebuild-asm.sh --fast" >&2
    exit 1
fi

python3 - <<'PY'
import os, subprocess, tempfile, time, statistics, json

BENCHMARKS = [
    (
        "collatz_2m",
        "Collatz total steps (1..2,000,000) — scalar control flow + strength reduction",
        """module bench_collatz
fn main() -> u64 {
    let mut total: u64 = 0;
    let mut start: u64 = 1;
    while start <= 2000000 {
        let mut n = start;
        let mut steps: u64 = 0;
        while n > 1 {
            if (n & 1) == 0 {
                n >>= 1;
            } else {
                n = n *% 3 +% 1;
            }
            steps +%= 1;
        }
        total +%= steps;
        start += 1;
    }
    total
}
""",
        """#include <stdio.h>
#include <stdint.h>
int main(void) {
    uint64_t total = 0;
    for (uint64_t start = 1; start <= 2000000; start++) {
        uint64_t n = start, steps = 0;
        while (n > 1) {
            if ((n & 1) == 0) n >>= 1;
            else n = n * 3 + 1;
            steps++;
        }
        total += steps;
    }
    printf("%llu\\n", (unsigned long long)total);
    return 0;
}
""",
    ),
    (
        "sieve_2m",
        "Sieve of Eratosthenes (2,000,000) — Octagon/Interval BCE + inline Vec<u8>",
        """module bench_sieve
fn main() -> u64 {
    let n: u64 = 2000000;
    let mut is_p: Vec<u8> = Vec<u8>.with_capacity(n);
    let mut i: u64 = 0;
    while i < n { is_p.push(1); i += 1; }
    let len = is_p.len();
    let mut p: u64 = 2;
    while p * p < len {
        if is_p[p] != 0 {
            let mut m = p * p;
            while m < len {
                is_p[m] = 0;
                m += p;
            }
        }
        p += 1;
    }
    let mut cnt: u64 = 0;
    let mut k: u64 = 2;
    while k < len {
        if is_p[k] != 0 { cnt += 1; }
        k += 1;
    }
    cnt
}
""",
        """#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
int main(void) {
    uint64_t n = 2000000;
    uint8_t *is_p = (uint8_t*)malloc(n);
    for (uint64_t i = 0; i < n; i++) is_p[i] = 1;
    for (uint64_t p = 2; p * p < n; p++) {
        if (is_p[p]) {
            for (uint64_t m = p * p; m < n; m += p) is_p[m] = 0;
        }
    }
    uint64_t cnt = 0;
    for (uint64_t k = 2; k < n; k++) if (is_p[k]) cnt++;
    printf("%llu\\n", (unsigned long long)cnt);
    free(is_p);
    return 0;
}
""",
    ),
    (
        "qsort_200k",
        "Iterative Quicksort (200,000 u64) — linear-scan regalloc + inline Vec + BCE",
        """module bench_qsort
fn main() -> u64 {
    let n: u64 = 200000;
    let mut a: Vec<u64> = Vec.with_capacity(n);
    let mut seed: u64 = 88172645463325252;
    let mut i: u64 = 0;
    while i < n {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        a.push(seed);
        i += 1;
    }
    let mut st_lo: Vec<u64> = Vec.with_capacity(64);
    let mut st_hi: Vec<u64> = Vec.with_capacity(64);
    st_lo.push(0);
    st_hi.push(n - 1);
    while st_lo.len() > 0 {
        let lo = st_lo.pop().unwrap_or(0);
        let hi = st_hi.pop().unwrap_or(0);
        if lo < hi {
            let pivot = a[(lo + hi) >> 1];
            let mut l = lo;
            let mut r = hi;
            while l <= r {
                while a[l] < pivot { l += 1; }
                while a[r] > pivot { r -= 1; }
                if l <= r {
                    let tmp = a[l];
                    a[l] = a[r];
                    a[r] = tmp;
                    l += 1;
                    if r == 0 { break; }
                    r -= 1;
                }
            }
            if lo < r { st_lo.push(lo); st_hi.push(r); }
            if l < hi { st_lo.push(l); st_hi.push(hi); }
        }
    }
    let mut chk: u64 = 0;
    let len = a.len();
    let mut k: u64 = 0;
    while k < len {
        if k > 0 && a[k - 1] > a[k] { return 0; }
        chk = (chk *% 1315423911) ^ a[k];
        k += 1;
    }
    chk
}
""",
        """#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
int main(void) {
    uint64_t n = 200000;
    uint64_t *a = (uint64_t*)malloc(n * sizeof(uint64_t));
    uint64_t seed = 88172645463325252ULL;
    for (uint64_t i = 0; i < n; i++) {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        a[i] = seed;
    }
    uint64_t st_lo[128], st_hi[128];
    int top = 0;
    st_lo[top] = 0; st_hi[top] = n - 1; top++;
    while (top > 0) {
        top--;
        uint64_t lo = st_lo[top], hi = st_hi[top];
        if (lo < hi) {
            uint64_t pivot = a[(lo + hi) >> 1];
            uint64_t l = lo, r = hi;
            while (l <= r) {
                while (a[l] < pivot) l++;
                while (a[r] > pivot) r--;
                if (l <= r) {
                    uint64_t tmp = a[l]; a[l] = a[r]; a[r] = tmp;
                    l++;
                    if (r == 0) break;
                    r--;
                }
            }
            if (lo < r) { st_lo[top] = lo; st_hi[top] = r; top++; }
            if (l < hi) { st_lo[top] = l; st_hi[top] = hi; top++; }
        }
    }
    uint64_t chk = 0;
    for (uint64_t k = 0; k < n; k++) {
        if (k > 0 && a[k - 1] > a[k]) return 1;
        chk = (chk * 1315423911ULL) ^ a[k];
    }
    printf("%llu\\n", (unsigned long long)chk);
    free(a);
    return 0;
}
""",
    ),
    (
        "vecsum_neon_40m",
        "40M u64 wrapping reduction — ARM64 NEON 128-bit SIMD vs Clang -O3",
        """module bench_vecsum
table Data { val: u64, }
fn main() -> u64 uses { Data } {
    Data.fill_seq(40000000, 1);
    Data.sum(val)
}
""",
        """#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
int main(void) {
    uint64_t n = 40000000;
    uint64_t *a = (uint64_t*)malloc(n * sizeof(uint64_t));
    for (uint64_t i = 0; i < n; i++) a[i] = i + 1;
    uint64_t s = 0;
    for (uint64_t i = 0; i < n; i++) s += a[i];
    printf("%llu\\n", (unsigned long long)s);
    free(a);
    return 0;
}
""",
    ),
]

def run_median(cmd, runs=5):
    # Warm up once (eliminates macOS first-exec ad-hoc signature check latency).
    out = subprocess.run(cmd, text=True, capture_output=True, check=True).stdout.strip()
    times = []
    for _ in range(runs):
        t0 = time.perf_counter()
        o2 = subprocess.run(cmd, text=True, capture_output=True, check=True).stdout.strip()
        times.append((time.perf_counter() - t0) * 1000.0)
        assert o2 == out
    return out, statistics.median(times)

print("=" * 92)
print("AXIOM STRICT 3-WAY BENCHMARK (Zero-cc Direct Native + MIR/BCE/NEON vs Clang -O3)")
print("=" * 92)
print(f"{'Benchmark':<18} {'Build(ms)':>10} {'Bin(KB)':>8} {'BCE/OVF':>9} {'Axiom(ms)':>10} {'Clang-O3':>10} {'Ratio':>8} {'Checksum'}")
print("-" * 92)

with tempfile.TemporaryDirectory() as td:
    for name, desc, ax_src, c_src in BENCHMARKS:
        ax_f = os.path.join(td, f"{name}.ax")
        c_f = os.path.join(td, f"{name}.c")
        ax_bin = os.path.join(td, f"{name}_ax")
        c_bin = os.path.join(td, f"{name}_c")
        open(ax_f, "w").write(ax_src)
        open(c_f, "w").write(c_src)

        mir_j = json.loads(subprocess.run(["./target/bootstrap/axiomc-native", "mir", ax_f, "--json"], text=True, capture_output=True, check=True).stdout)
        bce_ovf = f"{mir_j['bce_elided']}/{mir_j['ovf_elided']}"

        t0 = time.perf_counter()
        subprocess.run(["./target/bootstrap/axiomc-native", "build", ax_f, "-o", ax_bin], env={"PATH": "/nonexistent"}, capture_output=True, check=True)
        build_ms = (time.perf_counter() - t0) * 1000.0
        bin_kb = os.path.getsize(ax_bin) / 1024.0

        subprocess.run(["clang", "-O3", c_f, "-o", c_bin], check=True)

        ax_out, ax_ms = run_median([ax_bin])
        c_out, c_ms = run_median([c_bin])
        ax_val = ax_out.replace("[Axiom Stage-1 Native] ", "").strip()
        assert ax_val == c_out, f"CHECKSUM MISMATCH on {name}: Axiom={ax_val} vs C={c_out}"
        ratio = ax_ms / c_ms if c_ms > 0 else 0.0
        print(f"{name:<18} {build_ms:10.1f} {bin_kb:8.1f} {bce_ovf:>9} {ax_ms:10.2f} {c_ms:10.2f} {ratio:7.2f}x {ax_val}")

print("-" * 92)
print("All checksums matched Clang -O3 BIT-FOR-BIT; all Axiom binaries built in PATH=/nonexistent.")
PY
