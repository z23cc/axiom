#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/enum.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-enum.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/traffic.ax" <<'AX'
module traffic
enum Signal { Red, Yellow, Green }

fn probe(x: Signal) -> Signal uses { Console } {
    Console.print("probe");
    x
}

fn score(x: Signal) -> u64 uses { Console } {
    let weights = [7, 3, 2];
    match probe(x) {
        Signal.Green => weights.get(0),
        Signal.Red => weights.get(1),
        Signal.Yellow => weights.get(2),
    }
}

fn main() -> u64 uses { Console } {
    let light: Signal = Signal.Yellow;
    Console.print(score(Signal.Red));
    Console.print(score(light));
    score(Signal.Green)
}
AX

# Each result must follow exactly one evaluation, including the last arm.
cat > "$out/expected" <<'TRACE'
probe
3
probe
2
probe
[Axiom Stage-1 Native] 7
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/traffic.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" --llvm "$out/traffic.ax" "$out/traffic.ll"
# All three returning arms must release the vector after reading it.
[ "$(grep -c 'call void @axiom_vec_drop(' "$out/traffic.ll")" -eq 3 ]
set -- "$out/traffic.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/traffic"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/traffic" > "$out/actual"
diff -u "$out/expected" "$out/actual"

reject() {
    status=0
    "$compiler" "$2" "$out/$1.ax" "$out/$1.bin" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$3" ] || [ -e "$out/$1.bin" ] || ! grep -Fq "$4" "$out/log"; then
        printf '%s %s: expected exit %s, "%s" and no output file, got exit %s\n' \
            "$1" "$2" "$3" "$4" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

reject_llvm() {
    main=${6-'fn main() -> u64 { 0 }'}
    cat > "$out/$1.ax" <<AX
module $1
enum Signal { Red, Yellow, Green }
$2
$main
AX
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        case $5 in
            accepted|MATCH_UNREACHABLE) expected=0 ;;
            *) expected=2 ;;
        esac
        if [ "$status" -ne "$expected" ] || { [ "$5" != accepted ] && ! grep -Fq "[$5]" "$out/rust"; }; then
            printf '%s: expected Rust %s, got exit %s\n' "$1" "$5" "$status" >&2
            cat "$out/rust" >&2
            exit 1
        fi
    fi
    reject "$1" --llvm "$3" "$4"
}

reject_llvm missing 'fn bad(x: Signal) -> u64 { match x { Signal.Green => 7, Signal.Red => 3 } }' \
    3 'non-exhaustive enum match' MATCH_NON_EXHAUSTIVE
reject_llvm duplicate 'fn bad(x: Signal) -> u64 {
    match x { Signal.Red => 1, Signal.Red => 2, Signal.Green => 3, Signal.Yellow => 4 }
}' 3 'duplicate enum match arm' MATCH_UNREACHABLE
reject_llvm wrong_enum 'enum Other { Red, Yellow, Green }
fn bad() -> Signal { Other.Red }' 3 'expected Signal, found Other' RETURN_TYPE_MISMATCH
reject_llvm wrong_arm 'enum Other { Red, Yellow, Green }
fn bad(x: Signal) -> u64 { match x { Other.Red => 3, Signal.Yellow => 2, Signal.Green => 7 } }' \
    3 'expected Signal, found Other' TYPE_MISMATCH
reject_llvm unknown 'fn bad() -> Signal { Signal.Blue }' 3 'unknown variant' UNKNOWN_VARIANT
reject_llvm unknown_arm 'fn bad(x: Signal) -> u64 {
    match x { Signal.Blue => 3, Signal.Yellow => 2, Signal.Green => 7 }
}' 3 'unknown variant' UNKNOWN_VARIANT
reject_llvm int_as_enum 'fn bad() -> Signal { 0 }' 3 'expected Signal, found u64' RETURN_TYPE_MISMATCH
reject_llvm enum_as_int 'fn bad() -> u64 { Signal.Red }' 3 'expected u64, found Signal' RETURN_TYPE_MISMATCH
reject_llvm arithmetic 'fn bad(x: Signal) -> u64 { x + 1 }' 3 'expected u64' TYPE_MISMATCH

# These pass Rust checking but are outside the bootstrap subset.
reject_llvm wildcard 'fn bad(x: Signal) -> u64 { match x { Signal.Red => 3, _ => 0 } }' 2 'expected' accepted
reject_llvm alternative 'fn bad(x: Signal) -> u64 { match x { Signal.Red | Signal.Yellow => 3, Signal.Green => 1 } }' \
    2 'expected' accepted
reject_llvm column 'table Lights { light: Signal }' 2 'may not be the type' accepted
reject_llvm trait_arg 'trait Lights { fn set(self, light: Signal) -> u64; }' 2 'may not be the type' accepted
reject_llvm receiver 'trait Lights { fn get(self) -> u64; }
impl Lights for Signal { fn get(self) -> u64 { 1 } }' 2 'may not be the type' accepted
reject_llvm main_ret 'fn main() -> Signal { Signal.Red }' 2 'enum' accepted ''
reject_llvm main_arg 'fn main(light: Signal) -> u64 { 1 }' 2 'enum' accepted ''
reject_llvm contract 'fn bad(x: Signal) -> u64 ensures |r| { r == 1 } { 1 }' \
    3 'contracts for functions using enum' accepted

# Isolate backend refusal from Console, match and variant construction.
cat > "$out/signature.ax" <<'AX'
module signature
enum Signal { Red, Yellow, Green }
fn identity(x: Signal) -> Signal { x }
fn main() -> u64 { 0 }
AX
for backend in --wasm --arm64 --x86_64; do
    reject signature "$backend" 6 'use --llvm'
done

echo 'PASS payload-free enums and exhaustive tail match'
