#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/vec-param.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-vec-param.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/demo.ax" <<'AX'
module demo
fn includes(v: Vec<u64>, key: u64) -> bool { v.contains(key) }

fn main() -> u64 uses { Console } {
    let fixed = [7, 42];
    Console.print(includes(fixed, 7));
    let mut values = Vec.new();
    Console.print(includes(values, 42));
    values.push(7);
    values.push(42);
    Console.print(includes(values, 42));
    Console.print(includes(values, 9));
    values.push(9);
    Console.print(includes(values, 9));
    values[1]
}
AX

cat > "$out/expected" <<'TRACE'
true
false
true
false
true
[Axiom Stage-1 Native] 42
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/demo.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" --llvm "$out/demo.ax" "$out/demo.ll"
set -- "$out/demo.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/demo"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/demo" > "$out/actual"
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
    cat > "$out/$1.ax" <<AX
module $1
$2
fn main() -> u64 { 0 }
AX
    reject "$1" --llvm "$3" "$4"
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        case $5 in
            accepted) expected=0; diagnostic='' ;;
            syntax) expected=1; diagnostic='expected type name' ;;
            *) expected=2; diagnostic="[$5]" ;;
        esac
        if [ "$status" -ne "$expected" ] || { [ -n "$diagnostic" ] && ! grep -Fq "$diagnostic" "$out/rust"; }; then
            printf '%s: expected Rust %s, got exit %s\n' "$1" "$5" "$status" >&2
            cat "$out/rust" >&2
            exit 1
        fi
    fi
}

# String tokens carry the same text as identifiers after lexing.
reject_llvm quoted_vec 'fn bad(v: "Vec"<u64>) -> u64 { 1 }' \
    2 'expected a type' syntax
reject_llvm quoted_element 'fn bad(v: Vec<"u64">) -> u64 { 1 }' \
    2 "expected \`u64\` in \`Vec<u64>\`" syntax

reject_llvm push 'fn bad(v: Vec<u64>) { v.push(1); }' \
    3 'cannot mutate immutable binding' IMMUTABLE_MUTATION
reject_llvm set 'fn bad(v: Vec<u64>) { v.set(0, 1); }' \
    3 'cannot mutate immutable binding' IMMUTABLE_MUTATION
reject_llvm pop 'fn bad(v: Vec<u64>) { v.pop(); }' \
    3 'cannot mutate immutable binding' IMMUTABLE_MUTATION
reject_llvm alias_mut 'fn bad(v: Vec<u64>) { let mut w = v; w.push(1); }' \
    3 'copy of a container' MVS_IMMUTABLE_BORROW_AS_MUT
reject_llvm escape 'fn bad(v: Vec<u64>) -> Vec<u64> { v }' \
    2 'may not be the type' MVS_BORROW_ESCAPE_RETURN

# Rust also permits a plain alias and a temporary argument.
reject_llvm alias_read 'fn read(v: Vec<u64>) -> u64 { let w = v; w.len() }' \
    3 'copy of a container' accepted
reject_llvm temporary 'fn read(v: Vec<u64>) -> u64 { v.len() }
fn call() -> u64 { read([1, 2]) }' \
    3 'named Vec<u64>' accepted

# No vector literal or method call can mask a missing backend signature check.
cat > "$out/signature.ax" <<'AX'
module signature
fn unused(v: Vec<u64>) -> u64 { 1 }
fn main() -> u64 { 0 }
AX
for backend in --wasm --arm64 --x86_64; do
    reject signature "$backend" 6 'use --llvm'
done

echo 'PASS read-only Vec<u64> parameters'
