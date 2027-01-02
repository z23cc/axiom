#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/check.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-check.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

sh bootstrap/tests/numbers.sh

check_example() {
    name=${1##*/}
    "$compiler" "$AX_OBJ_MODE" "examples/$1.ax" "$out/$name.o"
    ax_link_bin "$out/$name" "$out/$name.o"
    "$out/$name" > "$out/$name.stdout"
    actual=$(tail -n 1 "$out/$name.stdout")
    if [ "$actual" != "[Axiom Stage-1 Native] $2" ]; then
        printf '%s: expected %s, got %s\n' "$1" "$2" "$actual" >&2
        exit 1
    fi
    printf 'PASS %s: %s\n' "$1" "$actual"
}

check_rejection() {
    cat > "$out/$1.ax"
    status=0
    "$compiler" "$AX_OBJ_MODE" "$out/$1.ax" "$out/$1.o" > "$out/$1.log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || [ -e "$out/$1.o" ] || ! grep -Fq "$3" "$out/$1.log"; then
        printf '%s: expected exit %s, diagnostic "%s" and no object, got exit %s\n' "$1" "$2" "$3" "$status" >&2
        cat "$out/$1.log" >&2
        exit 1
    fi
    printf 'PASS rejected %s (exit %s)\n' "$1" "$status"
}

check_example pure_core 42
check_example proof_views 16
check_example verification/inductive_loop_proof 5050
check_example bootstrap/bootstrap_target 3635586
check_example bootstrap_multifile/app_main 400
check_example ledger/edge 42
check_example systems/silicon_10m_gpu 100000060000000
check_example systems/soa_perf_bench 500014500000

check_rejection bad_syntax 2 'expected an expression' <<'AX'
module bad_syntax
fn main() -> u64 { 1 + }
AX

check_rejection bad_type 3 'expected u64, found bool' <<'AX'
module bad_type
fn main() -> u64 { true }
AX

check_rejection bad_contract 5 'Z3 Proof FAILED (counterexample found)' <<'AX'
module bad_contract
fn broken(x: u64) -> u64
    ensures |result| { result == x }
{
    0
}
fn main() -> u64 { broken(1) }
AX

for suite in pure ensures condition match invariants vec-param signed bulk struct enum literal-drop gpu-apply record-args vec-view generic nested-records if-values quantifiers ticket transaction callback filled labels module-path module-places loop-exit option-record record-proof ffi-types clock-audit state-fields escrow-server escrow-proof local-pre signed-proof arith-proof result-record u64-limits limits assert io-text ledger-proof str-methods text elements moves str-records enum-result visibility inherent json-value frontend vecmove ffi billing containers loops proof-mix echo resp names old-syntax ownership threads hw_crypto mir_opt backtrace tls13_live wasm_vec post_text_substrate; do
    sh "bootstrap/tests/$suite.sh" "$compiler"
done
