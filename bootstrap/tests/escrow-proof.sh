#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/escrow-proof.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-escrow-proof.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

example=examples/workspace_escrow
src=$out/escrow.ax
cp "$example/fees.ax" "$out/"
sed '/^@server durable table /,/^}/d; /^@server$/d' "$example/escrow.ax" > "$src"

sed 's/d\.amount - fee;/d.amount - fee + 1;/' "$src" > "$out/payout.ax"
sed 's/calc_fee(d\.amount, 250);/calc_fee(d.amount, 15000);/' "$src" > "$out/rate.ax"
sed 's/amount: 10_000/amount: 0/' "$src" > "$out/zero.ax"
# Even an unused receipt requires evaluating the arguments safely.
sed 's/record(payout, fee, ts)/record(payout, fee, ts + 1)/' "$src" > "$out/overflow.ax"

# Conservation must not depend on a particular value or on two calls agreeing.
assume_equal() {
    sed "s/seller_payout: payout/seller_payout: if $2 { payout } else { 0 }/" "$src" > "$out/$1.ax"
}
assume_equal clock 'ts == 0'
assume_equal receipt '_id == 1'
assume_equal clocks 'ts == Clock.now()'
assume_equal receipts '_id == AuditLog.record(payout, fee, ts)'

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

trace='Seller payout: 9750 | Platform fee: 250'
if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*release_deal#' "$AXIOM" check "$src"
    grep -q 'Proven .*fees__calc_fee#' "$out/log" || { cat "$out/log" >&2; exit 1; }
    expect 0 'audit_entries=1\] => 9750$' "$AXIOM" run "$src"
    grep -Fxq "$trace" "$out/log" || { cat "$out/log" >&2; exit 1; }
    expect 2 'postcondition_violated' "$AXIOM" check "$out/payout.ax"
    expect 2 'call precondition .*fees__calc_fee' "$AXIOM" check "$out/rate.ax"
    expect 1 'requires violated: .*d\.amount > 0' "$AXIOM" run "$out/zero.ax"
    for name in overflow clock receipt clocks receipts; do
        expect 2 'Needs Tier 2 Sim .*release_deal#' "$AXIOM" check "$out/$name.ax"
    done
fi

proven='Z3 Formal Verification: PROVEN functions: 2$'
expect 0 "$proven" "$compiler" --verify-only "$src"
grep -q 'VERIFY OK | modules: 2 ' "$out/log" || { cat "$out/log" >&2; exit 1; }
expect 0 "$proven" "$compiler" --llvm "$src" "$out/escrow.ll"
grep -Fq 'call i64 @axiom_clock_now()' "$out/escrow.ll"
grep -Fq 'call i64 @__axiom_audit_next()' "$out/escrow.ll"
set -- "$out/escrow.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c runtime/ax_hal.c runtime/ax_net.c -o "$out/escrow"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/escrow" > "$out/actual"
printf '%s\n' "$trace" '[Axiom Stage-1 Native] 9750' > "$out/expected"
diff -u "$out/expected" "$out/actual"

# main has no contract, so only --verify-only requires a static proof at this call.
expect 5 "UNPROVEN \`requires\` of \`release_deal\`" "$compiler" --verify-only "$out/zero.ax"
failure="UNPROVEN \`release_deal\`: the contracts of the functions that it calls do not imply it"
for name in payout rate overflow clock receipt clocks receipts; do
    expect 5 "$failure" "$compiler" --verify-only "$out/$name.ax"
    expect 5 "$failure" "$compiler" --llvm "$out/$name.ax" "$out/rejected.ll"
    if [ -e "$out/rejected.ll" ]; then
        echo "$name: unexpected IR after rejection" >&2
        exit 1
    fi
done

echo 'PASS escrow fee and release proofs, LLVM execution and rejection of unsafe effect assumptions'
