#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/labels.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-labels.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Compile just the example's audited function and the required entry point.
source_ax=$out/public.ax
{
    echo 'module demo'
    sed -n '/^fn public_value(/,/^}/p' examples/proof_views.ax
    echo 'fn main() -> u64 { 0 }'
} > "$source_ax"
grep -Fq 'audit declassify(s)' "$source_ax"

sed 's/audit declassify(s)/declassify(s)/' "$source_ax" > "$out/unaudited.ax"
sed 's/audit declassify(s)/audit s/' "$source_ax" > "$out/incomplete.ax"
sed 's/audit declassify(s)/audit declassify(x)/' "$source_ax" > "$out/plain.ax"
sed 's/audit declassify(s)/s/' "$source_ax" > "$out/guard.ax"
sed 's/{ 0 }/{ public_value(42, 1) }/' "$source_ax" > "$out/argument.ax"
cp "$source_ax" "$out/owner.ax"
echo 'fn forward(t: Secret<guest, u64>) -> u64 { public_value(42, t) }' >> "$out/owner.ax"

flow() {
    cat > "$out/$1.ax" <<AX
module demo
fn identity(x: u64) -> u64 { x }
fn reveal(s: Secret<owner, u64>) -> u64 { $2 }
fn main() -> u64 { 0 }
AX
}
flow return 's'
flow local 'let k: u64 = s; k'
flow arithmetic 's +% 1'
flow call 'identity(s)'
# Declassification releases the expression result only.
flow reuse 'let k = audit declassify(s); s'

rust_check() {
    status=0
    "$AXIOM" check "$out/$1.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || ! grep -Fq "$3" "$out/log"; then
        echo "$1: expected Rust exit $2 and '$3', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

if [ -n "${AXIOM:-}" ]; then
    rust_check public 0 'public_value#'
    rust_check unaudited 1 'unexpected token Declassify'
    rust_check incomplete 1 "expected 'declassify'"
    rust_check guard 2 '[COND_NOT_BOOL]'
    rust_check call 2 '[INFO_FLOW_SECRET_LEAK]'
    for name in return reuse; do
        rust_check "$name" 2 '[RETURN_TYPE_MISMATCH]'
    done
    for name in argument owner local arithmetic; do
        rust_check "$name" 2 '[TYPE_MISMATCH]'
    done
    # Rust permits declassifying a plain value. Bootstrap requires a Secret parameter.
    rust_check plain 0 'public_value#'
fi

"$compiler" --llvm "$source_ax" "$out/public.ll"
sed -n '/^define i64 @s1_fn_public_value(/,/^}/p' "$out/public.ll" > "$out/function"
if ! grep -Fq '; audit declassify(s) : Secret<owner, u64>' "$out/function"; then
    echo 'public_value: expected the audited parameter and its label in LLVM IR' >&2
    cat "$out/function" >&2
    exit 1
fi
clang -Wno-override-module -c "$out/public.ll" -o "$out/public.o"

for name in unaudited incomplete plain guard argument owner return local arithmetic call reuse; do
    status=0
    "$compiler" --llvm "$out/$name.ax" "$out/$name.ll" > "$out/log" 2>&1 || status=$?
    if { [ "$status" -ne 2 ] && [ "$status" -ne 3 ]; } ||
        ! grep -Fq '[axiomc-self] error:' "$out/log" || [ -e "$out/$name.ll" ]; then
        echo "$name: expected a parse or type error without IR, got exit $status" >&2
        cat "$out/$name.ax" "$out/log" >&2
        exit 1
    fi
done

echo 'PASS audited declassification and rejected Secret flows'
