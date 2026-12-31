#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/filled.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-filled.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

{
    echo 'module demo'
    sed -n '/^fn filled(/,/^}/p' examples/proof_views.ax
    echo 'fn main() -> u64 { 0 }'
} > "$out/filled.ax"

# Change every name and argument position. The index bound follows by transitivity.
cat > "$out/lookup.ax" <<'AX'
module demo
fn lookup(pos: u64, cap: u64, size: u64) -> u64
    requires { pos <= cap, cap < size, size <= 37 }
    ensures |value| { pos == value }
{
    let mut data = Vec.new();
    let mut cursor: u64 = 0;
    while cursor < size {
        data.push(cursor);
        cursor += 1;
    }
    data.get(pos)
}
fn main() -> u64 { 0 }
AX
sed 's/cap < size/cap <= size/' "$out/lookup.ax" > "$out/equality.ax"

variant() {
    sed "$2" "$out/filled.ax" > "$out/$1.ax"
}

variant wrong_post 's/r == j/r != j/'
variant missing 's/j < n, //'
variant weak 's/j < n/j <= n/'
# Keep the postcondition consistent with the read. Only the bound fails.
variant past_end 's/get(j)/get(n)/; s/r == j/r == n/'
variant short_loop 's/i < n/i < j/'

# None of these loops justifies using the inferred sequence at the final read.
variant start 's/: u64 = 0/: u64 = 1/'
variant step 's/+= 1/+= 2/'
variant payload 's/push(i)/push(i + 1)/'
variant reversed '/v.push(i);/d; s/i += 1;/i += 1; v.push(i);/'
variant twice 's/v.push(i);/v.push(i); v.push(i);/'
variant nonempty 's/while/v.push(7); while/'
variant overwritten 's/v.get(j)/v.set(0, 7); v.get(j)/'
variant other 's/while/let mut w = Vec.new(); while/; s/v.get/w.get/'

expect() {
    expected=$1
    diagnostic=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' \
            "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

invalid='wrong_post missing weak past_end short_loop'
unsupported='start step payload reversed twice nonempty overwritten other'
if [ -n "${AXIOM:-}" ]; then
    for name in filled lookup; do
        expect 0 "Proven (SMT_T1)  $name#" "$AXIOM" check "$out/$name.ax"
    done
    expect 2 'vec bounds safety: data[pos]' "$AXIOM" check "$out/equality.ax"
    for name in $invalid $unsupported; do
        expect 2 'Needs Tier 2 Sim  filled#' "$AXIOM" check "$out/$name.ax"
    done
fi

for name in filled lookup; do
    expect 0 'Z3 Formal Verification: PROVEN functions: 1' "$compiler" --verify-only "$out/$name.ax"
done
failed='Proof FAILED (counterexample found) for'
expect 5 "$failed \`lookup\`" "$compiler" --verify-only "$out/equality.ax"
for name in $invalid; do
    expect 5 "$failed \`filled\`" "$compiler" --verify-only "$out/$name.ax"
done
for name in $unsupported; do
    expect 5 "UNPROVEN \`filled\`" "$compiler" --verify-only "$out/$name.ax"
done

echo 'PASS inferred sequence and bounds for local Vec push loops'
