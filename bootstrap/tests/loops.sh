#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/loops.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-loops.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    diagnostic=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

proves() {
    expect 0 "Z3 Formal Verification: PROVEN functions: $2" "$compiler" --verify-only "$1"
}

# Programs below import the examples, so some get a `pub`. The vector result needs another proof.
cp examples/partition/search.ax examples/partition/range.ax "$out/"
cp examples/index_lookup/search.ax "$out/index_lookup.ax"
sed 's/^fn /pub fn /' examples/verification/auto_invariant_loop.ax > "$out/auto_invariant_demo.ax"
sed '/^fn copy(/,/^}/d; s/^fn /pub fn /' examples/vector_scans/scans.ax > "$out/vector_scans.ax"
proves "$out/search.ax" 4
proves "$out/range.ax" 5
proves "$out/vector_scans.ax" 4
proves "$out/index_lookup.ax" 3
proves "$out/auto_invariant_demo.ax" 1
expect 5 'UNPROVEN `sum_upto_buggy`' "$compiler" --verify-only examples/verification/sim_counterexample.ax

cat > "$out/measures.ax" <<'AX'
pure module measures

fn signed(n: i64) -> i64 {
    let mut i: i64 = 0;
    while i < n decreases { n - i } { i += 1; }
    i
}

// The clauses come in any order.
pub fn ordered(n: u64) -> u64
    ensures |r| { r == n }
{
    let mut i: u64 = 0;
    while i < n invariant { i <= n } decreases { n - i } invariant { i >= 0 } { i += 1; }
    i
}

pub fn down(n: u64) -> u64
    ensures |r| { r == 0 }
{
    let mut i = n;
    while i > 0 { i -= 1; }
    i
}

pub fn nested(n: u64) -> u64
    ensures |r| { r == n }
{
    let mut i: u64 = 0;
    while i < n {
        let mut j: u64 = 0;
        while j < i decreases { i - j } { j += 1; }
        i += 1;
    }
    i
}

pub fn all_small(v: Vec<u64>, n: u64) -> bool
    ensures |r| { r == (0..v.len()).all(|k| v[k] < n) }
{
    let mut i: u64 = 0;
    while i < v.len() {
        if v[i] >= n { return false; }
        i += 1;
    }
    true
}

fn walk(v: Vec<u64>) -> u64 {
    let mut i: u64 = 0;
    while i < v.len() decreases { v.len() - i } { i += 1; }
    i
}
AX
proves "$out/measures.ax" 6

cat > "$out/scalar.ax" <<'AX'
module scalar

import search;
import range;
import vector_scans;
import auto_invariant_demo;
import measures;

fn search_all(key: u64) uses { Console } {
    let up = [1, 3, 3, 7, 18446744073709551615];
    let down = [9, 5, 5, 2, 0];
    let mixed = [9, 1, 7];
    Console.print(key, lower(up, key), upper(up, key), lower_desc(down, key), upper_desc(down, key));
    Console.print(lower(mixed, key), upper(mixed, key), lower([], key), upper([4], key));
}

fn main() -> u64 uses { Console } {
    search_all(0);
    search_all(3);
    search_all(4);
    search_all(5);
    search_all(18446744073709551615);
    let hit = equal_range([1, 3, 3, 7], 3, 2);
    let bad = equal_range([9, 1, 7], 5, 0);
    Console.print(hit.lo, hit.hi, bad.left, bad.right);
    let v = [4, 9, 2, 9, 1];
    Console.print(maximum(v, 0), maximum([], 0), locate(v, 9, 0), locate(v, 5, 0), argmax(v, 0), inversion(v, 0));
    Console.print(inversion([1, 2], 0), argmax([7], 0), sum_upto_no_inv(1000), ordered(3), down(3), nested(4));
    if all_small(v, 10) && !all_small(v, 9) { 42 } else { 0 }
}
AX

cat > "$out/indexed.ax" <<'AX'
module indexed

import index_lookup;

fn main() -> u64 uses { Console } {
    let v = [9, 0, 9, 18446744073709551615, 0];
    let ids = [1, 4, 0, 2, 3];
    let zero = equal_range(v, ids, 0);
    let miss = equal_range(v, ids, 1);
    let nine = equal_range(v, ids, 9);
    let top = equal_range(v, ids, 18446744073709551615);
    Console.print(zero.lo, zero.hi, miss.lo, miss.hi, nine.lo, nine.hi, top.lo, top.hi);
    42
}
AX

cat > "$out/scalar.expected" <<'TRACE'
0 0 0 4 5
0 0 0 0
3 1 3 3 3
2 2 0 0
4 3 3 3 3
2 2 0 1
5 3 3 1 3
2 2 0 1
18446744073709551615 4 5 0 0
3 3 0 1
1 3 0 1
9 0 1 5 1 2
2 0 500500 3 0 4
[Axiom Stage-1 Native] 42
TRACE
cat > "$out/indexed.expected" <<'TRACE'
0 2 2 2 2 4 4 5
[Axiom Stage-1 Native] 42
TRACE

# A range query reads a field of a record, in a body and in a precondition checked at run time.
cat > "$out/fields.ax" <<'AX'
module fields

struct Span { lo: u64, hi: u64 }
struct Outer { s: Span, n: u64 }

fn outside(v: Vec<u64>, s: Span) -> u64
    requires { (0..v.len()).all(|k| k < s.lo || v[k] >= s.hi) }
{
    v.len()
}

fn count(v: Vec<u64>, s: Span, o: Outer) -> u64 {
    let mut n: u64 = 0;
    if (s.lo..v.len()).any(|k| v[k] == s.hi) { n += 1; }
    if (0..v.len()).all(|k| v[k] != s.hi || k > o.s.lo) { n += 2; }
    if (0..3).any(|k| k == o.n && s.lo + k > 2) { n += 4; }
    n
}

fn main() -> u64 uses { Console } {
    let v = [5, 1, 7, 8];
    let mut lo: u64 = 0;
    while lo < 4 {
        let s = new Span { lo, hi: 7 };
        let o = new Outer { s: new Span { lo, hi: 2 }, n: lo };
        Console.print(lo, count(v, s, o));
        lo += 1;
    }
    let mut from: u64 = 0;
    while from < 2 { from += 1; }
    let s = new Span { lo: from, hi: 7 };
    outside(v, s) + 38
}
AX
cat > "$out/fields.expected" <<'TRACE'
0 3
1 3
2 5
3 0
[Axiom Stage-1 Native] 42
TRACE
sed 's/from < 2/from < 1/' "$out/fields.ax" > "$out/fields_bad.ax"
sed '$d' "$out/fields.expected" > "$out/fields_bad.expected"

for name in scalar indexed fields fields_bad; do
    expect 0 '[axiomc-self] OK' "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
    set -- "$out/$name.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$name"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O2 -Wno-override-module "$@"
    status=0
    "$out/$name" > "$out/actual" 2> "$out/log" || status=$?
    if [ "$name" = fields_bad ]; then
        test "$status" -ne 0
        grep -Fq 'assertion failed' "$out/log"
    else
        test "$status" -eq 0
    fi
    diff -u "$out/$name.expected" "$out/actual"
done

# Rust also proves the facts, but only `infer-specs` adds them to a loop with a measure.
if [ -n "${AXIOM:-}" ]; then
    mkdir "$out/rust"
    cp "$out"/*.ax "$out/rust/"
    for name in search index_lookup vector_scans; do
        "$AXIOM" infer-specs "$out/rust/$name.ax" --write > "$out/log"
        expect 0 'Proven (SMT_T1)' "$AXIOM" check "$out/rust/$name.ax"
    done
    for name in scalar indexed fields; do
        "$AXIOM" run "$out/rust/$name.ax" > "$out/log"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/log" > "$out/actual"
        diff -u "$out/$name.expected" "$out/actual"
    done
fi

# Each variant breaks one fact of a program with a proof. The edit must change the text.
refute() {
    name=$1
    sed "$3" "$out/$2.ax" > "$out/$name.ax"
    if cmp -s "$out/$2.ax" "$out/$name.ax"; then
        echo "$name: the edit changes nothing" >&2
        exit 1
    fi
    expect 5 "$4" "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
    test ! -e "$out/$name.ll"
    if [ -n "${AXIOM:-}" ]; then
        cp "$out/$name.ax" "$out/rust/$name.ax"
        "$AXIOM" infer-specs "$out/rust/$name.ax" --write > "$out/log" 2>&1 || true
        status=0
        "$AXIOM" check "$out/rust/$name.ax" > "$out/log" 2>&1 || status=$?
        if [ "$status" -ne 2 ]; then
            printf '%s: expected Rust to exit with 2, got %s\n' "$name" "$status" >&2
            cat "$out/log" >&2
            exit 1
        fi
    fi
}

{
    echo 'pure module lower_only'
    sed -n '/^pub fn lower(/,/^}/p' examples/partition/search.ax
} > "$out/lower_only.ax"
proves "$out/lower_only.ax" 1
lower='UNPROVEN `lower`: the inferred loop invariants do not imply it'
refute direction lower_only 's/if v\[mid\] < key/if v[mid] > key/' "$lower"
refute inclusive lower_only 's/if v\[mid\] < key/if v[mid] <= key/' "$lower"
# No vector is long enough for the sum of two positions to overflow.
sed 's|lo + (hi - lo) / 2|(lo + hi) / 2|' "$out/lower_only.ax" > "$out/mid_sum.ax"
grep -Fq '(lo + hi) / 2' "$out/mid_sum.ax"
proves "$out/mid_sum.ax" 1
refute mid_end lower_only 's|lo + (hi - lo) / 2|hi|' "$lower"
refute stuck_low lower_only 's/lo = mid + 1/lo = mid/' "$lower"
refute skips lower_only 's/hi = mid;/hi = mid - 1;/' "$lower"
refute past_end lower_only 's/hi: u64 = v.len()/hi: u64 = v.len() + 1/' "$lower"
refute late_start lower_only 's/lo: u64 = 0/lo: u64 = 1/' "$lower"
refute crossed lower_only 's/while lo < hi/while lo <= hi/' "$lower"
refute early_return lower_only 's/hi = mid;/return mid + 1;/' "$lower"
refute strict_post lower_only 's/r <= v.len()/r < v.len()/' "$lower"
refute post_off_by_one lower_only 's/v\[r\] >= key/v[r] > key/' "$lower"
refute wrong_result lower_only 's/^    lo$/    lo + 1/' "$lower"
refute growing_measure lower_only 's/decreases { hi - lo }/decreases { lo }/' "$lower"
refute constant_measure lower_only 's/decreases { hi - lo }/decreases { 1 }/' "$lower"
refute underflow_measure lower_only 's/decreases { hi - lo }/decreases { lo - hi }/' "$lower"
# The bound of the search changes during the loop, so a fact about it does not last.
refute moving_key lower_only \
    's/let mut lo/let mut want = key; let mut lo/; s/< key {/< want { want -= want \/ 2;/' "$lower"

{
    echo 'pure module locate_only'
    sed -n '/^fn locate(/,/^}/p' examples/vector_scans/scans.ax
} > "$out/locate_only.ax"
proves "$out/locate_only.ax" 1
locate='UNPROVEN `locate`: the inferred loop invariants do not imply it'
refute scan_return locate_only 's/return i;/return i + 1;/' "$locate"
refute scan_skips locate_only 's/i += 1/i += 2/' "$locate"
refute scan_start locate_only 's/i: u64 = 0/i: u64 = 1/' "$locate"
refute scan_short locate_only 's/k >= r ||/k > r ||/' "$locate"
refute scan_forever locate_only 's/i += 1;//; s/decreases { v.len() - i }//' "$locate"

{
    echo 'pure module argmax_only'
    sed -n '/^fn argmax(/,/^}/p' examples/vector_scans/scans.ax
} > "$out/argmax_only.ax"
proves "$out/argmax_only.ax" 1
argmax='UNPROVEN `argmax`: the inferred loop invariants do not imply it'
refute last_maximum argmax_only 's/v\[i\] > v\[best\]/v[i] >= v[best]/' "$argmax"
refute minimum argmax_only 's/v\[i\] > v\[best\]/v[i] < v[best]/' "$argmax"
refute empty_input argmax_only '/requires/d' "$argmax"

sum='UNPROVEN `sum_upto_no_inv`: the inferred loop invariants do not imply it'
refute sum_after auto_invariant_demo 's/acc += i;/acc += i + 1;/' "$sum"
refute sum_short auto_invariant_demo 's/acc: u64 = 0/acc: u64 = 1/' "$sum"
refute sum_overflow auto_invariant_demo '/n <= 1_000_000,/d' "$sum"

# Order is a fact only for a precondition that compares each element with the one before it.
index='UNPROVEN `lower`'
refute unordered index_lookup '/(1..ids.len())/d' "$index"
refute gap index_lookup 's/(1..ids.len())/(2..ids.len())/' "$index"
refute unequal_order index_lookup 's/\(v\[ids\[k - 1\]\]\) <=/\1 !=/' "$index"
refute unknown_ids index_lookup 's/ids\[k\] < v.len()/ids[k] <= v.len()/' "Proof FAILED (unsafe \`requires\`) for \`lower\`"

reject() {
    name=$1
    {
        echo "pure module $name"
        printf '%s\n' "$2"
        echo 'fn main() -> u64 { 0 }'
    } > "$out/$name.ax"
    expect "$3" "$4" "$compiler" --verify-only "$out/$name.ax"
    expect "$3" "$4" "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
    test ! -e "$out/$name.ll"
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$name.ax" > "$out/log" 2>&1 || status=$?
        if [ "$status" -ne "$5" ]; then
            printf '%s: expected Rust to exit with %s, got %s\n' "$name" "$5" "$status" >&2
            cat "$out/log" >&2
            exit 1
        fi
    fi
}

reject number_overflow 'fn bad(n: u64, x: u64) -> u64 { let mut lo: u64 = 0; let mut hi = n; while lo < hi decreases { hi - lo } { let mid = (lo + hi) / 2; if mid < x { lo = mid + 1; } else { hi = mid; } } lo }' \
    5 'UNPROVEN `bad`' 2
# A loop without an end would have every result.
reject endless 'fn bad(n: u64) -> u64 ensures |r| { r == n } { let i: u64 = 0; while i < n { } i }' \
    5 'UNPROVEN `bad`' 2
reject endless_flag 'fn bad(b: bool) -> u64 ensures |r| { r == 7 } { while b { } 3 }' \
    5 'cannot use this `while` without an `invariant` or `decreases`' 2
reject measured_flag 'fn bad(b: bool) -> u64 { while b decreases { 1 } { } 3 }' 5 'UNPROVEN `bad`' 2
reject given_invariant 'fn bad(n: u64) -> u64 { let mut i: u64 = 0; while i < n invariant { i <= n } decreases { i } { i += 1; } i }' \
    5 'Proof FAILED (counterexample found) for `bad`' 2
reject inner_measure 'fn bad(n: u64) -> u64 { let mut i: u64 = 0; while i < n { let mut j: u64 = 0; while j < n decreases { n - i } { j += 1; } i += 1; } i }' \
    5 'UNPROVEN `bad`' 2
reject filled 'fn bad(n: u64) -> u64 requires { n == 3 } ensures |r| { r == 1 } { let mut v: Vec<u64> = []; let mut i: u64 = 0; while i < n decreases { i } { v.push(i); i += 1; } v[1] }' \
    5 'UNPROVEN `bad`' 2
reject false_callee 'fn f(n: u64) -> u64 { let mut i: u64 = 0; while i < n { i = 0; } i } fn bad(n: u64) -> u64 ensures |r| { r == r } { f(n) }' \
    5 'UNPROVEN `f`' 2

reject bool_measure 'fn bad(n: u64) { while n > 0 decreases { true } { } }' 3 'expected u64, found bool' 2
reject second_measure 'fn bad(n: u64) { while n > 0 decreases { n } decreases { n } { } }' 2 'a second `decreases`' 1
reject two_measures 'fn bad(n: u64) { while n > 0 decreases { n, n } { } }' 2 'after a single measure' 1
reject old_measure 'fn bad(n: u64) { while n > 0 decreases { old(n) } { } }' 2 '`old` outside of `ensures`' 2
reject no_measure 'fn bad(n: u64) { while n > 0 decreases { } { } }' 2 'expected an expression' 1

# Pure expression calls in measures are unfolded and proved; calls with statements stay refused.
pure_call='fn f(n: u64) -> u64 ensures |r| { r <= n } { n } fn ok_m(n: u64) { let mut i = n; while i > 0 decreases { f(i) } { i -= 1; } }'
echo "pure module measured_pure_call $pure_call" > "$out/measured_pure_call.ax"
proves "$out/measured_pure_call.ax" 2
call='fn f(n: u64) -> u64 ensures |r| { r <= n } { let x = n; x } fn bad(n: u64) { let mut i = n; while i > 0 decreases { f(i) } { i -= 1; } }'
echo "pure module measured_call $call" > "$out/measured_call.ax"
expect 3 'in a contract or range query' "$compiler" --verify-only "$out/measured_call.ax"

# The limit of a proof is work and not time, so a busy machine gives the same answers.
busy=
trap 'kill $busy 2>/dev/null || :; rm -rf "$out"' 0
for _ in $(seq $(($(getconf _NPROCESSORS_ONLN) * 3))); do
    while :; do :; done &
    busy="$busy $!"
done
proves "$out/auto_invariant_demo.ax" 1
proves examples/stable_indices/argsort.ax 1
expect 5 'UNPROVEN `sum_upto_buggy`' "$compiler" --verify-only examples/verification/sim_counterexample.ax
kill $busy
busy=

echo 'PASS loop measures and inferred invariants for searches, scans and sums'
