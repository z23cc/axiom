#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/result-record.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-result-record.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/replay.ax" <<'AX'
module replay

struct State { left: u64, right: u64 }
struct Event { amount: u64 }
struct Transition { state: State, event: Option<Event> }
struct LedgerError { code: u64 }

fn apply(s: State, amount: u64) -> Result<Transition, LedgerError> uses { Console } {
    Console.print("apply", s.left, amount);
    if amount == 0 { return Err(new LedgerError { code: 4 }); }
    if amount > s.left { return Err(new LedgerError { code: 4294967301 }); }
    let next = new State { left: s.left - amount, right: s.right + amount };
    Ok(new Transition { state: next, event: Some(new Event { amount: amount }) })
}

fn replay(a: u64, b: u64) -> Result<Transition, LedgerError> uses { Console } {
    let start = new State { left: 50, right: 10 };
    let sent = apply(start, a)?;
    let retry = apply(sent.state, b)?;
    Console.print("done", retry.state.right);
    Ok(retry)
}

fn balance(a: u64, b: u64) -> u64 uses { Console } {
    match replay(a, b) {
        Result<Transition, LedgerError>.Ok as ok => ok.value.state.left,
        Result<Transition, LedgerError>.Err as err => err.error.code,
    }
}

fn settle(t: Result<Transition, LedgerError>) -> Result<State, LedgerError> {
    let sent = t?;
    Ok(sent.state)
}

fn report(r: Result<State, LedgerError>) -> u64 {
    match r {
        Err(e) => e.code,
        Ok(s) => s.right,
    }
}

fn recover(t: Result<Transition, LedgerError>, fallback: State) -> State {
    match t {
        Result<Transition, LedgerError>.Ok as ok => ok.value.state,
        Result<Transition, LedgerError>.Err(_) => fallback,
    }
}

fn main() -> u64 uses { Console } {
    Console.print(balance(0, 7));
    Console.print(balance(8, 43));
    let start = new State { left: 50, right: 10 };
    let good = apply(start, 8);
    let bad = apply(start, 51);
    Console.print(report(settle(good)), report(settle(bad)));
    let next = recover(good, start);
    let same = recover(bad, start);
    Console.print(next.left, same.left);
    balance(3, 5)
}
AX

# Each apply must run once. The first Err skips the second call, either Err skips "done".
cat > "$out/expected" <<'TRACE'
apply 50 0
4
apply 50 8
apply 42 43
4294967301
apply 50 8
apply 50 51
18 4294967301
42 50
apply 50 3
apply 47 5
done 18
[Axiom Stage-1 Native] 42
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/replay.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" --llvm "$out/replay.ax" "$out/replay.ll"
set -- "$out/replay.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/replay"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/replay" > "$out/actual"
diff -u "$out/expected" "$out/actual"

expect() {
    expected=$1
    diagnostic=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log" || [ -e "$out/rejected" ]; then
        printf '%s: expected exit %s, "%s" and no output file, got exit %s\n' \
            "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

reject() {
    cat > "$out/$1.ax" <<AX
module $1
struct State { left: u64 }
struct LedgerError { code: u64 }
struct Other { left: u64 }
$2
fn main() -> u64 { 0 }
AX
    if [ -n "${AXIOM:-}" ]; then
        case $5 in
            accepted) expect 0 'Tier 0 Safety' "$AXIOM" check "$out/$1.ax" ;;
            MATCH_UNREACHABLE) expect 0 "[$5]" "$AXIOM" check "$out/$1.ax" ;;
            *) expect 2 "[$5]" "$AXIOM" check "$out/$1.ax" ;;
        esac
    fi
    expect "$3" "$4" "$compiler" --llvm "$out/$1.ax" "$out/rejected"
}

# Equal layouts must not erase nominal types on either side of Result.
reject wrong_ok 'fn bad(x: Other) -> Result<State, LedgerError> { Ok(x) }' \
    3 'expected State, found Other' TYPE_MISMATCH
reject wrong_err 'fn bad(x: Other) -> Result<State, LedgerError> { Err(x) }' \
    3 'expected LedgerError, found Other' TYPE_MISMATCH
reject wrong_arg 'fn read(x: Result<State, LedgerError>) -> u64 { 0 }
fn bad(x: Result<Other, LedgerError>) -> u64 { read(x) }' \
    3 'expected Result<State, LedgerError>, found Result<Other, LedgerError>' TYPE_MISMATCH
reject wrong_return 'fn bad(x: Result<State, Other>) -> Result<State, LedgerError> { x }' \
    3 'expected Result<State, LedgerError>, found Result<State, Other>' RETURN_TYPE_MISMATCH

reject try_return 'fn bad(x: Result<State, LedgerError>) -> State { let s = x?; s }' \
    3 "\`?\` requires a Result return type" TRY_RETURN_MISMATCH
reject try_error 'fn bad(x: Result<State, Other>) -> Result<State, LedgerError> { let s = x?; Ok(s) }' \
    3 'expected LedgerError, found Other' TRY_RETURN_MISMATCH
reject try_plain 'fn bad(x: State) -> Result<State, LedgerError> { let s = x?; Ok(s) }' \
    3 "\`?\` requires a Result operand" accepted

reject missing_ok 'fn bad(x: Result<State, LedgerError>) -> u64 { match x { Err(e) => e.code } }' \
    2 'non-exhaustive Result match' MATCH_NON_EXHAUSTIVE
reject missing_err 'fn bad(x: Result<State, LedgerError>) -> u64 { match x { Ok(s) => s.left } }' \
    2 'non-exhaustive Result match' MATCH_NON_EXHAUSTIVE
reject duplicate 'fn bad(x: Result<State, LedgerError>) -> u64 {
    match x { Err(_) => 0, Ok(s) => s.left, Err(e) => e.code }
}' \
    2 'duplicate Result match arm' MATCH_UNREACHABLE
reject wrong_arm 'fn bad(x: Result<State, LedgerError>) -> u64 { match x { Ok(s) => s.left, Err(_) => false } }' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject wrong_field 'fn bad(x: Result<State, LedgerError>) -> u64 {
    match x { Result<State, LedgerError>.Ok as ok => ok.value.code, Result<State, LedgerError>.Err(_) => 0 }
}' \
    3 'the struct has no field' UNKNOWN_FIELD
reject wrong_variant 'fn bad(x: Result<State, LedgerError>) -> u64 {
    match x { Result<State, LedgerError>.Ok as ok => ok.error.code, Result<State, LedgerError>.Err(_) => 0 }
}' \
    3 'this variant has no field' UNKNOWN_FIELD
reject wrong_pattern 'fn bad(x: Result<State, LedgerError>) -> u64 {
    match x { Result<Other, LedgerError>.Ok(_) => 1, Result<Other, LedgerError>.Err(_) => 0 }
}' \
    3 'expected Result<State, LedgerError>, found Result<Other, LedgerError>' TYPE_MISMATCH

# The input and output matches in convert use distinct Result types in one proof.
cat > "$out/contract.ax" <<'AX'
module contract
struct State { left: u64 }
struct LedgerError { code: u64 }
struct Transition { state: State, id: u64 }
fn convert(x: Result<Transition, LedgerError>) -> Result<State, LedgerError>
    ensures |out| {
        match x {
            Result<Transition, LedgerError>.Ok as ok => match out {
                Ok(s) => s.left == ok.value.state.left, Err(_) => false,
            },
            Result<Transition, LedgerError>.Err as err => match out {
                Err(e) => e.code == err.error.code, Ok(_) => false,
            },
        }
    }
{
    let t = x?;
    Ok(t.state)
}
fn read(x: Result<State, LedgerError>) -> u64
    ensures |r| { match x { Ok(s) => r == s.left, Err(e) => r == e.code } }
{
    match x { Err(e) => e.code, Ok(s) => s.left }
}
fn load() -> Result<State, LedgerError> { Ok(new State { left: 42 }) }
fn balance() -> u64 ensures |r| { r == 42 } {
    match load() { Ok(s) => s.left, Err(_) => 0 }
}
fn main() -> u64 { 0 }
AX
sed 's/e\.code == err\.error\.code/e.code != err.error.code/' "$out/contract.ax" > "$out/wrong_convert.ax"
sed 's/r == e\.code/r != e.code/' "$out/contract.ax" > "$out/wrong_code.ax"
sed 's/r == 42/r == 43/' "$out/contract.ax" > "$out/wrong_balance.ax"
if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven' "$AXIOM" check "$out/contract.ax"
    for fn in convert read balance; do
        grep -q "Proven .*$fn#" "$out/log" || { cat "$out/log" >&2; exit 1; }
    done
    for name in wrong_convert wrong_code wrong_balance; do
        expect 2 'postcondition_violated' "$AXIOM" check "$out/$name.ax"
    done
fi
expect 0 'Z3 Formal Verification: PROVEN functions: 3' "$compiler" --verify-only "$out/contract.ax"
expect 0 'Z3 Formal Verification: PROVEN functions: 3' "$compiler" --llvm "$out/contract.ax" "$out/contract.ll"
for name in wrong_convert wrong_code wrong_balance; do
    case $name in
        wrong_convert) failure="Proof FAILED (counterexample found) for \`convert\`" ;;
        wrong_code) failure="Proof FAILED (counterexample found) for \`read\`" ;;
        wrong_balance) failure="UNPROVEN \`balance\`: the contracts of the functions that it calls do not imply it" ;;
    esac
    expect 5 "$failure" "$compiler" --verify-only "$out/$name.ax"
    expect 5 "$failure" "$compiler" --llvm "$out/$name.ax" "$out/rejected"
done

cat > "$out/signature.ax" <<'AX'
module signature
struct State { left: u64 }
struct LedgerError { code: u64 }
fn relay(x: Result<State, LedgerError>) -> Result<State, LedgerError> { x }
fn main() -> u64 { 0 }
AX
for backend in --wasm --arm64 --x86_64; do
    expect 6 'use --llvm' "$compiler" "$backend" "$out/signature.ax" "$out/rejected"
done

echo 'PASS Result record payloads, error propagation, exhaustive match and contracts'
