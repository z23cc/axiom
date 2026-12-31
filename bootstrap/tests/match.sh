#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/match.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-match.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/choices.ax" <<'AX'
module choices

fn remaining(available: u64, requested: u64) -> u64 {
    match requested <= available {
        true => available - requested,
        false => available,
    }
}

fn probe(value: bool) -> bool uses { Console } {
    Console.print("probe", value);
    value
}

fn arm(value: u64) -> u64 uses { Console } {
    Console.print("arm", value);
    value
}

fn choose(value: bool) -> u64 uses { Console } {
    match probe(value) {
        false => arm(2),
        true => arm(1)
    }
}

fn main() -> u64 uses { Console } {
    Console.print(remaining(50, 8));
    Console.print(remaining(50, 51));
    let a = choose(false);
    let b = choose(true);
    a * 10 + b
}
AX

# Check the entire trace so a repeated scrutinee or eager arm cannot go unnoticed.
cat > "$out/expected" <<'TRACE'
42
50
probe false
arm 2
probe true
arm 1
[Axiom Stage-1 Native] 21
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/choices.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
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

reject() {
    cat > "$out/$1.ax" <<AX
module $1
fn choose(x: $2) -> u64 { $3 }
fn main() -> u64 { 0 }
AX
    status=0
    "$compiler" "$out/$1.ax" "$out/$1.ll" > "$out/$1.log" 2>&1 || status=$?
    if [ "$status" -ne "$4" ] || [ -e "$out/$1.ll" ] || ! grep -Fq "$5" "$out/$1.log"; then
        printf '%s: expected exit %s, "%s" and no IR, got exit %s\n' "$1" "$4" "$5" "$status" >&2
        cat "$out/$1.log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        # Rust reports duplicate arms as unreachable but accepts the program.
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        case $6 in
            accepted|MATCH_UNREACHABLE) expected=0 ;;
            *) expected=2 ;;
        esac
        if [ "$status" -ne "$expected" ] || { [ "$6" != accepted ] && ! grep -Fq "[$6]" "$out/rust"; }; then
            cat "$out/rust" >&2
            exit 1
        fi
    fi
}

reject non_bool u64 'match x { true => 1, false => 2, }' \
    3 'expected bool, found u64' TYPE_MISMATCH
reject wrong_arm bool 'match x { true => 1, false => false, }' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject missing_true bool 'match x { false => 2, }' \
    2 'non-exhaustive bool match' MATCH_NON_EXHAUSTIVE
reject missing_false bool 'match x { true => 1, }' \
    2 'non-exhaustive bool match' MATCH_NON_EXHAUSTIVE
reject duplicate_true bool 'match x { true => 1, true => 3, false => 2, }' \
    2 'duplicate bool match arm' MATCH_UNREACHABLE
reject duplicate_false bool 'match x { false => 2, true => 1, false => 3, }' \
    2 'duplicate bool match arm' MATCH_UNREACHABLE
reject misplaced bool 'match x { true => 1, false => 2, }; 0' \
    2 "function-tail \`match\`" accepted
reject wildcard u64 'match 1 { _ => 2 }' \
    2 "\`match\` is not in the self-hosted subset" accepted

echo 'PASS tail bool match'
