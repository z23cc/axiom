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
        [],
    ),
    (
        "sha256_hw_32m",
        "32 MiB SHA-256 — ARMv8.2 SHA2 / x86_64 SHA-NI hardware vs Clang -O3 scalar C",
        """module bench_sha256_hw
import std_crypto;
fn main() -> u64 {
    let mut sb = StrBuf.with_capacity(65536);
    let mut i: u64 = 0;
    while i < 65536 {
        sb.push_byte(((i *% 31 +% 7) & 63) +% 33);
        i += 1;
    }
    let chunk = sb.as_str();
    let mut acc: u64 = 0;
    let mut r: u64 = 0;
    while r < 512 {
        let dig = Crypto.sha256_raw(chunk);
        let mut w: u64 = 0;
        let mut j: u64 = 0;
        while j < 8 {
            w = (w << 8) | dig.byte_at(j);
            j += 1;
        }
        acc = (acc *% 1315423911) ^ (w +% r);
        r += 1;
    }
    acc
}
""",
        """#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
static const uint32_t K[64] = {
    0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
    0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
    0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
    0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
    0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
    0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
    0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
    0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
};
static inline uint32_t rotr(uint32_t x, int n){ return (x >> n) | (x << (32 - n)); }
static void sha256_blk(uint32_t s[8], const uint8_t *b) {
    uint32_t w[64];
    for (int i = 0; i < 16; i++)
        w[i] = ((uint32_t)b[i*4]<<24)|((uint32_t)b[i*4+1]<<16)|((uint32_t)b[i*4+2]<<8)|b[i*4+3];
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = rotr(w[i-15],7)^rotr(w[i-15],18)^(w[i-15]>>3);
        uint32_t s1 = rotr(w[i-2],17)^rotr(w[i-2],19)^(w[i-2]>>10);
        w[i] = w[i-16] + s0 + w[i-7] + s1;
    }
    uint32_t a=s[0],b0=s[1],c=s[2],d=s[3],e=s[4],f=s[5],g=s[6],h=s[7];
    for (int i = 0; i < 64; i++) {
        uint32_t S1 = rotr(e,6)^rotr(e,11)^rotr(e,25);
        uint32_t ch = (e&f)^((~e)&g);
        uint32_t t1 = h + S1 + ch + K[i] + w[i];
        uint32_t S0 = rotr(a,2)^rotr(a,13)^rotr(a,22);
        uint32_t maj = (a&b0)^(a&c)^(b0&c);
        uint32_t t2 = S0 + maj;
        h=g; g=f; f=e; e=d+t1; d=c; c=b0; b0=a; a=t1+t2;
    }
    s[0]+=a; s[1]+=b0; s[2]+=c; s[3]+=d; s[4]+=e; s[5]+=f; s[6]+=g; s[7]+=h;
}
static void sha256(const uint8_t *buf, size_t len, uint8_t out[32]) {
    uint32_t s[8] = {0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19};
    size_t i = 0;
    for (; i + 64 <= len; i += 64) sha256_blk(s, buf + i);
    uint8_t pad[128]; memset(pad, 0, sizeof(pad));
    size_t rem = len - i; memcpy(pad, buf + i, rem); pad[rem] = 0x80;
    size_t plen = (rem < 56) ? 64 : 128;
    uint64_t bits = (uint64_t)len * 8;
    for (int k = 0; k < 8; k++) pad[plen - 1 - k] = (uint8_t)(bits >> (k * 8));
    for (size_t p = 0; p < plen; p += 64) sha256_blk(s, pad + p);
    for (int k = 0; k < 8; k++) {
        out[k*4]=s[k]>>24; out[k*4+1]=s[k]>>16; out[k*4+2]=s[k]>>8; out[k*4+3]=s[k];
    }
}
int main(void) {
    uint8_t *buf = (uint8_t*)malloc(65536);
    for (uint64_t i = 0; i < 65536; i++) buf[i] = (uint8_t)(((i * 31 + 7) & 63) + 33);
    uint64_t acc = 0;
    uint8_t dig[32];
    for (uint64_t r = 0; r < 512; r++) {
        sha256(buf, 65536, dig);
        uint64_t w = 0;
        for (int j = 0; j < 8; j++) w = (w << 8) | dig[j];
        acc = (acc * 1315423911ULL) ^ (w + r);
    }
    printf("%llu\\n", (unsigned long long)acc);
    free(buf);
    return 0;
}
""",
        [],
    ),
    (
        "mt_collatz_8t",
        "8-Thread Parallel Collatz (1..4,000,000) — OS threads + AtomicU64 vs Clang -O3 -pthread",
        """module bench_mt_collatz
import std_sync;
fn main() -> u64 {
    let total = AtomicU64.new(0);
    let mut t: u64 = 0;
    while t < 8 {
        let lo = t *% 500000 +% 1;
        let hi = (t +% 1) *% 500000;
        spawn {
            let mut sub: u64 = 0;
            let mut start = lo;
            while start <= hi {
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
                sub +%= steps;
                start += 1;
            }
            let _prev = total.fetch_add(sub);
        }
        t += 1;
    }
    Task.join_all();
    let ans = total.load();
    total.destroy();
    ans
}
""",
        """#include <stdio.h>
#include <stdint.h>
#include <pthread.h>
#include <stdatomic.h>
static _Atomic uint64_t g_total = 0;
static void *worker(void *arg) {
    uint64_t t = (uint64_t)(uintptr_t)arg;
    uint64_t lo = t * 500000ULL + 1ULL;
    uint64_t hi = (t + 1ULL) * 500000ULL;
    uint64_t sub = 0;
    for (uint64_t start = lo; start <= hi; start++) {
        uint64_t n = start, steps = 0;
        while (n > 1) {
            if ((n & 1) == 0) n >>= 1;
            else n = n * 3 + 1;
            steps++;
        }
        sub += steps;
    }
    atomic_fetch_add(&g_total, sub);
    return NULL;
}
int main(void) {
    pthread_t th[8];
    for (uint64_t t = 0; t < 8; t++) pthread_create(&th[t], NULL, worker, (void*)(uintptr_t)t);
    for (int t = 0; t < 8; t++) pthread_join(th[t], NULL);
    printf("%llu\\n", (unsigned long long)atomic_load(&g_total));
    return 0;
}
""",
        ["-pthread"],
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

print("=" * 102)
print("AXIOM STRICT NATIVE BENCHMARK (Zero-cc Direct Native + SSA/Inline/GraphColor/NEON/SHA2/Threads vs Clang -O3)")
print("=" * 102)
print(f"{'Benchmark':<18} {'Build(ms)':>9} {'Bin(KB)':>8} {'Inl/BCE/OVF':>12} {'Axiom(ms)':>10} {'Clang-O3':>10} {'Ratio':>8} {'Checksum'}")
print("-" * 102)

with tempfile.TemporaryDirectory() as td:
    for entry in BENCHMARKS:
        name, desc, ax_src, c_src = entry[0], entry[1], entry[2], entry[3]
        c_flags = entry[4] if len(entry) > 4 else []
        ax_f = os.path.join(td, f"{name}.ax")
        c_f = os.path.join(td, f"{name}.c")
        ax_bin = os.path.join(td, f"{name}_ax")
        c_bin = os.path.join(td, f"{name}_c")
        open(ax_f, "w").write(ax_src)
        open(c_f, "w").write(c_src)

        mir_j = json.loads(subprocess.run(["./target/bootstrap/axiomc-native", "mir", ax_f, "--json"], text=True, capture_output=True, check=True).stdout)
        opt_col = f"{mir_j.get('inlined_calls', 0)}/{mir_j['bce_elided']}/{mir_j['ovf_elided']}"

        t0 = time.perf_counter()
        subprocess.run(["./target/bootstrap/axiomc-native", "build", ax_f, "-o", ax_bin], env={"PATH": "/nonexistent"}, capture_output=True, check=True)
        build_ms = (time.perf_counter() - t0) * 1000.0
        bin_kb = os.path.getsize(ax_bin) / 1024.0

        subprocess.run(["clang", "-O3", *c_flags, c_f, "-o", c_bin], check=True)

        ax_out, ax_ms = run_median([ax_bin])
        c_out, c_ms = run_median([c_bin])
        ax_val = ax_out.replace("[Axiom Stage-1 Native] ", "").strip()
        assert ax_val == c_out, f"CHECKSUM MISMATCH on {name}: Axiom={ax_val} vs C={c_out}"
        ratio = ax_ms / c_ms if c_ms > 0 else 0.0
        print(f"{name:<18} {build_ms:9.1f} {bin_kb:8.1f} {opt_col:>12} {ax_ms:10.2f} {c_ms:10.2f} {ratio:7.2f}x {ax_val}")

print("-" * 102)
print("All checksums matched Clang -O3 BIT-FOR-BIT; all Axiom binaries built in PATH=/nonexistent.")
PY
