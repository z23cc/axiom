#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/quantifiers.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-quantifiers.XXXXXXXX")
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

link_llvm() {
    set -- "$out/$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
}

queries=examples/quantifiers/queries.ax
# Isolate the four contracts from the call with a local Vec in main.
sed '/^fn main(/,$d' "$queries" > "$out/functions"
cat "$out/functions" - > "$out/contracts.ax" <<'AX'
fn main() -> u64 { 0 }
AX

# The selected pair is ordered. Only the last pair violates the quantifier.
cat "$out/functions" - > "$out/inversion.ax" <<'AX'
fn main() -> u64 {
    let v = [0, 2, 1];
    if ordered_pair(v, 1) { return 42; }
    0
}
AX

cat > "$out/domains.ax" <<'AX'
pure module domains
fn empty(v: Vec<u64>) -> bool
    requires { v.len() == 0 }
    ensures |r| { r }
{
    Range.new(1, v.len()).all(|i| v[i - 1] <= v[i]) &&
        !Range.new(0, v.len()).any(|i| v[i] == 0)
}
fn single(v: Vec<u64>) -> bool
    requires { v.len() == 1 }
    ensures |r| { r == (v[0] == 18446744073709551615) }
{
    Range.new(0, v.len()).any(|i| v[i] == 18446744073709551615)
}
fn main() -> u64 { 0 }
AX

cat > "$out/boundaries.ax" <<'AX'
pure module boundaries
fn adjacent(v: Vec<u64>) -> bool {
    Range.new(0, v.len()).all(|i| i == 0 || v[i - 1] <= v[i]) &&
        !Range.new(0, v.len()).any(|i| i > 0 && v[i - 1] > v[i])
}
fn middle(v: Vec<u64>) -> bool {
    Range.new(1, 3).all(|i| v[i] != 0) &&
        Range.new(1, 3).any(|i| v[i] == 18446744073709551615)
}
fn short(v: Vec<u64>) -> bool {
    Range.new(0, 2).any(|i| v[i] == 7) && !Range.new(0, 2).all(|i| v[i] != 7)
}
fn main() -> u64 {
    let empty = Vec.new();
    let one = [7];
    let sorted = [0, 7, 18446744073709551615];
    let values = [0, 7, 18446744073709551615, 0];
    if !adjacent(empty) || !adjacent(one) || !adjacent(sorted) { return 1; }
    if adjacent(values) || !middle(values) { return 2; }
    if !short(one) { return 3; }
    42
}
AX
# With a first-element miss the same any must reach the invalid second read.
sed 's/let one = \[7\];/let one = [8];/' "$out/boundaries.ax" > "$out/bounds.ax"

cat > "$out/impossible.ax" <<'AX'
pure module impossible
fn f(v: Vec<u64>) -> u64
    requires { v.len() == 0, Range.new(0, v.len()).any(|i| v[i] == 7) }
    ensures |r| { r == 42 }
{ 42 }
fn main() -> u64 { 0 }
AX

sed 's/v\[i\] == key/v[i] != key/' "$out/contracts.ax" > "$out/wrong.ax"

# Negation must not hide the invalid index at i = 0.
cat > "$out/unsafe_entry.ax" <<'AX'
pure module unsafe_entry
fn f(v: Vec<u64>) -> u64
    requires { !Range.new(0, v.len()).any(|i| v[i - 1] == 0) }
    ensures |r| { r == 42 }
{ 42 }
fn main() -> u64 { 0 }
AX

# Equality is tautological only if both operands can be evaluated.
cat > "$out/overflow.ax" <<'AX'
pure module overflow
fn f(v: Vec<u64>) -> bool
    ensures |r| { r }
{ Range.new(0, v.len()).all(|i| v[i] + 1 == v[i] + 1) }
fn main() -> u64 { 0 }
AX

cat > "$out/bad_all.ax" <<'AX'
pure module bad_all
fn f(v: Vec<u64>) -> bool { Range.new(0, v.len()).all(|i| v[i]) }
fn main() -> u64 { 0 }
AX
cat > "$out/bad_any.ax" <<'AX'
pure module bad_any
fn f(v: Vec<u64>) -> bool
    ensures |r| { r == Range.new(0, v.len()).any(|i| i) }
{ true }
fn main() -> u64 { 0 }
AX

if [ -n "${AXIOM:-}" ]; then
    expect 0 '=> 42$' "$AXIOM" run "$queries"
    expect 0 'Proven .*member#' "$AXIOM" check "$out/contracts.ax"
    expect 0 'Proven .*single#' "$AXIOM" check "$out/domains.ax"
    expect 0 '=> 42$' "$AXIOM" run "$out/boundaries.ax"
    expect 1 'out of bounds' "$AXIOM" run "$out/bounds.ax"
    expect 1 'requires violated' "$AXIOM" run "$out/inversion.ax"
    expect 2 'unsatisfiable_requires' "$AXIOM" check "$out/impossible.ax"
    expect 2 'postcondition_violated' "$AXIOM" check "$out/wrong.ax"
    # Rust leaves both safety obligations for simulation.
    for name in unsafe_entry overflow; do
        expect 2 'Needs Tier 2 Sim .*f#' "$AXIOM" check "$out/$name.ax"
    done
    for name in bad_all bad_any; do
        expect 2 '\[TYPE_MISMATCH\].*returns bool' "$AXIOM" check "$out/$name.ax"
    done
fi

expect 0 'PROVEN functions: 4$' "$compiler" --verify-only "$out/contracts.ax"
expect 0 'PROVEN functions: 2$' "$compiler" --verify-only "$out/domains.ax"
expect 5 'Proof FAILED .*no input satisfies' "$compiler" --verify-only "$out/impossible.ax"
expect 5 "Proof FAILED .*counterexample found.*\`member\`" "$compiler" --verify-only "$out/wrong.ax"
expect 5 "unsafe \`requires\`" "$compiler" --verify-only "$out/unsafe_entry.ax"
expect 5 'Proof FAILED .*counterexample found' "$compiler" --verify-only "$out/overflow.ax"
for name in bad_all bad_any; do
    expect 3 'expected bool' "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
    test ! -e "$out/$name.ll"
done

for src in "$queries" "$out/inversion.ax"; do
    name=${src##*/}
    name=${name%.ax}
    if [ "$src" = "$queries" ]; then
        expect 0 'PROVEN functions: 4' "$compiler" --verify-only "$src"
        expect 0 'PROVEN functions: 4' "$compiler" --llvm "$src" "$out/$name.ll"
    else
        expect 5 "UNPROVEN \`requires\` of \`ordered_pair\`" "$compiler" --verify-only "$src"
        expect 0 'checked when the program runs: 1$' "$compiler" --llvm "$src" "$out/$name.ll"
    fi
    grep -q 'PROVEN functions: 4$' "$out/log"
    link_llvm "$name"
done
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/queries"
expect 102 'assertion failed' "$out/inversion"

for name in boundaries bounds; do
    "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
    link_llvm "$name"
done
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/boundaries"
expect 102 'out of bounds' "$out/bounds"

echo 'PASS range quantifiers, contracts and short-circuit evaluation'
