"""Run offline Axiom documentation checks or collect and score agent trials."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

import adapter
import agreement
import doctests
import metrics
import retrieval
import traces


def corpus():
    tasks = []
    for name in ("data", "math", "protocol"):
        path = Path(__file__).with_name("corpus") / (name + ".json")
        group = traces.loads(path.read_text(encoding="utf-8"))
        if not isinstance(group, list) or len(group) != 6:
            raise ValueError(f"{path}: expected six tasks")
        for task in group:
            fields = {"id", "query", "expected", "returns"}
            if (not isinstance(task, dict) or task.keys() != fields | {"max_rank"}
                    or not all(isinstance(task[k], str) and task[k].strip() for k in fields)
                    or not task["id"].startswith(name + "-")
                    or type(task["max_rank"]) is not int or not 1 <= task["max_rank"] <= 5):
                raise ValueError(f"{path}: invalid task {task!r}")
        tasks.extend(group)
    for key in ("id", "query", "expected"):
        if len({task[key] for task in tasks}) != len(tasks):
            raise ValueError(f"duplicate corpus {key}")
    digest = hashlib.sha256(json.dumps(tasks, sort_keys=True).encode()).hexdigest()
    return tasks, digest


def query_cli(axiom, *args):
    raw = subprocess.check_output([axiom, "doc", *args, "--json"], timeout=30)
    result = traces.loads(raw)
    if (not isinstance(result, dict) or result.get("schema") != "axiom.doc.query.v1"
            or not isinstance(result.get("results"), list)
            or not all(isinstance(item, dict) for item in result["results"])):
        raise ValueError(f"invalid doc query response for {args}")
    return result["results"], len(raw)


def offline(axiom, tasks, digest):
    def query(*args):
        return query_cli(axiom, *args)

    binary_hash = hashlib.sha256(axiom.read_bytes()).hexdigest()
    rows = []
    regressions = []
    for task in tasks:
        rank, hit, context, size = retrieval.retrieve(query, task)
        agree = agreement.agrees(query, task, hit, context)
        rows.append(dict(id=task["id"], rank=rank, max_rank=task["max_rank"],
                         context_bytes=size, agreement=agree))
        if rank is None or rank > task["max_rank"] or not agree or size > 4096:
            regressions.append(task["id"])
    tests = doctests.measure(str(axiom))
    if tests["failed"] or tests["passed"] < 14:
        regressions.append("doctests")
    if hashlib.sha256(axiom.read_bytes()).hexdigest() != binary_hash:
        raise ValueError("axiom binary changed during measurement")
    return dict(schema="axiom.doc.offline.v1", corpus_sha256=digest,
                axiom_sha256=binary_hash,
                tasks=rows, metrics=retrieval.summarize(rows), doctests=tests,
                regressions=regressions)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    check = commands.add_parser("offline", help="check the embedded library and doctests")
    check.add_argument("--axiom", type=Path, required=True)
    score = commands.add_parser("score", help="score a saved trace without running code")
    score.add_argument("trace", type=Path)
    collect = commands.add_parser("collect", help="print a trace from a trusted adapter")
    for option in ("run-id", "model", "compiler"):
        collect.add_argument("--" + option, required=True)
    collect.add_argument("adapter", nargs=argparse.REMAINDER, help="-- EXECUTABLE [ARGS...]")
    args = parser.parse_args(argv)
    try:
        tasks, digest = corpus()
        if args.command == "offline":
            result = offline(args.axiom.resolve(strict=True), tasks, digest)
        else:
            if args.command == "collect":
                cmd = args.adapter
                if cmd[:1] == ["--"]:
                    cmd = cmd[1:]
                if not cmd or not all(x.strip() for x in (args.run_id, args.model, args.compiler)):
                    parser.error("collect requires an adapter and nonblank run metadata")
                trace = adapter.collect(cmd, tasks, digest, args.run_id, args.model, args.compiler)
                result = traces.validate(trace, tasks, digest)
            else:
                raw = traces.loads(args.trace.read_text(encoding="utf-8"))
                trace = traces.validate(raw, tasks, digest)
                result = dict(schema="axiom.doc.score.v1", corpus_sha256=digest,
                              run_id=trace["run_id"], model=trace["model"],
                              compiler=trace["compiler"], metrics=metrics.score(trace, tasks))
        print(json.dumps(result, sort_keys=True, indent=2, allow_nan=False))
        return 1 if result.get("regressions") else 0
    except (OSError, ValueError, RecursionError, subprocess.SubprocessError) as exc:
        print(f"doc benchmark: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
