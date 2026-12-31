#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/state-fields.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-state-fields.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Isolate workspace_escrow's release_deal from Clock, AuditLog and fee arithmetic.
# The fee parameter carries calc_fee's guarantee. Reverse the initializer order
# and use the fee separately so a swapped layout cannot pass by conservation alone.
src="$out/escrow.ax"
cat > "$src" <<'AX'
pure module escrow

typestate Deal {
    Funded { amount: u64 },
    Released { seller_payout: u64, platform_fee: u64 },
    Settled { total: u64 },
}

fn release_deal(take d: Deal<Funded>, fee: u64) -> Deal<Released>
    requires { d.amount > 0, d.amount <= 1000000000000, fee <= d.amount }
    ensures |res| {
        res.seller_payout + res.platform_fee == d.amount,
        res.platform_fee == fee,
    }
{
    let payout = d.amount - fee;
    new Deal.Released { platform_fee: fee, seller_payout: payout }
}

fn settle(take r: Deal<Released>, amount: u64) -> Deal<Settled>
    requires { r.platform_fee <= amount, r.seller_payout == amount - r.platform_fee }
    ensures |v| { v.total == amount }
{
    new Deal.Settled { total: r.seller_payout + r.platform_fee }
}

fn main() -> u64
    ensures |v| { v == 9750 }
{
    let deal = new Deal.Funded { amount: 10000 };
    let released = release_deal(take deal, 250);
    let fee = released.platform_fee;
    let done = settle(take released, 10000);
    done.total - fee
}
AX

sed 's/seller_payout: u64,/seller_payout: u64, seller_payout: u64,/' "$src" > "$out/decl.ax"
sed 's/platform_fee: fee, //' "$src" > "$out/missing.ax"
sed 's/platform_fee: fee,/platform_fee: fee, platform_fee: 0,/' "$src" > "$out/duplicate.ax"
sed 's/platform_fee: fee,/platform_fee: fee, amount: 0,/' "$src" > "$out/extra.ax"
sed 's/let fee = released\.platform_fee/let fee = released.amount/' "$src" > "$out/read.ax"
sed 's/settle(take released, 10000)/release_deal(take released, 0)/; s/done\.total/done.seller_payout/' \
    "$src" > "$out/state.ax"
sed 's/let done =/let first = settle(take released, 10000); let done =/' "$src" > "$out/twice.ax"

# Only the call violates the stronger precondition. The constant postcondition
# holds for main's example, but fails for other valid fees.
sed 's/r\.platform_fee <= amount/r.platform_fee < 250, r.platform_fee <= amount/' "$src" > "$out/pre.ax"
sed 's/res\.platform_fee == fee/res.platform_fee == 250/' "$src" > "$out/post.ax"
sed 's/== d\.amount,/== fee,/' "$src" > "$out/conservation.ax"
sed 's/v == 9750/v == 250/' "$src" > "$out/caller.ax"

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
    expect 0 'Proven .*release_deal#' "$AXIOM" check "$src"
    for fn in settle main; do
        grep -q "Proven .*$fn#" "$out/log" || { cat "$out/log" >&2; exit 1; }
    done
    expect 0 ' => 9750$' "$AXIOM" run "$src"
    expect 1 'a second field' "$AXIOM" check "$out/decl.ax"
    expect 2 'MISSING_FIELD' "$AXIOM" check "$out/missing.ax"
    expect 2 'DUPLICATE_FIELD' "$AXIOM" check "$out/duplicate.ax"
    for name in extra read; do
        expect 2 'UNKNOWN_FIELD' "$AXIOM" check "$out/$name.ax"
    done
    expect 2 'TYPE_MISMATCH' "$AXIOM" check "$out/state.ax"
    expect 2 'AFFINE_USE_AFTER_MOVE' "$AXIOM" check "$out/twice.ax"
    expect 2 'call precondition .*settle' "$AXIOM" check "$out/pre.ax"
    for name in post conservation; do
        expect 2 'Proof Failed .*release_deal#' "$AXIOM" check "$out/$name.ax"
    done
    expect 2 'Proof Failed .*main#' "$AXIOM" check "$out/caller.ax"
fi

expect 0 'Z3 Formal Verification: PROVEN functions: 3$' "$compiler" --verify-only "$src"
"$compiler" --llvm "$src" "$out/escrow.ll"
set -- "$out/escrow.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/escrow"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/escrow" > "$out/actual"
echo '[Axiom Stage-1 Native] 9750' > "$out/expected"
diff -u "$out/expected" "$out/actual"

reject() {
    expect "$2" "$3" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    if [ -e "$out/$1.ll" ]; then
        echo "$1: unexpected IR after rejection" >&2
        exit 1
    fi
}

reject decl 2 'is defined twice'
reject missing 3 'missing typestate field'
reject duplicate 3 'duplicate typestate field'
for name in extra read; do
    reject "$name" 3 'this state has no field'
done
reject state 3 'expected Deal<Funded>, found Deal<Released>'
reject twice 3 'use of moved'
for name in post conservation; do
    reject "$name" 5 "Proof FAILED .*for \`release_deal\`"
done
for name in pre caller; do
    reject "$name" 5 "UNPROVEN \`main\`: the contracts of the functions that it calls do not imply it"
done

# An Option tag must never be read or proved as a scalar state field.
cat > "$out/optional.ax" <<'AX'
module statepf
struct P { n: u64 }
typestate T { S { item: Option<P> }, Done { n: u64 } }
fn unwrap(take s: T<S>) -> T<Done> ensures |out| { out.n == s.item } {
    new T.Done { n: s.item }
}
fn main() -> u64 { let s = new T.S { item: Some(new P { n: 42 }) }; let d = unwrap(take s); d.n }
AX
if [ -n "${AXIOM:-}" ]; then
    expect 2 'TYPE_MISMATCH' "$AXIOM" check "$out/optional.ax"
fi
expect 2 'a state requires one u64 or struct field' "$compiler" --verify-only "$out/optional.ax"
reject optional 2 'a state requires one u64 or struct field'

echo 'PASS multi-field typestate contracts, moves and LLVM execution'
