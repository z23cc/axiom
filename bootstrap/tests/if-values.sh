#!/bin/sh
# From the repository root. Set AXIOM to check the same fixtures with the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/if-values.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-if-values.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/choices.ax" <<'AX'
module choices

fn probe(flag: bool) -> bool uses { Console } {
    Console.print("probe", flag);
    flag
}

fn number(n: u64) -> u64 uses { Console } {
    Console.print("number", n);
    n
}

fn bit(b: bool) -> bool uses { Console } {
    Console.print("bit", b);
    b
}

fn invert(flag: bool) -> bool uses { Console } {
    if probe(flag) { bit(false) } else { bit(true) }
}

fn choose(flag: bool) -> u64 uses { Console } {
    let n = if probe(flag) { number(4) } else { number(9) };
    let b = if probe(flag) { bit(true) } else { bit(false) };
    if invert(b) { number(n + 1) } else { number(n + 2) }
}

fn main() -> u64 uses { Console } {
    let a = choose(true);
    let b = choose(false);
    a * 100 + b
}
AX

# The complete trace detects repeated guards, repeated results and eager arms.
cat > "$out/expected" <<'TRACE'
probe true
number 4
probe true
bit true
probe true
bit false
number 6
probe false
number 9
probe false
bit false
probe false
bit true
number 10
[Axiom Stage-1 Native] 610
TRACE

check() {
    cat > "$out/$1.ax" <<AX
module $1
fn choose(flag: bool, x: u64) -> $3
fn main() -> u64 { 0 }
AX
    status=0
    if [ "$driver" = rust ]; then
        output=$("$AXIOM" check "$out/$1.ax" 2>&1) || status=$?
        case "$2:$status:$output" in
            proven:0:*'Proven ('*|counterexample:2:*'Proof Failed ('*) return ;;
            type:2:*'[TYPE_MISMATCH]'*|guard:2:*'[COND_NOT_BOOL]'*) return ;;
            missing:1:*"expected 'else'"*|missing:2:*'[MISSING_RETURN]'*) return ;;
        esac
    else
        output=$("$compiler" --verify-only "$out/$1.ax" 2>&1) || status=$?
        case "$2:$status:$output" in
            proven:0:*'Z3 Formal Verification: PROVEN functions: 1'*) return ;;
            counterexample:5:*'Proof FAILED (counterexample found)'*) return ;;
            type:3:*'expected '*'found '*|guard:3:*'expected bool, found u64'*) return ;;
            missing:[23]:*'[axiomc-self] error:'*) return ;;
        esac
    fi
    printf '%s %s: expected %s, got exit %s\n%s\n' "$driver" "$1" "$2" "$status" "$output" >&2
    exit 1
}

cases() {
    driver=$1
    # Keep the implementation independent of the conditional in each contract.
    check precondition proven 'u64
        requires { x == (if flag { 4 } else { 9 }) }
        ensures |r| { (flag && r == 4) || (!flag && r == 9) } { x }'
    check postcondition proven 'u64
        ensures |r| { r == (if flag { x } else { 9 }) } { if flag { return x; } 9 }'
    check wrong_else counterexample 'u64
        ensures |r| { r == (if flag { x } else { 4 }) } { if flag { return x; } 9 }'
    check bool_tail proven 'bool ensures |r| { r == !flag } { if flag { false } else { true } }'

    # x - 1 <= x always holds over integers. Only evaluating it at zero can fail.
    check guarded_tail proven 'u64 ensures |r| { r <= x } { if x > 0 { x - 1 } else { 0 } }'
    check unsafe_tail counterexample 'u64 ensures |r| { r <= x } { if x == 0 { x - 1 } else { 0 } }'
    check guarded_let proven 'u64 ensures |r| { r <= x } { let n = if x == 0 { 0 } else { x - 1 }; n }'
    check unsafe_let counterexample 'u64 ensures |r| { r <= x } { let n = if x > 0 { 0 } else { x - 1 }; n }'
    check guarded_contract proven 'u64 ensures |r| { (if x > 0 { x - 1 } else { 0 }) <= r } { x }'
    check unsafe_contract counterexample 'u64 ensures |r| { (if x == 0 { x - 1 } else { 0 }) <= r } { x }'

    check bad_guard guard 'u64 { let n = if x { 1 } else { 2 }; n }'
    check bad_let type 'bool { let b = if true { flag } else { x }; b }'
    check bad_tail type 'u64 { if flag { x } else { false } }'
    check bad_contract type 'u64 ensures |r| { r == (if flag { x } else { true }) } { x }'
    check missing_let missing 'u64 { let n = if flag { x }; n }'
    check missing_tail missing 'u64 { if flag { x } }'
    check missing_contract missing 'u64 ensures |r| { r == (if flag { x }) } { x }'
}

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/choices.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
    cases rust
fi

"$compiler" "$out/choices.ax" "$out/choices.ll"
set -- "$out/choices.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/choices"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/choices" > "$out/actual"
diff -u "$out/expected" "$out/actual"
cases bootstrap
echo 'PASS if values'
