"""Compare accepted and rejected pattern edits with cold checks on two builds."""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path
from statistics import median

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


def sample(binary, prefix, cases, times):
    current = prefix + "{ n }\n"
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
                current = prefix + body + "\n"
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


def compare(binaries, count, edits, rounds):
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
    args = parser.parse_args()
    if min(args.functions, args.rounds, args.edits) < 1:
        parser.error("functions, rounds and edits must be positive")
    print(json.dumps(compare(args.binaries, args.functions, args.edits, args.rounds)))
