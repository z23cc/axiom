"""Measure stage-1 LLVM emission on examples accepted by Axiom check.

    python3 bench/selfhost/baseline.py target/debug/axiom target/tmp/selfhost-stage1 > coverage.json

Pass the main compiler and the binary built from bootstrap/axiomc_self.ax.
Only non-archive examples with a main function are scanned. The JSON report
measures compile coverage only, without linking or running the emitted IR.
Exit 1 on unexpected failures or loss of any of the 20 checked or 3 emitted
examples below. Additional successes are allowed.
"""

import argparse
import json
import re
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAIN = re.compile(r"^\s*(?:pub\s+)?fn\s+main\s*\(", re.MULTILINE)
EMITTED = {
    "examples/pure_core.ax",
    "examples/bootstrap/bootstrap_target.ax",
    "examples/bootstrap_multifile/app_main.ax",
    "examples/systems/soa_perf_bench.ax",
}
CHECKED = EMITTED | {
    "examples/billing/billing_fullstack.ax",
    "examples/billing/billing_proven.ax",
    "examples/ledger/edge.ax",
    "examples/ledger/native.ax",
    "examples/ledger/replay.ax",
    "examples/proof_views.ax",
    "examples/quantifiers/queries.ax",
    "examples/reactor/echo.ax",
    "examples/resp_kv/server.ax",
    "examples/systems/gpu_custom_shader.ax",
    "examples/systems/silicon_10m_gpu.ax",
    "examples/systems/zero_trust_ffi.ax",
    "examples/typestate/ticket.ax",
    "examples/typestate/transaction.ax",
    "examples/verification/inductive_loop_proof.ax",
    "examples/workspace_escrow/escrow.ax",
}


def invoke(*args):
    return subprocess.run(
        args, cwd=ROOT, capture_output=True, text=True, timeout=20, check=False
    )


def measure(axiom, stage1, source, output):
    row = {"path": source, "stage": "check", "status": "unexpected_failure"}
    try:
        check = invoke(axiom, "check", source, "--no-cache", "--json")
        row["exit_code"] = check.returncode
        info = json.loads(check.stdout)
        status = info.get("status") if isinstance(info, dict) else None
        row["check_status"] = status
        if check.returncode:
            if (check.returncode == 1 and status == "FRONTEND_ERROR") or (
                check.returncode == 2
                and status in ("TIER0_ERROR", "PROOF_FAILED", "FALLBACK_SIM")
            ):
                row["status"] = "check_rejected"
            else:
                row["detail"] = check.stderr.strip() or "unexpected check exit"
            return row
        if status not in ("OK", "HAS_HOLES", "FALLBACK_SIM"):
            row["detail"] = "unexpected check status"
            return row

        row.update(stage="selfhost", exit_code=None)
        result = invoke(stage1, source, output)
        row["exit_code"] = result.returncode
        message = result.stdout.strip()
        if result.returncode == 0:
            if output.is_file() and output.stat().st_size:
                row["status"] = "success"
            else:
                row["detail"] = "missing or empty LLVM output"
        elif (
            result.returncode in (1, 2, 3, 5, 6)
            and re.fullmatch(r"\[axiomc-self\] error: [^\n]*:\d+:\d+: .+", message)
            and not output.exists()
        ):
            row.update(status="selfhost_rejected", detail=message)
        else:
            row["detail"] = (
                result.stderr.strip() or message or "unexpected selfhost exit"
            )
    except subprocess.TimeoutExpired as error:
        row["detail"] = f"timeout after {error.timeout}s"
    except (OSError, ValueError) as error:
        row["detail"] = str(error)
    return row


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("axiom", type=Path)
    parser.add_argument("stage1", type=Path)
    args = parser.parse_args()
    axiom, stage1 = args.axiom.resolve(), args.stage1.resolve()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        for path in sorted((ROOT / "examples").rglob("*.ax")):
            source = path.relative_to(ROOT)
            if "archive" in source.parts or not MAIN.search(
                path.read_text(encoding="utf-8")
            ):
                continue
            rows.append(
                measure(axiom, stage1, source.as_posix(), Path(tmp) / f"{len(rows)}.ll")
            )

    checked = {r["path"] for r in rows if r["stage"] == "selfhost"}
    emitted = {r["path"] for r in rows if r["status"] == "success"}
    regressions = {
        "check": sorted(CHECKED - checked),
        "selfhost": sorted(EMITTED - emitted),
    }
    counts = {"scanned": len(rows), "check_accepted": len(checked)}
    for status in (
        "check_rejected",
        "selfhost_rejected",
        "unexpected_failure",
        "success",
    ):
        counts[status] = sum(r["status"] == status for r in rows)
    report = {"counts": counts, "regressions": regressions, "examples": rows}
    print(json.dumps(report, indent=2))
    return int(bool(counts["unexpected_failure"] or any(regressions.values())))


if __name__ == "__main__":
    raise SystemExit(main())
