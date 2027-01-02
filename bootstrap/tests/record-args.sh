#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/record-args.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-record-args.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/records.ax" <<'AX'
module records

fn identity(p: Pair) -> Pair { p }

struct Pair { low: u64, ok: bool, high: u64 }

fn mark(x: u64) -> u64 uses { Console } {
    Console.print(x);
    x
}

fn make(n: u64) -> Pair uses { Console } {
    Console.print(n);
    new Pair { high: n + 4294967296, ok: true, low: n }
}

fn combine(a: Pair, delta: u64, b: Pair) -> Pair {
    let mut copy = a;
    copy.low = a.low + delta + b.low;
    copy.ok = !a.ok;
    copy
}

fn main() -> u64 uses { Console } {
    let mut source = make(5);
    let mut result = identity(source);
    result.low = 9;
    source.high = 7;
    Console.print(source.low, source.ok, source.high);
    Console.print(result.low, result.ok, result.high);
    let merged = combine(identity(new Pair { high: mark(99), low: mark(10), ok: false }),
                         mark(12), make(20));
    Console.print(merged.low, merged.ok, merged.high);
    let changed = combine(source, 1, result);
    Console.print(changed.low, changed.ok, changed.high);
    Console.print(source.low, source.ok, source.high);
    merged.low
}
AX

# 99 and 10 follow initializer order, then 12 and 20 follow argument order.
cat > "$out/expected" <<'TRACE'
5
5 true 7
9 true 4294967301
99
10
12
20
42 true 99
15 false 7
5 true 7
[Axiom Stage-1 Native] 42
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/records.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" --llvm "$out/records.ax" "$out/records.ll"
set -- "$out/records.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/records"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/records" > "$out/actual"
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
struct Pair { n: u64 }
$2
$main
AX
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        expected=2
        if [ "$5" = accepted ]; then expected=0; fi
        if [ "$status" -ne "$expected" ] || { [ "$5" != accepted ] && ! grep -Fq "[$5]" "$out/rust"; }; then
            printf '%s: expected Rust %s, got exit %s\n' "$1" "$5" "$status" >&2
            cat "$out/rust" >&2
            exit 1
        fi
    fi
    reject "$1" --llvm "$3" "$4"
}

# Identical layouts still have distinct nominal types.
reject_llvm wrong_arg 'struct Other { n: u64 }
fn read(p: Pair) -> u64 { p.n }
fn bad(q: Other) -> u64 { read(q) }' 3 'expected Pair, found Other' TYPE_MISMATCH
reject_llvm wrong_ret 'struct Other { n: u64 }
fn bad(q: Other) -> Pair { q }' 3 'expected Pair, found Other' RETURN_TYPE_MISMATCH
reject_llvm scalar_arg 'fn read(p: Pair) -> u64 { p.n }
fn bad() -> u64 { read(1) }' 3 'expected Pair, found u64' TYPE_MISMATCH
reject_llvm scalar_ret 'fn bad() -> Pair { 1 }' 3 'expected Pair, found u64' RETURN_TYPE_MISMATCH
reject_llvm record_ret 'fn bad(p: Pair) -> u64 { p }' 3 'expected u64, found Pair' RETURN_TYPE_MISMATCH
reject_llvm write_field 'fn bad(p: Pair) -> u64 { p.n = 1; p.n }' \
    3 'cannot mutate immutable binding' MVS_IMMUTABLE_WRITE
reject_llvm write_param 'fn bad(p: Pair) -> u64 { p = new Pair { n: 1 }; p.n }' \
    3 'cannot mutate immutable binding' MVS_IMMUTABLE_WRITE

# These signatures are valid in Rust but outside the bootstrap subset.
reject_llvm main_arg 'fn main(p: Pair) -> u64 { p.n }' 2 'main function cannot have a struct' accepted ''
reject_llvm main_ret 'fn main() -> Pair { new Pair { n: 1 } }' 2 'main function cannot have a struct' accepted ''
cat > "$out/contracts.ax" <<'AX'
module contracts
struct Pair { n: u64 }
fn read(p: Pair, x: u64) -> u64 requires { x > 0 } ensures |r| { r == p.n } { p.n }
fn make() -> Pair ensures |r| { r.n == 1 } { new Pair { n: 1 } }
fn main() -> u64 ensures |r| { r == 1 } { let p = make(); read(p, 1) }
AX
"$compiler" --verify-only "$out/contracts.ax"
if [ -n "${AXIOM:-}" ]; then "$AXIOM" check "$out/contracts.ax" > "$out/log"; fi
reject_llvm column 'table Rows { p: Pair }' 2 'may not be the type' accepted
reject_llvm trait_arg 'trait Sink { fn read(self, p: Pair) -> u64; }' 2 'may not be the type' accepted
reject_llvm trait_ret 'trait Source { fn get(self) -> Pair; }' 2 'may not be the type' accepted
cat > "$out/trait_impl.ax" <<'AX'
module trait_impl
struct Pair { n: u64 }
trait Read { fn get(self) -> u64; }
impl Read for Pair { fn get(self) -> u64 { self.n } }
fn main() -> u64 { let p = new Pair { n: 7 }; p.get() }
AX
"$compiler" --verify-only "$out/trait_impl.ax"
if [ -n "${AXIOM:-}" ]; then "$AXIOM" check "$out/trait_impl.ax" > "$out/log"; fi

cat > "$out/signature.ax" <<'AX'
module signature
struct Pair { n: u64 }
fn identity(p: Pair) -> Pair { p }
fn main() -> u64 { 0 }
AX
for backend in --wasm --arm64 --x86_64; do
    reject signature "$backend" 6 'use --llvm'
done

echo 'PASS struct arguments and returns by value'
