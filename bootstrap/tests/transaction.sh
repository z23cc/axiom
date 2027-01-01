#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/transaction.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
tx=examples/typestate/transaction.ax
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-transaction.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Change only contracts, keeping the executable behavior identical.
sed 's/p\.debit\.after == tx\.balance - amount/p.debit.after == tx.balance/' "$tx" > "$out/prepare.ax"
sed 's/done\.balance == tx\.debit\.after/done.balance == tx.debit.before/' "$tx" > "$out/commit.ax"
sed 's/done\.balance == tx\.debit\.before/done.balance == tx.debit.after/' "$tx" > "$out/rollback.ax"
sed 's/else { balance }/else { balance - amount }/' "$tx" > "$out/settle.ax"

misuse() {
    cat "$tx" > "$out/$1.ax"
    printf '\nfn bad(take p: Transaction<%s>) -> u64 { %s }\n' "$2" "$3" >> "$out/$1.ax"
}
misuse missing Prepared 'let done = commit(p); done.balance'
misuse twice Prepared 'let done = commit(take p); let again = rollback(take p); again.balance'
misuse read Open 'let pending = prepare(take p, 8); p.balance'
misuse early Open 'let done = commit(take p); done.balance'
misuse late Committed 'let cancelled = rollback(take p); cancelled.balance'
misuse omitted Prepared 'p.debit.before'
misuse one_arm Prepared 'if p.debit.before > 3 { let done = commit(take p); done.balance } else { let n = 3; n }'
misuse one_branch Prepared 'if p.debit.before > 3 { let done = commit(take p); } 3'

# Each replacement preserves the balance but leaves pending live in just one arm.
sed '/let done = commit(take pending);/d; s/^        done\.balance$/        pending.debit.after/' \
    "$tx" > "$out/no_commit.ax"
sed '/let cancelled = rollback(take pending);/d; s/^        cancelled\.balance$/        pending.debit.before/' \
    "$tx" > "$out/no_rollback.ax"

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
    expect 0 'Proven .*begin#' "$AXIOM" check "$tx"
    for fn in prepare commit rollback settle main; do
        grep -q "Proven .*$fn#" "$out/log" || { cat "$out/log" >&2; exit 1; }
    done
    expect 0 ' => 42$' "$AXIOM" run "$tx"
    for fn in prepare commit rollback settle; do
        expect 2 "Proof Failed .*$fn#" "$AXIOM" check "$out/$fn.ax"
    done
    expect 2 'AFFINE_MISSING_TAKE' "$AXIOM" check "$out/missing.ax"
    expect 2 'AFFINE_USE_AFTER_MOVE' "$AXIOM" check "$out/twice.ax"
    expect 2 'AFFINE_USE_AFTER_MOVE' "$AXIOM" check "$out/read.ax"
    expect 2 'TYPE_MISMATCH' "$AXIOM" check "$out/early.ax"
    expect 2 'TYPE_MISMATCH' "$AXIOM" check "$out/late.ax"
    for name in omitted one_arm one_branch; do
        expect 2 'LINEAR_UNCONSUMED_STATE' "$AXIOM" check "$out/$name.ax"
    done
    for name in no_commit no_rollback; do
        expect 0 'Proven .*settle#' "$AXIOM" check "$out/$name.ax"
    done
fi

# The original main checks rollback returns 50 before returning commit's 42.
expect 0 'Z3 Formal Verification: PROVEN functions: 6$' "$compiler" --verify-only "$tx"
"$compiler" --llvm "$tx" "$out/transaction.ll"
set -- "$out/transaction.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/transaction"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/transaction" > "$out/actual"
echo '[Axiom Stage-1 Native] 42' > "$out/expected"
diff -u "$out/expected" "$out/actual"

reject() {
    expect "$2" "$3" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    if [ -e "$out/$1.ll" ]; then
        echo "$1: unexpected IR after rejection" >&2
        exit 1
    fi
}

for fn in prepare commit rollback; do
    reject "$fn" 5 "Proof FAILED .*for \`$fn\`"
done
reject settle 5 "UNPROVEN \`settle\`: the contracts of the functions that it calls do not imply it"
reject missing 3 "requires \`take\`"
reject twice 3 'use of moved'
reject read 3 'use of moved'
reject early 3 'expected Transaction<Prepared>, found Transaction<Open>'
reject late 3 'expected Transaction<Prepared>, found Transaction<Committed>'
reject omitted 3 'unconsumed typestate parameter'
reject one_arm 3 'unconsumed typestate parameter'
reject one_branch 3 'inconsistent typestate move'
# A local typestate can end unused. Only the one of a parameter must go on.
for name in no_commit no_rollback; do
    expect 0 'PROVEN functions: 6$' "$compiler" --verify-only "$out/$name.ax"
done

echo 'PASS transaction contracts, branch ownership and LLVM execution'
