#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/ffi-types.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
example=examples/systems/zero_trust_ffi.ax
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-ffi-types.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Check the direct effects and the caller's obligations independently.
for fn in audited_abs main; do
    sed "/^fn $fn(/,/^}/s/Ffi, AuditLog/AuditLog/" "$example" > "$out/${fn}_no_ffi.ax"
    sed "/^fn $fn(/,/^}/s/Ffi, AuditLog/Ffi/" "$example" > "$out/${fn}_no_audit.ax"
done

# sanitize(raw) releases its result only. The original binding stays tainted.
sed 's/record(clean)/record(raw)/' "$example" > "$out/raw_log.ax"
sed 's/record(clean)/record(labs(x))/' "$example" > "$out/direct_log.ax"
sed 's/^    clean$/    raw/' "$example" > "$out/raw_return.ax"
sed 's/let raw =/let raw: i64 =/' "$example" > "$out/raw_type.ax"
sed 's/let clean =/let clean: u64 =/' "$example" > "$out/clean_type.ax"

reject() {
    name=$1
    status=0
    if [ "$mode" = rust ]; then
        expected=2
        diagnostic="[$2]"
        "$AXIOM" check "$out/$name.ax" > "$out/log" 2>&1 || status=$?
    else
        expected=3
        diagnostic=$3
        "$compiler" --llvm "$out/$name.ax" "$out/$name.ll" > "$out/log" 2>&1 || status=$?
    fi
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log" || [ -e "$out/$name.ll" ]; then
        printf '%s %s: expected exit %s, "%s" and no IR, got exit %s\n' \
            "$mode" "$name" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

rejections() {
    mode=$1
    for fn in audited_abs main; do
        reject "${fn}_no_ffi" UNDECLARED_EFFECT 'needs an effect'
        reject "${fn}_no_audit" UNDECLARED_EFFECT 'needs an effect'
    done
    reject raw_log INFO_FLOW_TAINTED_SINK 'Tainted'
    reject direct_log INFO_FLOW_TAINTED_SINK 'Tainted'
    reject raw_return RETURN_TYPE_MISMATCH 'expected i64, found Tainted<i64>'
    reject raw_type TYPE_MISMATCH 'expected i64, found Tainted<i64>'
    reject clean_type TYPE_MISMATCH 'expected u64, found i64'
}

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" build "$example" --target native -o "$out/rust"
    "$out/rust" > "$out/reference"
    echo '[Axiom Native] 42' > "$out/expected"
    diff -u "$out/expected" "$out/reference"
    rejections rust
fi

"$compiler" --llvm "$example" "$out/ffi.ll"
sed -n '/^define i64 @s1_fn_audited_abs(/,/^}/p' "$out/ffi.ll" > "$out/function"
for call in 'call i64 @labs(i64 ' 'call i64 @__axiom_audit_next()'; do
    if ! grep -Fq "$call" "$out/function"; then
        echo "audited_abs: missing $call in LLVM IR" >&2
        cat "$out/function" >&2
        exit 1
    fi
done

set -- "$out/ffi.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/ffi"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/ffi" > "$out/actual"
echo '[Axiom Stage-1 Native] 42' > "$out/expected"
diff -u "$out/expected" "$out/actual"
rejections bootstrap

echo 'PASS zero-trust FFI effects, tainted returns, explicit sanitize and LLVM execution'
