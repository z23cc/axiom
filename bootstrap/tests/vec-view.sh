#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/vec-view.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-vec-view.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

sed -n '/^fn first(/,/^}/p' examples/proof_views.ax | sed -E -f bootstrap/tests/elements.sed > "$out/first"
test -s "$out/first"
program() {
    {
        echo 'module demo'
        cat "$out/first"
        cat
    } > "$out/$1.ax"
}

program first <<'AX'
fn main() -> u64 { 0 }
AX
sed '/requires/d' "$out/first.ax" > "$out/missing.ax"
sed 's/ == / != /' "$out/first.ax" > "$out/wrong.ax"
# Keep the postcondition equal to the body. Only the bound fails for a singleton.
sed 's/v\[0\]/v[1]/g' "$out/first.ax" > "$out/second.ax"

# The callee's view must refer to the caller's actual argument.
program forward <<'AX'
fn forward(xs: Vec<u64>) -> u64
    requires { xs.view().len() > 0 }
    ensures |r| { r == xs.view().get(0) }
{
    first(xs)
}
fn main() -> u64 { 0 }
AX
program nonempty <<'AX'
fn main() -> u64 { let v = [5, 6, 7]; first(v) }
AX
program empty <<'AX'
fn main() -> u64 { let v = Vec.new(); first(v) }
AX

expect() {
    label=$1
    expected=$2
    diagnostic=$3
    shift 3
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log"; then
        printf '%s (%s): expected exit %s and "%s", got exit %s\n' \
            "$label" "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/$label.ax" "$out/log" >&2
        exit 1
    fi
}

if [ -n "${AXIOM:-}" ]; then
    expect first 0 'Proven (SMT_T1)  first#' "$AXIOM" check "$out/first.ax"
    expect missing 2 'v.len = 0' "$AXIOM" check "$out/missing.ax"
    expect wrong 2 'postcondition_violated' "$AXIOM" check "$out/wrong.ax"
    expect second 2 'vec bounds safety: v[1]' "$AXIOM" check "$out/second.ax"
    expect forward 0 'Proven (SMT_T1)  forward#' "$AXIOM" check "$out/forward.ax"
    expect nonempty 0 '=> 5' "$AXIOM" run "$out/nonempty.ax"
    expect empty 1 'requires violated' "$AXIOM" run "$out/empty.ax"
fi

expect first 0 'PROVEN functions: 1' "$compiler" --verify-only "$out/first.ax"
for case_name in missing wrong second; do
    expect "$case_name" 5 "Proof FAILED (counterexample found) for \`first\`" \
        "$compiler" --verify-only "$out/$case_name.ax"
done
expect forward 0 'PROVEN functions: 2' "$compiler" --verify-only "$out/forward.ax"

for case_name in nonempty empty; do
    path=$out/$case_name
    if [ "$case_name" = nonempty ]; then
        expect "$case_name" 0 'PROVEN functions: 1' "$compiler" --verify-only "$path.ax"
        expect "$case_name" 0 'PROVEN functions: 1' "$compiler" --llvm "$path.ax" "$path.ll"
    else
        expect "$case_name" 5 "UNPROVEN \`requires\` of \`first\`" "$compiler" --verify-only "$path.ax"
        expect "$case_name" 0 'checked when the program runs: 1' "$compiler" --llvm "$path.ax" "$path.ll"
    fi
    set -- "$path.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$path"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
done

expect nonempty 0 '[Axiom Stage-1 Native] 5' "$out/nonempty"
# A bounds panic also exits 102. The precondition must fire first.
expect empty 102 'assertion failed' "$out/empty"

echo 'PASS Vec<u64> proof views and runtime preconditions'
