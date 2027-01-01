#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/record-proof.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-record-proof.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n' \
            "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

# Use ledger's flat State, Command and Event without the nested Transition.
sed '/^struct Transition /,$d' examples/ledger/ledger.ax > "$out/types"
cat "$out/types" - > "$out/transfer.ax" <<'AX'
fn transfer(s: State, c: Command) -> State
    requires { c.id > s.last_id, c.from == 0, c.amount > 0,
               c.amount <= s.left, c.amount <= 18446744073709551615 - s.right }
    ensures |r| { r.left + c.amount == s.left, r.right == s.right + c.amount,
                  r.last_id == c.id, r.last_from == c.from, r.last_amount == c.amount }
{
    new State { last_amount: c.amount, right: s.right + c.amount, last_from: c.from,
                last_id: c.id, left: s.left - c.amount }
}

fn main() -> u64 ensures |r| { r == 42 } {
    let s = new State { left: 50, right: 12, last_id: 1, last_from: 1, last_amount: 2 };
    let next = transfer(s, new Command { amount: 8, id: 7, from: 0 });
    if next.right != 20 || next.last_id != 7 || next.last_from != 0 || next.last_amount != 8 {
        return 0;
    }
    next.left
}
AX

# Change one field at a time in the constructor, the argument and the caller's check.
sed 's/last_amount: c.amount/last_amount: c.id/' "$out/transfer.ax" > "$out/wrong.ax"
sed 's/last_id: 1/last_id: 7/' "$out/transfer.ax" > "$out/stale.ax"
sed 's/next.last_id != 7/next.last_id != 8/' "$out/transfer.ax" > "$out/result.ax"

# The postcondition holds even at MAX. Only evaluating the other field can fail.
cat "$out/types" - > "$out/overflow.ax" <<'AX'
fn bump(c: Command) -> Command
    ensures |r| { r.id == c.id }
{ new Command { id: c.id, from: c.from, amount: c.amount + 1 } }
fn main() -> u64 { 0 }
AX
sed 's/ensures |r| { r.id == c.id }/requires { c.id > c.amount, c.amount >= c.id } &/' \
    "$out/overflow.ax" > "$out/impossible.ax"

# Command and Event have exactly the same layout.
sed 's/new Command/new Event/' "$out/transfer.ax" > "$out/argument_type.ax"
sed 's/new Command/new Event/' "$out/overflow.ax" > "$out/return_type.ax"

cat "$out/types" - > "$out/mixed.ax" <<'AX'
struct Mixed { value: u64, ok: bool }
fn get(m: Mixed) -> u64 ensures |r| { r == m.value } { m.value }
fn main() -> u64 { 0 }
AX
cat "$out/types" - > "$out/nested.ax" <<'AX'
struct Wrapped { state: State, tag: u64 }
fn wrap(s: State) -> Wrapped
    ensures |r| { r.tag == 0 && r.state.left == s.left }
{ new Wrapped { state: s, tag: 0 } }
fn main() -> u64 { 0 }
AX
sed 's/r\.state\.left/r.state.right/' "$out/nested.ax" > "$out/wrong_nested.ax"

if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*main#' "$AXIOM" check "$out/transfer.ax"
    expect 0 '=> 42$' "$AXIOM" run "$out/transfer.ax"
    expect 2 'postcondition_violated' "$AXIOM" check "$out/wrong.ax"
    expect 2 'callee_precondition_violated' "$AXIOM" check "$out/stale.ax"
    expect 2 'postcondition_violated' "$AXIOM" check "$out/result.ax"
    expect 2 'u64_overflow' "$AXIOM" check "$out/overflow.ax"
    expect 2 'unsatisfiable_requires' "$AXIOM" check "$out/impossible.ax"
    expect 2 '\[TYPE_MISMATCH\]' "$AXIOM" check "$out/argument_type.ax"
    expect 2 '\[RETURN_TYPE_MISMATCH\]' "$AXIOM" check "$out/return_type.ax"
    expect 0 'Proven .*get#' "$AXIOM" check "$out/mixed.ax"
    expect 0 'Proven .*wrap#' "$AXIOM" check "$out/nested.ax"
    expect 2 'postcondition_violated' "$AXIOM" check "$out/wrong_nested.ax"
fi

expect 0 'Z3 Formal Verification: PROVEN functions: 2$' "$compiler" --verify-only "$out/transfer.ax"
expect 0 'Z3 Formal Verification: PROVEN functions: 2$' "$compiler" --llvm "$out/transfer.ax" "$out/transfer.ll"
set -- "$out/transfer.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/transfer"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/transfer"

reject() {
    expect "$2" "$3" "$compiler" --verify-only "$out/$1.ax"
    expect "$2" "$3" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    test ! -e "$out/$1.ll"
}

reject wrong 5 "Proof FAILED .*counterexample found.*\`transfer\`"
reject overflow 5 "Proof FAILED .*counterexample found.*\`bump\`"
reject impossible 5 "Proof FAILED .*no input satisfies.*\`bump\`"
for name in stale result; do
    reject "$name" 5 "UNPROVEN \`main\`: the contracts of the functions that it calls do not imply it"
done
for name in argument_type return_type; do
    reject "$name" 3 'expected Command, found Event'
done
reject mixed 3 'struct contracts require only u64 fields'
expect 0 'Z3 Formal Verification: PROVEN functions: 1$' "$compiler" --verify-only "$out/nested.ax"
expect 0 'Z3 Formal Verification: PROVEN functions: 1$' "$compiler" --llvm "$out/nested.ax" "$out/nested.ll"
reject wrong_nested 5 "Proof FAILED .*counterexample found.*\`wrap\`"

echo 'PASS flat and nested u64 record contracts and ledger transfer'
