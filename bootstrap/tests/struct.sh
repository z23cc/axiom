#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/struct.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-struct.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/records.ax" <<'AX'
module records
struct Record { low: u64, enabled: bool, high: u64 }

fn main() -> u64 uses { Console } {
    let mut source = new Record { high: 4294967333, low: 5, enabled: true };
    let mut copy = source;
    Console.print(source.low, source.enabled, source.high);
    copy.low += copy.high;
    copy.enabled = false;
    source.high = 8;
    Console.print(source.low, source.enabled, source.high);
    Console.print(copy.low, copy.enabled, copy.high);
    if source.enabled && !copy.enabled { return copy.low - 4294967296; }
    0
}
AX

cat > "$out/expected" <<'TRACE'
5 true 4294967333
5 true 8
4294967338 false 4294967333
[Axiom Stage-1 Native] 42
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/records.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" "$out/records.ax" "$out/records.ll"
set -- "$out/records.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/records"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/records" > "$out/actual"
diff -u "$out/expected" "$out/actual"

reject() {
    cat > "$out/$1.ax" <<AX
module $1
struct Pair { ${6:-count: u64, ok: bool} }
fn main() -> u64 { $2 }
AX
    status=0
    "$compiler" "$out/$1.ax" "$out/$1.ll" > "$out/$1.log" 2>&1 || status=$?
    if [ "$status" -ne "$3" ] || [ -e "$out/$1.ll" ] || ! grep -Fq "$4" "$out/$1.log"; then
        printf '%s: expected exit %s, "%s" and no IR, got exit %s\n' "$1" "$3" "$4" "$status" >&2
        cat "$out/$1.log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        case $5 in
            accepted) expected=0 ;;
            'a second field') expected=1 ;;
            *) expected=2 ;;
        esac
        if [ "$status" -ne "$expected" ] || { [ "$5" != accepted ] && ! grep -Fq "$5" "$out/rust"; }; then
            printf '%s: Rust check expected exit %s and "%s", got exit %s\n' "$1" "$expected" "$5" "$status" >&2
            cat "$out/rust" >&2
            exit 1
        fi
    fi
}

reject bad_count 'let r = new Pair { count: true, ok: false }; r.count' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject bad_flag 'let r = new Pair { count: 1, ok: 0 }; r.count' \
    3 'expected bool, found u64' TYPE_MISMATCH
reject bad_update 'let mut r = new Pair { count: 1, ok: true }; r.ok = 0; r.count' \
    3 'expected bool, found u64' TYPE_MISMATCH
reject duplicate 'let r = new Pair { count: 1, ok: false, count: 2 }; r.count' \
    3 'duplicate struct field' DUPLICATE_FIELD
reject missing 'let r = new Pair { count: 1 }; r.count' \
    3 'missing struct field' MISSING_FIELD
reject extra 'let r = new Pair { count: 1, ok: false, extra: 2 }; r.count' \
    3 'has no field' UNKNOWN_FIELD
reject bad_read 'let r = new Pair { count: 1, ok: true }; r.other' \
    3 'has no field' UNKNOWN_FIELD
reject bad_write 'let mut r = new Pair { count: 1, ok: true }; r.other = 2; r.count' \
    3 'has no field' UNKNOWN_FIELD
reject readonly 'let r = new Pair { count: 1, ok: true }; r.count = 2; r.count' \
    3 'cannot mutate immutable binding' MVS_IMMUTABLE_WRITE
reject duplicate_decl '1' 2 'is defined twice' 'a second field' 'count: u64, count: u64'
reject bad_type '1' 2 'only scalars, Tensor, Ptr' accepted 'count: u64, ok: HttpHandler'

echo 'PASS local named structs'
