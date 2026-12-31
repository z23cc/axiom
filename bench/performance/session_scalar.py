"""Compare scalar session patch latency after checking every candidate cold."""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path
from statistics import median

from session_incremental import expect
from session_patterns import sample


def workload(count, edits, calls=False, mixed=False, blocks=False, bindings=0):
    surrounding = ""
    if calls:
        surrounding += "fn summary(x: u64) -> u64 { quote0(x) }\n"
    callee = "total" if calls else ""
    for i in range(count):
        value = f"{callee}(x + {i})"
        body = f"{value} * 3 + x"
        if blocks:
            body = (
                f"let base = {value}; let scaled = base * 3; "
                "if base > 100 { scaled } else { scaled + x }"
            )
        surrounding += f"fn quote{i}(x: u64) -> u64 {{ {body} }}\n"
    # Seed the same prefix at open so even the first rejection tests a warm edit.
    statements = []
    last = "n"
    for index in range(bindings):
        name = f"v{index}"
        statements.append(f"let {name}: u64 = {last} + 1; ")
        last = name
    start = "{ " + "".join(statements)
    initial = start + last + " }"
    cases = []
    for i in range(1, edits + 1):
        # Alternate widths so editing total shifts every caller on each success.
        if calls and i % 2 == 0:
            i *= 1000
        cases.append((f"{start}({last} + {i}) * 3 + true }}", False))
        cases.append((f"{start}({last} + {i}) * 3 + n }}", True))
    prefix = "module app\n" + ("" if calls else surrounding)
    if mixed:
        prefix += (
            "struct Price { cents: u64 }\n"
            "fn keep(x: u64) -> u64 ensures |r| { r == x } { x }\n"
            'test "keep value" { assert_eq(keep(7), 7); }\n'
        )
    suffix = surrounding if calls else ""
    return prefix + "fn total(n: u64) -> u64 ", cases, suffix, initial


def cold_check(binaries, prefix, cases, suffix, initial):
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / "app.ax"
        for body, valid in [(initial, True), *cases]:
            path.write_text(prefix + body + "\n" + suffix, encoding="utf-8")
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


def compare(
    binaries, count, edits, rounds, cpu, calls=False, mixed=False, blocks=False, bindings=0
):
    prefix, cases, suffix, initial = workload(
        count, edits, calls, mixed, blocks, bindings
    )
    cold_check(binaries, prefix, cases, suffix, initial)
    times = [{"accepted": [], "rejected": []} for _ in binaries]
    baseline = None
    for turn in range(rounds):
        for i in (0, 1) if turn % 2 == 0 else (1, 0):
            # The shared driver checks the exact draft after every patch and the committed head.
            start = child_cpu_ms() if cpu else 0
            replies = sample(binaries[i], prefix, cases, times[i], suffix, initial)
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
        **({"bindings": bindings} if bindings else {}),
        **({"calls": True} if calls else {}),
        **({"mixed": True} if mixed else {}),
        **({"blocks": True} if blocks else {}),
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
        "--calls",
        action="store_true",
        help="add direct callers of the edited function and one indirect caller",
    )
    parser.add_argument(
        "--mixed",
        action="store_true",
        help="include an unrelated struct, function with a contract and test before total",
    )
    parser.add_argument(
        "--blocks",
        action="store_true",
        help="use immutable let bindings and a trailing if/else in each quote function",
    )
    parser.add_argument(
        "--edits", type=int, default=4, help="rejected/accepted pairs per round"
    )
    parser.add_argument(
        "--cpu",
        action="store_true",
        help="include total session child CPU per round (Unix)",
    )
    parser.add_argument(
        "--bindings", type=int, default=0,
        help="keep this many typed immutable bindings before the edited expression",
    )
    args = parser.parse_args()
    if args.bindings < 0:
        parser.error("bindings must be nonnegative")
    if min(args.functions, args.rounds, args.edits) < 1:
        parser.error("functions, rounds and edits must be positive")
    print(
        json.dumps(
            compare(
                args.binaries,
                args.functions,
                args.edits,
                args.rounds,
                args.cpu,
                args.calls,
                args.mixed,
                args.blocks,
                args.bindings,
            )
        )
    )
