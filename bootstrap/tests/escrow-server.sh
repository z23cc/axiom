#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/escrow-server.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-escrow-server.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Isolate workspace_escrow's declarations from its imports and typestates.
ledger='@server durable table EscrowLedger {
    buyer: u64,
    seller: u64,
    balance: u64,
}'

main='fn main() -> u64 { 0 }'
program() {
    printf 'module %s\n%s\n%s\n' "$1" "$2" "${3:-$main}" > "$out/$1.ax"
}

program escrow "$ledger" '
@server
fn release_deal(amount: u64) -> u64
    requires { amount >= 250 }
{
    amount - 250
}
fn main() -> u64 { release_deal(10000) }'
program reversed 'durable @server table Entries { label: str, delta: i64, active: bool }'

program bare 'durable table Ledger { amount: u64 }'
program ordinary '@server table Ledger { amount: u64 }'
program repeated '@server @server fn release() -> u64 { 0 }'
program mixed '@server @gpu fn release() -> u64 { 0 }'
program empty '@server durable table Ledger {}'
program unsupported '@server durable table Ledger { amount: f64 }'
program column '@server durable table Ledger { amount: u64, amount: u64 }'
program duplicate "$ledger
$ledger"
program collision "$ledger
fn EscrowLedger() -> u64 { 0 }"
program caller '@server fn release() -> u64 uses { Console } { Console.print(42); 42 }' \
    'fn main() -> u64 { release() }'

# Exercise each access without a uses clause so its own rejection is observable.
program capability "$ledger" '@server fn main() -> u64 uses { EscrowLedger } { 0 }'
program length "$ledger" '@server fn main() -> u64 { EscrowLedger.len() }'
program insert "$ledger" '@server fn main() -> u64 { EscrowLedger.insert(1, 2, 3); 0 }'
program read "$ledger" '@server fn main() -> u64 { EscrowLedger[0].balance }'
program write "$ledger" '@server fn main() -> u64 { EscrowLedger[0].balance = 1; 0 }'

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        echo "$*: expected exit $expected and '$pattern', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*release_deal#' "$AXIOM" check "$out/escrow.ax"
    expect 0 ' => 9750$' "$AXIOM" run "$out/escrow.ax"
    # Rust also accepts declarations and effects outside the bootstrap subset.
    for name in reversed bare ordinary empty unsupported capability; do
        expect 0 'Tier 0 Safety .*PASSED' "$AXIOM" check "$out/$name.ax"
    done
    for name in repeated mixed; do
        expect 1 'only one tier' "$AXIOM" check "$out/$name.ax"
    done
    expect 1 'a second field' "$AXIOM" check "$out/column.ax"
    for name in duplicate collision; do
        expect 2 'DUPLICATE_DEFINITION' "$AXIOM" check "$out/$name.ax"
    done
    for name in caller length insert read write; do
        expect 2 'UNDECLARED_EFFECT' "$AXIOM" check "$out/$name.ax"
    done
fi

# An unused durable declaration must not allocate an ordinary in-memory table.
expect 0 'VERIFY OK .*fns: 2$' "$compiler" --verify-only "$out/escrow.ax"
for name in escrow reversed; do
    expect 0 'tables: 0 ' "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
done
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

for name in bare ordinary repeated mixed; do
    reject "$name" 2 '@server'
done
reject empty 2 'without columns'
reject unsupported 2 'self-hosted subset'
reject column 2 'is defined twice'
for name in duplicate collision; do
    reject "$name" 3 'also the name of a table'
done
reject caller 3 'needs an effect'
for name in capability length insert read write; do
    reject "$name" 3 'durable table'
done

echo 'PASS @server calls and unused durable table declarations'
