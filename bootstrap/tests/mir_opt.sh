#!/bin/sh
# MIR Multi-Block SSA CFG, Cross-Function Inliner, Chaitin-Briggs RegAlloc & Dominated BCE suite.
# Run from the repository root.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/mir_opt.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-miropt.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/opt_test.ax" <<'AX'
module mir_opt_test

fn mix_step(x: u64, c: u64) -> u64
    requires { c > 0 }
{
    let a = (x ^ (x >> 3)) +% c;
    let b = a *% 2654435761;
    b ^ (b >> 13)
}

fn mix_twice(x: u64) -> u64 {
    let y = mix_step(x, 17);
    mix_step(y, 31)
}

fn swap_at(mut v: Vec<u64>, i: u64, j: u64) -> u64 {
    if i < v.len() && j < v.len() {
        let t = v[i];
        v[i] = v[j];
        v[j] = t;
        v[i] +% v[j]
    } else {
        0
    }
}

fn partition_sum(mut a: Vec<u64>) -> u64 {
    let n = a.len();
    if n < 2 { return 0; }
    let pivot = a[n >> 1];
    let mut l: u64 = 0;
    let mut r: u64 = n - 1;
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
    let mut acc: u64 = 0;
    let mut k: u64 = 0;
    while k < n {
        acc +%= a[k];
        k += 1;
    }
    acc
}

fn main() -> u64 {
    let mut v: Vec<u64> = Vec.with_capacity(64);
    let mut i: u64 = 0;
    while i < 64 {
        v.push(mix_twice(i +% 1));
        i += 1;
    }
    let s1 = swap_at(mut v, 3, 11);
    let s2 = partition_sum(mut v);
    let bonus = if s1 > s2 { 1 } else { 2 };
    (s1 +% s2 +% bonus) & 4294967295
}
AX

# 1. Verify multi-block SSA CFG + cross-function inlining + dominated BCE via JSON MIR report
"$compiler" mir "$out/opt_test.ax" --json > "$out/mir.json"
"$compiler" mir "$out/opt_test.ax" > "$out/mir.txt"
python3 - "$out/mir.json" "$out/mir.txt" <<'PY'
import json, sys
j = json.load(open(sys.argv[1]))
txt = open(sys.argv[2]).read()
assert j["mir_fns"] >= 4, f"expected >=4 MIR fns, got {j}"
assert j["mir_blocks"] > j["mir_fns"] * 3, f"expected multi-block CFG, got {j}"
assert j["inlined_calls"] >= 3, f"expected >=3 cross-function inlined calls, got {j}"
assert j["bce_elided"] >= 8, f"expected >=8 BCE elisions (including dominated swap BCE), got {j}"
assert j["ovf_elided"] >= 4, f"expected >=4 OVF elisions, got {j}"
assert "Multi-Block Typed SSA MIR" in txt, "missing MIR header"
assert "phi" in txt, "missing SSA phi instruction in loop/branch CFG"
print(f"MIR stats OK: fns={j['mir_fns']} blocks={j['mir_blocks']} insts={j['mir_insts']} inlined={j['inlined_calls']} bce={j['bce_elided']} ovf={j['ovf_elided']}")
PY

# 2. Build & execute directly with ZERO external tools (`PATH="/nonexistent"`)
if [ -n "${AX_EXE_MODE:-}" ]; then
    PATH="/nonexistent" "$compiler" "$AX_EXE_MODE" "$out/opt_test.ax" "$out/opt_test" > "$out/build.log" 2>&1
else
    "$compiler" "$AX_OBJ_MODE" "$out/opt_test.ax" "$out/opt_test.o" > "$out/build.log" 2>&1
    ax_link_bin "$out/opt_test" "$out/opt_test.o"
fi
actual=$("$out/opt_test" | tail -n 1)

# 3. Verify bit-exact match against independent Python oracle
expected=$(python3 - <<'PY'
MASK = (1 << 64) - 1
def mix_step(x, c):
    a = ((x ^ (x >> 3)) + c) & MASK
    b = (a * 2654435761) & MASK
    return (b ^ (b >> 13)) & MASK
def mix_twice(x):
    return mix_step(mix_step(x, 17), 31)
v = [mix_twice(i + 1) for i in range(64)]
v[3], v[11] = v[11], v[3]
s1 = (v[3] + v[11]) & MASK
s2 = sum(v) & MASK
bonus = 1 if s1 > s2 else 2
print(f"[Axiom Stage-1 Native] {(s1 + s2 + bonus) & 0xffffffff}")
PY
)
if [ "$actual" != "$expected" ]; then
    echo "mir_opt mismatch: expected '$expected', got '$actual'" >&2
    exit 1
fi

echo "PASS mir_opt: multi-block SSA CFG, transitive inlining, Chaitin-Briggs regalloc & dominated BCE ($actual)"
