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
fn g(n: u64, i: i64, u: u64) -> i64 { let x = match n { 1 => i, _ => I64.from_bits(u) }; x }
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

# Variants with fields, `as`, and an Option of a record, an integer, a bool or a str.
cat > "$out/payloads.ax" <<'AX'
module payloads
struct Pt { x: u64, tag: str }
enum Ev { Readable { bytes: u64, pt: Pt }, Closed, Error, Note { text: str, ok: bool, more: Option<u64> } }
struct Srv { n: u64 }
impl Srv { fn next(mut self) -> Ev { self.n += 1; match self.n { 1 => new Ev.Readable { bytes: 12, pt: new Pt { x: 7, tag: "pt" } }, 2 => new Ev.Note { ok: true, text: "hey", more: Some(5) }, 3 => Ev.Closed, _ => Ev.Error } }
 fn pick(self, n: u64) -> Option<i64> { if n == 0 { return Option<i64>.None; } new Option<i64>.Some { value: -4 } } }
fn note(e: Ev) -> str { match e { Ev.Note as m => match m.ok { true => m.text, false => "off" }, Ev.Readable as r => r.pt.tag, _ => "-" } }
fn fin(e: Ev) -> Result<u64, Ev> { match e { Ev.Readable as r => Ok(r.bytes), Ev.Closed => Ok(0), _ => Err(e) } }
fn thru(e: Ev) -> Result<u64, Ev> { let v = [4, 5]; let a = fin(e)?; Ok(a + v.get(1)) }
fn main() -> u64 uses { Console } {
 let mut s = new Srv { n: 0 }; let mut failed = false;
 while true { let event = s.next();
  let count = match event { Ev.Readable as data => data.bytes, _ => 0 };
  Console.print(count, note(event));
  match thru(event) { Ok(v) => Console.print("ok", v), Err(x) => Console.print("err", note(x)) };
  if count == 0 && s.n > 2 { failed = match event { Ev.Error => true, _ => false }; if failed { break; } } }
 let stored = s.pick(1); if stored.is_none() { return 1; } let v = stored.unwrap_or(0);
 let z = s.pick(0); Console.print(v, z.unwrap_or(v), z.is_none()); if failed { 0 } else { 1 } }
AX
cat > "$out/options.ax" <<'AX'
module options
fn f(n: u64) -> Option<i64> { if n == 0 { return Option<i64>.None; } if n == 1 { return Some(-3); } new Option<i64>.Some { value: I64.from_bits(n) } }
fn b(n: u64) -> Option<bool> { if n == 0 { None } else { Some(n == 2) } }
fn s(n: u64) -> Option<str> { match n { 0 => None, 1 => Some("x"), _ => Option<str>.None } }
fn main() -> u64 uses { Console } {
 let f0 = f(0); let f1 = f(1); let f7 = f(7);
 Console.print(f0.is_none(), f1.unwrap_or(9), f7.unwrap_or(9), f0.unwrap_or(-4), f0.is_some());
 let o = b(2); let b0 = b(0); Console.print(o.is_none(), o.is_some(), o.unwrap_or(false), b0.unwrap_or(true));
 let t = s(1); let s0 = s(0); Console.print(t.unwrap_or("none"), s0.unwrap_or("none"));
 match f(7) { Option<i64>.Some as q => Console.print(q.value), _ => Console.print("no") };
 match f(0) { Some(v) => Console.print(v), None => Console.print("no") };
 let r = match f(1) { Some(v) => v, _ => 5 }; Console.print(r);
 let w = match f(1) { None => "n", Some(_) => "s" }; Console.print(w);
 let big: u64 = 18446744073709551615; let c = Some(big); Console.print(c.unwrap_or(1));
 Console.print(U64.from_bits(-1), U64.from_bits(r), I64.MAX, I64.MIN);
 Console.print(I64.from_bits(U64.MAX), I64.from_bits(big - 1), U64.from_bits(I64.from_bits(7))); 0 }
AX
cat > "$out/records.ax" <<'AX'
module records
struct P { x: u64, y: u64 }
struct Q { o: Option<u64>, p: Option<P> }
fn f(n: u64) -> Option<P> { if n == 0 { None } else { Some(new P { x: n, y: 2 }) } }
fn g(o: Option<P>) -> P { match o { Some(p) => p, _ => new P { x: 0, y: 0 } } }
fn main() -> u64 uses { Console } { let a = g(f(3)); let b = g(f(0)); Console.print(a.x, b.x);
 let w = match f(5) { Option<P>.Some as s => s.value.x + s.value.y, Option<P>.None => 0 }; Console.print(w);
 let q = new Q { o: Some(4), p: f(1) }; let oo = q.o; Console.print(oo.unwrap_or(1));
 let d = f(0); let e = d.unwrap_or(a); Console.print(e.x);
 match q.p { Some(r) => Console.print(r.y), None => Console.print("none") }; 0 }
AX
cat > "$out/joins.ax" <<'AX'
module joins
fn o(n: u64) -> Option<i64> { match n { 0 => None, _ => Some(-8) } }
fn main() -> u64 uses { Console } { let i: i64 = 3; let a = i + match o(1) { Some(v) => v, None => 0 - 7 }; let b = i + match o(0) { Some(v) => 2, None => 0 - 7 }; let c = match o(0) { Some(v) => 1, None => i }; let d = match o(1) { Some(v) => v, _ => 1 }; Console.print(a, b, c, d); 0 }
AX
cat > "$out/eager.ax" <<'AX'
module eager
fn p(x: u64) -> u64 uses { Console } { Console.print("p", x); x }
fn main() -> u64 uses { Console } { let o = Some(3); o.unwrap_or(p(4)) }
AX
cat > "$out/results.ax" <<'AX'
module results
struct A { x: u64 } struct B { y: u64 }
fn r(n: u64) -> Result<A, B> { if n == 0 { Ok(new A { x: 1 }) } else { Err(new B { y: 2 }) } }
fn h(n: u64) -> i64 { match r(n) { Ok(a) => I64.from_bits(a.x), Err(b) => -5 } }
fn main() -> u64 uses { Console } { let v = match r(1) { Ok(a) => 3, _ => -4 }; Console.print(h(0), h(1), v);
 match r(0) { Ok(a) => Console.print("ok", a.x), Err(b) => Console.print("err", b.y) }; 0 }
AX
cat > "$out/payloads.expected" <<'TRACE'
12 pt
ok 17
0 hey
err hey
0 -
ok 5
0 -
err -
-4 -4 true
[Axiom Stage-1 Native] 0
TRACE
cat > "$out/options.expected" <<'TRACE'
true -3 7 -4 false
false true true true
x none
7
no
-3
s
18446744073709551615
18446744073709551615 18446744073709551613 9223372036854775807 -9223372036854775808
-1 -2 7
[Axiom Stage-1 Native] 0
TRACE
cat > "$out/records.expected" <<'TRACE'
3 0
7
4
3
2
[Axiom Stage-1 Native] 0
TRACE
cat > "$out/joins.expected" <<'TRACE'
-5 -4 3 -8
[Axiom Stage-1 Native] 0
TRACE
cat > "$out/eager.expected" <<'TRACE'
p 4
[Axiom Stage-1 Native] 3
TRACE
cat > "$out/results.expected" <<'TRACE'
1 -5 -4
ok 1
[Axiom Stage-1 Native] 0
TRACE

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

for name in choices general integers propagate proof payloads options records joins eager results; do
    compare "$name"
done
grep -Fq 'PROVEN functions: 1' "$out/proof.log"

reject() {
    cat > "$out/$1.ax" <<AX
module $1
enum Color { Red, Green, Blue }
struct Box { n: u64 }
enum Event { Data { n: u64, s: str }, End }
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
    3 'a new value with one owner' accepted
reject statement_without_semicolon u64 'match x { 0 => choose(1), _ => 2 } 0' \
    2 'expected' syntax

reject missing_fields u64 'let e = Event.Data; 0' \
    3 'missing the fields of variant' MISSING_FIELD
reject missing_one u64 'let e = new Event.Data { n: 1 }; 0' \
    3 'missing struct field' MISSING_FIELD
reject wrong_field Event 'match x { Event.Data as d => d.m, _ => 0 }' \
    3 'has no field' UNKNOWN_FIELD
reject wrong_payload u64 'let e = new Event.Data { n: true, s: "" }; 0' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject uncovered Event 'match x { Event.Data as d => d.n }' \
    3 'missing `End`' MATCH_NON_EXHAUSTIVE
reject binding_ends Event 'let y = match x { Event.Data as d => d.n, _ => 0 }; d.n' \
    3 'undefined variable' UNKNOWN_VAR
reject several_bindings Event 'match x { Event.Data as d | Event.Data as d => d.n, _ => 0 }' \
    2 'a binding for several variants' MATCH_UNREACHABLE
reject compared Event 'if x == Event.End { 1 } else { 0 }' \
    3 'comparing enums with fields' accepted
reject wrong_default Option\<u64\> 'x.unwrap_or(true)' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject wrong_some u64 'let o = new Option<i64>.Some { value: true }; 0' \
    3 'expected i64, found bool' TYPE_MISMATCH
reject no_none Option\<u64\> 'match x { Some(v) => v }' \
    2 'non-exhaustive Option match' MATCH_NON_EXHAUSTIVE
reject extra_wildcard Option\<u64\> 'match x { Some(v) => v, None => 1, _ => 0 }' \
    2 'no value reaches' MATCH_UNREACHABLE
reject whole_option Option\<u64\> 'let y = match x { Option<u64>.Some as q => q, _ => x }; 0' \
    3 'variant binding requires a payload field' accepted
# A pattern cannot use the name of a variable that is still in scope.
hides='hides an existing binding'
reject hides_parameter Option\<u64\> 'match x { Some(x) => x, None => 1 }' 3 "$hides" PATTERN_SHADOW
reject hides_pattern Option\<u64\> 'match x { Some(z) => (match x { Some(z) => z, None => 4 }) + z, None => 5 }' \
    3 "$hides" PATTERN_SHADOW
reject hides_let Option\<u64\> 'let z = 3; match x { Option<u64>.Some as z => z.value, _ => 1 }' 3 "$hides" PATTERN_SHADOW
reject hides_index Option\<u64\> 'let mut s: u64 = 0; for z in 0..2 { s += match x { Some(z) => z, None => 1 }; } s' \
    3 "$hides" PATTERN_SHADOW
reject hides_result u64 'match r(x) { Ok(z) => z, Err(x) => 1 } }
fn r(n: u64) -> Result<u64, Color> { Ok(n)' 3 "$hides" PATTERN_SHADOW
reject hides_variant Event 'match x { Event.Data as x => x.n, Event.End => 1 }' 3 "$hides" PATTERN_SHADOW
# The name is free again after an arm, and a `let` may hide it.
cat > "$out/fresh.ax" <<'AX'
module fresh
fn some(n: u64) -> Option<u64> { if n > 2 { return None; } Some(n) }
fn f(c: bool) -> u64 {
    if c { let z = 9; }
    let a = match some(1) { Some(z) => z, None => (match some(2) { Some(z) => z, None => 4 }) };
    let b = match some(a) { Some(z) => z + a, None => 5 };
    let z = match some(b) { Some(z) => z * 10, None => 6 };
    let z = z + 1;
    z
}
fn main() -> u64 { f(true) }
AX
"$compiler" --verify-only "$out/fresh.ax" > /dev/null
[ -z "${AXIOM:-}" ] || "$AXIOM" check "$out/fresh.ax" > /dev/null
reject bits_of_u64 u64 'U64.from_bits(x)' \
    3 'expected i64, found u64' SIGN_MISMATCH

# Nothing may be proven that is false or has no meaning for the prover.
unproven() {
    { printf 'module %s\nstruct P { x: u64, y: u64 }\n' "$1"; cat; echo 'fn main() -> u64 { 0 }'; } > "$out/$1.ax"
    status=0
    "$compiler" --verify-only "$out/$1.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || ! grep -Fq "$3" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$1" "$2" "$3" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
unproven general_match 5 'cannot use a match' <<'AX'
fn pick(x: u64) -> u64 ensures |r| { r <= 9 } { match x { 1 => 9, _ => 10 } }
AX
unproven whole_binding 5 'counterexample found' <<'AX'
fn f(o: Option<P>) -> u64 ensures |r| { r <= 5 } { match o { Option<P>.Some as s => s.value.x, _ => 0 } }
AX
unproven other_arm 5 'counterexample found' <<'AX'
fn f(o: Option<P>) -> u64 ensures |r| { r <= 5 } { match o { None => 3, _ => 6 } }
AX
unproven other_error 5 'counterexample found' <<'AX'
struct Q { z: u64 }
fn f(o: Result<P, Q>) -> u64 ensures |r| { r <= 1 } { match o { Err(q) => q.z, _ => 0 } }
AX
unproven signed_arm 5 'counterexample found' <<'AX'
fn f(o: Option<P>, i: i64) -> i64 requires { i >= 0 } ensures |r| { r >= -6 } { match o { Some(p) => i, _ => 0 - 7 } }
AX
unproven mixed_arm 5 'mixed signedness' <<'AX'
fn f(o: Option<P>) -> i64 ensures |r| { r >= -1 } { match o { Some(p) => p.x, _ => -1 } }
AX
unproven scalar_option 3 'contracts require only u64 fields' <<'AX'
fn f(o: Option<u64>) -> u64 ensures |r| { r <= 5 } { match o { Some(v) => v, _ => 0 } }
AX
unproven payload_enum 3 'contracts for functions using enums' <<'AX'
enum E { A { n: u64 }, B }
fn f(e: E) -> u64 ensures |r| { r <= 5 } { match e { E.A as a => a.n, _ => 0 } }
AX
unproven missing_condition 5 'UNPROVEN `requires`' <<'AX'
fn need(n: u64) -> u64 requires { n < 4 } { n }
fn f(o: Option<u64>) -> u64 { match o { Some(v) => need(v), _ => need(2) } }
AX
unproven changed_subject 5 'UNPROVEN `requires`' <<'AX'
fn need(n: u64) -> u64 requires { n < 4 } { n }
fn f(k: u64) -> u64 { let mut n = 1; n += k; match n { 1 => need(n), _ => 0 } }
AX

cat > "$out/proven.ax" <<'AX'
module proven
struct P { x: u64, y: u64 }
fn half(o: Option<P>) -> u64 ensures |r| { r <= 9223372036854775807 } { match o { Option<P>.Some as s => s.value.x / 2, _ => 0 } }
fn sign(o: Option<P>, i: i64) -> i64 requires { i >= 0 } ensures |r| { r >= -7 } { match o { Some(p) => i, _ => 0 - 7 } }
fn main() -> u64 { 0 }
AX
"$compiler" --verify-only "$out/proven.ax" > "$out/log"
grep -Fq 'PROVEN functions: 2' "$out/log"

echo 'PASS match on integers, bools, enums with fields, Options and Results'
