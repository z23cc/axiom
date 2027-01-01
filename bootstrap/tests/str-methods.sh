#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo "usage: $0 ABS_COMPILER" >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-str-methods.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n' "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

cat > "$out/value.ax" <<'AX'
pure module value
fn member(key: str, value: str) -> str {
    let head = f"{{\"{key}\":";
    f"{head}{value}}}"
}
fn inner(s: str) -> str { s.slice(1, s.len() - 1) }
fn main() -> u64 {
    let doc = member("ok", "true");
    if doc != "{\"ok\":true}" || doc == "{\"OK\":true}" { return 1; }
    if inner(doc.slice(1, 5)) != "ok" { return 2; }
    if "abc".slice(1, U64.MAX) != "bc" { return 3; }
    if "abc".slice(U64.MAX, U64.MAX) != "" { return 4; }
    if "abc".slice(2, 1) != "".slice(0, 0) { return 5; }
    let first = "é".slice(0, 1);
    let last = "é".slice(1, 2);
    if first.len() != 1 || last.byte_at_or(0, 0) != 169 || f"{first}{last}" != "é" { return 6; }
    if "18446744073709551615".parse_u64().unwrap_or(0) != U64.MAX || "18446744073709551616".parse_u64().unwrap_or(0) != 0 { return 7; }
    if "-7".parse_u64().unwrap_or(0) != 0 || "12x".parse_u64().unwrap_or(0) != 0 || "".parse_u64().unwrap_or(0) != 0 { return 8; }
    let mut n: u64 = 0;
    arena {
        let text = inner(f"[\t+00{42}\r\n]");
        arena {
            if doc.slice(6, 10) == "true" {
                n = f"{text} ".parse_u64().unwrap_or(0);
            }
        }
    }
    if doc != member("ok", "true") { return 9; }
    n
}
AX

if [ -n "${AXIOM:-}" ]; then
    expect 0 '=> 42$' "$AXIOM" run "$out/value.ax"
fi
expect 0 'VERIFY OK' "$compiler" --verify-only "$out/value.ax"
"$compiler" --llvm "$out/value.ax" "$out/value.ll"
# An i8 declaration for eq can appear to work on hosts that return booleans in a register.
for signature in 'i64 @axiom_str_eq(ptr, ptr)' 'i64 @axiom_str_parse_u64(ptr, ptr)' \
                 'ptr @axiom_str_concat(ptr, ptr)' 'ptr @axiom_str_slice(ptr, i64, i64)'; do
    grep -Fxq "declare $signature" "$out/value.ll"
    grep -Fq "call ${signature%%(*}(" "$out/value.ll"
done
set -- "$out/value.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/value"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O2 -Wno-override-module "$@"
expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/value"

reject() {
    printf 'module sample\n%s\n' "$1" > "$out/bad.ax"
    if [ -n "${AXIOM:-}" ] && [ -n "$2" ]; then
        expect 2 "$2" "$AXIOM" check "$out/bad.ax"
    fi
    expect "$3" "$4" "$compiler" --verify-only "$out/bad.ax"
    expect "$3" "$4" "$compiler" --llvm "$out/bad.ax" "$out/bad.ll"
    test ! -e "$out/bad.ll"
}

reject 'fn main() -> u64 { let x = "x" == 1; 0 }' TYPE_MISMATCH 3 'expected str, found u64'
reject 'fn main() -> u64 { "x".slice(false, 1).len() }' TYPE_MISMATCH 3 'expected u64, found bool'
reject 'fn main() -> u64 { "x".slice(-1, 1).len() }' TYPE_MISMATCH 3 'expected u64, found i64'
reject 'fn main() -> u64 { "x".slice(0, "y").len() }' TYPE_MISMATCH 3 'expected u64, found str'
reject 'fn main() -> u64 { "x".slice(0).len() }' ARG_COUNT_MISMATCH 3 'another number of arguments'

reject 'fn main() -> u64 { let mut s = ""; arena { let t = "[42]".slice(1, 3); s = t; } s.parse_u64().unwrap_or(0) }' \
    ARENA_ESCAPE_VIOLATION 3 "would keep a str from an \`arena\`"
reject 'fn make() -> str { f"4{2}" }
fn main() -> u64 { let mut s = ""; arena { s = make(); } s.parse_u64().unwrap_or(0) }' \
    ARENA_ESCAPE_VIOLATION 3 "would keep a str from an \`arena\`"
reject 'fn make() -> str { arena { return f"4{2}"; } }
fn main() -> u64 { make().parse_u64().unwrap_or(0) }' ARENA_ESCAPE_VIOLATION 3 "\`return\` inside of \`arena\`"

# The bootstrap prover has no string model, even for a true contract.
reject 'fn main() -> u64 ensures |r| { r == 42 } { "42".parse_u64().unwrap_or(0) }' '' 5 "UNPROVEN \`main\`"
reject 'fn f(s: str) -> bool ensures |r| { r == (s == s) } { true }
fn main() -> u64 { 0 }' '' 5 "UNPROVEN \`f\`"

echo 'PASS Str methods, unsigned conversion, byte slices, arena lifetimes and proof refusals'
