#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/ffi.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-ffi.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/host.c" <<'C'
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { uint64_t id; int64_t left; } Res;

static int64_t live;

void* res_open(uint64_t id) {
    Res* r = malloc(sizeof *r);
    r->id = id;
    live++;
    return r;
}
// Ends the program on a second release.
void res_close(void* p, uint64_t id) {
    Res* r = p;
    if (r->id == 0 || live == 0) { puts("released twice"); exit(9); }
    printf("close %llu as %llu\n", (unsigned long long)r->id, (unsigned long long)id);
    fflush(stdout);
    r->id = 0;
    live--;
}
int64_t res_live(void) { return live; }
bool res_same(void* a, void* b, bool want) { return (a == b) == want; }
const char* res_name(const char* prefix, bool loud) { return loud ? "LOUD" : prefix; }
int64_t mix(uint64_t a, int64_t b, bool c, const char* s, void* p, uint64_t f, uint64_t g, int64_t h, bool i, const char* t) {
    return (int64_t)a + b * 2 + (c ? 100 : 0) + (int64_t)strlen(s) + (p ? 1000 : 0)
        + (int64_t)f + (int64_t)g + h + (i ? 10000 : 0) + (int64_t)strlen(t);
}
C
cc -O1 -c "$out/host.c" -o "$out/host.o"

cat > "$out/types" <<'AX'
module resources

extern fn res_open(id: u64) -> Ptr uses { Net };
priv extern fn res_close(p: Ptr, id: u64);
extern fn res_live() -> i64;
extern fn res_same(a: Ptr, b: Ptr, want: bool) -> bool;
extern fn res_name(prefix: str, loud: bool) -> str;
extern fn mix(a: u64, b: i64, c: bool, s: str, p: Ptr, f: u64, g: u64, h: i64, i: bool, t: str) -> i64;

struct Fault { code: u64 }
struct Count { n: u64 }
struct Res { raw: Ptr, id: u64, name: str }

impl Drop for Res {
    fn drop(self) uses { Ffi, Console } {
        Console.print("drop", self.name);
        res_close(self.raw, self.id);
    }
}

impl Res {
    fn new(id: u64, name: str) -> Res uses { Ffi } {
        new Res { raw: sanitize(res_open(id)), id: id, name: name }
    }
    fn twin(self, id: u64) -> Res uses { Ffi } { Res.new(id, self.name) }
    fn rename(mut self, id: u64) -> unit { self.id = id; }
    fn raw_handle(self, other: Ptr) -> bool uses { Ffi } { sanitize(res_same(self.raw, other, true)) }
}

AX

cat "$out/types" - > "$out/resources.ax" <<'AX'
fn open(id: u64) -> Res uses { Ffi } { Res.new(id, "open") }

fn peek(r: Res, add: u64) -> u64 { r.id + add }

fn keep(id: u64) -> Res uses { Ffi, Console } {
    let extra = open(id + 1);
    let kept = open(id);
    Console.print("keep", extra.id, kept.id);
    kept
}

fn choose(first: bool) -> Res uses { Ffi, Console } {
    let a = Res.new(30, "a");
    if first { return a; }
    let b = Res.new(31, "b");
    Console.print("choose", a.id);
    return b;
}

fn early(n: u64) -> u64 uses { Ffi, Console } {
    let r = open(40);
    if n == 0 { return r.id; }
    let s = open(41);
    if n == 1 { return s.id + r.id; }
    Console.print("late");
    n
}

fn loops() -> u64 uses { Ffi, Console } {
    let outer = open(50);
    let mut i = 0;
    while i < 5 {
        i = i + 1;
        let each = open(50 + i);
        let v = [i, i + 1];
        if i == 2 { continue; }
        if i == 4 { break; }
        Console.print("turn", each.id, v[1], outer.id);
    }
    i
}

fn attempt(code: u64) -> Result<Count, Fault> {
    if code == 0 { return Ok(new Count { n: 7 }); }
    Err(new Fault { code })
}

fn tries(code: u64) -> Result<Count, Fault> uses { Ffi, Console } {
    let r = open(60);
    let c = attempt(code)?;
    let s = open(61);
    Ok(new Count { n: c.n + r.id + s.id })
}

fn total(code: u64) -> u64 uses { Ffi, Console } {
    let out = tries(code);
    match out {
        Ok(c) => c.n,
        Err(e) => e.code,
    }
}

fn releases() -> u64 uses { Ffi, Console } {
    Res.new(70, "unused");
    let mut r = Res.new(71, "field");
    r.id = 710;
    let mut s = r.twin(72);
    s.rename(720);
    s.name = "renamed";
    arena {
        let t = Res.new(73, Str.concat("in ", "arena"));
        Console.print(t.name, s.raw_handle(s.raw), s.raw_handle(t.raw));
    }
    peek(r, 1) + peek(s, 2)
}

fn main() -> u64 uses { Ffi, Console } {
    let p = sanitize(res_open(5));
    let minus: i64 = -7;
    Console.print(sanitize(mix(1, minus, true, "abc", p, 2, 3, minus, false, "")));
    Console.print(sanitize(mix(1, minus, false, "", p, 2, 3, minus, 1 == 1, "xy")));
    let same: Tainted<bool> = res_same(p, p, false);
    Console.print(sanitize(same), sanitize(res_name("plain", false)), sanitize(res_name("plain", true)));
    res_close(p, 6);
    let k = keep(10);
    Console.print(k.id, "kept");
    let c = choose(true);
    let d = choose(false);
    Console.print(c.id, d.id);
    Console.print(early(0));
    Console.print(early(1));
    Console.print(early(2));
    Console.print("loops", loops());
    Console.print("ok", total(0));
    Console.print("err", total(3));
    Console.print("sum", releases());
    Console.print("live", sanitize(res_live()));
    0
}
AX

expect() {
    expected=$1
    diagnostic=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

build() {
    program=$1
    shift
    set -- "$out/$program.ll" "$@" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$program"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang "$opt" -Wno-override-module "$@"
}

"$compiler" --llvm "$out/resources.ax" "$out/resources.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
for opt in -O0 -O2; do
    build resources "$out/host.o"
    "$out/resources" > "$out/actual$opt"
done
diff -u "$out/actual-O0" "$out/actual-O2"
# Only k, c and d of main are open there, and main releases them at its end.
grep -Fxq 'live 3' "$out/actual-O2" || { cat "$out/actual-O2" >&2; exit 1; }
test "$(grep -c '^close ' "$out/actual-O2")" -eq "$(grep -c '^drop ' "$out/actual-O2" | awk '{ print $1 + 1 }')"

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" build "$out/resources.ax" --target native --no-cache --link-object "$out/host.o" -o "$out/rust" > "$out/log" 2>&1 ||
        { cat "$out/log" >&2; exit 1; }
    "$out/rust" > "$out/rust.out"
    sed '$s/^\[Axiom Native\]/[Axiom Stage-1 Native]/' "$out/rust.out" > "$out/reference"
    diff -u "$out/reference" "$out/actual-O2"
fi

# The library's own declarations: a JsonDoc needs no effect to open, read or release.
cat > "$out/document.ax" <<'AX'
module document
import std_json_value;

fn main() -> u64 uses { Console } {
    let d = Json.parse("{\"id\":42,\"name\":\"ada\"}");
    let bad = Json.parse("{");
    Console.print(d.is_valid(), bad.is_valid(), d.has("name"), d.has("x"), sanitize(d.get_str("name")));
    sanitize(d.get_u64("id"))
}
AX
"$compiler" --llvm "$out/document.ax" "$out/document.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
build document runtime/ax_json.c
"$out/document" > "$out/actual"
printf '%s\n' 'true false true false ada' '[Axiom Stage-1 Native] 42' > "$out/expected"
diff -u "$out/expected" "$out/actual"
if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/document.ax" | sed '$s/^.* => /[Axiom Stage-1 Native] /' > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

# Handlers run on the threads of a server, after the scope of its router has ended.
cat > "$out/web.ax" <<'AX'
module web

fn echo(param: str, body: str) -> str { Str.concat(param, Str.concat(":", body)) }
fn size(_param: str, body: str) -> str {
    let mut out = "";
    let mut i: u64 = 0;
    while i < 20 { out = Str.concat(out, body); i += 1; }
    out
}
fn add(router: HttpRouter, path: str, handler: HttpHandler) -> unit uses { Net } { router.route_fn("POST", path, handler); }
fn build() -> HttpRouter uses { Net } {
    let router = HttpRouter.new();
    add(router, "/size", size);
    router.route_fn("POST", "/echo/:id", echo);
    router.route("/fixed", "static");
    router.route_method("POST", "/only", "posted");
    router
}
fn main() -> u64 uses { Net, Console } {
    let port = serve_it();
    let mut i: u64 = 0;
    while i < 3 {
        arena {
            Console.print(sanitize(Net.http_post("127.0.0.1", port, "/echo/42", "hi")));
            Console.print(Str.len(sanitize(Net.http_post("127.0.0.1", port, "/size", "abcde"))));
            Console.print(sanitize(Net.http_post("127.0.0.1", port, "/fixed", "")));
            Console.print(sanitize(Net.http_post("127.0.0.1", port, "/only", "")));
            Console.print(sanitize(Net.http_post("127.0.0.1", port, "/none", "x")));
        }
        i += 1;
    }
    let r = build();
    let async_port = r.serve_async(0);
    Console.print(sanitize(Net.http_post("127.0.0.1", async_port, "/echo/a", "b")), async_port > 0);
    Console.print("closed", Str.len(sanitize(Net.http_post("127.0.0.1", 1, "/", ""))));
    7
}
fn serve_it() -> u64 uses { Net } { let r = build(); r.serve(0) }
AX
"$compiler" --llvm "$out/web.ax" "$out/web.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
build web runtime/ax_net.c runtime/ax_hal.c
"$out/web" > "$out/actual" 2> "$out/web.err"
{
    for turn in 1 2 3; do printf '%s\n' 42:hi 100 static posted 'Not Found'; done
    printf '%s\n' 'a:b true' 'closed 0' '[Axiom Stage-1 Native] 7'
} > "$out/expected"
diff -u "$out/expected" "$out/actual"
if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" build "$out/web.ax" --target native --no-cache -o "$out/rust" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    "$out/rust" 2> /dev/null | sed '$s/^\[Axiom Native\]/[Axiom Stage-1 Native]/' > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" --llvm examples/ledger/native.ax "$out/native.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
build native runtime/ax_net.c runtime/ax_hal.c
"$out/native" > "$out/actual"
echo '[Axiom Stage-1 Native] 42' > "$out/expected"
diff -u "$out/expected" "$out/actual"

# Two kinds of resources from another package. The time limit ends the server.
"$compiler" --llvm examples/reactor/echo.ax "$out/echo.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
build echo runtime/ax_net.c runtime/ax_hal.c
"$out/echo" 100 > "$out/actual"
sed 's/port [1-9][0-9]*$/port N/' "$out/actual" > "$out/echo.out"
printf '%s\n' 'listening on 127.0.0.1 port N' '[Axiom Stage-1 Native] 0' > "$out/expected"
diff -u "$out/expected" "$out/echo.out"

# A program with its own HttpRouter does not get the one of the library.
cat > "$out/own.ax" <<'AX'
module own

struct HttpRouter { port: u64 }
fn main() -> u64 { let r = new HttpRouter { port: 9 }; r.port }
AX
"$compiler" --llvm "$out/own.ax" "$out/own.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
if grep -Fq axiom_http_router "$out/own.ll"; then echo 'std_http is in a program that does not use it' >&2; exit 1; fi

# reject NAME DECLARATIONS STAGE1_EXIT STAGE1_TEXT RUST_CODE
# The code is '-' if Rust accepts the program, and 'proof' if only its proof fails.
reject() {
    cat "$out/types" - > "$out/$1.ax" <<AX
$2
fn main() -> u64 { 0 }
AX
    if [ -n "${AXIOM:-}" ]; then
        if [ "$5" = - ]; then
            expect 0 '' "$AXIOM" check "$out/$1.ax"
        elif [ "$5" = proof ]; then
            expect 2 'Proof Failed' "$AXIOM" check "$out/$1.ax"
        else
            expect 2 "[$5]" "$AXIOM" check "$out/$1.ax"
        fi
    fi
    expect "$3" "$4" "$compiler" --verify-only "$out/$1.ax"
    expect "$3" "$4" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    test ! -e "$out/$1.ll"
}
one='with one owner'
open='let r = Res.new(1, "r");'
fx='uses { Ffi, Console }'

# Foreign results, effects and signatures.
reject no_ffi 'fn bad() { let p = res_open(1); }' 3 'needs an effect' UNDECLARED_EFFECT
reject net_only 'fn bad() uses { Net } { let p = res_open(1); }' 3 'needs an effect' UNDECLARED_EFFECT
reject tainted_ptr 'fn bad() uses { Ffi } { let p: Ptr = res_open(1); }' 3 'found Tainted<Ptr>' TYPE_MISMATCH
reject tainted_bool 'fn bad(p: Ptr) -> bool uses { Ffi } { res_same(p, p, true) }' 3 'found Tainted<bool>' RETURN_TYPE_MISMATCH
reject tainted_str 'fn bad() -> str uses { Ffi } { res_name("", true) }' 3 'found Tainted<str>' RETURN_TYPE_MISMATCH
reject tainted_if 'fn bad(p: Ptr) -> u64 uses { Ffi } { if res_same(p, p, true) { 1 } else { 0 } }' 3 'found Tainted<bool>' COND_NOT_BOOL
reject tainted_field 'fn bad() -> Res uses { Ffi } { new Res { raw: res_open(1), id: 1, name: "" } }' 3 'found Tainted<Ptr>' TYPE_MISMATCH
reject arg_count 'fn bad() uses { Ffi } { let p = res_open(); }' 3 'another number of arguments' ARG_COUNT_MISMATCH
reject arg_type 'fn bad() uses { Ffi } { let p = res_open("x"); }' 3 'expected u64, found str' FFI_ARG_TYPE
reject ptr_from_int 'fn bad() uses { Ffi } { res_close(5, 1); }' 3 'expected Ptr, found u64' FFI_ARG_TYPE
reject ptr_to_int 'fn bad(p: Ptr) -> u64 { p }' 3 'expected u64, found Ptr' RETURN_TYPE_MISMATCH
reject ptr_add 'fn bad(p: Ptr) -> Ptr { p + 1 }' 3 'expected u64 or i64' TYPE_MISMATCH
reject ptr_order 'fn bad(p: Ptr) -> bool { p == p }' 3 'expected u64 or i64' -
reject ptr_column 'table T { p: Ptr }' 2 'may not be the type' -
reject vec_param 'extern fn take_vec(v: Vec<u64>) -> u64;' 2 'an external function takes only' -
reject struct_result 'extern fn get_count() -> Count;' 2 'an external function returns only' -
reject free_sig 'extern fn free(p: u64) -> unit;' 3 'another signature' FFI_ABI_MISMATCH
reject malloc_sig 'extern fn malloc(n: i64) -> Ptr;' 3 'another signature' FFI_ABI_MISMATCH
reject reserved 'extern fn axiom_str_len(s: str) -> u64;' 3 'the name of a symbol that the compiler defines' -
reject twice 'extern fn res_open(id: u64) -> Ptr;' 3 'is defined twice' DUPLICATE_DEFINITION
reject unknown_effect 'extern fn res_more() -> u64 uses { Nope };' 3 'is not in the self-hosted subset' UNKNOWN_EFFECT
reject arena_ptr 'fn bad(mut_p: Ptr) -> Ptr uses { Ffi } { let mut p = mut_p; arena { p = sanitize(res_open(2)); } p }' \
    3 'would keep a str' -

# Exactly one owner for each resource.
reject alias "fn bad() $fx { $open let s = r; }" 3 "$one" DROP_ALIAS
reject alias_param "fn bad(r: Res) $fx { let s = r; }" 3 "$one" DROP_ALIAS
reject return_param "fn bad(r: Res) -> Res $fx { r }" 3 'cannot move the borrowed parameter' MVS_BORROW_ESCAPE_RETURN
reject return_self 'impl Res { fn bad(self) -> Res { self } }' 3 'cannot move the borrowed parameter' MVS_BORROW_ESCAPE_RETURN
reject overwrite "fn bad() $fx { let mut r = Res.new(1, \"r\"); r = Res.new(2, \"s\"); }" 3 "$one" DROP_OVERWRITE
reject shadow "fn bad() $fx { $open let r = Res.new(2, \"s\"); }" 3 'a name of its own' DROP_ALIAS
reject shadow_inner "fn bad() $fx { $open if true { let r = Res.new(2, \"s\"); } }" 3 'a name of its own' DROP_ALIAS
reject explicit "fn bad() $fx { $open r.drop(); }" 3 'runs only at the end of a scope' EXPLICIT_DROP
reject temporary "fn see(r: Res) -> u64 { r.id } fn bad() -> u64 $fx { see(Res.new(1, \"r\")) }" 3 "$one" -
reject option "fn bad() -> Option<Res> $fx { Some(Res.new(1, \"r\")) }" 3 "$one" -
reject option_copy "fn bad() -> Option<Res> $fx { $open Some(r) }" 3 "$one" -
reject variant "enum Slot { Free, Used { r: Res } } fn bad() -> Slot $fx { new Slot.Used { r: Res.new(1, \"r\") } }" 3 'destructor' -
reject take_param "fn bad(take r: Res) $fx { }" 2 'only typestate and Vec<u64> parameters use `take`' -
reject take_arg "fn see(r: Res) { } fn bad() $fx { $open see(take r); }" 3 'take' -
reject nested 'struct Holder { r: Res }' 3 'its own destructor' -
reject no_effect 'fn bad() uses { Ffi } { let r = Res.new(1, "r"); }' 3 'needs an effect' UNDECLARED_EFFECT
reject no_effect_unused 'fn bad() uses { Ffi } { Res.new(1, "r"); }' 3 'needs an effect' UNDECLARED_EFFECT
reject arena_name "fn bad() $fx { let mut r = Res.new(1, \"r\"); arena { r.name = Str.concat(\"a\", \"b\"); } }" \
    3 'would keep a str' ARENA_ESCAPE_VIOLATION

reject drop_twice 'impl Drop for Res { fn drop(self) { } }' 2 'has two `impl Drop`' INVALID_DROP_IMPL
reject drop_result 'impl Drop for Count { fn drop(self) -> u64 { 1 } }' 2 'requires exactly `fn drop(self)`' INVALID_DROP_IMPL
reject drop_mut 'impl Drop for Count { fn drop(mut self) { } }' 2 'requires exactly `fn drop(self)`' INVALID_DROP_IMPL
reject drop_more 'impl Drop for Count { fn drop(self) { } fn more(self) { } }' 2 'requires exactly `fn drop(self)`' INVALID_DROP_IMPL
reject drop_none 'impl Drop for Count { }' 2 'requires exactly `fn drop(self)`' INVALID_DROP_IMPL

# A handler is the name of a pure fn(str, str) -> str.
router='let r = HttpRouter.new(); r.route_fn("GET", "/", '
good='fn good(p: str, b: str) -> str { b }'
reject handler_params "fn h(p: str) -> str { p } fn bad() uses { Net } { $router h); }" 3 'expected a fn(str, str) -> str handler' ROUTE_FN_SIGNATURE_MISMATCH
reject handler_type "fn h(p: str, b: u64) -> str { p } fn bad() uses { Net } { $router h); }" 3 'expected a fn(str, str) -> str handler' ROUTE_FN_SIGNATURE_MISMATCH
reject handler_result "fn h(p: str, b: str) -> u64 { 1 } fn bad() uses { Net } { $router h); }" 3 'expected a fn(str, str) -> str handler' ROUTE_FN_SIGNATURE_MISMATCH
reject handler_unknown "fn bad() uses { Net } { $router nope); }" 3 'unknown handler' ROUTE_FN_UNKNOWN_HANDLER
reject handler_value "fn bad() uses { Net } { $router \"x\"); }" 3 'expected a named handler' ROUTE_FN_INVALID_HANDLER
reject handler_local "$good fn bad() uses { Net } { let good = \"x\"; $router good); }" 3 'is not a handler parameter' ROUTE_FN_INVALID_HANDLER
reject handler_hidden_effect "fn h(p: str, b: str) -> str uses { Console } { Console.print(b); b } fn bad() uses { Net } { $router h); }" 3 'must be pure' UNDECLARED_EFFECT
reject handler_table "table Hits { n: u64 } fn h(p: str, b: str) -> str uses { Hits } { let k = Hits.insert(1); b } fn bad() uses { Net, Hits } { $router h); }" 3 'must be pure' -
reject handler_contract "fn h(p: str, b: str) -> str requires { 1 == 1 } { b } fn bad() uses { Net } { $router h); }" 3 'must be pure' -
reject handler_copy 'fn bad(h: HttpHandler) { let g = h; }' 3 'can only be called or forwarded' -
reject handler_return 'fn bad(h: HttpHandler) -> HttpHandler { h }' 2 'can only be a parameter' -
reject router_effect "$good fn bad() { $router good); }" 3 'needs an effect' UNDECLARED_EFFECT
reject router_copy 'fn bad() uses { Net } { let r = HttpRouter.new(); let s = r; }' 3 "$one" DROP_ALIAS
reject router_raw 'fn bad(r: HttpRouter) -> Ptr { r.raw }' 3 'cannot access private field' PRIVATE_FIELD_ACCESS
reject router_extern 'fn bad(p: Ptr) uses { Net, Ffi } { axiom_http_router_drop(p); HttpRouter.new(); }' 3 'cannot access private symbol' PRIVATE_SYMBOL_ACCESS
reject post_effect 'fn bad() { let s = Net.http_post("127.0.0.1", 1, "/", ""); }' 3 'needs an effect' UNDECLARED_EFFECT
reject post_tainted 'fn bad() -> str uses { Net } { Net.http_post("127.0.0.1", 1, "/", "") }' 3 'found Tainted<str>' RETURN_TYPE_MISMATCH

# Neither foreign code nor a destructor has a meaning in a proof.
reject proof_extern "fn bad(x: u64) -> u64 uses { Ffi } ensures |r| { r == x } { let n = res_live(); x }" 5 'UNPROVEN `bad`' -
reject proof_ptr 'fn bad(p: Ptr, x: u64) -> u64 ensures |r| { r == x } { x }' 5 'UNPROVEN `bad`' -
reject proof_drop 'struct Plain { n: u64 } impl Drop for Plain { fn drop(self) { let x = 1 / self.n; } } fn bad() -> u64 ensures |r| { r == 0 } { let p = new Plain { n: 0 }; p.n }' \
    5 'UNPROVEN `bad`' proof

echo 'PASS external signatures, opaque pointers, tainted results, single release of resources and HTTP handlers'
