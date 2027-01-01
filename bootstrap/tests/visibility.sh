#!/bin/sh
# Run from the repository root. Set AXIOM for the Rust reference checks.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/visibility.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-visibility.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/store.ax" <<'AX'
pure module store
struct Hidden { n: u64 }
enum Internal { First, Second }
fn initial_value() -> u64 { 40 }

pub struct Entry { pub count: u64, value: u64 }
pub struct Envelope { pub entry: Entry }
pub enum Status { Empty, Ready }
pub fn make() -> Entry {
    let mut e = new Entry { value: 0, count: 1 };
    e.value = initial_value();
    e
}
pub fn read(e: Entry) -> u64 { e.value }

impl Entry {
    fn secret(self) -> u64 { self.value }
    fn origin() -> u64 { 0 }
    pub fn total(self) -> u64 { self.secret() + self.count + Entry.origin() }
    pub fn add(mut self, n: u64) { self.value += n; }
}
AX

cat > "$out/plain.ax" <<'AX'
module plain
pub struct Extra { pub n: u64 }
pub fn extra() -> Extra { new Extra { n: 2 } }
AX

cat > "$out/demo.ax" <<'AX'
module demo
import store;
import plain;
fn score(s: Status, e: Entry) -> u64 {
    match s { Status.Empty => 0, Status.Ready => read(e) + e.count }
}
pub fn main() -> u64 {
    let delta: Extra = extra();
    let mut e = make();
    e.count = delta.n;
    let box = new Envelope { entry: e };
    e.add(8);
    if e.total() != 50 { return 0; }
    score(Status.Ready, box.entry)
}
AX

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/demo.ax" > "$out/rust"
    grep -q ' => 42$' "$out/rust"
fi
"$compiler" --llvm "$out/demo.ax" "$out/demo.ll"
set -- "$out/demo.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/demo"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/demo" > "$out/actual"
grep -Fqx '[Axiom Stage-1 Native] 42' "$out/actual"

reject() {
    printf 'module demo\nimport store;\n%s\n' "$2" > "$out/demo.ax"
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/demo.ax" > "$out/log" 2>&1 || status=$?
        if [ "$status" -ne 2 ] || ! grep -Fq "[$3]" "$out/log"; then
            echo "$1: expected Rust $3, got exit $status" >&2
            cat "$out/log" >&2
            exit 1
        fi
    fi
    status=0
    "$compiler" --llvm "$out/demo.ax" "$out/rejected.ll" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$4" ] || [ -e "$out/rejected.ll" ] || ! grep -Fq "$5" "$out/log"; then
        echo "$1: expected exit $4, '$5' and no IR, got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

reject read 'fn main() -> u64 { let e = make(); e.value }' \
    PRIVATE_FIELD_ACCESS 3 'cannot access private field'
reject write 'fn main() -> u64 { let mut e = make(); e.value = 42; e.count }' \
    PRIVATE_FIELD_ACCESS 3 'cannot access private field'
reject nested 'fn main() -> u64 { let b = new Envelope { entry: make() }; b.entry.value }' \
    PRIVATE_FIELD_ACCESS 3 'cannot access private field'
reject construct 'fn main() -> u64 { let e = new Entry { count: 1, value: 42 }; e.count }' \
    PRIVATE_FIELD_ACCESS 3 'cannot construct struct'
reject omitted 'fn main() -> u64 { let e = new Entry { count: 1 }; e.count }' \
    PRIVATE_FIELD_ACCESS 3 'cannot construct struct'
reject method 'fn main() -> u64 { let e = make(); e.secret() }' \
    PRIVATE_SYMBOL_ACCESS 3 'cannot call private method'
reject static_method 'fn main() -> u64 { Entry.origin() }' \
    PRIVATE_SYMBOL_ACCESS 3 'cannot call private method'
reject hidden_fn 'fn main() -> u64 { initial_value() }' \
    PRIVATE_SYMBOL_ACCESS 3 'cannot access private symbol'
reject hidden_enum 'fn main() -> u64 { let s = Internal.First; 0 }' \
    PRIVATE_SYMBOL_ACCESS 3 'cannot access private symbol'
reject hidden_type 'fn get(h: Hidden) -> u64 { h.n }
fn main() -> u64 { 0 }' PRIVATE_SYMBOL_ACCESS 2 'cannot access private symbol'

# `pub` exports each kind of item. The others are private, also in a module without any `pub`.
exports() {
    printf 'module lib\n%s %s\n%s\n' "$1" "$2" 'fn hidden() -> u64 { 1 }' > "$out/lib.ax"
    printf 'module use\nimport lib;\n%s\n' "$3" > "$out/use.ax"
    status=0
    "$compiler" --llvm "$out/use.ax" "$out/use.ll" > "$out/log" 2>&1 || status=$?
    if [ "$((status > 0))" -ne "$4" ] || ! grep -Fq "$5" "$out/log"; then
        echo "$1 $2: expected '$5', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
    # Stage-0 knows no methods of a u64.
    if [ -n "${AXIOM:-}" ] && [ "$name" != Z ]; then
        status=0
        "$AXIOM" check "$out/use.ax" > "$out/log" 2>&1 || status=$?
        if [ "$((status > 0))" -ne "$4" ]; then
            echo "$1 $2: Rust has exit $status" >&2
            exit 1
        fi
    fi
}
while IFS='|' read -r item name use; do
    exports pub "$item" "$use" 0 OK
    exports pub "$item" 'fn main() -> u64 { hidden() }' 1 'private symbol `hidden`'
    exports 'pub fn other() -> u64 { 1 }' "$item" "$use" 1 "private symbol \`$name\`"
    exports '' "$item" "$use" 1 "private symbol \`$name\`"
done <<'EOF'
fn f() -> u64 { 1 }|f|fn main() -> u64 { f() }
table T { a: u64 }|T|fn main() -> u64 uses { T } { T.len() }
@server durable table T { a: u64 }|T|@server fn g() -> u64 uses { T } { T.len() } fn main() -> u64 { 0 }
struct P { pub n: u64 }|P|fn main() -> u64 { let p = new P { n: 1 }; p.n }
enum E { A, B }|E|fn main() -> u64 { let e = E.A; 0 }
typestate W { A { n: u64 }, B { n: u64 } }|W|fn g(take w: W<A>) -> W<B> { new W.B { n: w.n } } fn main() -> u64 { 0 }
trait Z { fn b(self) -> u64; }|Z|impl Z for u64 { fn b(self) -> u64 { 1 } } fn main() -> u64 { 0 }
extern fn ext(x: u64) -> u64;|ext|fn main() -> u64 uses { Ffi } { sanitize(ext(1)) }
EOF
# A column or a field of a variant can have a `pub`, which changes nothing.
name=T
for column in 'a: u64' 'pub a: u64'; do
    exports pub "table T { $column }" 'fn main() -> u64 uses { T } { T.sum(a) }' 0 OK
    exports '' "table T { $column }" 'fn main() -> u64 uses { T } { T.sum(a) }' 1 'private symbol `T`'
    exports pub "typestate T { A { $column }, B { a: u64 } }" 'fn g(take t: T<A>) -> T<B> { new T.B { a: t.a } } fn main() -> u64 { 0 }' 0 OK
done
# The methods of a trait are as visible as the trait, whatever stands before them.
name=Z
private='cannot call private method `b`'
for impl in 'impl Z for u64 { fn b(self) -> u64 { self * 2 } }' 'impl lib::Z for u64 { pub fn b(self) -> u64 { self * 2 } }'; do
    lib="trait Z { fn b(self) -> u64; } $impl
pub fn inside(x: u64) -> u64 { x.b() }"
    call='fn main() -> u64 { let x: u64 = 4; x.b() }'
    exports pub "$lib" "$call" 0 OK
    exports '' "$lib" "$call" 1 "$private"
    exports '' "$lib" 'fn main() -> u64 { inside(4) }' 0 OK
done
exports '' 'trait Z { fn b(self) -> u64; } impl Z for u64 { fn b(self) -> u64 { 1 } }' \
    'trait Z { fn c(self) -> u64; } impl Z for u64 { fn c(self) -> u64 { 1 } } fn main() -> u64 { let x: u64 = 4; x.c() }' 0 OK

echo 'PASS module exports, private struct fields and methods'
