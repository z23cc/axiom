#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/frontend.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-frontend.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

run() {
    "$compiler" --llvm "$1.ax" "$1.ll" > "$1.log" || { cat "$1.log" >&2; exit 1; }
    set -- "$1" "$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$1"
    exe=$1
    shift
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
    "$exe" > "$exe.actual"
}

# FILE EXPECTED: the output of both compilers, with the result in the last line.
accept() {
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$1.ax" > "$1.rust"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$1.rust" > "$1.reference"
        printf '%s\n' "$2" | sed '$s/^/[Axiom Stage-1 Native] /' | diff -u - "$1.reference"
    fi
    run "$1"
    printf '%s\n' "$2" | sed '$s/^/[Axiom Stage-1 Native] /' | diff -u - "$1.actual"
}

# FILE EXIT DIAGNOSTIC RUST_DIAGNOSTIC
reject() {
    if [ -n "${AXIOM:-}" ]; then
        if "$AXIOM" check "$1.ax" > "$1.log" 2>&1 || ! grep -Fq "$4" "$1.log"; then
            echo "$1: expected Rust to report '$4'" >&2
            cat "$1.log" >&2
            exit 1
        fi
    fi
    for mode in --llvm --verify-only; do
        rm -f "$1.ll"
        status=0
        if [ "$mode" = --llvm ]; then
            "$compiler" --llvm "$1.ax" "$1.ll" > "$1.log" 2>&1 || status=$?
        else
            "$compiler" --verify-only "$1.ax" > "$1.log" 2>&1 || status=$?
        fi
        if [ "$status" -ne "$2" ] || [ -e "$1.ll" ] || ! grep -Fq "$3" "$1.log"; then
            echo "$1 $mode: expected exit $2, '$3' and no IR, got exit $status" >&2
            cat "$1.log" >&2
            exit 1
        fi
    done
}

# ---------------------------------------------------------------------------
# A module can use its own items and those of the modules that it imports.
# ---------------------------------------------------------------------------
mkdir "$out/imports"
dir=$out/imports
cat > "$dir/base.ax" <<'AX'
module base
pub struct Cell { pub n: u64 }
pub enum Side { Left, Right }
pub typestate Door { Open { v: u64 }, Shut { v: u64 } }
pub trait Sized { fn size(self) -> u64; }
pub table Log { v: u64 }
pub extern fn labs(x: i64) -> i64;
pub fn seven() -> u64 { 7 }
pub fn same<X>(x: X) -> X { x }
pub fn cell() -> Cell { new Cell { n: 3 } }
pub fn right() -> Side { Side.Right }
pub fn note() -> u64 uses { Log } { let _k = Log.insert(4); Log.len() }
impl Cell { pub fn get(self) -> u64 { self.n } }
AX
cat > "$dir/middle.ax" <<'AX'
module middle
import base;
pub fn a_cell() -> Cell { cell() }
pub fn a_side() -> Side { right() }
pub fn a_note() -> u64 uses { Log } { note() }
AX

# A value keeps its methods and fields where its type has no name.
cat > "$dir/through.ax" <<'AX'
module through
import middle;
fn main() -> u64 { let c = a_cell(); let seven = 4; c.get() + c.n + seven }
AX
accept "$dir/through" 10
cat > "$dir/direct.ax" <<'AX'
module direct
import middle;
import base;
fn main() -> u64 uses { Log } { let c: Cell = a_cell(); a_note() + seven() + same(c.n) }
AX
accept "$dir/direct" 11

unimported() {
    printf 'module demo\nimport middle;\n%s\n' "$2" > "$dir/$1.ax"
    reject "$dir/$1" "$3" "$4" "$5"
}
unimported function 'fn main() -> u64 { seven() }' 3 'undefined function `seven`' '[UNKNOWN_FUNCTION]'
unimported generic 'fn main() -> u64 { same(4) }' 3 'undefined function `same`' '[UNKNOWN_FUNCTION]'
unimported extern 'fn main() -> u64 uses { Ffi } { let x: i64 = 3; let y = sanitize(labs(x)); 0 }' 3 'undefined function `labs`' '[UNKNOWN_FUNCTION]'
unimported annotation 'fn main() -> u64 { let c: Cell = a_cell(); 0 }' 3 'type `Cell` is not in' '[TYPE_MISMATCH]'
unimported parameter 'fn f(c: Cell) -> u64 { 0 }
fn main() -> u64 { 0 }' 2 'type `Cell` is not in' '[UNKNOWN_TYPE]'
unimported literal 'fn main() -> u64 { let c = new Cell { n: 1 }; 0 }' 3 'undefined struct `Cell`' '[UNKNOWN_STRUCT]'
unimported pattern 'fn main() -> u64 { match a_side() { Side.Left => 1, Side.Right => 2 } }' 3 'expected Side, found no value' '[TYPE_MISMATCH]'
unimported state 'fn f(take d: Door<Open>) -> u64 { d.v }
fn main() -> u64 { 0 }' 2 'type `Door` is not in' '[UNKNOWN_TYPE]'
unimported effect 'fn main() -> u64 uses { Log } { a_note() }' 3 'effect `Log` is not in' '[UNDECLARED_EFFECT]'
unimported table 'fn main() -> u64 uses { Log } { Log.len() }' 3 'effect `Log` is not in' '[UNKNOWN_RECEIVER]'
unimported trait 'impl Sized for u64 { fn size(self) -> u64 { self } }
fn main() -> u64 { let x: u64 = 4; x.size() }' 3 'undefined trait `Sized`' '[UNKNOWN_RECEIVER]'

# The import of the entry module does not help the module that lacks one.
printf 'module low\npub fn up() -> u64 { seven() }\n' > "$dir/low.ax"
printf 'module demo\nimport base;\nimport low;\nfn main() -> u64 { up() }\n' > "$dir/sibling.ax"
reject "$dir/sibling" 3 'undefined function `seven`' '[UNKNOWN_FUNCTION]'

# The library modules that Stage-0 links by name need no import, others do.
printf 'module reader\nimport std_json_value;\npub fn ok() -> bool { json_valid(json_value("12")) }\n' > "$dir/reader.ax"
printf 'module demo\nimport reader;\nfn main() -> u64 { if ok() && __json_is_u64_text("12") { 5 } else { 0 } }\n' > "$dir/linked.ax"
accept "$dir/linked" 5
printf 'module demo\nimport reader;\nfn main() -> u64 { if json_valid(json_value("12")) { 1 } else { 0 } }\n' > "$dir/library.ax"
reject "$dir/library" 3 'undefined function `json_valid`' '[UNKNOWN_FUNCTION]'

# Only the entry module has the `main` of the program.
printf 'module part\npub fn one() -> u64 { 1 }\npub fn main() -> u64 { 9 }\n' > "$dir/part.ax"
printf 'module demo\nimport part;\nfn start() -> u64 { one() }\n' > "$dir/no_main.ax"
status=0
"$compiler" --llvm "$dir/no_main.ax" "$dir/no_main.ll" > "$dir/log" 2>&1 || status=$?
if [ "$status" -ne 6 ] || [ -e "$dir/no_main.ll" ] || ! grep -Fq 'the program has no `fn main()' "$dir/log"; then
    echo "no_main: got exit $status" >&2
    cat "$dir/log" >&2
    exit 1
fi

# The header names a module, and the importer finds it by its file.
mkdir "$out/names"
dir=$out/names
printf 'module ranges\nimport search;\npub fn span() -> u64 { find() + 1 }\n' > "$dir/range.ax"
printf 'module finder\nimport range;\npub fn find() -> u64 { 40 }\npub fn again() -> u64 { span() }\n' > "$dir/search.ax"
printf 'module demo\nimport range;\nimport search;\nfn main() -> u64 { again() + 1 }\n' > "$dir/demo.ax"
accept "$dir/demo" 42
printf 'module app\nimport search;\nfn main() -> u64 { span() }\n' > "$dir/hidden.ax"
reject "$dir/hidden" 3 'undefined function `span`' '[UNKNOWN_FUNCTION]'
printf 'module ranges\nimport range;\nfn main() -> u64 { span() }\n' > "$dir/same.ax"
reject "$dir/same" 1 'this module has two files' 'has two files'
printf 'module range\nimport range;\nfn main() -> u64 { span() }\n' > "$dir/own.ax"
reject "$dir/own" 1 'has the name of its own module' "own name"
printf 'module std_math\npub fn one() -> u64 { 1 }\n' > "$dir/math.ax"
printf 'module demo\nimport math;\nfn main() -> u64 { one() }\n' > "$dir/reserved.ax"
reject "$dir/reserved" 1 'belongs to the standard library' 'standard library'

echo 'PASS direct imports, transitive names, linked library items and module headers'

# ---------------------------------------------------------------------------
# `for i in a..b` evaluates its bounds once and owns an immutable variable.
# ---------------------------------------------------------------------------
mkdir "$out/loops"
dir=$out/loops
cat > "$dir/for.ax" <<'AX'
module loops

fn bound(n: u64) -> u64 uses { Console } { Console.print("bound", n); n }

fn find(n: u64) -> u64 {
    for i in 0..n {
        let pair = [i, i + 1];
        if i == 3 { return pair[1]; }
    }
    0
}

fn repeat<T>(x: T, n: u64) -> T { for _k in 0..n { } x }

fn main() -> u64 uses { Console } {
    let i = 100;
    let mut n = 3;
    let mut sum = 0;
    for i in bound(0)..bound(n) { n += 1; sum += i; }
    Console.print("once", sum, n, i);
    for i in 5..3 { sum += i; }
    for i in U64.MAX - 2..U64.MAX { sum += 1; }
    Console.print("edges", sum);
    let low: i64 = 0 - 2;
    for s in low..2 { Console.print("signed", s); }
    for a in 0..4 {
        for b in a..4 {
            if b == 2 { continue; }
            if a == 2 { break; }
            sum += a * b;
        }
    }
    Console.print("nested", sum);
    for i in 0..7 {
        let outer = [i, i + 1];
        if i == 1 { continue; }
        arena {
            let inner = [i * 10];
            if i == 2 { continue; }
            if i == 5 { break; }
            sum += inner[0];
        }
        sum += outer[1];
    }
    let mut k = 0;
    while k < 3 {
        k += 1;
        for i in 0..k { if i == 1 { break; } sum += 100; }
        if k == 2 { continue; }
        sum += 1;
    }
    if repeat(true, 2) { sum += repeat(4, 3); }
    Console.print("leaks", sum);
    find(9) + find(2)
}
AX
accept "$dir/for" 'bound 0
bound 3
once 3 6 100
edges 5
signed -2
signed -1
signed 0
signed 1
nested 18
leaks 404
4'

# Every vector must be dropped exactly once on each way out of a loop.
cat > "$dir/count.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
extern void *axiom_vec_new(void);
extern void axiom_vec_drop(void *);
static void *live[64];
static int count;
static void finish(void) { fprintf(stderr, "vectors left: %d\n", count); }
void *count_vec_new(void) {
    if (!live[0]) atexit(finish);
    if (count == 64) abort();
    return live[count++] = axiom_vec_new();
}
void count_vec_drop(void *v) {
    if (!count || live[count - 1] != v) { fprintf(stderr, "wrong drop\n"); abort(); }
    count--;
    axiom_vec_drop(v);
}
C
sed -e '/^declare/!s/@axiom_vec_new(/@count_vec_new(/g' -e '/^declare/!s/@axiom_vec_drop(/@count_vec_drop(/g' \
    "$dir/for.ll" > "$dir/counted.ll"
printf 'declare ptr @count_vec_new()\ndeclare void @count_vec_drop(ptr)\n' >> "$dir/counted.ll"
set -- "$dir/counted.ll" "$dir/count.c" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$dir/counted"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$dir/counted" > "$dir/counted.actual" 2> "$dir/counted.log"
diff -u "$dir/for.actual" "$dir/counted.actual"
grep -Fqx 'vectors left: 0' "$dir/counted.log"

loop() {
    printf 'module demo\n%s\n' "$2" > "$dir/$1.ax"
    reject "$dir/$1" "$3" "$4" "$5"
}
loop write 'fn main() -> u64 { for i in 0..3 { i = 2; } 1 }' \
    3 'cannot mutate immutable binding' '[MVS_IMMUTABLE_WRITE]'
loop scope 'fn main() -> u64 { for i in 0..3 { } i }' 3 'undefined variable `i`' '[UNKNOWN_VAR]'
loop own_bound 'fn main() -> u64 { for i in 0..i { } 1 }' 3 'undefined variable `i`' '[UNKNOWN_VAR]'
loop bool_bound 'fn main() -> u64 { for i in true..false { } 1 }' \
    3 'the bounds of a range must be u64 or i64' '[TYPE_MISMATCH]'
loop inclusive 'fn main() -> u64 { for i in 0..=3 { } 1 }' \
    2 '`..=` is not in the self-hosted subset' 'found DotDotEq'
loop unnamed 'fn main() -> u64 { for _ in 0..3 { } 1 }' \
    2 'expected the name of a loop variable' 'expected loop variable'
loop no_result 'fn f() -> u64 { for i in 0..3 { return i; } }
fn main() -> u64 { f() }' 3 'can end without a result' '[MISSING_RETURN]'

taker='fn eat(take v: Vec<u64>) -> u64 { v.len() }'
loop move_outer "$taker
fn main() -> u64 { let v = [1, 2]; let mut t = 0; for i in 0..3 { t += eat(take v); } t }" \
    3 'cannot change or move `v`' "'v'"
printf 'module demo\n%s\nfn main() -> u64 { let v = [1, 2]; let mut t = 0; for i in 0..eat(take v) { let w = [i, i, i]; t += eat(take w); } t }\n' \
    "$taker" > "$dir/moves.ax"
accept "$dir/moves" 6

# The prover finds the invariant of the range itself. Only one of these results is true.
for result in n 0; do
    printf 'module demo\nfn count(n: u64) -> u64 ensures |r| { r == %s } { let mut t = 0; for i in 0..n { t += 1; } t }\nfn main() -> u64 { count(3) }\n' "$result" > "$dir/proof.ax"
    status=0
    "$compiler" --verify-only "$dir/proof.ax" > "$dir/log" 2>&1 || status=$?
    expected=5
    text='the inferred loop invariants do not imply it, write the `for` as a `while` with an `invariant`'
    if [ "$result" = n ]; then
        expected=0
        text='PROVEN functions: 1'
    fi
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$text" "$dir/log"; then
        echo "proof $result: got exit $status" >&2
        cat "$dir/log" >&2
        exit 1
    fi
done

# ---------------------------------------------------------------------------
# A `test` is checked as in Stage-0 and leaves no code.
# ---------------------------------------------------------------------------
mkdir "$out/tests"
dir=$out/tests
cat > "$dir/plain.ax" <<'AX'
module plain
table Rows { v: u64 }
enum Side { Left, Right }
fn keep(x: u64) -> u64 ensures |r| { r == x } { x }
fn same<T>(x: T) -> T { x }
AX
cat "$dir/plain.ax" - > "$dir/tested.ax" <<'AX'
test "[fast] every \"effect\"" {
    let k = Rows.insert(3);
    Rows[k].v += 1;
    assert_eq(Rows[k].v, 4);
    Console.print("never printed");
}
test "named" {
    let signed: i64 = 3;
    let flag: bool = same(true);
    for i in 0..3 { assert(i < 3); }
    assert_eq(signed, 3);
    assert_eq("a", "b");
    assert_eq(Side.Left, Side.Right);
    if flag { return; }
    assert(false);
}
AX
for name in plain tested; do
    echo 'fn main() -> u64 { keep(42) }' >> "$dir/$name.ax"
done
accept "$dir/plain" 42
accept "$dir/tested" 42
cmp "$dir/plain.ll" "$dir/tested.ll"
for path in examples/devtools.ax "$dir/tested.ax"; do
    "$compiler" --verify-only "$path" > "$dir/log"
    grep -Fq 'PROVEN functions: 1' "$dir/log"
done

block() {
    printf 'module demo\n%s\nfn main() -> u64 { 1 }\n' "$2" > "$dir/$1.ax"
    reject "$dir/$1" "$3" "$4" "$5"
}
block twice 'test "a" { } test "a" { }' 2 'a test named `a` is defined twice' '[DUPLICATE_DEFINITION]'
block value 'test "a" { 5 }' 3 'expected no value, found u64' '[RETURN_TYPE_MISMATCH]'
block unknown 'test "a" { assert_eq(nope(1), 1); }' 3 'undefined function `nope`' '[UNKNOWN_FUNCTION]'
block condition 'test "a" { assert(1); }' 3 'expected bool, found u64' '[TYPE_MISMATCH]'
block compare 'test "a" { assert_eq(true, 1); }' 3 'expected bool, found u64' '[TYPE_MISMATCH]'
block strings 'test "a" { assert_eq("a", 1); }' 3 'expected str, found u64' '[TYPE_MISMATCH]'
block message 'test "a" { assert(true, "m"); }' 3 'undefined function `assert`' '[UNKNOWN_FUNCTION]'
block write 'test "a" { let x = 1; x = 2; }' 3 'cannot mutate immutable binding' '[MVS_IMMUTABLE_WRITE]'
block public 'pub test "a" { }' 2 'after `pub`' 'cannot be `pub`'
block call 'test "named" { } fn f() { named(); }' 3 'undefined function `named`' '[UNKNOWN_FUNCTION]'

echo 'PASS range loops, loop exits and checked test blocks'

# ---------------------------------------------------------------------------
# An i64 context, or an i64 arm, makes both arms of an `if` value signed.
# ---------------------------------------------------------------------------
mkdir "$out/signed"
dir=$out/signed
cat > "$dir/arms.ax" <<'AX'
module arms
fn add(c: bool, i: i64) -> i64 { i + if c { 2 } else { 0 - 7 } }
fn first(c: bool, i: i64) -> i64 { let x = if c { 0 - 7 } else { i }; x }
fn second(c: bool, i: i64) -> i64 { let x = if c { i } else { 0 - 7 }; x }
fn typed(c: bool) -> i64 { let x: i64 = if c { 2 } else { 0 - 7 }; x }
fn tail(c: bool) -> i64 { if c { 2 } else { 0 - 7 } }
fn bits(c: bool, i: i64, u: u64) -> i64 { let x = if c { I64.from_bits(u) } else { i }; x }
fn nested(c: bool, i: i64) -> i64 {
    i + if c { if i < 0 { 0 - 1 } else { 4 } } else { if c { 1 } else { 0 - 7 } }
}
fn less(c: bool, i: i64) -> bool { i < if c { 2 } else { 0 - 7 } }
fn main() -> i64 uses { Console } {
    let i: i64 = 3;
    Console.print(add(true, i), add(false, i), first(true, i), first(false, i));
    Console.print(second(true, i), second(false, i), typed(true), typed(false));
    Console.print(tail(true), tail(false), bits(true, i, U64.MAX), bits(false, i, 1));
    Console.print(nested(true, 0 - i), nested(false, i), less(true, 0 - 9), less(false, 0 - 6));
    add(false, i)
}
AX
accept "$dir/arms" '5 -4 -7 3
3 -7 2 -7
2 -7 -1 3
-4 -4 true false
-4'

signed() {
    printf 'module demo\n%s\nfn main() -> u64 { 1 }\n' "$2" > "$dir/$1.ax"
    reject "$dir/$1" "$3" "$4" "$5"
}
signed arm_bool 'fn f(c: bool, i: i64) { let x = if c { i } else { true }; }' \
    3 'expected i64, found bool' '[TYPE_MISMATCH]'
signed arm_u64 'fn f(c: bool, i: i64) { let x: u64 = if c { i } else { 2 }; }' \
    3 'expected u64, found i64' '[TYPE_MISMATCH]'
signed arm_range 'fn f(c: bool, i: i64) { let x = if c { i } else { 9223372036854775808 }; }' \
    3 'out of range for i64' 'out of range for i64'

proof() {
    printf 'module demo\nfn f(c: bool, i: i64) -> i64 requires { %s } ensures |r| { %s } { i + if c { 2 } else { 0 - 7 } }\nfn main() -> u64 { 1 }\n' \
        "$2" "$3" > "$dir/$1.ax"
}
proof right 'i < 100, i > 0 - 100' 'if c { r == i + 2 } else { r == i - 7 }'
accept "$dir/right" 1
grep -Fq 'PROVEN functions: 1' "$dir/right.log"
proof wrong 'i < 100, i > 0 - 100' 'r == i + 2'
reject "$dir/wrong" 5 'Z3 Proof FAILED' 'Proof Failed'
proof overflow 'i < 100' 'r == r'
reject "$dir/overflow" 5 'Z3 Proof FAILED' 'Proof Failed'

echo 'PASS signed arms of if values'

# ---------------------------------------------------------------------------
# Programs that only Stage-0 refused, found by bench/selfhost/differential.py.
# ---------------------------------------------------------------------------
mkdir "$out/refused"
dir=$out/refused
refused() {
    printf 'module demo\n%s\n' "$2" > "$dir/$1.ax"
    reject "$dir/$1" "$3" "$4" "$5"
}
refused comparison 'fn main() -> u64 { let x = 3; x == 1; 1 }' \
    3 'the result of `==` is discarded' '[DISCARDED_COMPARISON]'
refused comparison_arm 'fn main() -> u64 { let x = 3; match x { 3 => x < 1, _ => false }; 1 }' \
    3 'the result of `<` is discarded' '[DISCARDED_COMPARISON]'

counter='struct P { x: u64 } impl P { fn take_one(mut self) -> u64 { self.x = 100; 1 } }'
refused compound "$counter
fn main() -> u64 { let mut p = new P { x: 1 }; p.x += p.take_one(); p.x }" \
    3 'cannot change or move `p`' '[COMPOUND_TARGET_WRITE]'
# Another variable, or a plain assignment, keeps its order of evaluation.
printf 'module demo\n%s\nfn main() -> u64 { let mut p = new P { x: 1 }; let mut y = 5; y += p.take_one(); p.x = p.x + p.take_one(); y * 1000 + p.x }\n' \
    "$counter" > "$dir/order.ax"
accept "$dir/order" 6101

refused old_binder 'fn f(x: u64) ensures { (0..2).all(|x| old(x) == x) } { }
fn main() -> u64 { f(5); 1 }' 3 'a contract binding hides the parameter `x` in `old`' '[OLD_SHADOW]'
refused alias_later 'fn add(mut v: Vec<u64>, x: u64) { v.push(x); }
fn main() -> u64 { let mut v = [1, 2]; add(mut v, v.pop()); v.len() }' \
    3 'still uses' '[MVS_ALIASING_VIOLATION]'

for name in Net Gpu Fs Rand Task Mem Arena Channel Tensor I64; do
    refused "local_$name" "fn main() -> u64 { let $name = 3; $name }" 3 'is a builtin name' "$name"
done
for name in u8 i32 f32 unit BytesError; do
    refused "struct_$name" "struct $name { v: u64 }
fn main() -> u64 { let x = new $name { v: 3 }; x.v }" 3 'is also a builtin or trait name' ''
done
# `axiom check` accepts this one and the program faults.
(
    AXIOM=
    refused enum_library 'enum Bytes { A, B }
fn main() -> u64 { let e = Bytes.A; match e { Bytes.A => 1, Bytes.B => 2 } }' \
        3 'is also the name of a library type' ''
)
refused enum_lower 'enum side { A, B }
fn main() -> u64 { let e = side.A; 1 }' 3 'must start with a capital letter' '[UNKNOWN_VAR]'
refused variant_lower 'enum Side { left, Right }
fn main() -> u64 { let e = Side.left; 1 }' 3 'must start with a capital letter' '[UNKNOWN_VAR]'
refused column 'table T { pub: u64 }
fn main() -> u64 { 1 }' 2 'expected the name of a column or field' 'parse error'

echo 'PASS discarded comparisons, compound writes and reserved names'
