"""Compare accepted and rejected pattern edits with cold checks on two builds."""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path
from statistics import median
from time import perf_counter_ns

from session_incremental import expect, request


def workload(count, edits):
    prefix = "module app\nfn value(x: u64) -> Option<u64> { Some(x) }\n"
    prefix += "".join(
        f"fn pick{i}(n: u64) -> u64 {{ match value(n) {{ Some(v) => v, None => {i} }} }}\n"
        for i in range(count)
    )
    prefix += "fn total(n: u64) -> u64 "
    cases = []
    for i in range(edits):
        cases.append(("{ match n { let n => 0 } }", False))
        cases.append((f"{{ match value(n) {{ Some(v) => v, None => {i} }} }}", True))
    return prefix, cases


def cold_check(binary, prefix, cases):
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / "app.ax"
        for body, valid in dict.fromkeys(cases):
            path.write_text(prefix + body + "\n", encoding="utf-8")
            run = subprocess.run(
                [binary, "check", path, "--json", "--no-cache"],
                stdout=subprocess.PIPE,
                check=False,
                timeout=120,
            )
            report = json.loads(run.stdout)
            expect(report, status="OK" if valid else "TIER0_ERROR")
            errors = [
                d["code"]
                for d in report["tier0_diagnostics"]
                if d["severity"] == "ERROR"
            ]
            if run.returncode != (0 if valid else 2) or errors != (
                [] if valid else ["PATTERN_SHADOW"]
            ):
                raise RuntimeError(f"unexpected cold check for {body}: {errors}")


def sample(binary, prefix, cases, times, suffix="", initial="{ n }"):
    current = prefix + initial + "\n" + suffix
    replies = []
    with subprocess.Popen(
        [binary, "sessions"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    ) as server:
        expect(request(server, "open", source=current), revision=0)
        expect(request(server, "begin", session="a"), base_revision=0)
        for body, valid in cases:
            elapsed = {}
            reply = request(
                server,
                "patch",
                elapsed,
                session="a",
                kind="replace_body",
                fn_name="total",
                code=body,
            )
            times["accepted" if valid else "rejected"].append(elapsed["patch"])
            expect(reply, ok=valid)
            if valid:
                current = prefix + body + "\n" + suffix
            else:
                expect(reply["error"], code="rejected")
            expect(
                request(server, "read", session="a"), source=current, base_revision=0
            )
            replies.append(reply)
        commit = request(server, "commit", session="a")
        expect(commit, revision=1)
        expect(request(server, "head"), source=current, revision=1)
        server.communicate(timeout=10)
        if server.returncode:
            raise RuntimeError("session failed")
    return replies, commit


def compare_reports(binaries, prefix, cases, rounds):
    """Include process startup and JSON output, excluding parsing in the driver."""
    times = [{}, {}]
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / "app.ax"
        for body, valid in cases[:2]:
            path.write_text(prefix + body + "\n", encoding="utf-8")
            for command in ("check", "audit"):
                args = [command, path, "--json"]
                if command == "check":
                    args.append("--no-cache")
                key = command + ("_valid" if valid else "_invalid")
                baseline = None
                for turn in range(rounds):
                    for i in (0, 1) if turn % 2 == 0 else (1, 0):
                        start = perf_counter_ns()
                        run = subprocess.run(
                            [binaries[i], *args],
                            check=False,
                            stdout=subprocess.PIPE,
                            timeout=120,
                        )
                        elapsed = (perf_counter_ns() - start) / 1e6
                        report = json.loads(run.stdout)
                        if run.returncode != (
                            2 if command == "check" and not valid else 0
                        ):
                            raise RuntimeError(f"{key} exited with {run.returncode}")
                        if command == "audit":
                            expect(report, tier0_clean=valid)
                        else:
                            expect(report, status="OK" if valid else "TIER0_ERROR")
                        if baseline is None:
                            baseline = report
                        elif report != baseline:
                            raise RuntimeError(
                                f"different {key} report in round {turn + 1}"
                            )
                        times[i].setdefault(key, []).append(elapsed)
    return times


def compare(binaries, count, edits, rounds, reports=False):
    prefix, cases = workload(count, edits)
    for binary in binaries:
        cold_check(binary, prefix, cases)
    times = [{"accepted": [], "rejected": []} for _ in binaries]
    baseline = None
    for turn in range(rounds):
        for i in (0, 1) if turn % 2 == 0 else (1, 0):
            replies = sample(binaries[i], prefix, cases, times[i])
            if baseline is None:
                baseline = replies
            elif replies != baseline:
                raise RuntimeError(
                    f"different patch or commit results in round {turn + 1}"
                )
    if reports:
        for sample_times, report_times in zip(
            times, compare_reports(binaries, prefix, cases, rounds)
        ):
            sample_times.update(report_times)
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
    parser.add_argument("binaries", nargs=2)
    parser.add_argument("--functions", type=int, default=64)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument(
        "--edits", type=int, default=8, help="rejected/accepted pairs per round"
    )
    parser.add_argument(
        "--reports",
        action="store_true",
        help="also compare cold check and audit JSON and latency",
    )
    args = parser.parse_args()
    if min(args.functions, args.rounds, args.edits) < 1:
        parser.error("functions, rounds and edits must be positive")
    print(
        json.dumps(
            compare(
                args.binaries, args.functions, args.edits, args.rounds, args.reports
            )
        )
    )
