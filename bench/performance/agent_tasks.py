"""Compare three fixed RESP edits with git merge-file and Axiom sessions.

Times cover one subprocess each. Git receives prepared files. Axiom opens the
project, validates two drafts, commits in order and returns the final project.
These different workloads are not a throughput comparison.
"""

import argparse
import hashlib
import json
import subprocess
import tempfile
import time
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[2] / "examples" / "resp_kv"
LEFT = ("max_args", 1024, 512)
CASES = {
    "adjacent": ("max_bulk", 1048576, 524288),
    "same_function": ("max_args", 1024, 256),
    "independent": ("reply_limit", 262144, 131072),
}


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def line(name, value):
    return f"fn {name}() -> u64 {{ {value} }}\n"


def edited(text, edit):
    name, old, new = edit
    original = line(name, old)
    check(text.count(original) == 1, f"expected one {original!r} in core.ax")
    return text.replace(original, line(name, new))


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def timed(command, *, check, **kwargs):
    start = time.perf_counter_ns()
    result = subprocess.run(
        command, capture_output=True, timeout=60, check=check, **kwargs
    )
    elapsed_ms = (time.perf_counter_ns() - start) / 1e6
    return result, elapsed_ms


def merge(case, base, left, right, expected):
    with tempfile.TemporaryDirectory() as directory:
        for label, text in [("left", left), ("base", base), ("right", right)]:
            Path(directory, label).write_bytes(text.encode())
        result, elapsed = timed(
            ["git", "merge-file", "-p", "--diff3", "left", "base", "right"],
            cwd=directory,
            check=False,
        )
    conflict = case != "independent"
    check(
        result.returncode == int(conflict),
        f"{case}: git merge-file exited {result.returncode}: {result.stderr!r}",
    )
    if conflict:
        # Adjacent changes share a two-line hunk. Competing values share one line.
        start = base.index(line(*LEFT[:2]))
        count = 2 if case == "adjacent" else 1

        def hunk(text):
            return "".join(text[start:].splitlines(keepends=True)[:count])

        expected = (
            base[:start]
            + "<<<<<<< left\n"
            + hunk(left)
            + "||||||| base\n"
            + hunk(base)
            + "=======\n"
            + hunk(right)
            + ">>>>>>> right\n"
            + base[start + len(hunk(base)) :]
        )
    check(result.stdout == expected.encode(), f"{case}: unexpected Git output")
    return {
        "exit_code": result.returncode,
        "both_intents_merged": result.returncode == 0,
        "output_sha256": hashlib.sha256(result.stdout).hexdigest(),
    }, elapsed


def sessions(axiom, case, files, edits, drafts, expected):
    requests = [{"op": "open", "entry": "server.ax", "files": files}]
    for session, (name, _, value) in edits.items():
        requests.extend(
            [
                {"op": "begin", "session": session},
                {
                    "op": "patch",
                    "session": session,
                    "kind": "replace_body",
                    "fn_name": f"resp_kv::{name}",
                    "code": f"{{ {value} }}",
                },
                {"op": "read", "session": session},
            ]
        )
    requests.extend({"op": "commit", "session": session} for session in edits)
    requests.append({"op": "head"})
    data = "".join(json.dumps(r) + "\n" for r in requests).encode()
    result, elapsed = timed([axiom, "sessions"], input=data, check=True)
    replies = [json.loads(row) for row in result.stdout.splitlines()]
    check(len(replies) == len(requests), f"{case}: incorrect response count")
    conflict = case == "same_function"
    conflict_symbol = None
    commits = []
    for request, reply in zip(requests, replies):
        op = request["op"]
        session = request.get("session")
        if conflict and op == "commit" and session == "right":
            check(
                reply["ok"] is False
                and reply["error"]["code"] == "conflict"
                and reply["error"]["symbol"] == "resp_kv::max_args",
                f"{case}: expected max_args conflict",
            )
            conflict_symbol = reply["error"]["symbol"]
            continue
        check(reply["ok"] is True, f"{case}: {op} failed: {reply.get('error')}")
        if op == "open":
            check(reply["revision"] == 0, f"{case}: invalid initial revision")
        elif op in ("begin", "read"):
            check(reply["base_revision"] == 0, f"{case}: drafts must share a base")
            if op == "read":
                check(
                    reply["files"] == {**files, "core.ax": drafts[session]},
                    f"{case}: incorrect {session} draft",
                )
        elif op == "commit":
            commits.append(reply)
            check(reply["revision"] == len(commits), f"{case}: wrong commit revision")

    head = replies[-1]
    check(
        head["revision"] == (1 if conflict else 2)
        and head["digest"] == commits[-1]["digest"],
        f"{case}: unexpected published revision",
    )
    check(
        head["entry"] == "server.ax"
        and head["source"] == files["server.ax"]
        and head["files"] == {**files, "core.ax": expected},
        f"{case}: incorrect final project",
    )
    return {
        "revision": head["revision"],
        "digest": head["digest"],
        "conflict_symbol": conflict_symbol,
        "both_intents_merged": len(commits) == 2,
        "output_sha256": digest(head["files"]["core.ax"]),
    }, elapsed


def escrow(axiom):
    project = PROJECT.parent / "workspace_escrow"
    files = {name: (project / name).read_text() for name in ("escrow.ax", "fees.ax")}
    requests = [
        {"op": "open", "entry": "escrow.ax", "files": files},
        {"op": "begin", "session": "spec"},
        {"op": "begin", "session": "implementation"},
        {
            "op": "add_test",
            "session": "spec",
            "code": 'test "fee_250_bps" { assert(calc_fee(10000, 250) == 250); }',
        },
        {
            "op": "patch",
            "session": "implementation",
            "kind": "replace_body",
            "fn_name": "fees::calc_fee",
            "code": "{ 0 }",
        },
        {"op": "commit", "session": "spec"},
        {"op": "test", "session": "implementation"},
        {"op": "commit", "session": "implementation"},
        {"op": "head"},
    ]
    data = "".join(json.dumps(r) + "\n" for r in requests).encode()
    result, elapsed = timed(
        [axiom, "sessions", "--require-tests"], input=data, check=True
    )
    replies = [json.loads(row) for row in result.stdout.splitlines()]
    check(len(replies) == len(requests), "escrow: missing replies")
    for i, reply in enumerate(replies):
        check(reply["ok"] == (i != 7), f"escrow: unexpected reply {i}: {reply}")
    check(replies[1]["base_revision"] == replies[2]["base_revision"] == 0, "base")
    report, rejected, head = replies[-3:]
    check(
        report["success"] is False
        and report["total"] == 1
        and "fee_250_bps" in report["failures"][0]
        and rejected["error"]["code"] == "tests_failed",
        "escrow: the newly published test must reject the stale implementation",
    )
    check(
        head["revision"] == replies[5]["revision"] == 1
        and head["digest"] == replies[5]["digest"]
        and head["files"]["fees.ax"] == files["fees.ax"]
        and requests[3]["code"] in head["files"]["escrow.ax"],
        "escrow: expected only the test to be published",
    )
    return {
        "case": "fee_regression",
        "project": "examples/workspace_escrow",
        "revision": head["revision"],
        "digest": head["digest"],
        "commit_error": rejected["error"]["code"],
        "sessions_full_process_ms": elapsed,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axiom")
    parser.add_argument(
        "--escrow",
        action="store_true",
        help="also execute the trusted escrow test on Unix",
    )
    args = parser.parse_args()
    files = {
        name: (PROJECT / name).read_bytes().decode()
        for name in ("server.ax", "core.ax")
    }
    base = files["core.ax"]
    for case, right in CASES.items():
        edits = {"left": LEFT, "right": right}
        drafts = {key: edited(base, edit) for key, edit in edits.items()}
        expected = drafts["left"]
        if case != "same_function":
            expected = edited(expected, right)
        git, git_ms = merge(case, base, drafts["left"], drafts["right"], expected)
        ax, ax_ms = sessions(args.axiom, case, files, edits, drafts, expected)
        intents = {
            key: {"function": f"resp_kv::{name}", "before": old, "after": new}
            for key, (name, old, new) in edits.items()
        }
        print(
            json.dumps(
                {
                    "case": case,
                    "project": "examples/resp_kv",
                    "file": "core.ax",
                    "intents": intents,
                    "base_sha256": digest(base),
                    "git_merge_file": git,
                    "sessions": ax,
                    "elapsed_ms": {
                        "git_merge_file_process": git_ms,
                        "sessions_full_process": ax_ms,
                    },
                }
            )
        )

    if args.escrow:
        print(json.dumps(escrow(args.axiom)))


if __name__ == "__main__":
    main()
