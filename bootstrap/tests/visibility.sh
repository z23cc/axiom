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

pub struct Entry { count: u64, priv value: u64 }
pub struct Envelope { pub entry: Entry }
pub enum Status { Empty, Ready }
pub fn make() -> Entry {
    let mut e = new Entry { value: 0, count: 1 };
    e.value = initial_value();
    e
}
pub fn read(e: Entry) -> u64 { e.value }

// Methods are public unless marked `priv`, even in a module with exports.
impl Entry {
    priv fn secret(self) -> u64 { self.value }
    priv fn origin() -> u64 { 0 }
    fn total(self) -> u64 { self.secret() + self.count + Entry.origin() }
    pub fn add(mut self, n: u64) -> unit { self.value = self.value + n; }
}
AX

# A module without pub items retains its implicit exports.
cat > "$out/plain.ax" <<'AX'
module plain
struct Extra { n: u64 }
fn extra() -> Extra { new Extra { n: 2 } }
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

echo 'PASS module exports, private struct fields and methods'
