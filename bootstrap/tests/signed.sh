#!/bin/sh
# Run from the repository root. Set AXIOM to also check the stage-0 interpreter.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo "usage: $0 ABS_COMPILER" >&2
    exit 2
fi
compiler=$1
work=$(mktemp -d "${TMPDIR:-/tmp}/axiom-signed.XXXXXXXX")
trap 'rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM

cat > "$work/signed.ax" <<'AX'
module signed

fn divrem(n: i64, d: i64) uses { Console } {
    Console.print(n / d, n % d);
}

fn invert(x: i64) -> i64 { -x }

fn main() -> i64 uses { Console } {
    let mut mask: u64 = 3;
    mask *= 2;
    Console.print(12 & 10, 12 ^ 10, 1 << 2, mask);
    let lo: i64 = -9223372036854775808;
    let hi: i64 = 9223372036854775807;
    Console.print(lo, hi, invert(lo));
    Console.print(hi +% 1, lo -% 1, hi *% 2);
    Console.print(lo < hi, hi >= lo, lo > hi, hi <= lo);
    divrem(-7, 2);
    divrem(7, -2);
    divrem(-7, -2);
    let bits: u64 = 18446744073709551609;
    let d: i64 = 2;
    Console.print(bits / 2, bits % 4, bits > 2);
    let same = I64.from_bits(bits);
    Console.print(same / d, same % d, same < d, d > same);
    Console.print(same + d, d - same, same * d);
    let neg = invert(7);
    Console.print(neg / 2, neg % 4, neg >> 1);
    let mut value: i64 = 1;
    value -= 4;
    value += 1;
    Console.print(value, value * 3, value + hi);
    neg
}
AX

cat > "$work/expected" <<'TRACE'
8 6 4 6
-9223372036854775808 9223372036854775807 -9223372036854775808
-9223372036854775808 9223372036854775807 -2
true true false false
-3 -1
-3 1
3 -1
9223372036854775804 1 true
-3 -1 true true
-5 9 -14
-3 -3 -4
-2 -6 9223372036854775805
[Axiom Stage-1 Native] -7
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$work/signed.ax" > "$work/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$work/rust" > "$work/reference"
    diff -u "$work/expected" "$work/reference"
fi

clang -ffunction-sections -c runtime/axiom_core.c -o "$work/core.o"
clang -ffunction-sections -c runtime/ax_bytes_hw.c -o "$work/bytes.o"
build() {
    "$compiler" --llvm "$work/$1.ax" "$work/$1.ll"
    set -- "$work/$1.ll" "$work/core.o" "$work/bytes.o" -o "$work/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O2 -Wno-override-module "$@"
}

build signed
"$work/signed" > "$work/actual"
diff -u "$work/expected" "$work/actual"

expect_error() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$work/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$work/log"; then
        printf '%s: expected exit %s and /%s/, got %s\n' "$*" "$expected" "$pattern" "$status" >&2
        cat "$work/log" >&2
        exit 1
    fi
}

fault() {
    printf 'module %s\nfn main() -> i64 { let x: i64 = %s; x %s }\n' "$1" "$2" "$3" > "$work/$1.ax"
    if [ -n "${AXIOM:-}" ]; then
        expect_error 1 "$4" "$AXIOM" run "$work/$1.ax"
    fi
    build "$1"
    expect_error 101 "Axiom Panic.*$5" "$work/$1"
}

fault add_overflow 9223372036854775807 '+ 1' i64_overflow 'arithmetic overflow'
fault sub_overflow -9223372036854775808 '- 1' i64_overflow 'arithmetic overflow'
fault mul_overflow -9223372036854775808 '* -1' i64_overflow 'arithmetic overflow'
fault div_overflow -9223372036854775808 '/ -1' i64_overflow 'arithmetic overflow'
fault mod_overflow -9223372036854775808 '% -1' i64_overflow 'arithmetic overflow'
fault div_zero -7 '/ 0' div_by_zero 'division by zero'
fault mod_zero -7 '% 0' mod_by_zero 'division by zero'
# A signed left operand does not change the unsigned context of the shift count.
fault shift_underflow -2 '>> (0 - 1)' u64_underflow 'arithmetic underflow'

reject() {
    expect_error "$2" "error: .*($3)" "$compiler" "$4" "$work/$1.ax" "$work/$1.out"
    if [ -e "$work/$1.out" ]; then
        echo "$1: $4 emitted output for a rejected program" >&2
        exit 1
    fi
}

bad_value() {
    printf 'module %s\nfn main() -> i64 { let x: i64 = %s; x }\n' "$1" "$2" > "$work/$1.ax"
    if [ -n "${AXIOM:-}" ]; then
        expect_error 2 'TYPE_MISMATCH' "$AXIOM" check "$work/$1.ax"
    fi
    reject "$1" 3 'i64' --llvm
}

bad_value too_big 9223372036854775808
bad_value too_small -9223372036854775809
bad_value wrong_type true

cat > "$work/contract.ax" <<'AX'
module contract
fn identity(x: i64, n: u64) -> i64 requires { n == 1 } ensures |r| { r == x } { x / n }
fn main() -> u64 { 0 }
AX
reject contract 5 'i64|signed' --llvm

# Isolate backend refusal from unrelated features such as Console or contracts.
echo 'module negative
fn main() -> i64 { -1 }' > "$work/negative.ax"
for target in --wasm --arm64 --x86_64; do
    reject negative 6 'i64|signed' "$target"
done

echo 'PASS signed integers'
