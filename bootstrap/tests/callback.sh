#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/callback.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-callback.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Isolate invoke and twice from the unrelated proofs and audit in examples/proof_views.ax.
invoke='fn invoke(cb: fn(u64) -> u64, x: u64) -> u64 { cb(x) }'
twice='fn twice(x: u64) -> u64 { x +% x }'
cat > "$out/demo.ax" <<AX
module demo
$invoke
$twice
fn inc(x: u64) -> u64 { x +% 1 }
fn chain(x: u64, a: fn(u64) -> u64, b: fn(u64) -> u64) -> u64 {
    invoke(b, invoke(a, x))
}
fn main() -> u64 uses { Console } {
    Console.print(invoke(twice, 8), invoke(inc, 8));
    Console.print(chain(4294967296, twice, inc), chain(4294967296, inc, twice));
    chain(20, inc, twice)
}
AX

cat > "$out/expected" <<'TRACE'
16 9
8589934593 8589934594
[Axiom Stage-1 Native] 42
TRACE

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

check() {
    printf 'module %s\n%s\n' "$1" "$5" > "$out/$1.ax"
    if [ "$driver" = bootstrap ]; then
        reject "$1" --llvm "$2" "$3"
        return
    fi
    status=0
    "$AXIOM" check "$out/$1.ax" > "$out/log" 2>&1 || status=$?
    case $4 in
        accepted) expected=0; diagnostic='' ;;
        syntax) expected=1; diagnostic='function types are only allowed' ;;
        unproven) expected=2; diagnostic='Needs Tier 2 Sim' ;;
        *) expected=2; diagnostic="[$4]" ;;
    esac
    if [ "$status" -ne "$expected" ] || { [ -n "$diagnostic" ] && ! grep -Fq "$diagnostic" "$out/log"; }; then
        printf '%s: expected Rust %s, got exit %s\n' "$1" "$4" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

# Even a caller with Console cannot pass an effectful target to a pure parameter.
target() {
    check "$1" 3 callback "$2" "$invoke
fn target$3
fn main() -> u64 uses { Console } { invoke(target, 0) }"
}

cases() {
    driver=$1
    target arg_type TYPE_MISMATCH '(x: bool) -> u64 { 0 }'
    target result_type TYPE_MISMATCH '(x: u64) -> bool { true }'
    target arity TYPE_MISMATCH '(x: u64, y: u64) -> u64 { x }'
    target effectful CALLBACK_EFFECT '(x: u64) -> u64 uses { Console } { Console.print(x); x }'
    # Rust accepts these declarations. The bootstrap must not erase their contracts.
    target hidden_pre accepted '(x: u64) -> u64 requires { x > 0 } { x - 1 }'
    target hidden_post accepted '(x: u64) -> u64 ensures |r| { r == x } { x }'
    check scalar 3 callback TYPE_MISMATCH "$invoke
fn main() -> u64 { invoke(1, 2) }"

    main='fn main() -> u64 { 0 }'
    check formal_arg 2 callback accepted "fn f(cb: fn(bool) -> u64) -> u64 { cb(true) }
$main"
    check formal_result 2 callback accepted "fn f(cb: fn(u64) -> bool) -> bool { cb(1) }
$main"
    check formal_arity 2 callback accepted "fn f(cb: fn(u64, u64) -> u64) -> u64 { cb(1, 2) }
$main"
    check formal_effect 2 callback accepted "fn f(cb: fn(u64) -> u64 uses { Console }) -> u64 uses { Console } { cb(1) }
$main"

    f='fn f(cb: fn(u64) -> u64)'
    check call_type 3 'expected u64' TYPE_MISMATCH "$f -> u64 { cb(false) }
$main"
    check call_arity 3 'number of arguments' ARG_COUNT_MISMATCH "$f -> u64 { cb(1, 2) }
$main"
    check reassign 3 'immutable binding' MVS_IMMUTABLE_WRITE "$f -> u64 { cb = cb; cb(1) }
$main"
    check alias 3 callback accepted "$f -> u64 { let g = cb; g(1) }
$main"
    check escape 2 'expected a type' syntax "$f -> fn(u64) -> u64 { cb }
$main"

    check precondition 2 callback unproven "fn f(cb: fn(u64) -> u64, x: u64) -> u64 requires { x > 0 } { cb(x) }
$main"
    check postcondition 2 callback unproven "$f -> u64 ensures |r| { r == 1 } { cb(1) }
$main"
    check loop_proof 5 UNPROVEN unproven "$f -> u64 {
    let mut i: u64 = 0;
    while i < 2 invariant { i <= 2 } { i = cb(i); }
    i
}
$main"
    check caller_proof 5 UNPROVEN unproven "$invoke
$twice
fn main() -> u64 ensures |r| { r == 42 } { invoke(twice, 21) }"
}

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/demo.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
    cases rust
fi

"$compiler" --verify-only "$out/demo.ax"
"$compiler" --llvm "$out/demo.ax" "$out/demo.ll"
# Ignore unrelated indirect calls in the GPU runtime helpers.
if ! sed -n '/^define .*@s1_fn_invoke(/,/^}/p' "$out/demo.ll" | grep -Eq 'call i64 %[^ (]+\(i64 '; then
    echo 'expected an indirect u64 call inside invoke' >&2
    exit 1
fi
set -- "$out/demo.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/demo"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/demo" > "$out/actual"
diff -u "$out/expected" "$out/actual"
cases bootstrap

# The signature alone must gate other backends, even without a call or a function value.
cat > "$out/signature.ax" <<'AX'
module signature
fn unused(cb: fn(u64) -> u64) -> u64 { 1 }
fn main() -> u64 { 0 }
AX
for backend in --wasm --arm64 --x86_64; do
    reject signature "$backend" 6 'use --llvm'
done

echo 'PASS read-only fn(u64) -> u64 callbacks'
