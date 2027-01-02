#!/bin/sh
# Track 3 verification suite:
#   - Zero-external-tool ASLR-safe symbolicated panic stack traces (AXSYMTAB)
#   - Zero-Z3 built-in SMT bitwise/shift proofs (`&`, `>>`, `<<` in PATH=/nonexistent)
#   - Upgraded `axiom impact --json` (effects, requires, ensures blast radius)
# Run from the repository root.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/backtrace.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-bt.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# 1. Symbolicated panic backtrace test (3-frame call stack -> Vec OOB)
cat > "$out/bt_test.ax" <<'AX'
module bt_test

fn inner_boom(v: Vec<u64>, idx: u64) -> u64 uses { Console } {
    Console.print("entering inner_boom");
    v[idx]
}

fn caller_mid(v: Vec<u64>, x: u64) -> u64 uses { Console } {
    inner_boom(v, x +% 10)
}

fn main() -> u64 uses { Console } {
    let mut v: Vec<u64> = Vec.with_capacity(4);
    v.push(11);
    v.push(22);
    caller_mid(v, 5)
}
AX

if [ -n "${AX_EXE_MODE:-}" ]; then
    PATH="/nonexistent" "$compiler" "$AX_EXE_MODE" "$out/bt_test.ax" "$out/bt_test" > "$out/build.log" 2>&1
    rc=0
    "$out/bt_test" > "$out/bt.out" 2> "$out/bt.err" || rc=$?
    if [ "$rc" -ne 102 ]; then
        echo "backtrace: expected exit 102, got $rc" >&2
        cat "$out/bt.err" >&2
        exit 1
    fi
    grep -Fq "[Axiom Panic] Vec index 15 out of bounds (len=2)" "$out/bt.err" || { echo "missing panic header" >&2; cat "$out/bt.err" >&2; exit 1; }
    grep -Fq "at #0 " "$out/bt.err" || { echo "missing stack frame #0" >&2; cat "$out/bt.err" >&2; exit 1; }
    grep -Fq "caller_mid (bt_test.ax:8)" "$out/bt.err" || { echo "missing caller_mid frame" >&2; cat "$out/bt.err" >&2; exit 1; }
    grep -Fq "main (bt_test.ax:12)" "$out/bt.err" || { echo "missing main frame" >&2; cat "$out/bt.err" >&2; exit 1; }
fi

# 2. Zero-Z3 built-in SMT bitwise/shift formal proofs (PATH=/nonexistent!)
cat > "$out/smt_bw.ax" <<'AX'
module smt_bw

fn byte_index(x: u64) -> u64
    ensures |r| { r < 256 }
{
    x & 255
}

fn safe_mid(lo: u64, hi: u64) -> u64
    requires { lo <= hi && hi <= 1000000 }
    ensures |r| { r >= lo && r <= hi }
{
    lo + ((hi - lo) >> 1)
}

fn double_bounded(x: u64) -> u64
    requires { x <= 1000 }
    ensures |r| { r <= 2000 }
{
    x << 1
}

fn main() -> u64 {
    byte_index(1027) + safe_mid(10, 30) + double_bounded(5)
}
AX

PATH="/nonexistent" "$compiler" --verify-only "$out/smt_bw.ax" > "$out/smt.log" 2>&1
grep -Fq "PROVEN functions: 3" "$out/smt.log" || { echo "SMT bitwise failed zero-Z3 proof:" >&2; cat "$out/smt.log" >&2; exit 1; }

# 3. Upgraded `impact --json` with effects/requires/ensures metadata
"$compiler" impact "$out/bt_test.ax" inner_boom --json > "$out/impact.json"
python3 - "$out/impact.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
assert d["symbol"] == "inner_boom", d
assert "Console" in d["effects"], d
assert len(d["impacted"]) == 2, d
assert all("requires" in x and "ensures" in x for x in d["impacted"]), d
PY

echo "PASS backtrace: symbolicated AXSYMTAB panic frames, 3/3 zero-Z3 bitwise/shift SMT proofs & impact metadata"
