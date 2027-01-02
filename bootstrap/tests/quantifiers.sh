#!/bin/sh
# Run from the repository root.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/quantifiers.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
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
    ax_link_bin "$out/$1" "$out/$1.o" runtime/axiom_core.c runtime/ax_bytes_hw.c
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
    (1..v.len()).all(|i| v[i - 1] <= v[i]) &&
        !(0..v.len()).any(|i| v[i] == 0)
}
fn single(v: Vec<u64>) -> bool
    requires { v.len() == 1 }
    ensures |r| { r == (v[0] == 18446744073709551615) }
{
    (0..v.len()).any(|i| v[i] == 18446744073709551615)
}
fn main() -> u64 { 0 }
AX

cat > "$out/boundaries.ax" <<'AX'
pure module boundaries
fn adjacent(v: Vec<u64>) -> bool {
    (0..v.len()).all(|i| i == 0 || v[i - 1] <= v[i]) &&
        !(0..v.len()).any(|i| i > 0 && v[i - 1] > v[i])
}
fn middle(v: Vec<u64>) -> bool {
    (1..3).all(|i| v[i] != 0) &&
        (1..3).any(|i| v[i] == 18446744073709551615)
}
fn short(v: Vec<u64>) -> bool {
    (0..2).any(|i| v[i] == 7) && !(0..2).all(|i| v[i] != 7)
}
fn main() -> u64 {
    let empty: Vec<u64> = [];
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
    requires { v.len() == 0, (0..v.len()).any(|i| v[i] == 7) }
    ensures |r| { r == 42 }
{ 42 }
fn main() -> u64 { 0 }
AX

sed 's/v\[i\] == key/v[i] != key/' "$out/contracts.ax" > "$out/wrong.ax"

# Negation must not hide the invalid index at i = 0.
cat > "$out/unsafe_entry.ax" <<'AX'
pure module unsafe_entry
fn f(v: Vec<u64>) -> u64
    requires { !(0..v.len()).any(|i| v[i - 1] == 0) }
    ensures |r| { r == 42 }
{ 42 }
fn main() -> u64 { 0 }
AX

# Equality is tautological only if both operands can be evaluated.
cat > "$out/overflow.ax" <<'AX'
pure module overflow
fn f(v: Vec<u64>) -> bool
    ensures |r| { r }
{ (0..v.len()).all(|i| v[i] + 1 == v[i] + 1) }
fn main() -> u64 { 0 }
AX

cat > "$out/bad_all.ax" <<'AX'
pure module bad_all
fn f(v: Vec<u64>) -> bool { (0..v.len()).all(|i| v[i]) }
fn main() -> u64 { 0 }
AX
cat > "$out/bad_any.ax" <<'AX'
pure module bad_any
fn f(v: Vec<u64>) -> bool
    ensures |r| { r == (0..v.len()).any(|i| i) }
{ true }
fn main() -> u64 { 0 }
AX


expect 0 'PROVEN functions: 4$' "$compiler" --verify-only "$out/contracts.ax"
expect 0 'PROVEN functions: 2$' "$compiler" --verify-only "$out/domains.ax"
expect 5 'Proof FAILED .*no input satisfies' "$compiler" --verify-only "$out/impossible.ax"
expect 5 "Proof FAILED .*counterexample found.*\`member\`" "$compiler" --verify-only "$out/wrong.ax"
expect 5 "unsafe \`requires\`" "$compiler" --verify-only "$out/unsafe_entry.ax"
expect 5 'Proof FAILED .*counterexample found' "$compiler" --verify-only "$out/overflow.ax"
for name in bad_all bad_any; do
    expect 3 'expected bool' "$compiler" "$AX_OBJ_MODE" "$out/$name.ax" "$out/$name.o"
    test ! -e "$out/$name.o"
done

for src in "$queries" "$out/inversion.ax"; do
    name=${src##*/}
    name=${name%.ax}
    if [ "$src" = "$queries" ]; then
        expect 0 'PROVEN functions: 4' "$compiler" --verify-only "$src"
        expect 0 'PROVEN functions: 4' "$compiler" "$AX_OBJ_MODE" "$src" "$out/$name.o"
    else
        expect 5 "UNPROVEN \`requires\` of \`ordered_pair\`" "$compiler" --verify-only "$src"
        expect 0 'checked when the program runs: 1$' "$compiler" "$AX_OBJ_MODE" "$src" "$out/$name.o"
    fi
    grep -q 'PROVEN functions: 4$' "$out/log"
    link_llvm "$name"
done
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/queries"
expect 102 'assertion failed' "$out/inversion"

for name in boundaries bounds; do
    "$compiler" "$AX_OBJ_MODE" "$out/$name.ax" "$out/$name.o"
    link_llvm "$name"
done
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/boundaries"
expect 102 'out of bounds' "$out/bounds"

echo 'PASS range quantifiers, contracts and short-circuit evaluation'
