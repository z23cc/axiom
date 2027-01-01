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
cat > "$out/choices.expected" <<'TRACE'
42
50
probe false
arm 2
probe true
arm 1
[Axiom Stage-1 Native] 21
TRACE

# The prover reads this form as an `if`.
cat > "$out/proof.ax" <<'AX'
module proof
fn clamp(x: u64) -> u64 ensures |r| { r <= 9 } { match x > 9 { true => 9, false => x } }
fn main() -> u64 { clamp(12) }
AX

# Patterns with `|`, `_` and integers, and a match as a statement, operand or `let` value.
cat > "$out/general.ax" <<'AX'
module general
enum C { A, B, D, E }
struct P { x: u64, s: str }
impl P { fn hit(mut self, n: u64) -> unit uses { Console } { self.x += n; Console.print("hit", n); }
 fn miss(self) -> unit uses { Console } { Console.print("miss", self.x); }
 fn go(mut self, c: C) -> unit uses { Console } { match c { C.A => self.hit(1), C.B | C.D => self.hit(2), _ => self.miss(), } } }
fn takes(c: C, n: u64) -> bool { match c { C.A => n <= 2, C.B => n == 1, _ => n == 2, } }
fn code(n: u64) -> C { match n { 0x474554 => C.A, 0x494E4352 => C.B, 1 | 2 => C.D, _ => C.E } }
fn p(x: u64) -> unit uses { Console } { Console.print("p", x); }
fn name(c: C) -> str { match c { C.A => "a", C.B => "b", C.D | C.E => "other" } }
fn mk(n: u64) -> P { match n { 0 => new P { x: 1, s: "one" }, _ => new P { x: n, s: "many" } } }
fn main() -> u64 uses { Console } {
 let mut q = mk(5); q.go(C.A); q.go(C.D); q.go(C.E);
 Console.print(q.x, q.s);
 Console.print(takes(C.A, 2), takes(C.B, 2), takes(C.D, 2), name(C.B), name(code(2)), name(code(4670804)));
 let mut i = 0;
 while i < 4 { match i { 1 | 2 => p(i), 0x3 => p(33), _ => p(99) };
  let k = match i { 0 => match i + 1 { 1 => 10, _ => 11 }, _ => 20 } + 1;
  Console.print(k); if k == 21 { i += 2; continue; } i += 1; }
 match i { 1 => name(C.A), _ => p(7) };
 match i { 1 => 5, _ => 6 };
 match i == 5 { true => 9, false => 8 } + 1
}
AX
cat > "$out/integers.ax" <<'AX'
module integers
fn f(i: i64) -> u64 { match i { -1 => 1, -9223372036854775808 => 2, 9223372036854775807 => 3, 0 | 7 => 4, _ => 5 } }
fn j(n: u64, i: i64) -> i64 { let x = match n { 1 => 5, _ => i }; x }
fn g(n: u64, i: i64, u: u64) -> i64 { let x = match n { 1 => i, _ => u }; x }
fn h(n: u64, i: i64) -> i64 { match n { 1 => i, _ => 0 - 7 } }
fn k(n: u64, i: i64) -> i64 { let x = match n { 1 => i, _ => 0 - 7 }; x }
fn add(n: u64, i: i64) -> i64 { i + match n { 1 => 2, _ => 0 - 7 } }
fn less(n: u64, i: i64) -> bool { i < match n { 1 => 2, _ => 0 - 7 } }
fn main() -> u64 uses { Console } { Console.print(f(-1), f(I64.MIN), f(I64.MAX), f(7), f(8));
 Console.print(j(1, -2), j(2, -2)); Console.print(g(1,-2,7), g(2,-2,18446744073709551615));
 Console.print(add(1, 3), add(2, 3), less(1, 3), less(2, 3));
 let y = match 3 { 1 => 5, _ => -6 }; Console.print(y, h(2,3), k(2,3)); 0 }
AX
# An early return from an arm still releases the vector of the block.
cat > "$out/propagate.ax" <<'AX'
module propagate
enum Er { X, Y }
fn a(n: u64) -> Result<u64, Er> { if n == 0 { Err(Er.X) } else { Ok(n) } }
fn b(n: u64) -> Result<u64, Er> { let v = [1, 2]; let r = match n { 0 => a(0)?, 1 => a(3)? + v.get(1), _ => 9 }; Ok(r) }
fn e(x: Er) -> Result<u64, Er> { match x { Er.X => Ok(4), _ => Err(Er.Y) } }
fn val(r: Result<u64, Er>) -> u64 { match r { Ok(v) => v, Err(x) => match x { Er.X => 100, Er.Y => 200 } } }
fn main() -> u64 uses { Console } { Console.print(val(b(0)), val(b(1)), val(b(2)), val(e(Er.X)), val(e(Er.Y))); 0 }
AX

cat > "$out/general.expected" <<'TRACE'
hit 1
hit 2
miss 8
8 many
true false true b other a
p 99
11
p 1
21
p 33
21
p 7
[Axiom Stage-1 Native] 10
TRACE
cat > "$out/integers.expected" <<'TRACE'
1 2 3 4 5
5 -2
-2 -1
5 -4 false false
-6 -7 -7
[Axiom Stage-1 Native] 0
TRACE
cat > "$out/propagate.expected" <<'TRACE'
100 5 9 4 200
[Axiom Stage-1 Native] 0
TRACE
echo '[Axiom Stage-1 Native] 9' > "$out/proof.expected"

compare() {
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$out/$1.ax" > "$out/rust" 2> "$out/rust.log"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
        diff -u "$out/$1.expected" "$out/reference"
    fi
    "$compiler" "$out/$1.ax" "$out/$1.ll" > "$out/$1.log"
    name=$1
    set -- "$out/$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
    "$out/$name" > "$out/actual"
    diff -u "$out/$name.expected" "$out/actual"
}

for name in choices general integers propagate proof; do
    compare "$name"
done
grep -Fq 'PROVEN functions: 1' "$out/proof.log"

reject() {
    cat > "$out/$1.ax" <<AX
module $1
enum Color { Red, Green, Blue }
struct Box { n: u64 }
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
        if [ "$6" = syntax ]; then
            [ "$status" -ne 0 ] && grep -Fq 'parse error' "$out/rust" || { cat "$out/rust" >&2; exit 1; }
            return
        fi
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
    3 'non-exhaustive bool match' MATCH_NON_EXHAUSTIVE
reject missing_false bool 'match x { true => 1, }' \
    3 'non-exhaustive bool match' MATCH_NON_EXHAUSTIVE
reject duplicate_true bool 'match x { true => 1, true => 3, false => 2, }' \
    3 'duplicate bool match arm' MATCH_UNREACHABLE
reject duplicate_false bool 'match x { false => 2, true => 1, false => 3, }' \
    3 'duplicate bool match arm' MATCH_UNREACHABLE
reject no_wildcard u64 'match x { 1 => 1, 2 => 2 }' \
    3 'needs a `_` arm' accepted
reject same_integer u64 'match x { 16 => 1, 1 | 0x10 => 2, _ => 3 }' \
    3 'duplicate integer match arm' MATCH_UNREACHABLE
reject after_wildcard u64 'match x { _ => 1, 2 => 2 }' \
    3 'after `_`' MATCH_UNREACHABLE
reject negative_unsigned u64 'match x { -1 => 1, _ => 2 }' \
    3 'no value of this type' MATCH_UNREACHABLE
reject too_small i64 'match x { -9223372036854775809 => 1, _ => 2 }' \
    3 'no value of this type' MATCH_UNREACHABLE
reject too_large i64 'match x { 9223372036854775808 => 1, _ => 2 }' \
    3 'no value of this type' MATCH_UNREACHABLE
reject missing_variant Color 'match x { Color.Red | Color.Blue => 1 }' \
    3 'missing `Green`' MATCH_NON_EXHAUSTIVE
reject same_variant Color 'match x { Color.Red | Color.Red => 1, _ => 2 }' \
    3 'duplicate enum match arm' MATCH_UNREACHABLE
reject integer_for_variant Color 'match x { 0 => 1, _ => 2 }' \
    3 'expected Color, found u64' TYPE_MISMATCH
reject bool_for_integer u64 'match x { true => 1, _ => 2 }' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject mixed_arms u64 'let y = match x { 1 => 1, _ => true }; 0' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject no_value u64 'let y = match x { 1 => choose(1), _ => "no" }; 0' \
    3 'expected u64, found str' TYPE_MISMATCH
reject struct_subject Box 'match x { _ => 2 }' \
    3 'expected an integer, a bool or an enum' accepted
reject vector_arm u64 'let v = match x { 0 => [1], _ => [2] }; v.len()' \
    3 'a match arm cannot have a value of this type' accepted
reject statement_without_semicolon u64 'match x { 0 => choose(1), _ => 2 } 0' \
    2 'expected' syntax

# A match in a function with a contract has no meaning for the prover yet, so nothing is proven.
cat > "$out/unproven.ax" <<'AX'
module unproven
fn pick(x: u64) -> u64 ensures |r| { r <= 9 } { match x { 1 => 9, _ => 10 } }
fn main() -> u64 { pick(1) }
AX
status=0
"$compiler" "$out/unproven.ax" "$out/unproven.ll" > "$out/log" 2>&1 || status=$?
if [ "$status" -ne 5 ] || [ -e "$out/unproven.ll" ] || ! grep -Fq 'cannot use a match' "$out/log"; then
    cat "$out/log" >&2
    exit 1
fi

echo 'PASS match on integers, bools and enums in every expression position'
