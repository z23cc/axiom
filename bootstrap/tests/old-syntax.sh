#!/bin/sh
# Run from the repository root. Each old spelling is refused with the code that Stage-0 has for it
# and the new one, which compiles. Set AXIOM to check the codes of the Rust CLI too.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/old-syntax.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-old-syntax.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

fail() {
    echo "$1" >&2
    cat "$2" "$out/log" >&2
    exit 1
}
accepted() {
    printf 'module sample\n%s\n' "$1" > "$out/new.ax"
    "$compiler" "$AX_OBJ_MODE" "$out/new.ax" "$out/new.o" > "$out/log" 2>&1 || fail 'refused' "$out/new.ax"
}
# CODE, a part of the message, the old program and the new one.
old() {
    printf 'module sample\n%s\n' "$3" > "$out/old.ax"
    "$compiler" --verify-only "$out/old.ax" > "$out/log" 2>&1 && fail "expected $1" "$out/old.ax"
    grep -F "[SYNTAX_$1] old syntax: " "$out/log" | grep -Fq "$2" || fail "expected $1 with '$2'" "$out/old.ax"
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" check "$out/old.ax" > "$out/log" 2>&1 || true
        grep -Fq "[SYNTAX_$1]" "$out/log" || fail "expected $1 from Rust" "$out/old.ax"
    fi
    accepted "$4"
}
# The same for the body of a function.
body() {
    head="$items fn f(c: bool, n: u64, s: str, t: str) -> u64"
    tail='fn main() -> u64 { 0 }'
    old "$1" "$2" "$head { $3 } $tail" "$head { $4 } $tail"
}
main='fn main() -> u64 { 0 }'
items='table T { n: u64, name: str } struct P { xs: Vec<u64>, b: Vec<u8>, m: Map<str, u64>, n: u64 }
fn g(n: u64) -> u64 { n }'

# Operators and statements.
body BOOL_COMPARE 'write `b` for `b == true`' 'if c == true { 1 } else { 0 }' 'if c { 1 } else { 0 }'
body BOOL_COMPARE '`!b` for `b == false`' 'if n > 3 && c != true { 1 } else { 0 }' 'if n > 3 && !c { 1 } else { 0 }'
body BOOL_MATCH 'write an `if`' 'match c { true => 1, false => n }' 'if c { 1 } else { n }'
body BOOL_MATCH 'write an `if`' 'let x = match c { false => "a", _ => s }; x.len()' 'let x = if !c { "a" } else { s }; x.len()'
body COMPOUND_ASSIGN 'write `x += y`' 'let mut x = n; x = x + g(n); x' 'let mut x = n; x += g(n); x'
body COMPOUND_ASSIGN 'write `x += y`' 'let mut x = n; x = x +% x; x' 'let mut x = n; x +%= x; x'
body COMPOUND_ASSIGN 'write `x += y`' 'let mut x = [n]; x[0] = x[0] >> 2; x[0]' 'let mut x = [n]; x[0] >>= 2; x[0]'
old COMPOUND_ASSIGN 'write `x += y`' "$items fn f(n: u64) uses { T } { T[n].n = T[n].n * 2; } $main" \
    "$items fn f(n: u64) uses { T } { T[n].n *= 2; } $main"
old COMPOUND_ASSIGN 'write `x += y`' "$items impl P { fn up(mut self) { self.n = self.n + 1; } } $main" \
    "$items impl P { fn up(mut self) { self.n += 1; } } $main"
body TAIL_RETURN 'without `return`' 'let x = n; return x;' 'let x = n; x'
old TAIL_RETURN 'without `return`' "fn f(n: u64) -> Vec<u64> { let v = [n]; return v; } $main" \
    "fn f(n: u64) -> Vec<u64> { let v = [n]; v } $main"
old TAIL_RETURN 'without `return`' "fn f() { return; } $main" "fn f() { } $main"
body NUMBER 'without leading zeros' '007' '7'
body NUMBER 'prefix in lower case' '0X1F + 0B11 + 0O17' '0x1F + 0b11 + 0o17'
body FIELD_INIT '`x` for `x: x`' 'let p = new P { xs: [], b: [], m: Map<str, u64>.new(), n: n }; p.n' \
    'let p = new P { xs: [], b: [], m: Map<str, u64>.new(), n }; p.n'

# Lists and maps.
body LIST_NEW 'write `[]`' 'let v: Vec<u64> = Vec.new(); v.len()' 'let v: Vec<u64> = []; v.len()'
body LIST_NEW 'write `[]`' 'let v = Vec<u64>.new(); v.len()' 'let v: Vec<u64> = []; v.len()'
body LIST_NEW 'write `[]`' 'let v = Vec<u8>.new(); v.len()' 'let v: Vec<u8> = []; v.len()'
body MAP_NEW 'write the key and the value type' 'let m = Map.new(); m.len()' 'let m = Map<u64, u64>.new(); m.len()'
body GET_OPT 'write `get` for `get_opt`' 'let v = [n]; v.get_opt(0).unwrap_or(1)' 'let v = [n]; v.get(0).unwrap_or(1)'
body GET_OPT 'write `get` for `get_opt`' 'let m = Map<str, u64>.new(); m.get_opt(s).unwrap_or(1)' 'let m = Map<str, u64>.new(); m.get(s).unwrap_or(1)'
old GET_OPT 'write `get` for `get_opt`' "fn f(v: Vec<u64>) -> u64 requires { v.get_opt(0).is_some() } { 1 } $main" \
    "fn f(v: Vec<u64>) -> u64 requires { v.get(0).is_some() } { 1 } $main"
body INDEX_SET 'write `v[i] = x`' 'let mut v = [n]; v.set(0, g(n)); v[0]' 'let mut v = [n]; v[0] = g(n); v[0]'
body INDEX_SET 'write `v[i] = x`' 'let mut m = Map<str, u64>.new(); m.set(s, n); m.len()' \
    'let mut m = Map<str, u64>.new(); m[s] = n; m.len()'
old INDEX_SET 'write `v[i] = x`' "$items impl P { fn put(mut self) { self.b.set(0, 7); self.xs.push(1); } } $main" \
    "$items impl P { fn put(mut self) { self.b[0] = 7; self.xs.push(1); } } $main"
old VIEW 'no `view()`' "fn f(v: Vec<u64>) -> u64 requires { v.view().len() > 0 } { 1 } $main" \
    "fn f(v: Vec<u64>) -> u64 requires { v.len() > 0 } { 1 } $main"
body VIEW 'no `view()`' 'let v = [n]; v.view().len()' 'let v = [n]; v.len()'

# Text.
body TEXT_METHOD '`s.len()`' 'Str.len(s)' 's.len()'
body TEXT_METHOD '`s.slice(a, b)`' 'let x = Str.slice(s, 1, 2); x.len()' 'let x = s.slice(1, 2); x.len()'
body TEXT_METHOD '`s.byte_at_or(i, 0)`' 'Str.byte_at(s, n)' 's.byte_at_or(n, 0)'
body TEXT_METHOD '`s.parse_u64().unwrap_or(0)`' 'Str.to_u64(s)' 's.parse_u64().unwrap_or(0)'
body TEXT_EQ 'write `a == b`' 'if Str.eq(s, t) { 1 } else { 0 }' 'if s == t { 1 } else { 0 }'
body TEXT_CONCAT 'write `f"{a}{b}"`' 'let x = Str.concat(s, t); x.len()' 'let x = f"{s}{t}"; x.len()'
body TEXT_RANGE '`n +% len`' 'if Str.eq_slice(s, n, 3, t) { 1 } else { 0 }' \
    'if s.slice_eq(n, n +% 3, t) { 1 } else { 0 }'
body TEXT_RANGE '`s.slices_eq(a, b, c, d)`' 'if Str.slice_eq(s, 0, n, 0, n) { 1 } else { 0 }' \
    'if s.slices_eq(0, n, 0, n) { 1 } else { 0 }'

# Options and Results.
types="enum E { A, B } fn o(n: u64) -> Option<u64> { Some(n) } fn r(n: u64) -> Result<u64, E> { Ok(n) }"
value='for a value'
old OPTION_VALUE "$value" "fn f() -> Option<u64> { Option<u64>.None } $main" "fn f() -> Option<u64> { None } $main"
old OPTION_VALUE "$value" "fn f() -> Option<u64> { new Option<u64>.Some { value: 1 } } $main" \
    "fn f() -> Option<u64> { Some(1) } $main"
old OPTION_VALUE "$value" "$types fn f() -> Result<u64, E> { new Result<u64, E>.Err { error: E.A } } $main" \
    "$types fn f() -> Result<u64, E> { Err(E.A) } $main"
pattern() {
    old "$1" "$2" "$types fn f(n: u64) -> u64 { $3 } $main" "$types fn f(n: u64) -> u64 { $4 } $main"
}
pattern OPTION_PATTERN 'without the type' 'match o(n) { Option<u64>.Some(x) => x, None => 0 }' 'match o(n) { Some(x) => x, None => 0 }'
pattern OPTION_PATTERN 'without the type' 'match o(n) { Option<u64>.Some as x => x.value, _ => 0 }' 'match o(n) { Some(x) => x, _ => 0 }'
pattern OPTION_PATTERN 'without the type' 'match r(n) { Ok(x) => x, Result<u64, E>.Err => 0 }' 'match r(n) { Ok(x) => x, Err(_) => 0 }'
pattern PAYLOAD_PATTERN '`Some(_)` for `Some`' 'match o(n) { Some => 1, None => 0 }' 'match o(n) { Some(_) => 1, None => 0 }'
pattern PAYLOAD_PATTERN '`Some(_)` for `Some`' 'match r(n) { Ok => 1, Err(_) => 0 }' 'match r(n) { Ok(_) => 1, Err(_) => 0 }'

# Items and clauses.
old UNIT_RETURN 'leave out the result type' "fn f() -> unit { } $main" "fn f() { } $main"
old RANGE_NEW 'write `(a..b)`' "fn f(n: u64) requires { Range.new(0, n).all(|i| i < n) } { } $main" \
    "fn f(n: u64) requires { (0..n).all(|i| i < n) } { } $main"
for clause in 'requires { n > 0 } requires { n < 9 }|requires { n > 0, n < 9 }' \
    'ensures { n > 0 } requires { n > 0 } ensures { n > 0 }|requires { n > 0 } ensures { n > 0 }' \
    'uses { Io } uses { Console }|uses { Io, Console }'; do
    old REPEATED_CLAUSE 'with commas in it' "fn f(n: u64) ${clause%%|*} { } $main" "fn f(n: u64) ${clause#*|} { } $main"
done
old TEST_NAME 'as a string' "test sums { assert(true); } $main" "test \"sums\" { assert(true); } $main"
old IMPORT_SEMICOLON 'end an `import` with `;`' "import std_bytes
$main" "import std_bytes; $main"
old MODULE_SEMICOLON 'no `;` after the module name' "; $main" "$main"
old PRIV 'no `priv`' "priv fn f() { } $main" "fn f() { } $main"
old PRIV 'no `priv`' "struct Q { priv n: u64 } $main" "struct Q { n: u64 } $main"
old PRIV 'no `priv`' "table Q { priv n: u64 } $main" "table Q { n: u64 } $main"
old PRIV 'no `priv`' "struct Q { n: u64 } impl Q { priv fn f(self) -> u64 { self.n } } $main" \
    "struct Q { n: u64 } impl Q { fn f(self) -> u64 { self.n } } $main"
old PRIV 'no `priv`' "trait Q { priv fn f(self) -> u64; } $main" "trait Q { fn f(self) -> u64; } $main"
old PRIV 'no `priv`' "priv extern fn labs(x: i64) -> i64; $main" "extern fn labs(x: i64) -> i64; $main"

# No new spelling does the same here, so Stage-0 only gives a hint.
compiles() {
    accepted "$items fn f(c: bool, n: u64, s: str, t: str) -> u64 { $1 } $main"
}
compiles 'if Str.find_byte(s, 45, 0) < 0 { 1 } else { 0 }'
compiles 'if Str.eq_slice(s, g(n), 3, t) { 1 } else { 0 }'
compiles 'if Str.eq_slice(s, n, 7 - n, t) { 1 } else { 0 }'
compiles 'let mut v = [n]; v.set(g(n), g(1)); v[0]'
compiles 'let mut x = n; x = x + g(x); x = 2 + x; x'
# A method of the program can have any name.
accepted "struct Q { n: u64 } impl Q { fn get(self, i: u64) -> u64 { i } fn get_opt(self) -> u64 { 1 } fn pop(self) -> u64 { 2 } fn set(mut self, i: u64, x: u64) { self.n = i + x; } fn view(self) -> u64 { self.n } }
fn main() -> u64 { let mut q = new Q { n: 1 }; q.set(1, 2); q.get(1) + q.get_opt() + q.pop() + q.view() }"
# A test and a nested block end with any statement.
accepted "test \"t\" { assert(true); return; } fn f(c: bool) -> u64 { if c { return 1; } 2 } $main"

echo 'PASS old spellings with their codes and their new ones'
