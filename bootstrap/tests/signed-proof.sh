#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo "usage: $0 ABS_COMPILER" >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-signed-proof.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n' \
            "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

# Keep the actual RESP counter contracts and bodies, without the server or imports.
sed -n '1p; /^fn increment(/,/^}/p; /^fn decrement(/,/^}/p' examples/resp_kv/core.ax > "$out/steps.ax"
cat >> "$out/steps.ax" <<'AX'
fn main() -> u64 ensures |r| { r == 42 } {
    let lo = increment(I64.MIN);
    let hi = decrement(I64.MAX);
    if lo >= 0 || hi <= 0 { return 0; }
    if lo != -9223372036854775807 || hi != 9223372036854775806 { return 1; }
    if decrement(lo) != I64.MIN || increment(hi) != I64.MAX { return 2; }
    if increment(-1) != 0 || decrement(0) != -1 { return 3; }
    42
}
AX
sed 's/increment(I64.MIN)/increment(I64.MAX)/' "$out/steps.ax" > "$out/call_max.ax"
sed 's/decrement(I64.MAX)/decrement(I64.MIN)/' "$out/steps.ax" > "$out/call_min.ax"

fixture() {
    printf 'module %s\nfn step(%s) -> i64 %s { %s }\nfn main() -> u64 { 0 }\n' \
        "$1" "$2" "$3" "$4" > "$out/$1.ax"
}

# Even though the final mathematical result is x, the first operation can overflow.
fixture add_max 'x: i64' 'ensures |r| { r == x }' 'x + 1 - 1'
fixture sub_min 'x: i64' 'ensures |r| { r == x }' 'x - 1 + 1'
fixture add_min 'x: i64' 'ensures |r| { r == x }' 'x + (-1) + 1'
fixture sub_max 'x: i64' 'ensures |r| { r == x }' 'x - (-1) - 1'
fixture post_overflow 'x: i64' 'ensures |r| { r + 1 > x }' 'x'
fixture pre_overflow 'x: i64' 'requires { x + 1 > x } ensures |r| { r == x }' 'x'
fixture negative 'x: i64' 'ensures |r| { r >= 0 }' 'x'
fixture impossible 'x: i64' 'requires { x < I64.MIN } ensures |r| { r == x }' 'x'

fixture mul 'x: i64' 'ensures |r| { r == x }' 'x * 1'
fixture div 'x: i64' 'ensures |r| { r == x }' 'x / 1'
fixture rem 'x: i64' 'ensures |r| { r == 0 }' 'x % 1'
fixture negate 'x: i64' 'requires { x > I64.MIN } ensures |r| { r == 0 - x }' '-x'

# Rust asks for a conversion here. The self-hosted prover has no meaning for it.
fixture mixed_add 'x: i64, y: u64' 'requires { y == 0 } ensures |r| { r == x }' 'x + y'
fixture mixed_cmp 'x: i64, y: u64' 'requires { y == 0, x < y } ensures |r| { r < 0 }' 'x'

overflows='add_max sub_min add_min sub_max post_overflow'
supported='mul div rem negate'
unsupported='mixed_add mixed_cmp'
if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*main#' "$AXIOM" check "$out/steps.ax"
    grep -Eq 'Proven .*increment#' "$out/log"
    grep -Eq 'Proven .*decrement#' "$out/log"
    expect 0 '=> 42$' "$AXIOM" run "$out/steps.ax"
    for name in call_max call_min; do
        expect 2 'callee_precondition_violated' "$AXIOM" check "$out/$name.ax"
    done
    for name in $overflows; do
        expect 2 'i64_overflow' "$AXIOM" check "$out/$name.ax"
    done
    expect 2 'postcondition_violated' "$AXIOM" check "$out/negative.ax"
    expect 2 'unsatisfiable_requires' "$AXIOM" check "$out/impossible.ax"
    for name in $supported; do
        expect 0 'Proven .*step#' "$AXIOM" check "$out/$name.ax"
    done
    for name in $unsupported; do
        expect 2 'SIGN_MISMATCH' "$AXIOM" check "$out/$name.ax"
    done
fi

proven='Z3 Formal Verification: PROVEN functions: 3$'
expect 0 "$proven" "$compiler" --verify-only "$out/steps.ax"
expect 0 "$proven" "$compiler" --llvm "$out/steps.ax" "$out/steps.ll"
set -- "$out/steps.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/steps"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/steps"

reject() {
    expect 5 "$2" "$compiler" --verify-only "$out/$1.ax"
    expect 5 "$2" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    test ! -e "$out/$1.ll"
}

for name in $overflows negative; do
    reject "$name" "Proof FAILED .*counterexample found.*\`step\`"
done
reject pre_overflow "Proof FAILED .*unsafe \`requires\`.*\`step\`"
reject impossible "Proof FAILED .*no input satisfies.*\`step\`"
for name in call_max call_min; do
    reject "$name" "UNPROVEN \`main\`: the contracts of the functions that it calls do not imply it"
done
for name in $supported; do
    expect 0 'PROVEN functions: 1$' "$compiler" --verify-only "$out/$name.ax"
done
for name in $unsupported; do
    reject "$name" "UNPROVEN \`step\`.*(i64|signed)"
done

echo 'PASS signed RESP counter contracts, checked arithmetic and proof refusals'
