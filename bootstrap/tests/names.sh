#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/names.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-names.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Two modules that define the same names with other meanings.
twins() {
    cat > "$1/b.ax" <<'AX'
module b
pub struct P { pub x: u64 }
pub enum E { A, B }
pub enum F { Some1 { n: u64 }, Other }
pub table T { v: u64 }
pub trait Tr { fn size(self) -> u64; }
pub typestate S { A { v: u64 }, B { v: u64 } }
pub extern fn labs(x: i64) -> i64;
pub fn f() -> u64 { 1 }
pub fn id<X>(x: X) -> X { x }
pub fn mk() -> P { new P { x: 10 } }
pub fn add() -> u64 uses { T } { let _k = T.insert(1); T.len() }
pub fn step(x: u64) -> u64 { x + 1 }
pub fn open(v: u64) -> S<A> { new S.A { v } }
pub fn shut(take s: S<A>) -> S<B> { new S.B { v: s.v } }
pub fn one(x: u64) -> u64 ensures |r| { r == 1 } { 1 }
pub fn pos(x: u64) -> u64 requires { x > 0 } ensures |r| { r == x } { x }
pub fn rec() -> P ensures |r| { r.x == 1 } { new P { x: 1 } }
pub @gpu fn k(x: u64) -> u64 { x + 1 }
impl P { pub fn get(self) -> u64 { self.x }  pub fn base() -> u64 { 3 } }
pub fn main() -> u64 { 50 }
test "same" { assert_eq(f(), 1); }
AX
    cat > "$1/c.ax" <<'AX'
module c
pub struct P { pub y: u64, pub x: u64 }
pub enum E { B, A }
pub enum F { Other, Some1 { n: u64 } }
pub table T { w: u64, v: u64 }
pub trait Tr { fn size(self, n: u64) -> u64; }
pub typestate S { A { v: u64, w: u64 }, B { v: u64 } }
pub extern fn labs(x: i64) -> i64;
pub fn f() -> u64 { 2 }
pub fn id<X>(x: X) -> X { let y = x; y }
pub fn mk() -> P { new P { y: 5, x: 20 } }
pub fn add() -> u64 uses { T } { let _k = T.insert(1, 5); let _j = T.insert(2, 6); T.len() }
pub fn step(x: u64) -> u64 { x * 10 }
pub fn one(x: u64) -> u64 ensures |r| { r == 2 } { 2 }
pub fn pos(x: u64) -> u64 requires { x > 5 } ensures |r| { r == x } { x }
pub fn rec() -> P ensures |r| { r.x == 2, r.y == 1 } { new P { x: 2, y: 1 } }
pub @gpu fn k(x: u64) -> u64 { x * 10 }
impl P { pub fn get(self) -> u64 { self.x + self.y }  pub fn base() -> u64 { 4 } }
test "same" { assert_eq(f(), 2); }
AX
}

run() {
    "$compiler" "$AX_OBJ_MODE" "$1.ax" "$1.o" > "$1.log" || { cat "$1.log" >&2; exit 1; }
    ax_link_bin "$1" "$1.o"
    "$1" > "$1.actual"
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
    for mode in "$AX_OBJ_MODE" --verify-only; do
        rm -f "$1.o"
        status=0
        if [ "$mode" = "$AX_OBJ_MODE" ]; then
            "$compiler" "$AX_OBJ_MODE" "$1.ax" "$1.o" > "$1.log" 2>&1 || status=$?
        else
            "$compiler" --verify-only "$1.ax" > "$1.log" 2>&1 || status=$?
        fi
        if [ "$status" -ne "$2" ] || [ -e "$1.o" ] || ! grep -Fq "$3" "$1.log"; then
            echo "$1 $mode: expected exit $2, '$3' and no IR, got exit $status" >&2
            cat "$1.log" >&2
            exit 1
        fi
    done
}

# ---------------------------------------------------------------------------
# Each item keeps its own meaning, with a prefix or in its own module.
# ---------------------------------------------------------------------------
mkdir "$out/twins"
dir=$out/twins
twins "$dir"
program() {
    printf 'module demo\nimport b;\nimport c;\n%s\n' "$2" > "$dir/$1.ax"
}
cat > "$dir/all" <<'AX'
struct P { p: b::P, q: c::P }
table Q { v: u64 }
impl b::P { fn up(self) -> u64 { self.x + 7 } }
fn f() -> u64 { 7 }
fn apply(g: fn(u64) -> u64) -> u64 { g(3) }
fn side(e: b::E, g: c::E) -> u64 {
    let x = match e { b::E.A => 1, b::E.B => 2 };
    x * 10 + match g { c::E.A => 3, c::E.B => 4 }
}
fn payload(p: c::F) -> u64 { match p { c::F.Some1 as s => s.n, c::F.Other => 0 } }
fn maybe(o: Option<c::P>) -> u64 { match o { Some(p) => p.y, None => 0 } }
fn result(n: u64) -> Result<b::P, b::E> { if n == 0 { return Err(b::E.A); } Ok(new b::P { x: n }) }
fn of(n: u64) -> u64 { match result(n) { Ok(p) => p.x, Err(e) => 99 } }
fn main() -> u64 uses { Console, Ffi, Q, b::T, c::T } {
    Console.print("functions", f(), b::f(), c::f(), demo::f(), b::main());
    Console.print("generic", b::id(4), c::id(5), b::id(true));
    let p = b::mk();
    let q: c::P = c::mk();
    Console.print("methods", p.get(), q.get(), b::P.base(), c::P.base(), p.up());
    let both = new P { p: new b::P { x: 1 }, q: new c::P { x: 2, y: 3 } };
    Console.print("records", both.p.x, both.q.x, both.q.y);
    Console.print("enums", side(b::E.B, c::E.B), payload(new c::F.Some1 { n: 8 }), maybe(Some(q)), of(0), of(6));
    Console.print("callbacks", apply(b::step), apply(c::step));
    let k = b::T.insert(9);
    Console.print("tables", b::add(), c::add(), b::T[k].v, c::T[1].w, c::T[1].v);
    Q.fill_seq(3, 0);
    Q.gpu_apply(v, c::k);
    Q.gpu_apply(v, b::k);
    Console.print("kernels", Q.sum(v));
    let m = sanitize(b::labs(0 - 3)) + sanitize(c::labs(0 - 4));
    Console.print("extern", m);
    let s = b::open(6);
    let t = b::shut(take s);
    t.v
}
AX
program all "$(cat "$dir/all")"
accept "$dir/all" 'functions 7 1 2 7 50
generic 4 5 true
methods 10 25 3 4 17
records 1 2 3
enums 24 8 5 99 6
callbacks 4 30
tables 2 2 9 2 6
kernels 33
extern 7
6'
# Only names that are there twice get a suffix, and only the later ones.
"$compiler" "$AX_ASM_MODE" "$dir/all.ax" "$dir/all.s" > "$dir/all.asm.log" || { cat "$dir/all.asm.log" >&2; exit 1; }
for symbol in "${AX_SYM_PFX}s1_fn_f:" "${AX_SYM_PFX}s1_fn_f_m1:" "${AX_SYM_PFX}s1_fn_f_m2:" "${AX_SYM_PFX}s1_fn_apply:" \
    "${AX_SYM_PFX}s1_generic_u64_id:" "${AX_SYM_PFX}s1_generic_u64_id_m2:" \
    "${AX_SYM_PFX}tbl_T_col0" "${AX_SYM_PFX}tbl_T_m2_col1" "${AX_SYM_PFX}tbl_Q_col0"; do
    grep -Fq "$symbol" "$dir/all.s" || { echo "no symbol $symbol" >&2; exit 1; }
done
test "$(ax_count_calls "$dir/all.s" labs)" -ge 1
if grep -E "(s1_fn_apply|tbl_Q)_m[0-9]" "$dir/all.s"; then exit 1; fi

# Without a prefix, the own item comes first and two imported ones are an error.
program unused 'fn main() -> u64 { b::f() * 10 + c::f() }'
accept "$dir/unused" 12
use() {
    program "$1" "$2"
    reject "$dir/$1" "$3" "$4" "$5"
}
use ambiguous 'fn main() -> u64 { f() }' 3 '`f` is an item of two imported modules' '[AMBIGUOUS_NAME]'
use ambiguous_type 'fn g(p: P) -> u64 { 1 }
fn main() -> u64 { 1 }' 2 '`P` is an item of two imported modules' '[AMBIGUOUS_NAME]'
use ambiguous_table 'fn main() -> u64 uses { T } { 1 }' 3 '`T` is an item of two imported modules' '[AMBIGUOUS_NAME]'
use other_type 'fn g(p: b::P) -> u64 { p.x }
fn main() -> u64 { g(c::mk()) }' 3 'expected P, found P' '[TYPE_MISMATCH]'
use other_pattern 'fn g(e: b::E) -> u64 { match e { c::E.A => 1, b::E.B => 2 } }
fn main() -> u64 { 1 }' 3 'expected E, found E' '[TYPE_MISMATCH]'
use other_effect 'fn main() -> u64 uses { b::T } { c::add() }' \
    3 'needs an effect that the function does not declare' '[UNDECLARED_EFFECT]'
use other_key 'fn main() -> u64 uses { b::T, c::T } { let k = b::T.insert(1); let _j = c::T.insert(1, 2); c::T[k].v }' \
    3 'found the key of a table' '[KEY_TYPE_MISMATCH]'
use second_method 'impl b::P { fn get(self) -> u64 { 1 } }
fn main() -> u64 { 1 }' 3 '`get` is defined twice' '[DUPLICATE_METHOD]'
use missing 'fn main() -> u64 { b::zip() }' 3 'the module has no item `b::zip`' '[UNKNOWN_SYMBOL]'
use builtin 'fn main() -> u64 uses { Console } { b::Console.print("x"); 1 }' 3 'the module has no item' '[UNKNOWN_SYMBOL]'
use no_prefix 'fn main() -> u64 { d::f() }' 2 'the prefix of `d::f` is not a module that this module imports' '[UNKNOWN_MODULE]'
use declared 'fn b::g() -> u64 { 1 }
fn main() -> u64 { 1 }' 2 'a declaration cannot have a name with a prefix' 'parse error'
use local_prefix 'fn main() -> u64 { let b::g = 1; 1 }' 3 'a declaration cannot have a name with a prefix' 'parse error'

# ---------------------------------------------------------------------------
# A proof uses the contract of the function that the call means.
# ---------------------------------------------------------------------------
proven() {
    program "$1" "$2"
    if [ -n "${AXIOM:-}" ]; then "$AXIOM" check "$dir/$1.ax" > "$dir/$1.log"; fi
    "$compiler" --verify-only "$dir/$1.ax" > "$dir/$1.log"
    grep -Fq "PROVEN functions: $3" "$dir/$1.log"
}
end='fn main() -> u64 { 1 }'
# The modules b and c have six contracts of their own.
proven calls "fn t() -> u64 ensures |r| { r == 3 } { b::one(0) + c::one(0) }
$end" 7
proven records "fn t() -> u64 ensures |r| { r == 3 } { let p = b::rec(); let q = c::rec(); p.x + q.x }
$end" 7
proven tables "fn t(k: Key<c::T>, j: Key<b::T>) uses { b::T, c::T }
    requires { k < c::T.len(), j < b::T.len() } ensures { b::T[j].v == old(b::T[j].v) } { c::T[k].v = 5; }
$end" 7
false_claim() {
    use "$1" "$2
$end" 5 "$3" 'Proof Failed'
}
false_claim first_for_second 'fn t() -> u64 ensures |r| { r == 1 } { c::one(0) }' 'UNPROVEN `t`'
false_claim second_for_first 'fn t() -> u64 ensures |r| { r == 2 } { b::one(0) }' 'UNPROVEN `t`'
false_claim equal_results 'fn t() -> u64 ensures |r| { r == 2 } { b::one(0) + c::one(0) }' 'UNPROVEN `t`'
false_claim own_contract 'fn one(x: u64) -> u64 ensures |r| { r == 9 } { 9 }
fn t() -> u64 ensures |r| { r == 1 } { one(0) }' 'UNPROVEN `t`'
false_claim precondition 'fn t() -> u64 ensures |r| { r == 3 } { c::pos(3) }' 'UNPROVEN `t`'
false_claim record_field 'fn t() -> u64 ensures |r| { r == 1 } { let p = c::rec(); p.x }' 'UNPROVEN `t`'
false_claim table_write 'fn t(k: Key<c::T>, j: Key<b::T>) uses { b::T, c::T }
    requires { k < c::T.len(), j < b::T.len() } ensures { c::T[k].v == old(c::T[k].v) } { c::T[k].v = 5; }' 'Z3 Proof FAILED'

# ---------------------------------------------------------------------------
# Visibility: a private item neither hides nor is hidden by a public one.
# ---------------------------------------------------------------------------
mkdir "$out/private"
dir=$out/private
twins "$dir"
cat > "$dir/p.ax" <<'AX'
module p
table Log { v: u64 }
struct Cell { n: u64 }
pub fn f2() -> u64 { f() + 30 }
fn f() -> u64 { 9 }
pub fn note() -> u64 uses { Log } { let _k = Log.insert(4); Log.len() }
AX
printf 'module demo\nimport b;\nimport p;\nstruct W { n: u64 }\nfn main() -> u64 uses { Log } { let Cell = new W { n: 2 }; f() * 1000 + f2() * 10 + note() + Cell.n }\n' > "$dir/open.ax"
accept "$dir/open" 1393
printf 'module demo\nimport p;\nfn main() -> u64 { p::f() }\n' > "$dir/secret.ax"
reject "$dir/secret" 3 'cannot access private symbol `p::f`' '[PRIVATE_SYMBOL_ACCESS]'
printf 'module demo\nimport p;\nfn main() -> u64 uses { Log } { Log.len() }\n' > "$dir/table.ax"
reject "$dir/table" 3 'cannot access private symbol `Log`' '[PRIVATE_SYMBOL_ACCESS]'

# A module sees neither the items of its importer nor those of an import of an import.
printf 'module low\npub fn up() -> u64 { helper() }\n' > "$dir/low.ax"
printf 'module demo\nimport low;\npub fn helper() -> u64 { 1 }\nfn main() -> u64 { up() }\n' > "$dir/importer.ax"
reject "$dir/importer" 3 'undefined function `helper`' '[UNKNOWN_FUNCTION]'
printf 'module ring\nimport round;\npub fn f() -> u64 { 1 }\nfn main() -> u64 { round::f() * 10 + f() }\n' > "$dir/ring.ax"
printf 'module round\nimport ring;\npub fn f() -> u64 { ring::f() + 1 }\n' > "$dir/round.ax"
accept "$dir/ring" 21

# The library gives way to the program, but its own calls keep their meaning.
cat > "$dir/library.ax" <<'AX'
module library
import std_json_value as j;
struct JsonValue { v: u64 }
fn __json_is_u64_text(s: str) -> bool { false }
fn json_valid(x: u64) -> bool { x == 3 }
fn main() -> u64 {
    let v = new JsonValue { v: 4 };
    if json_valid(3) && j::json_is_u64(j::json_value("12")) && !__json_is_u64_text("1") { v.v } else { 0 }
}
AX
accept "$dir/library" 4
printf 'module demo\nfn axiom_http_router_new() -> u64 { 3 }\nfn main() -> u64 uses { Net } { let r = HttpRouter.new(); axiom_http_router_new() }\n' > "$dir/router.ax"
reject "$dir/router" 3 'is also an external function of the standard library' '[RESERVED_SYMBOL]'
printf 'module demo\nimport b;\nextern fn labs(x: u64) -> u64;\nfn main() -> u64 { 1 }\n' > "$dir/symbol.ax"
reject "$dir/symbol" 3 'external function `labs` has other types in another declaration' '[FFI_ABI_MISMATCH]'

single() {
    printf 'module demo\n%s\nfn main() -> u64 { 1 }\n' "$2" > "$dir/$1.ax"
    reject "$dir/$1" "$3" "$4" "$5"
}
single twice_fn 'fn g() -> u64 { 1 }
struct g { v: u64 }' 3 '`g` is defined twice' '[DUPLICATE_DEFINITION]'
single twice_trait 'table g { v: u64 }
trait g { fn size(self) -> u64; }' 3 '`g` is defined twice' '[DUPLICATE_DEFINITION]'
single builtin_type 'struct bool { x: u64 }' 2 '`bool` is a builtin type' ''

# ---------------------------------------------------------------------------
# import a::b and import a as b
# ---------------------------------------------------------------------------
mkdir "$out/paths" "$out/paths/d" "$out/paths/e" "$out/paths/vendor" "$out/paths/vendor/src"
dir=$out/paths
twins "$dir/d"
twins "$dir"
printf 'module far\nimport near as n;\npub fn f() -> u64 { n::f() + 1 }\n' > "$dir/e/remote.ax"
printf 'module near\npub fn f() -> u64 { 60 }\n' > "$dir/e/near.ax"
mkdir "$dir/e/inner"
printf 'module inner\npub fn g() -> u64 { 5 }\n' > "$dir/e/inner/mod.ax"
cat > "$dir/path.ax" <<'AX'
module path
import d::b as q;
import c as r;
import e::remote;
import e::inner;
fn main() -> u64 uses { Console } {
    Console.print("alias", q::f(), d::b::f(), b::f(), r::f(), c::f());
    Console.print("path", e::remote::f(), remote::f(), far::f(), e::inner::g());
    path::main2()
}
fn main2() -> u64 { 42 }
AX
accept "$dir/path" 'alias 1 1 1 2 2
path 61 61 61 5
42'
paths() {
    printf 'module demo\n%s\nfn main() -> u64 { %s }\n' "$2" "$3" > "$dir/$1.ax"
    reject "$dir/$1" "$4" "$5" "$6"
}
paths leaf 'import e::remote as x;' 'remote::f()' 2 'is not a module that this module imports' '[UNKNOWN_MODULE]'
paths alias_twice 'import b as x;
import c as x;' 1 1 'two imports of this module have the same name' 'imports both'
paths alias_other 'import b as c;
import c;' 1 1 'two imports of this module have the same name' 'imports both'
paths alias_own 'import b as demo;' 1 1 'has the name of its own module' 'own name'
paths no_file 'import e::none;' 1 1 'cannot find this module' 'imports'
paths two_files 'import b;
import d::b;' 1 1 'this module has two files' 'two files'
paths no_alias 'import b as 3;' 1 1 'expected a module name after' 'parse error'
printf 'module demo::x\nfn main() -> u64 { 1 }\n' > "$dir/head.ax"
reject "$dir/head" 2 'a declaration cannot have a name with a prefix' 'parse error'

# The first part of a path can be a dependency.
cat > "$dir/vendor/axiom.toml" <<'TOML'
[package]
name = "vendor"
version = "0.1.0"
TOML
mkdir "$dir/app"
cat > "$dir/app/axiom.toml" <<'TOML'
[package]
name = "app"
version = "0.1.0"
entry = "app.ax"

[dependencies]
pkg = { path = "../vendor" }
TOML
printf 'module part\npub fn f() -> u64 { 4 }\n' > "$dir/vendor/src/part.ax"
printf 'module pkg\npub fn f() -> u64 { 5 }\n' > "$dir/vendor/src/pkg.ax"
printf 'module app\nimport pkg::part;\nimport pkg;\nfn main() -> u64 { pkg::part::f() * 10 + pkg::f() }\n' > "$dir/app/app.ax"
accept "$dir/app/app" 45

echo 'PASS equal names in two modules, prefixes, contracts, visibility, paths and aliases'
