#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/str-records.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-str-records.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/types" <<'AX'
module replies
struct State { left: u64 }
struct Envelope { reply: Reply }
struct Pending { maybe: Option<Reply> }
struct Reply { state: State, body: str }

fn make(body: str) -> Reply {
    new Reply { body, state: new State { left: 42 } }
}
AX

cat "$out/types" - > "$out/replies.ax" <<'AX'
fn encode() -> Envelope uses { Out } {
    Out.reset();
    Out.str("code=");
    Out.u64(42);
    new Envelope { reply: make(Out.snapshot()) }
}

fn body_of(e: Envelope) -> str { e.reply.body }

fn balance(s: State) -> u64 ensures |r| { r == s.left } { s.left }

fn main() -> u64 uses { Out } {
    let original = encode();
    let mut copy = original;
    let mut changed = copy.reply;
    changed.body = "next";
    copy.reply = changed;
    arena {
        Out.reset();
        Out.str("temp");
        let mut local = make("");
        local.body = Out.snapshot();
        changed.state = new State { left: Str.len(local.body) };
    }
    if changed.state.left != 4 || Str.len(original.reply.body) != 7 { return 0; }
    if !Str.eq_slice(body_of(original), 0, 7, "code=42") { return 0; }
    if !Str.eq_slice(copy.reply.body, 0, 4, "next") { return 0; }
    balance(copy.reply.state)
}
AX

expect() {
    code=$1
    message=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$code" ] || ! grep -Eq "$message" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$*" "$code" "$message" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

if [ -n "${AXIOM:-}" ]; then
    expect 0 ' => 42$' "$AXIOM" run "$out/replies.ax"
fi
expect 0 'PROVEN functions: 1$' "$compiler" --llvm "$out/replies.ax" "$out/replies.ll"
set -- "$out/replies.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/replies"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/replies"

reject() {
    cat "$out/types" - > "$out/$1.ax" <<AX
$2
fn main() -> u64 { 0 }
AX
    if [ -n "${AXIOM:-}" ]; then
        expect "$5" "$6" "$AXIOM" check "$out/$1.ax"
    fi
    expect "$3" "$4" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    test ! -e "$out/$1.ll"
}

escape() {
    reject "$1" "fn leak() uses { Out } { $2 arena { $3 } }" \
        3 'would keep a str' 2 '\[ARENA_ESCAPE_VIOLATION\]'
}

escape field 'let mut r = make("");' 'r.body = Out.snapshot();'
escape record 'let mut r = make("");' 'r = make(Out.snapshot());'
escape nested_field 'let mut e = new Envelope { reply: make("") };' 'e.reply = make(Out.snapshot());'
escape nested 'let mut e = new Envelope { reply: make("") };' 'e = new Envelope { reply: make(Out.snapshot()) };'
escape optional 'let mut p = new Pending { maybe: None };' 'p = new Pending { maybe: Some(make(Out.snapshot())) };'
escape success 'let mut r: Result<Reply, State> = Err(new State { left: 0 });' 'r = Ok(make(Out.snapshot()));'
escape failure 'let mut r: Result<State, Reply> = Ok(new State { left: 0 });' 'r = Err(make(Out.snapshot()));'
reject early 'fn leak() -> Reply uses { Out } { arena { return make(Out.snapshot()); } }' \
    3 "\`return\` inside of \`arena\`" 2 '\[ARENA_ESCAPE_VIOLATION\]'
reject wrong 'fn bad() { let mut r = make(""); r.body = 42; }' \
    3 'expected str, found u64' 2 '\[TYPE_MISMATCH\]'
reject immutable 'fn bad(r: Reply) { r.body = ""; }' \
    3 'cannot mutate immutable binding' 2 '\[MVS_IMMUTABLE_WRITE\]'
reject nested_write 'fn bad() { let mut e = new Envelope { reply: make("") }; e.reply.body = ""; }' \
    2 'unsupported assignment target' 1 'unsupported assignment target'
reject proof_arg 'fn read(e: Envelope) -> u64 ensures |r| { r == e.reply.state.left } { e.reply.state.left }' \
    3 'struct contracts require only u64 fields' 0 'Proven'
reject proof_ret 'fn wrap(s: State) -> Reply ensures |r| { r.state.left == s.left } { new Reply { state: s, body: "" } }' \
    3 'struct contracts require only u64 fields' 0 'Proven'

echo 'PASS str record fields, copies, returns, arena lifetimes and proof limits'
