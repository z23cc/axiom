#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/ticket.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
ticket=examples/typestate/ticket.ax
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-ticket.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Constant 42 still works for main, but violates admit's contract for other seats.
sed 's/seat: ticket\.seat/seat: 42/' "$ticket" > "$out/changed.ax"
sed 's/admit(take ticket)/admit(ticket)/' "$ticket" > "$out/missing.ax"
sed 's/^    entry\.seat$/    ticket.seat/' "$ticket" > "$out/read.ax"
sed 's/let entry =/let first = admit(take ticket); let entry =/' "$ticket" > "$out/twice.ax"
sed 's/let entry = admit(take ticket);/let first = admit(take ticket); let entry = admit(take first);/' \
    "$ticket" > "$out/state.ax"
sed 's/let entry = admit(take ticket);/let copy = ticket; let first = admit(take ticket); let entry = admit(take copy);/' \
    "$ticket" > "$out/copy.ax"

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*admit#' "$AXIOM" check "$ticket"
    grep -q 'Proven .*main#' "$out/log" || { cat "$out/log" >&2; exit 1; }
    expect 0 ' => 42$' "$AXIOM" run "$ticket"
    expect 2 'Proof Failed .*admit#' "$AXIOM" check "$out/changed.ax"
    expect 2 'AFFINE_MISSING_TAKE' "$AXIOM" check "$out/missing.ax"
    expect 2 'AFFINE_USE_AFTER_MOVE' "$AXIOM" check "$out/read.ax"
    expect 2 'AFFINE_USE_AFTER_MOVE' "$AXIOM" check "$out/twice.ax"
    expect 2 'AFFINE_USE_AFTER_MOVE' "$AXIOM" check "$out/copy.ax"
    expect 2 'TYPE_MISMATCH' "$AXIOM" check "$out/state.ax"
fi

expect 0 'Z3 Formal Verification: PROVEN functions: 2$' "$compiler" --verify-only "$ticket"
"$compiler" --llvm "$ticket" "$out/ticket.ll"
set -- "$out/ticket.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/ticket"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/ticket" > "$out/actual"
echo '[Axiom Stage-1 Native] 42' > "$out/expected"
diff -u "$out/expected" "$out/actual"

reject() {
    expect "$3" "$4" "$compiler" "$1" "$2" "$out/rejected.bin"
    if [ -e "$out/rejected.bin" ]; then
        echo "$1 $2: unexpected output file after rejection" >&2
        exit 1
    fi
}

reject --llvm "$out/changed.ax" 5 "Proof FAILED .*for \`admit\`"
reject --llvm "$out/missing.ax" 3 "requires \`take\`"
reject --llvm "$out/read.ax" 3 'use of moved'
reject --llvm "$out/twice.ax" 3 'use of moved'
# Bootstrap rejects the alias at its declaration. Rust rejects the second move.
reject --llvm "$out/copy.ax" 3 'cannot copy'
reject --llvm "$out/state.ax" 3 'expected Ticket<Issued>, found Ticket<Admitted>'
for backend in --wasm --arm64 --x86_64; do
    reject "$backend" "$ticket" 6 'use --llvm'
done

echo 'PASS ticket typestate contracts, moves and LLVM execution'
