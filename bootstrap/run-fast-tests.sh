#!/bin/sh
# Fast parallel test driver for Axiom's 65+ native test suites.
# Runs independent suites concurrently across CPU cores while preserving exact
# per-suite exit codes and printing failing logs clearly.
set -eu
cd "$(dirname "$0")/.."

compiler="${1:-$PWD/target/bootstrap/axiomc-native}"
case "$compiler" in /*) ;; *) compiler="$PWD/$compiler" ;; esac
if [ ! -x "$compiler" ]; then
    echo "Usage: sh bootstrap/run-fast-tests.sh [ABS_COMPILER] [JOBS]" >&2
    exit 2
fi

jobs="${2:-}"
if [ -z "$jobs" ]; then
    if command -v sysctl >/dev/null 2>&1; then
        jobs=$(sysctl -n hw.ncpu 2>/dev/null || echo 4)
    elif command -v nproc >/dev/null 2>&1; then
        jobs=$(nproc 2>/dev/null || echo 4)
    else
        jobs=4
    fi
fi

python3 - "$compiler" "$jobs" <<'PY'
import concurrent.futures, os, subprocess, sys, time

compiler = sys.argv[1]
jobs = max(1, int(sys.argv[2]))

SUITES = [
    "numbers",
    "pure", "ensures", "condition", "match", "invariants", "vec-param", "signed",
    "bulk", "struct", "enum", "literal-drop", "gpu-apply", "record-args",
    "vec-view", "generic", "nested-records", "if-values", "quantifiers", "ticket",
    "transaction", "callback", "filled", "labels", "module-path", "module-places",
    "loop-exit", "option-record", "record-proof", "ffi-types", "clock-audit",
    "state-fields", "escrow-server", "escrow-proof", "local-pre", "signed-proof",
    "arith-proof", "result-record", "u64-limits", "limits", "assert", "io-text",
    "ledger-proof", "str-methods", "text", "elements", "moves", "str-records",
    "enum-result", "visibility", "inherent", "json-value", "frontend", "vecmove",
    "ffi", "billing", "containers", "loops", "proof-mix", "echo", "resp", "names",
    "old-syntax", "ownership", "threads", "hw_crypto", "mir_opt",
    "backtrace", "tls13_live", "wasm_vec", "post_text_substrate",
]

t0 = time.perf_counter()

def run_suite(name):
    ts = time.perf_counter()
    cmd = ["sh", f"bootstrap/tests/{name}.sh"] if name == "numbers" else ["sh", f"bootstrap/tests/{name}.sh", compiler]
    r = subprocess.run(cmd, capture_output=True, text=True)
    return name, r.returncode, time.perf_counter() - ts, r.stdout, r.stderr

failed = []
with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as ex:
    futs = [ex.submit(run_suite, s) for s in SUITES]
    for f in concurrent.futures.as_completed(futs):
        name, rc, dt, out, err = f.result()
        if rc != 0:
            failed.append((name, rc, out, err))
            print(f"FAIL {name} ({dt:.2f}s, exit {rc})", flush=True)
        else:
            last = out.strip().splitlines()[-1] if out.strip() else "OK"
            print(f"PASS {name:16s} ({dt:5.2f}s) {last[:72]}", flush=True)

total = time.perf_counter() - t0
print(f"\nParallel test run ({jobs} workers): {len(SUITES) - len(failed)}/{len(SUITES)} suites passed in {total:.2f}s.")
if failed:
    for name, rc, out, err in failed:
        print(f"\n=== FAILURE LOG: {name} (exit {rc}) ===")
        print(out)
        print(err)
    sys.exit(1)
PY
