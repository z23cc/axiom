#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo "usage: $0 ABS_COMPILER" >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-arith-proof.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# check NAME EXIT DIAGNOSTIC TEXT
check() {
    printf 'module demo\n%s\nfn main() -> u64 { 0 }\n' "$4" > "$out/$1.ax"
    status=0
    "$compiler" --verify-only "$out/$1.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || ! grep -Fq "$3" "$out/log"; then
        echo "$1: expected exit $2 and '$3', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
# Rust may leave a count with another comparison than `==` to its simulation, but it must not
# disprove a contract.
proved() {
    check "$1" 0 'PROVEN functions: 1' "$2"
    if [ -n "${AXIOM:-}" ] && ! "$AXIOM" check "$out/$1.ax" > "$out/log" 2>&1 \
        && ! grep -Fq 'Needs Tier 2 Sim' "$out/log"; then
        echo "$1: Rust refuses it" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
failed() { check "$1" 5 'Proof FAILED' "$2"; }

# What the program computes for each pair is what Z3 proves, next to zero and at the limits.
table() {
    type=$1
    shift
    {
        printf 'module %s\nfn div(x: %s, y: %s) -> %s { x / y }\nfn rem(x: %s, y: %s) -> %s { x %% y }\n' \
            "$type" "$type" "$type" "$type" "$type" "$type" "$type"
        echo 'fn main() -> u64 uses { Console } {'
        for x; do
            for y; do
                [ "$y" = 0 ] || [ "$x $y" = 'I64.MIN -1' ] || echo "    Console.print(\"$x $y\", div($x, $y), rem($x, $y));"
            done
        done
        echo '    0 }'
    } > "$out/$type.ax"
    "$compiler" --llvm "$out/$type.ax" "$out/$type.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
    case $(uname -s) in
        Darwin) flags=-Wl,-dead_strip ;;
        *)      flags='-ffunction-sections -Wl,--gc-sections -pthread -lm' ;;
    esac
    # shellcheck disable=SC2086
    clang -O1 -Wno-override-module "$out/$type.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c $flags -o "$out/$type"
    "$out/$type" > "$out/$type.out"
    awk 'NF == 4 && $1 != "[Axiom" {
        print "    " $1 " / " $2 " == " $3 ","
        print "    " $1 " % " $2 " == " $4 ","
    }' "$out/$type.out" > "$out/facts"
    test "$(wc -l < "$out/facts")" -gt 80
    proved "${type}_table" "fn f() -> u64 ensures |r| {
$(cat "$out/facts")
    r == 0 } { 0 }"
}
max=9223372036854775807
table i64 I64.MIN -$max -7 -3 -2 -1 0 1 2 3 7 9223372036854775806 I64.MAX
grep -Fqx 'I64.MIN 1 -9223372036854775808 0' "$out/i64.out"
grep -Fqx -- '-7 2 -3 -1' "$out/i64.out"
grep -Fqx -- '-7 -2 3 -1' "$out/i64.out"
table u64 0 1 2 3 7 $max 9223372036854775808 18446744073709551614 18446744073709551615

f='fn f(x: i64) -> i64'
g='fn f(x: i64, y: i64) -> i64'
proved round_to_zero "$f requires { x < 0 } ensures |r| { r <= 0, r * 2 >= x, r * 2 <= x + 1 } { x / 2 }"
failed round_down "$f requires { x < 0 } ensures |r| { r * 2 <= x } { x / 2 }"
proved identity "$f ensures |r| { r == x } { x / 7 * 7 + x % 7 }"
proved remainder_sign "$f ensures |r| { r > -5, r < 5, r == 0 || (r < 0) == (x < 0) } { x % -5 }"
failed remainder_positive "$f ensures |r| { r >= 0 } { x % 5 }"
proved variable_divisor "$g requires { y > 0 } ensures |r| { r < y } { x % y }"
proved remainder_minus_one "$f requires { x > I64.MIN } ensures |r| { r == 0 } { x % -1 }"
proved guarded "$g ensures |r| { y != 0 || r == 0 } { if y == 0 || y == -1 { 0 } else { x / y } }"
# A measure is calculated too.
for divided in 3/n 3%n; do
    loop="ensures |r| { r == 5 } { let mut i: u64 = 0; while i < 5 invariant { i <= 5 } decreases { (5 - i) + ($divided) } { i += 1; } i }"
    proved measure "fn f(n: u64) -> u64 requires { n > 0 } $loop"
    failed measure_by_zero "fn f(n: u64) -> u64 $loop"
done
failed by_zero "$g ensures |r| { r == r } { x / y }"
failed remainder_by_zero "$g ensures |r| { r == r } { x % y }"
failed remainder_range "$f requires { x == I64.MIN } ensures |r| { r == 0 } { x % -1 }"
failed remainder_variable "$g requires { y != 0 } ensures |r| { r == r } { x % y }"
proved remainder_guarded "$g requires { y != 0, y != -1 || x != I64.MIN } ensures |r| { r == r } { x % y }"
failed quotient_range "$f ensures |r| { r == r } { x / -1 }"
failed quotient_wraps "$f requires { x == I64.MIN } ensures |r| { r > 0 } { x / -1 }"
failed contract_by_zero "$g ensures |r| { r / y == r / y } { x }"
failed unsafe_requires "$g requires { x / y > 1 } ensures |r| { r == x } { x }"
proved negation "$f requires { x != I64.MIN } ensures |r| { r == -x, r + x == 0, -r == x } { -x }"
failed negation_range "$f ensures |r| { r == -x } { -x }"
failed negation_same "$f requires { x != I64.MIN } ensures |r| { r == x } { -x }"
proved magnitude "$f requires { x > I64.MIN } ensures |r| { r >= 0, r == x || r == -x } { if x < 0 { -x } else { x } }"
proved digits "fn f(n: i64) -> i64 requires { n > 0 } ensures |r| { r == 0 } {
    let mut i = n; while i > 0 invariant { i >= 0 } decreases { i } { i /= 10; } i }"
failed digits_up "fn f(n: i64) -> i64 requires { n > 0 } ensures |r| { r == 0 } {
    let mut i = n; while i > 0 invariant { i >= 0 } decreases { i } { i = (i + 1) / 2; } i }"

# One operand of each sign, in every position.
h='fn f(x: i64, n: u64) -> i64 requires { n > 0, n < 9 }'
check mixed_div 3 'SIGN_MISMATCH' "$h ensures |r| { r <= 0 || x > 0 } { x / n }"
check mixed_rem 3 'SIGN_MISMATCH' "$h ensures |r| { r < 9 } { x % n }"
check mixed_negation 3 'SIGN_MISMATCH' "$h ensures |r| { r <= 0 } { -n }"
check mixed_compare 3 'SIGN_MISMATCH' "$h ensures |r| { r < n } { -1 }"
check mixed_count 3 'SIGN_MISMATCH' 'fn f(v: Vec<u64>, k: i64) -> Vec<u64> ensures |r| { r.filter(|e| e < k).count() == 0 } { [] }'

# The count of any vector is at most its length, with no other fact in sight.
v='fn f(take v: Vec<u64>, x: u64) -> Vec<u64>'
n='r.filter(|e| e == x).count()'
o='old(v.filter(|e| e == x).count())'
proved count_range "$v ensures |r| { $n <= r.len(), $o <= old(v.len()) } { v }"
proved count_empty "$v requires { v.len() == 0 } ensures |r| { $n == 0, r.filter(|e| e < 3).count() == 0 } { v }"
proved count_fits "$v ensures |r| { $n == $o + 1 } { v.push(x); v }"
proved count_after_set "$v requires { v.len() > 0 } ensures |r| { $n <= r.len(), $n + 1 >= $o } { v[0] = 7; v }"
proved count_next "$v ensures |r| { $n + 1 > $o, r.len() + 1 > old(v.len()) } { v }"
failed length_range "fn f(v: Vec<u64>) -> u64 ensures |r| { r > 0 } { v.len() + 17293822569102704641 }"
proved count_all "$v requires { v.len() == 1, v[0] != x } ensures |r| { $n == r.len() } { v[0] = x; v }"
proved count_two "$v ensures |r| { $n + r.filter(|e| e < x).count() <= 2 } { let mut w: Vec<u64> = []; w.push(x); w }"
proved count_loop "$v ensures |r| { $n <= r.len() } { let mut i: u64 = 0;
    while i < v.len() invariant { i <= v.len(), v.filter(|e| e == x).count() <= v.len() } { v[i] = 5; i += 1; } v }"
check count_call 0 'PROVEN functions: 2' "fn g(take w: Vec<u64>) -> Vec<u64> ensures |r| { r.len() == 2 } { let mut u: Vec<u64> = []; u.push(1); u.push(1); u }
$v ensures |r| { $n < 3 } { let w = g(take v); w }"

# No fact about a count contradicts another one, whatever the vector holds.
for body in 'v' 'v.push(x); v' 'v.push(1); v.push(x); v[0] = x; v' \
    'let mut i: u64 = 0; while i < v.len() invariant { i <= v.len() } { v[i] = x; i += 1; } v'; do
    failed count_false "$v ensures |r| { $n <= r.len(), $o <= old(v.len()), r.filter(|e| e < x).count() <= r.len(), 1 == 0 } { $body }"
done
failed count_below "$v ensures |r| { $n < r.len() } { v }"
failed count_zero "$v ensures |r| { $n == 0 } { v }"
failed count_full "$v ensures |r| { $n == r.len() } { v }"
failed count_push "$v ensures |r| { $n == $o } { v.push(x); v }"
failed count_one "$v requires { v.len() > 0 } ensures |r| { $n + 1 <= r.len() } { v }"
failed count_loop_all "$v ensures |r| { $n == r.len() } { let mut i: u64 = 0;
    while i < v.len() invariant { i <= v.len() } { v[i] = 5; i += 1; } v }"

echo 'PASS i64 division, remainder and negation as in programs, and counts within the length'
