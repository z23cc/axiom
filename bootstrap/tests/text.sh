#!/bin/sh
# Run from the repository root. Methods and `==` of a str on every kind of receiver.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/text.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-text.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

build() {
    "$compiler" --llvm "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    set -- "$out/$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module "$@"
}

cat > "$out/text.ax" <<'AX'
module text
table T { name: str, n: u64 }
struct P { s: str, n: u64 }
fn id(s: str) -> str { s }
fn hit(s: str) -> u64 uses { Console } { Console.print("eval", s); s.len() }
fn texts(s: str, p: P) -> u64 uses { T, Console } {
    let k = T.insert("cell", 1);
    Console.print(s.len(), p.s.len(), T[k].name.len(), T[0].name.byte_at(1), "lit".len(), id(s).len(), f"{s}!".len(), (s).len());
    Console.print(s.slice(1, 3), s.slice(1, 3).slice(1, 9), s.slice(3, 1).len(), s.slice(2, U64.MAX));
    Console.print(s.byte_at(0), s.byte_at_or(0, 7), s.byte_at_or(99, 0), s.byte_at_or(99, 7), s.byte_at_or(s.len(), 0), p.s.byte_at(0));
    Console.print(s.slice_eq(1, 3, "bc"), s.slice_eq(1, 3, "bd"), s.slice_eq(3, 1, ""), s.slice_eq(0, 99, "abcb"), s.slice_eq(4, 4, ""), s.slice_eq(5, 5, ""), s.slice_eq(U64.MAX, 0, "a"), s.slice_eq(0, U64.MAX, "a"));
    Console.print(s.slices_eq(1, 2, 3, 4), s.slices_eq(0, 1, 1, 2), s.slices_eq(0, 2, 0, 1), s.slices_eq(2, 1, 3, 2), s.slices_eq(0, 9, 0, 9));
    Console.print("42".parse_u64().unwrap_or(9), "x".parse_u64().unwrap_or(9), "0".parse_u64().unwrap_or(9), "".parse_u64().is_some(), " +007 ".parse_u64().unwrap_or(9), "18446744073709551616".parse_u64().is_none(), "18446744073709551615".parse_u64().unwrap_or(9) == U64.MAX, "-0".parse_u64().is_some(), "000000000000000000000000".parse_u64().unwrap_or(9));
    Console.print(s.find_byte(98, 0).unwrap_or(9), s.find_byte(98, 2).unwrap_or(9), s.find_byte(98, 4).unwrap_or(9), s.find_byte(354, 0).is_some(), s.find_byte(120, 0).is_some(), s.find_byte(98, U64.MAX).is_some());
    Console.print(s == "abcb", s != "abcb", s == p.s, p.s != "pq", T[k].name == "cell", id(s) == s, "" == "", "a" != "b", s.slice(1, 2) == s.slice(3, 4));
    let found = s.find_byte(99, 0);
    let a = match found { Some(i) => i * 10, None => 1 };
    let b = match "7".parse_u64() { Some(i) => i, None => 1 };
    let mut t = "x";
    while t != "xaaa" { t = f"{t}a"; }
    let c = hit("one") + hit("three") * 10;
    if !(s == "q") && s.len() > 2 && s.byte_at(2) == 99 { return a + b + t.len() + c; }
    0
}
fn main() -> u64 uses { T, Console } { texts("abcb", new P { s: "pq", n: 1 }) }
AX
cat > "$out/expected" <<'EOF'
4 2 4 101 3 4 5 4
bc c 0 cb
97 97 0 7 0 112
true false false false true false false false
true false false false false
42 9 0 false 7 true true false 0
1 3 9 false false false
true false false false true true true true true
eval one
eval three
[Axiom Stage-1 Native] 84
EOF
build text
"$out/text" > "$out/actual"
diff "$out/expected" "$out/actual" >&2

# An old form and its replacement are one program after the checker.
pair() {
    i=0
    for body in "$1" "$2"; do
        i=$((i + 1))
        printf 'module sample\ntable T { name: str, n: u64 }\nfn f(a: str, b: str, i: u64) -> u64 uses { T } { %s }\nfn main() -> u64 { 0 }\n' "$body" > "$out/pair$i.ax"
        "$compiler" --llvm "$out/pair$i.ax" "$out/pair$i.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
    done
    cmp "$out/pair1.ll" "$out/pair2.ll" || { echo "$2" >&2; exit 1; }
}
pair 'Str.len(a) + Str.len(T[i].name)' 'a.len() + T[i].name.len()'
pair 'Str.byte_at(a, i) + Str.byte_at(T[0].name, i + 1)' 'a.byte_at_or(i, 0) + T[0].name.byte_at_or(i + 1, 0)'
pair 'Str.len(Str.slice(Str.slice(a, i, 3), 0, 1))' 'a.slice(i, 3).slice(0, 1).len()'
pair 'if Str.eq(a, b) && !Str.eq(T[i].name, "x") { return 1; } 0' 'if a == b && T[i].name != "x" { return 1; } 0'

# The faults of `byte_at` and of a precondition.
fault() {
    printf 'module sample\n%s\n' "$1" > "$out/fault.ax"
    build fault
    status=0
    "$out/fault" > "$out/log" 2>&1 || status=$?
    if [ "$status" -eq 0 ] || ! grep -Fq "$2" "$out/log"; then
        echo "expected '$2': $1" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
fault 'fn main() -> u64 { "ab".byte_at(2) }' 'str index 2 out of bounds (len=2)'
fault 'fn main() -> u64 { "ab".byte_at(U64.MAX) }' 'str index 18446744073709551615 out of bounds (len=2)'
fault 'fn f(s: str) -> u64 requires { s.len() > 2 } { s.len() } fn main() -> u64 { f("ab") }' 'assertion failed'
fault 'fn f(s: str) -> u64 requires { s.len() > 0, s.byte_at(0) == 98 } { 1 } fn main() -> u64 { f("ab") }' 'assertion failed'
fault 'fn f(s: str, t: str) -> u64 requires { s == t } { 1 } fn main() -> u64 { f("ab", "ac") }' 'assertion failed'
fault 'fn f(s: str, t: str) -> u64 requires { s != t } { 1 } fn main() -> u64 { f("ab", "ab") }' 'assertion failed'

reject() {
    printf 'module sample\n%s\n' "$1" > "$out/bad.ax"
    status=0
    "$compiler" --verify-only "$out/bad.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne 3 ] || ! grep -Fq "$2" "$out/log"; then
        echo "expected exit 3 and '$2', got exit $status: $1" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
reject 'fn main() -> u64 { "a".size() }' 'method `size` of a str'
reject 'fn main() -> u64 { let s = "a"; s.concat("b").len() }' 'method `concat` of a str'
reject 'fn main() -> u64 { "abc".slice(1).len() }' 'another number of arguments'
reject 'fn main() -> u64 { "abc".slice(1, "x").len() }' 'expected u64, found str'
reject 'fn main() -> u64 { "abc".byte_at_or(1) }' 'another number of arguments'
reject 'fn main() -> u64 { Str.byte_at_or("a", 0, 0) }' 'method `byte_at_or`'
reject 'fn main() -> u64 { (3).len() }' 'method `len` of a value of this type'
reject 'fn main() -> u64 { if "a" == 1 { return 1; } 0 }' 'expected str, found u64'
reject 'fn main() -> u64 { if 1 == "a" { return 1; } 0 }' 'expected u64, found str'
reject 'fn main() -> u64 { if "a" < "b" { return 1; } 0 }' 'expected u64 or i64'
reject 'fn main() -> u64 { let mut s = ""; arena { s = "abc".slice(0, 2); } s.len() }' 'would keep a str from an `arena`'
reject 'fn f(s: str) -> u64 requires { s.slice(0, 1) == s } { 1 } fn main() -> u64 { 0 }' 'in a contract or range query'
reject 'fn f(s: str) -> u64 requires { s == "a" } { 1 } fn main() -> u64 { 0 }' 'a string in a contract or range query'

# The prover has no model of a str. So none of these false contracts may have a proof.
count=0
while IFS= read -r body; do
    printf 'module p\ntable T { name: str, n: u64 }\nstruct P { s: str, n: u64 }\ntypestate W { A { why: str, n: u64 }, B { why: str, n: u64 } }\n%s\nfn main() -> u64 { 0 }\n' "$body" > "$out/false.ax"
    status=0
    "$compiler" --verify-only "$out/false.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne 5 ] || ! grep -Fq 'UNPROVEN' "$out/log"; then
        echo "expected UNPROVEN, got exit $status: $body" >&2
        cat "$out/log" >&2
        exit 1
    fi
    count=$((count + 1))
done <<'AX'
fn f(a: str, b: str) -> bool ensures |r| { r == (a == b) } { false }
fn f(a: str) -> bool ensures |r| { r } { "a" == "b" }
fn f(a: str) -> bool ensures |r| { r } { a == "b" }
fn f(a: str) -> bool ensures |r| { !r } { a != "b" }
fn f(a: str) -> u64 ensures |r| { r == 1 } { if a == "x" { return 2; } 1 }
fn f(a: str) -> u64 ensures |r| { r == 1 } { if a != "x" && a.len() > 1 { return 2; } 1 }
fn f(a: str) -> u64 requires { a.len() == 0 } ensures |r| { r == 2 } { 1 }
fn f(a: str) -> u64 ensures |r| { old(a.len()) == r } { 1 }
fn f(a: str) -> u64 ensures |r| { a.byte_at(0) == r } { 1 }
fn f(a: str) -> u64 ensures |r| { Range.new(0, 3).all(|i| a.byte_at(i) == r) } { 1 }
fn f(a: str) -> u64 ensures |r| { r == 3 } { a.len() }
fn f(a: str) -> u64 ensures |r| { r == 3 } { a.byte_at(0) }
fn f(a: str) -> u64 ensures |r| { r == 3 } { "3".parse_u64().unwrap_or(3) }
fn f(a: str) -> u64 ensures |r| { r == 3 } { match a.find_byte(1, 0) { Some(i) => i, None => 3 } }
fn f(a: str) -> u64 ensures |r| { r == 0 } { let mut i: u64 = 0; while i < a.len() invariant { a.len() == 0 } { i += 1; } i }
fn f(a: str) -> u64 ensures |r| { r == 0 } { let mut i: u64 = 0; while a == "x" decreases { 3 - i } { i += 1; } 0 }
fn g(a: str) -> u64 requires { a.len() > 3 } { 1 } fn f() -> u64 { g("y") }
fn g(a: str) -> bool { a == "x" } fn f() -> bool ensures |r| { r } { g("y") }
fn f(take x: W<A>) -> W<B> ensures |r| { r.why == x.why } { new W.B { why: "a", n: x.n } }
fn f(take x: W<A>) -> W<B> ensures |r| { r.n == x.n, x.why != x.why } { new W.B { why: "a", n: x.n } }
fn f(k: u64) -> u64 uses { T } requires { k < T.len() } ensures |r| { r == 2 } { if T[k].name == "x" { return 1; } 2 }
fn f(k: u64) -> u64 uses { T } requires { k < T.len() } ensures |r| { r == 0 } { T[k].name.len() }
fn f(a: str) -> u64 ensures |r| { r == 1 } { let t = a == "x"; if t { 2 } else { 1 } }
fn f(a: str) -> u64 ensures |r| { r == 1 } { if (if a == "x" { true } else { false }) { return 2; } 1 }
fn f(a: str) -> u64 ensures |r| { r == 1 } { match a == "x" { true => 2, false => 1 } }
fn f(a: str, b: str) -> u64 requires { a == b } ensures |r| { r == 2 } { 1 }
fn f(a: str, b: str) -> u64 requires { a == b, a != b } ensures |r| { r == 2 } { 1 }
fn f(a: str, b: str) -> u64 ensures |r| { a == b || r == 2 } { 1 }
fn f(a: str) -> u64 ensures |r| { a == a, r == 2 } { 1 }
fn f(a: str) -> u64 ensures |r| { a != a } { 1 }
fn g(a: str, b: str) -> u64 requires { a == b } { 1 } fn f() -> u64 ensures |r| { r == 1 } { g("x", "y") }
AX

echo "PASS str methods and equality: runs, same IR, faults, refusals and $count false contracts"
