#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/clock-audit.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-clock-audit.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Isolate the effectful part of workspace_escrow from its table and typestates.
cat > "$out/demo.ax" <<'AX'
module demo
fn release(payout: u64, fee: u64) -> u64 uses { Clock, AuditLog, Console } {
    let ts = Clock.unix_seconds();
    let id = AuditLog.record(payout, fee, ts);
    Console.print(ts);
    id
}
fn observe(n: u64) -> u64 uses { Console } {
    Console.print(n);
    n
}
fn main() -> u64 uses { Clock, AuditLog, Console } {
    let first = release(9750, 250);
    let second = AuditLog.record(observe(9750), observe(250), observe(first));
    Console.print(first, second);
    AuditLog.record(first, second)
}
AX

# Only the program prints. Check argument order and receipts across call sites.
cat > "$out/expected" <<'TRACE'
9750
250
1
1 2
[Axiom Stage-1 Native] 3
TRACE

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        echo "$*: expected exit $expected and '$pattern', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

reject() {
    printf 'module demo\n%s\n' "$5" > "$out/$1.ax"
    if [ -n "${AXIOM:-}" ]; then
        expect 2 "$4" "$AXIOM" check "$out/$1.ax"
    fi
    expect "$2" "$3" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    if [ -e "$out/$1.ll" ]; then
        echo "$1: unexpected IR after rejection" >&2
        exit 1
    fi
    if [ "$2" -eq 5 ]; then
        expect 5 "$3" "$compiler" --verify-only "$out/$1.ax"
    fi
}

if [ -n "${AXIOM:-}" ]; then
    expect 0 'Tier 0 Safety .*PASSED' "$AXIOM" check "$out/demo.ax"
    expect 0 'audit_entries=3\] => 3$' "$AXIOM" run "$out/demo.ax"
    # The interpreter uses its own clock. Compare only the deterministic trace.
    sed '1d; $s/^.* => /[Axiom Stage-1 Native] /' "$out/log" > "$out/rust"
    diff -u "$out/expected" "$out/rust"
fi

"$compiler" --llvm "$out/demo.ax" "$out/demo.ll"
grep -Fq 'call i64 @axiom_clock_now()' "$out/demo.ll"
grep -Fq 'call i64 @__axiom_audit_next()' "$out/demo.ll"
set -- "$out/demo.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c runtime/ax_hal.c runtime/ax_net.c -o "$out/demo"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
before=$(date +%s)
"$out/demo" > "$out/actual"
after=$(date +%s)
if ! awk -v lo="$before" -v hi="$after" 'NR == 1 { ok = /^[0-9]+$/ && $1 >= lo && $1 <= hi } END { exit !ok }' "$out/actual"; then
    echo "expected Clock.unix_seconds() in [$before, $after]" >&2
    cat "$out/actual" >&2
    exit 1
fi
sed '1d' "$out/actual" > "$out/trace"
diff -u "$out/expected" "$out/trace"

reject no_clock 3 'needs an effect' UNDECLARED_EFFECT \
    'fn main() -> u64 uses { AuditLog } { Clock.unix_seconds() }'
reject no_audit 3 'needs an effect' UNDECLARED_EFFECT \
    'fn main() -> u64 uses { Clock } { AuditLog.record(9750, 250, Clock.unix_seconds()) }'
for effect in Clock AuditLog; do
    reject "caller_$effect" 3 'needs an effect' UNDECLARED_EFFECT \
        "fn note() -> u64 uses { Clock, AuditLog } { AuditLog.record(9750, 250, Clock.unix_seconds()) }
fn main() -> u64 uses { $effect } { note() }"
done
reject arity 3 'argument|parameter' ARG_COUNT_MISMATCH \
    'fn main() -> u64 uses { Clock } { Clock.unix_seconds(1) }'
reject bad_clock 3 'method|Clock' UNKNOWN_METHOD \
    'fn main() -> u64 uses { Clock } { Clock.missing() }'
reject bad_audit 3 'method|AuditLog' UNKNOWN_METHOD \
    'fn main() -> u64 uses { AuditLog } { AuditLog.missing(1) }'
reject secret 3 'AuditLog.record|Secret' INFO_FLOW_SECRET_LEAK \
    'fn note(s: Secret<owner, u64>) -> u64 uses { AuditLog } { AuditLog.record(9750, s, 250) }
fn main() -> u64 { 0 }'

# Replacing either operation by any constant would falsely prove equality.
reject clock_proof 5 "UNPROVEN \`same\`" 'Needs Tier 2 Sim' \
    'fn same() -> bool uses { Clock } ensures |r| { r } { Clock.unix_seconds() == Clock.unix_seconds() }
fn main() -> u64 { 0 }'
reject audit_proof 5 "UNPROVEN \`same\`" 'Needs Tier 2 Sim' \
    'fn same() -> bool uses { AuditLog } ensures |r| { r } { AuditLog.record(1, 2, 3) == AuditLog.record(1, 2, 3) }
fn main() -> u64 { 0 }'

echo 'PASS Clock.unix_seconds and AuditLog.record effects, native execution and proof rejection'
