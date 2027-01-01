#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/inherent.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-inherent.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/types" <<'AX'
module builder

struct JsonBuilder { fields: str, count: u64 }

fn quote(s: str) -> str { Str.concat("\"", Str.concat(s, "\"")) }

impl JsonBuilder {
    fn new() -> JsonBuilder { new JsonBuilder { fields: "", count: 0 } }

    fn add_raw(mut self, key: str, value: str) -> unit {
        let mut prefix = self.fields;
        if Str.len(prefix) != 0 { prefix = Str.concat(prefix, ","); }
        let field = Str.concat(quote(key), Str.concat(":", value));
        self.fields = Str.concat(prefix, field);
        self.count = self.count + 1;
    }

    fn add_str(mut self, key: str, value: str) -> unit {
        self.add_raw(key, quote(value));
    }

    fn pair(mut self, value: str) -> unit {
        self.add_str("name", value);
        self.add_raw("active", "true");
    }

    fn finish(self) -> str {
        Str.concat("{", Str.concat(self.fields, "}"))
    }
}
AX

cat "$out/types" - > "$out/builder.ax" <<'AX'
struct Counter { n: u64 }
impl Counter {
    fn new(n: u64) -> Counter { new Counter { n: n } }
    fn finish(self) -> u64 { self.n }
}

fn main() -> u64 uses { Console } {
    let mut b = JsonBuilder.new();
    Console.print(b.finish(), b.count);
    b.pair("Ada");
    let snapshot = b;
    b.add_raw("id", "42");
    Console.print(snapshot.finish(), snapshot.count);
    Console.print(b.finish(), b.count);
    arena {
        let mut local = JsonBuilder.new();
        local.add_str("temp", "ok");
        Console.print(local.finish(), local.count);
    }
    let answer = Counter.new(39 + b.count);
    answer.finish()
}
AX

# Both fields must survive nested mut self calls without changing the saved copy.
cat > "$out/expected" <<'TRACE'
{} 0
{"name":"Ada","active":true} 2
{"name":"Ada","active":true,"id":42} 3
{"temp":"ok"} 1
[Axiom Stage-1 Native] 42
TRACE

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

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/builder.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

expect 0 'VERIFY OK' "$compiler" --verify-only "$out/builder.ax"
"$compiler" --llvm "$out/builder.ax" "$out/builder.ll"
set -- "$out/builder.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/builder"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O2 -Wno-override-module "$@"
"$out/builder" > "$out/actual"
diff -u "$out/expected" "$out/actual"

reject() {
    cat "$out/types" - > "$out/$1.ax" <<AX
$2
fn main() -> u64 { 0 }
AX
    if [ -n "${AXIOM:-}" ]; then
        expect "$5" "$6" "$AXIOM" check "$out/$1.ax"
    fi
    expect "$3" "$4" "$compiler" --verify-only "$out/$1.ax"
    expect "$3" "$4" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    test ! -e "$out/$1.ll"
}

reject immutable 'fn bad() { let b = JsonBuilder.new(); b.pair("Ada"); }' \
    3 'cannot mutate immutable binding' 2 '[IMMUTABLE_MUTATION]'
reject immutable_self 'impl JsonBuilder { fn bad(self) -> unit { self.add_raw("id", "42"); } }' \
    3 'cannot mutate immutable binding' 2 '[IMMUTABLE_MUTATION]'
reject assign_self 'impl JsonBuilder { fn bad(self) -> unit { self.fields = "x"; } }' \
    3 'cannot mutate immutable binding' 2 '[MVS_IMMUTABLE_WRITE]'

reject duplicate 'impl JsonBuilder { fn finish(self) -> str { "" } }' \
    3 'is defined twice' 2 '[DUPLICATE_METHOD]'
reject duplicate_mixed 'impl JsonBuilder { fn finish() -> str { "" } }' \
    3 'is defined twice' 2 '[DUPLICATE_METHOD]'
reject instance 'fn bad() -> str { JsonBuilder.finish() }' \
    3 'receiver' 2 '[UNKNOWN_RECEIVER]'
reject static_call 'fn bad() -> JsonBuilder { let b = JsonBuilder.new(); b.new() }' \
    3 'receiver' 2 '[STATIC_METHOD_ON_INSTANCE]'
reject arg_count 'fn bad() { let mut b = JsonBuilder.new(); b.add_raw("id"); }' \
    3 'another number of arguments' 2 '[ARG_COUNT_MISMATCH]'
reject arg_type 'fn bad() { let mut b = JsonBuilder.new(); b.add_raw("id", 42); }' \
    3 'expected str, found u64' 2 '[TYPE_MISMATCH]'
reject wrong_return 'impl JsonBuilder { fn bad(self) -> unit { self.count } }' \
    3 'expected no value, found u64' 2 '[RETURN_TYPE_MISMATCH]'

# Only a builder created inside the current arena can retain its strings.
reject escape_mut 'fn leak() { let mut b = JsonBuilder.new(); arena { b.add_raw("id", "42"); } }' \
    3 'would keep a str' 2 '[ARENA_ESCAPE_VIOLATION]'
reject escape_nested 'fn leak() { let mut b = JsonBuilder.new(); arena { b.pair("Ada"); } }' \
    3 'would keep a str' 2 '[ARENA_ESCAPE_VIOLATION]'
reject escape_local 'fn leak() { arena { let mut b = JsonBuilder.new(); arena { b.add_str("k", "v"); } } }' \
    3 'would keep a str' 2 '[ARENA_ESCAPE_VIOLATION]'
reject escape_str 'fn leak() -> str { let b = JsonBuilder.new(); let mut s = ""; arena { s = b.finish(); } s }' \
    3 'would keep a str' 2 '[ARENA_ESCAPE_VIOLATION]'

# The prover has no model of a call that changes its receiver.
reject caller_proof 'fn f() -> u64 ensures |r| { r == 0 } { let mut b = JsonBuilder.new(); b.pair("Ada"); b.count }' \
    5 'UNPROVEN `f`' 2 'Needs Tier 2 Sim'
reject contract 'impl JsonBuilder { fn size(self) -> u64 ensures |r| { r == self.count } { self.count } }' \
    2 'contracts on inherent methods' 1 "expected '{', found Ensures"

echo 'PASS inherent constructors, nested receiver updates, method lookup and arena lifetimes'
