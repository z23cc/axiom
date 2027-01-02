#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/json-value.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-json-value.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# The standard library sources are used as they are. Most of std_json is outside
# of the subset, so this also checks that only the reachable part is compiled.
cat > "$out/values.ax" <<'AX'
module values
import std_json_value;

fn text(raw: str) -> u64 uses { Console } {
    let v = json_value(raw);
    let s = json_as_str(v);
    Console.print(json_valid(v), json_is_str(v), s.len(), s);
    0
}

fn number(raw: str) -> u64 uses { Console } {
    match json_read_u64(json_value(raw)) {
        Ok(n) => shown("number", n),
        Err(e) => shown("error", reason(e)),
    }
}

fn shown(label: str, n: u64) -> u64 uses { Console } {
    Console.print(label, n);
    n
}

fn reason(e: JsonReadError) -> u64 {
    match e {
        JsonReadError.InvalidDocument => 1,
        JsonReadError.Missing => 2,
        JsonReadError.ExpectedU64 => 3,
        JsonReadError.ExpectedBool => 4,
        JsonReadError.ExpectedStr => 5,
    }
}

fn nested(depth: u64) -> str {
    let mut s = "0";
    let mut i: u64 = 0;
    while i < depth {
        s = f"[{s}]";
        i += 1;
    }
    s
}

fn main() -> u64 uses { Console } {
    text("\"plain\"");
    text("\"\"");
    text(" \"\\\"\\\\\\/\\n\\t\\r\\b\\f|\" ");
    text("\"\\u0041\\u00e9\\u20AC\\ud83d\\ude00\"");
    text("\"\\u0000\"");
    text("\"ok\\ud83d\"");
    text("\"ok\\ude00\"");
    text("\"ok\\ud83d\\u0041\"");
    text("\"bad\\x\"");
    text("\"open");
    text("true");

    let mut b = JsonBuilder.new();
    b.add_str("say \"hi\"", "a\\b\n\t\rc");
    b.add_u64("max", 18446744073709551615);
    b.add_u64("zero", 0);
    b.add_bool("yes", true);
    b.add_str("\u{e9}", "\u{1}");
    let doc = b.finish();
    Console.print(doc);
    let v = json_value(doc);
    let inner = json_as_str(json_field(v, "say \"hi\""));
    Console.print(inner.len(), inner, json_as_u64(json_field(v, "max")), json_as_bool(json_field(v, "yes")));
    Console.print(json_valid(json_field(v, "absent")), json_as_str(json_field(v, "\u{e9}")));

    let list = json_value(" [1, {\"k\" : [\"x\", null]} , \"two\"] ");
    Console.print(json_as_u64(json_at(list, 0)), json_as_str(json_at(list, 2)), json_valid(json_at(list, 3)));
    Console.print(json_as_str(json_at(json_field(json_at(list, 1), "\u{6b}"), 0)));

    number("18446744073709551615");
    number("18446744073709551616");
    number("-1");
    number("1.5e3");
    number("01");
    number("{\"a\":1,}");
    number(nested(64));
    number(nested(65));
    arena {
        text("\"in\\u0020arena\"");
    }
    42
}
AX
# \u{..} is not an escape of Axiom. Put the bytes into the source.
LC_ALL=C sed -e "s/\\\\u{e9}/$(printf '\303\251')/g" -e "s/\\\\u{1}/$(printf '\001')/g" \
    -e 's/\\u{6b}/k/g' "$out/values.ax" > "$out/bytes" && mv "$out/bytes" "$out/values.ax"

# Each early return must free its buffers once. The order in a struct is not part of the language.
cat > "$out/owners.ax" <<'AX'
module owners
struct Pair { left: Vec<u8>, n: u64, right: Vec<u8> }
struct Count { n: u64 }
struct Fault { code: u64 }

impl Pair {
    fn add(mut self, b: u64) -> u64 {
        self.left.push(b);
        self.right.push(b + 200);
        self.n += 1;
        self.n
    }
    fn total(self, extra: u64) -> u64 { self.n * 10 + extra }
}

fn size(n: u64) -> Result<Count, Fault> {
    if n > 4 { return Err(new Fault { code: n }); }
    Ok(new Count { n })
}

fn fill(n: u64) -> Result<Count, Fault> {
    let mut p = new Pair { left: Vec<u8>.with_capacity(1), n: size(n)?.n, right: Vec<u8>.with_capacity(0) };
    let mut i: u64 = 0;
    while i < 40 {
        i += 1;
        let mut local = new Pair { right: Vec<u8>.with_capacity(i), left: Vec<u8>.with_capacity(0), n: 0 };
        if i == 1 { continue; }
        // The receiver is read before the argument changes it.
        if local.total(local.add(i)) != 1 { return Err(new Fault { code: 90 }); }
        if i == 30 && n == 3 { return Ok(new Count { n: p.total(0) }); }
        if i == 35 { break; }
        p.add(i);
    }
    arena {
        let mut q = new Pair { left: Vec<u8>.with_capacity(1), n: 0, right: Vec<u8>.with_capacity(1) };
        q.add(i);
        q.add(i);
    }
    Ok(new Count { n: p.total(0) })
}

fn code(r: Result<Count, Fault>) -> u64 {
    match r { Ok(c) => c.n, Err(e) => e.code }
}

fn main() -> u64 uses { Console } {
    Console.print(code(fill(2)), code(fill(3)), code(fill(9)));
    42
}
AX

cat > "$out/trace.c" <<'C'
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
extern void *axiom_vec_u8_with_capacity(uint64_t);
extern void axiom_vec_u8_drop(void *);

static void *live[16];
static unsigned depth, opened;
static void finish(void) {
    if (depth || !opened) {
        fprintf(stderr, "%u of %u buffers are still open\n", depth, opened);
        _Exit(1);
    }
}
void *trace_open(uint64_t capacity) {
    if (!opened++) atexit(finish);
    if (depth == sizeof live / sizeof live[0]) abort();
    return live[depth++] = axiom_vec_u8_with_capacity(capacity);
}
void trace_drop(void *v) {
    unsigned i = 0;
    while (i < depth && live[i] != v) i++;
    if (i == depth) abort();
    live[i] = live[--depth];
    axiom_vec_u8_drop(v);
}
C

for name in values owners; do
    "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
    sed -e 's/@axiom_vec_u8_with_capacity(/@trace_open(/g' -e 's/@axiom_vec_u8_drop(/@trace_drop(/g' \
        "$out/$name.ll" > "$out/traced.ll"
    set -- "$out/traced.ll" "$out/trace.c" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$name"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module "$@"
    "$out/$name" > "$out/$name.actual"
    grep -Fqx '[Axiom Stage-1 Native] 42' "$out/$name.actual"
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$out/$name.ax" > "$out/rust"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
        diff -u "$out/reference" "$out/$name.actual"
    fi
done
# Without Rust, check the decoded text and the writer.
grep -Fqx "true true 10 $(printf 'A\303\251\342\202\254\360\237\230\200')" "$out/values.actual"
grep -Fqx 'true false 0 ' "$out/values.actual"
grep -Fq '{"say \"hi\"":"a\\b\n\t\rc","max":18446744073709551615,"zero":0,"yes":true,' "$out/values.actual"
grep -Fqx '350 310 9' "$out/owners.actual"

reject() {
    printf 'module demo\n%s\n' "$2" > "$out/$1.ax"
    status=0
    "$compiler" --llvm "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$3" ] || [ -e "$out/$1.ll" ] || ! grep -Fq "$4" "$out/log"; then
        echo "$1: expected exit $3, '$4' and no IR, got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
owner='struct B { data: Vec<u8> }
fn make() -> u64 { 0 }'
open='let mut b = new B { data: Vec<u8>.with_capacity(1) };'
copies='copies or moves a value with one owner'
reject copy "$owner fn main() -> u64 { $open let c = b; 0 }" 3 "$copies"
reject replaced "$owner fn main() -> u64 { $open b = new B { data: Vec<u8>.with_capacity(1) }; 0 }" 3 "$copies"
reject new_field "$owner fn main() -> u64 { $open b.data = Vec<u8>.with_capacity(1); 0 }" 3 "$copies"
reject moved_field "$owner fn main() -> u64 { $open let d = b.data; 0 }" 3 "$copies"
reject shared_field "$owner fn main() -> u64 { $open let c = new B { data: b.data }; 0 }" 3 "$copies"
# Owned-struct borrow, return, nested struct move, and Option wrapping now compile safely.
cat > "$out/owned_moves.ax" <<'AX'
module owned_moves
struct B { data: Vec<u8> }
struct C { b: B }
fn borrow_len(b: B) -> u64 { b.data.len() }
fn make_b() -> B { let mut b = new B { data: Vec<u8>.with_capacity(1) }; b.data.push(7); b }
fn main() -> u64 {
    let b = make_b();
    let n = borrow_len(b);
    let c = new C { b };
    let o = Some(new B { data: Vec<u8>.with_capacity(1) });
    if o.is_some() { n + c.b.data.len() } else { 0 }
}
AX
"$compiler" --verify-only "$out/owned_moves.ax"
reject immutable "$owner fn main() -> u64 { let b = new B { data: Vec<u8>.with_capacity(1) }; b.data.push(1); 0 }" \
    3 'cannot mutate immutable binding'
reject immutable_self "$owner impl B { fn f(self) { self.data.push(1); } } fn main() -> u64 { 0 }" \
    3 'cannot mutate immutable binding'
reject library_only "$owner fn main() -> u64 { $open b.data.__copy_utf8().len() }" \
    3 'is private to the standard library'
reject element 'struct S { n: u64 } struct B { data: Vec<S> } fn main() -> u64 { 0 }' 2 'only Vec<u8|u64|i64|f64|bool|str>'

# JsonObj (backed by Vec<str> + Map<str, u64>) now compiles, while private helpers stay refused.
cat > "$out/json_obj.ax" <<'AX'
module json_obj
import std_json_value;
fn main() -> u64 { let d = JsonObj.new(); 0 }
AX
"$compiler" --verify-only "$out/json_obj.ax"
reject private_helper 'import std_json_value;
fn main() -> u64 { __json_escape_str("a").len() }' 3 'cannot access private symbol'

echo 'PASS std_json_value from the original sources and Vec<u8> buffer lifetimes'
