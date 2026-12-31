"""Compare scalar session patch latency after checking every candidate cold."""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path
from statistics import median

from session_incremental import expect
from session_patterns import sample


def workload(count, edits):
    prefix = "module app\n" + "".join(
        f"fn quote{i}(x: u64) -> u64 {{ (x + {i}) * 3 + x }}\n" for i in range(count)
    )
    cases = []
    for i in range(1, edits + 1):
        cases.append((f"{{ (n + {i}) * 3 + true }}", False))
        cases.append((f"{{ (n + {i}) * 3 + n }}", True))
    return prefix + "fn total(n: u64) -> u64 ", cases


def cold_check(binaries, prefix, cases):
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / "app.ax"
        for body, valid in [("{ n }", True), *cases]:
            path.write_text(prefix + body + "\n", encoding="utf-8")
            baseline = None
            for binary in binaries:
                run = subprocess.run(
                    [binary, "check", path, "--json", "--no-cache"],
                    stdout=subprocess.PIPE,
                    check=False,
                    timeout=120,
                )
                report = json.loads(run.stdout)
                expect(report, status="OK" if valid else "TIER0_ERROR")
                errors = [
                    (d["symbol"], d["code"])
                    for d in report["tier0_diagnostics"]
                    if d["severity"] == "ERROR"
                ]
                if run.returncode != (0 if valid else 2) or errors != (
                    [] if valid else [("total", "TYPE_MISMATCH")]
                ):
                    raise RuntimeError(
                        f"unexpected cold check for {binary} {body}: {errors}"
                    )
                if baseline is not None and report != baseline:
                    raise RuntimeError(f"different cold reports for {body}")
                baseline = report


def child_cpu_ms():
    import resource

    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return 1000 * (usage.ru_utime + usage.ru_stime)


def compare(binaries, count, edits, rounds, cpu):
    prefix, cases = workload(count, edits)
    cold_check(binaries, prefix, cases)
    times = [{"accepted": [], "rejected": []} for _ in binaries]
    baseline = None
    for turn in range(rounds):
        for i in (0, 1) if turn % 2 == 0 else (1, 0):
            # The shared driver checks the exact draft after every patch and the committed head.
            start = child_cpu_ms() if cpu else 0
            replies = sample(binaries[i], prefix, cases, times[i])
            if cpu:
                times[i].setdefault("session_cpu", []).append(child_cpu_ms() - start)
            if baseline is None:
                baseline = replies
            elif replies != baseline:
                raise RuntimeError(
                    f"different patch or commit results in round {turn + 1}"
                )
    return {
        "functions": count,
        "rounds": rounds,
        "edits": edits,
        "median_ms": [
            {"binary": b, **{k: median(v) for k, v in t.items()}}
            for b, t in zip(binaries, times)
        ],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs=2, metavar=("BEFORE", "AFTER"))
    parser.add_argument("--functions", type=int, default=256)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument(
        "--edits", type=int, default=4, help="rejected/accepted pairs per round"
    )
    parser.add_argument(
        "--cpu",
        action="store_true",
        help="include total session child CPU per round (Unix)",
    )
    args = parser.parse_args()
    if min(args.functions, args.rounds, args.edits) < 1:
        parser.error("functions, rounds and edits must be positive")
    print(
        json.dumps(
            compare(args.binaries, args.functions, args.edits, args.rounds, args.cpu)
        )
    )
