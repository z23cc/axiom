#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/option-record.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-option-record.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/transfers.ax" <<'AX'
module transfers

struct State { left: u64, right: u64, last_id: u64, last_from: u64, last_amount: u64 }
struct Event { id: u64, from: u64, amount: u64 }
struct Transition { state: State, event: Option<Event> }

fn apply(state: State, event: Event) -> Transition {
    if state.last_id == event.id {
        return new Transition { state: state, event: None };
    }
    let next = new State {
        left: state.left - event.amount, right: state.right + event.amount,
        last_id: event.id, last_from: event.from, last_amount: event.amount
    };
    new Transition { state: next, event: Some(event) }
}

fn relay(event: Option<Event>) -> Option<Event> { event }

fn amount(event: Option<Event>) -> u64 {
    match event {
        Some(e) => e.amount,
        None => 0,
    }
}

fn show(t: Transition) -> u64 uses { Console } {
    let duplicate = match t.event {
        Option<Event>.None => true,
        Option<Event>.Some(_) => false,
    };
    let id = match t.event {
        None => 0,
        Some(e) => e.id,
    };
    Console.print(t.state.left, t.state.right, duplicate, id);
    amount(relay(t.event))
}

fn main() -> u64 uses { Console } {
    let start = new State { left: 50, right: 10, last_id: 0, last_from: 0, last_amount: 0 };
    let event = new Event { id: 4294967301, from: 0, amount: 8 };
    let sent = apply(start, event);
    let retry = apply(sent.state, event);
    Console.print(show(sent));
    Console.print(show(retry));
    retry.state.left
}
AX

cat > "$out/expected" <<'TRACE'
42 18 false 4294967301
8
42 18 true 0
0
[Axiom Stage-1 Native] 42
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/transfers.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" --llvm "$out/transfers.ax" "$out/transfers.ll"
set -- "$out/transfers.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/transfers"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/transfers" > "$out/actual"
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
struct Event { amount: u64 }
struct Other { amount: u64 }
$2
fn main() -> u64 { 0 }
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

# Event and Other have identical layouts but distinct nominal types.
reject_llvm wrong_payload 'struct Transition { event: Option<Event> }
fn bad(x: Other) -> Transition { new Transition { event: Some(x) } }' \
    3 'expected Event, found Other' TYPE_MISMATCH
reject_llvm wrong_arg 'fn consume(x: Option<Event>) -> u64 { 0 }
fn bad(x: Option<Other>) -> u64 { consume(x) }' \
    3 'expected Option<Event>, found Option<Other>' TYPE_MISMATCH
reject_llvm wrong_result 'fn bad(x: Option<Other>) -> Option<Event> { x }' \
    3 'expected Option<Event>, found Option<Other>' RETURN_TYPE_MISMATCH
reject_llvm missing_none 'fn bad(x: Option<Event>) -> u64 { match x { Some(e) => e.amount } }' \
    2 'non-exhaustive Option match' MATCH_NON_EXHAUSTIVE
reject_llvm missing_some 'fn bad(x: Option<Event>) -> u64 { match x { None => 0 } }' \
    2 'non-exhaustive Option match' MATCH_NON_EXHAUSTIVE
reject_llvm duplicate 'fn bad(x: Option<Event>) -> u64 { match x { None => 0, Some(e) => e.amount, None => 1 } }' \
    2 'duplicate Option match arm' MATCH_UNREACHABLE

# Bootstrap stores records inline.
reject_llvm recursive 'struct Node { next: Option<Node> }' 3 'recursive struct' accepted

cat > "$out/contract.ax" <<'AX'
module contract
struct Event { amount: u64 }
fn amount(x: Option<Event>) -> u64
    ensures |r| { match x { Some(e) => r == e.amount, None => r == 0 } }
{
    match x { None => 0, Some(e) => e.amount }
}
fn main() -> u64 { 0 }
AX
sed 's/r == 0/r == 1/' "$out/contract.ax" > "$out/wrong_none.ax"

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

if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*amount#' "$AXIOM" check "$out/contract.ax"
    expect 2 'postcondition_violated' "$AXIOM" check "$out/wrong_none.ax"
fi
expect 0 'Z3 Formal Verification: PROVEN functions: 1$' "$compiler" --verify-only "$out/contract.ax"
expect 0 'Z3 Formal Verification: PROVEN functions: 1$' "$compiler" --llvm "$out/contract.ax" "$out/contract.ll"
failure="Proof FAILED .*counterexample found.*\`amount\`"
expect 5 "$failure" "$compiler" --verify-only "$out/wrong_none.ax"
expect 5 "$failure" "$compiler" --llvm "$out/wrong_none.ax" "$out/wrong_none.ll"
test ! -e "$out/wrong_none.ll"

cat > "$out/signature.ax" <<'AX'
module signature
struct Event { amount: u64 }
fn relay(x: Option<Event>) -> Option<Event> { x }
fn main() -> u64 { 0 }
AX
for backend in --wasm --arm64 --x86_64; do
    reject signature "$backend" 6 'use --llvm'
done

echo 'PASS Option record fields, calls and matching on transfer and replay'
