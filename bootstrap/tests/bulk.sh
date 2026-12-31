#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/bulk.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-bulk.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/bulk.ax" <<'AX'
module bulk

table Ledger { amount: u64, }

fn probe(x: u64) -> u64 uses { Console } {
    Console.print("arg", x);
    x
}

fn main() -> u64 uses { Console, Ledger } {
    Ledger.fill_seq(0, 42);
    Ledger.map_gpu(amount, 3, 9);
    Ledger.add_all(amount, probe(6));
    Console.print("empty", Ledger.len(), Ledger.sum(amount));

    let first = Ledger.insert(11);
    Ledger.fill_seq(probe(3), probe(4));
    Ledger.fill_seq(0, 99);
    Console.print("append", Ledger.len(), Ledger[first].amount, Ledger[1].amount,
                  Ledger[3].amount, Ledger.sum(amount));

    // The column and the scalar argument can have the same spelling.
    let amount = 2;
    Ledger.add_all(amount, probe(amount));
    Console.print("add", Ledger[2].amount, Ledger.sum(amount));
    Ledger.map_gpu(amount, probe(3), probe(5));
    Console.print("map", Ledger[first].amount, Ledger[3].amount, Ledger.sum(amount));

    Ledger.clear();
    Ledger.fill_seq(3, 18446744073709551615);
    Console.print("wrap", Ledger[0].amount, Ledger[1].amount, Ledger[2].amount, Ledger.sum(amount));
    Ledger.map_gpu(amount, 3, 2);
    Console.print("wrap map", Ledger[0].amount, Ledger[1].amount, Ledger[2].amount);
    Ledger.add_all(amount, 1);
    Console.print("wrapped rows", Ledger[0].amount, Ledger[1].amount, Ledger[2].amount);
    Ledger.sum(amount)
}
AX

# Include the argument trace to catch skipped, repeated or reordered evaluations.
cat > "$out/expected" <<'TRACE'
arg 6
empty 0 0
arg 3
arg 4
append 4 11 4 6 26
arg 2
add 7 34
arg 3
arg 5
map 44 29 122
wrap 18446744073709551615 0 1 0
wrap map 18446744073709551615 2 5
wrapped rows 0 3 6
[Axiom Stage-1 Native] 9
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/bulk.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" "$out/bulk.ax" "$out/bulk.ll"
set -- "$out/bulk.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/bulk"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/bulk" > "$out/actual"
diff -u "$out/expected" "$out/actual"

reject() {
    cat > "$out/$1.ax" <<AX
module $1
table Ledger { ${5-amount: u64,} }
fn main() -> u64 uses { ${6-Ledger} } { $2 }
AX
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        case $4 in
            accepted) expected=0 ;;
            *) expected=2 ;;
        esac
        if [ "$status" -ne "$expected" ] || { [ "$4" != accepted ] && ! grep -Fq "[$4]" "$out/rust"; }; then
            printf '%s: expected Rust %s, got exit %s\n' "$1" "$4" "$status" >&2
            cat "$out/rust" >&2
            exit 1
        fi
    fi
    status=0
    "$compiler" "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne 3 ] || [ -e "$out/$1.ll" ] || ! grep -Fq "$3" "$out/log"; then
        printf '%s: expected exit 3, "%s" and no IR, got exit %s\n' "$1" "$3" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

arity='number of arguments'
wrong_type='expected u64, found bool'
reject fill_short 'Ledger.fill_seq(2); 0' "$arity" ARG_COUNT_MISMATCH
reject map_short 'Ledger.map_gpu(amount, 2); 0' "$arity" ARG_COUNT_MISMATCH
reject sum_short 'Ledger.sum()' "$arity" ARG_COUNT_MISMATCH
reject add_long 'Ledger.add_all(amount, 2, 1); 0' "$arity" ARG_COUNT_MISMATCH
reject bad_count 'Ledger.fill_seq(false, 1); 0' "$wrong_type" TYPE_MISMATCH
reject bad_start 'Ledger.fill_seq(1, true); 0' "$wrong_type" TYPE_MISMATCH
reject bad_factor 'Ledger.map_gpu(amount, false, 1); 0' "$wrong_type" TYPE_MISMATCH
reject bad_offset 'Ledger.map_gpu(amount, 2, true); 0' "$wrong_type" TYPE_MISMATCH
reject bad_delta 'Ledger.add_all(amount, false); 0' "$wrong_type" TYPE_MISMATCH
reject unknown_field 'Ledger.sum(missing)' 'column' UNKNOWN_FIELD
reject local_name 'let missing = 1; Ledger.add_all(missing, 4); 0' 'column' UNKNOWN_FIELD
reject literal_name 'Ledger.map_gpu(0, 2, 3); 0' 'column' TYPE_MISMATCH
reject missing_effect 'Ledger.sum(amount)' 'needs an effect' UNDECLARED_EFFECT 'amount: u64,' ''
unit='expected u64, found no value'
reject fill_result 'Ledger.fill_seq(1, 2)' "$unit" RETURN_TYPE_MISMATCH
reject map_result 'Ledger.map_gpu(amount, 2, 3)' "$unit" RETURN_TYPE_MISMATCH
reject add_result 'Ledger.add_all(amount, 1)' "$unit" RETURN_TYPE_MISMATCH

# Rust allows wider tables and can fill a bool column, but cannot sum it.
reject wide_fill 'Ledger.fill_seq(2, 3); 0' 'column' accepted 'amount: u64, rate: u64,'
reject wide_sum 'Ledger.sum(rate)' 'column' accepted 'amount: u64, rate: u64,'
reject bool_fill 'Ledger.fill_seq(1, 2); 0' 'u64' accepted 'amount: bool,'
reject bool_sum 'Ledger.sum(amount)' 'u64' TYPE_MISMATCH 'amount: bool,'

echo 'PASS single-column bulk table operations'
