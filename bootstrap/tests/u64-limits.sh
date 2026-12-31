#!/bin/sh
# Run from the repository root. Set AXIOM for the Stage-0 comparison.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo "usage: $0 ABS_COMPILER" >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-u64-limits.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n' "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

# Exercise the ledger guard at equality, with independent decimal oracles.
sed -n '1p; /^fn credit(/,/^}/p' examples/ledger/ledger.ax > "$out/limits.ax"
cat >> "$out/limits.ax" <<'AX'
struct Bounds { MAX: u64, MIN: u64 }
fn main() -> u64 ensures |r| { r == 18446744073709551615 } {
    let b = new Bounds { MAX: 48, MIN: 6 };
    if b.MAX - b.MIN != 42 || U64.MIN != 0 { return 0; }
    if 0xFFFF_ffff_FFFF_ffff != U64.MAX || 0X5C != 92 { return 0; }
    if 0o52 != 42 || 0B10_1010 != 42 || 0b101010 != 0O52 { return 0; }
    let full = credit(U64.MAX - 1, 1);
    if full != U64.MAX { return 0; }
    credit(comptime(U64.MIN), full)
}
AX

# Tautological postconditions isolate the obligation to evaluate safely.
for name in overflow underflow; do
    expr='U64.MAX + 1'
    if [ "$name" = underflow ]; then expr='U64.MIN - 1'; fi
    printf 'module %s\nfn main() -> u64 ensures |r| { r == r } { %s }\n' "$name" "$expr" > "$out/$name.ax"
done

cat > "$out/local.ax" <<'AX'
module local
struct Bounds { MAX: u64, MIN: u64 }
fn main() -> u64 { let U64 = new Bounds { MAX: 48, MIN: 6 }; U64.MAX - U64.MIN }
AX
cat > "$out/param.ax" <<'AX'
module param
fn read(U64: u64) -> u64 { U64 }
fn main() -> u64 { read(42) }
AX
cat > "$out/result.ax" <<'AX'
module result
fn main() -> u64 ensures |U64| { U64 == 42 } { 42 }
AX

if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*credit#' "$AXIOM" check "$out/limits.ax"
    grep -Eq 'Proven .*main#' "$out/log"
    expect 0 '=> 18446744073709551615$' "$AXIOM" run "$out/limits.ax"
    for name in overflow underflow; do
        expect 2 "u64_$name" "$AXIOM" check "$out/$name.ax"
    done
    for name in local param result; do
        expect 2 "RESERVED_SYMBOL.*\`U64\`" "$AXIOM" check "$out/$name.ax"
    done
fi

proven='Z3 Formal Verification: PROVEN functions: 2$'
expect 0 "$proven" "$compiler" --verify-only "$out/limits.ax"
expect 0 "$proven" "$compiler" --llvm "$out/limits.ax" "$out/limits.ll"
set -- "$out/limits.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/limits"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
expect 0 '^\[Axiom Stage-1 Native\] 18446744073709551615$' "$out/limits"

reject() {
    expect "$2" "$3" "$compiler" --verify-only "$out/$1.ax"
    expect "$2" "$3" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    test ! -e "$out/$1.ll"
}
for name in overflow underflow; do
    reject "$name" 5 "Proof FAILED .*counterexample found.*\`main\`"
done
for name in local param result; do
    reject "$name" 3 "\`U64\` is a builtin module name"
done
for literal in 0x 0X_1 0xff_ 0x1__a 0x1g 0o8 0b12 1__0 0x10000000000000000; do
    printf 'module malformed\nfn main() -> u64 { %s }\n' "$literal" > "$out/$literal.ax"
    reject "$literal" 2 'malformed:2:20:'
    # Stage 0 can represent wider literals before conversion to u64.
    if [ -n "${AXIOM:-}" ] && [ "$literal" != 0x10000000000000000 ]; then
        expect 1 'parse error' "$AXIOM" check "$out/$literal.ax"
    fi
done
echo 'PASS unsigned limits, ledger credit and reserved bindings'
