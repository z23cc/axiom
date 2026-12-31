"""Export fixed prompts, validate captures or replay two reviewed one-shot runs."""

import argparse
import hashlib
import json
import math
from pathlib import Path

import driver


def prompts():
    result = {}
    for name, task in json.loads(driver.TASKS.read_bytes()).items():
        driver.validate_task(task)
        lines = [
            "Complete solve in Axiom. Return only the function body, without outer",
            "braces, Markdown or explanation. Replace /* BODY */ in this module.",
            task["prompt"],
            "pure module sample",
        ]
        if "setup" in task:
            lines.append(task["setup"])
        lines.append(task.get("signature", driver.DEFAULT_SIGNATURE))
        if "requires" in task:
            lines.append("requires { " + task["requires"] + " }")
        lines.extend(["ensures |r| { " + task["ensures"] + " }", "{ /* BODY */ }"])
        result[name] = "\n".join(lines)
    return result


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def prompt_hash():
    return digest(json.dumps(prompts(), sort_keys=True, separators=(",", ":")).encode())


def prepare(data):
    fields = {"model", "context", "prompts_sha256", "outputs"}
    if not isinstance(data, dict) or set(data) != fields:
        raise ValueError("expected model, context, prompts_sha256 and outputs")
    for key in ("model", "context"):
        if not isinstance(data[key], str) or not data[key].strip():
            raise ValueError(f"missing {key}")
    if data["prompts_sha256"] != prompt_hash():
        raise ValueError("prompt fingerprint mismatch")
    outputs = data["outputs"]
    if not isinstance(outputs, dict) or outputs.keys() != prompts().keys():
        raise ValueError("expected exactly one output for each task")
    for name, row in outputs.items():
        if (not isinstance(row, dict) or set(row) - {"body", "tokens"}
                or not isinstance(row.get("body"), str)):
            raise ValueError(f"invalid output for {name}")
        driver.validate(row)
    return dict(language="axiom", model=data["model"], context=data["context"],
                max_attempts=1, tasks={name: [row] for name, row in outputs.items()})


def paired(left, right):
    if left.keys() != right.keys():
        raise ValueError("task mismatch")
    counts = dict(left_only=0, right_only=0, both=0, neither=0, unknown=0)
    for name, a in left.items():
        b = right[name]
        if a is None or b is None:
            key = "unknown"
        elif a == b:
            key = "both" if a else "neither"
        else:
            key = "left_only" if a else "right_only"
        counts[key] += 1
    x, y = counts["left_only"], counts["right_only"]
    n = x + y
    tail = sum(math.comb(n, i) for i in range(min(x, y) + 1))
    p = min(1.0, 2 * tail / 2**n) if len(left) > counts["unknown"] else None
    return dict(counts, p_exact=p)


def strict(report):
    outcomes = {}
    for name, task in report["tasks"].items():
        row = task["attempts"][0]
        purity = row.get("purity_violations")
        checks = [row.get(key) for key in driver.FLAGS]
        checks.append(None if purity is None else purity == 0)
        outcomes[name] = driver.verdict(checks)
    return outcomes


def unique(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON key {key!r}")
        obj[key] = value
    return obj


def load(path):
    raw = path.read_bytes()
    return prepare(json.loads(raw, object_pairs_hook=unique)), digest(raw)


def compare(left, right, binary):
    runs = [load(left), load(right)]
    a, b = (data for data, _ in runs)
    if a["context"] != b["context"] or a["model"].strip() == b["model"].strip():
        raise ValueError("expected identical context and distinct model revisions")
    reports = []
    for data, fingerprint in runs:
        report = driver.evaluate(data, binary)
        report["capture_sha256"] = fingerprint
        report["strict"] = strict(report)
        reports.append(report)
    first, second = reports
    for key in ("tasks_sha256", "binary_sha256"):
        if first[key] != second[key]:
            raise ValueError(f"{key} changed during replay")
    return dict(prompts_sha256=prompt_hash(), left=first, right=second,
                paired_strict=paired(first["strict"], second["strict"]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("prompts")
    commands.add_parser("prepare").add_argument("capture", type=Path)
    replay = commands.add_parser("replay", help="executes both sets of reviewed code locally")
    replay.add_argument("left", type=Path)
    replay.add_argument("right", type=Path)
    replay.add_argument("--axiom", type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == "prompts":
            result = dict(prompts=prompts(), prompts_sha256=prompt_hash())
        elif args.command == "prepare":
            result, _ = load(args.capture)
        else:
            result = compare(args.left, args.right, args.axiom.resolve())
        print(json.dumps(result, sort_keys=True, indent=2, allow_nan=False))
    except (ValueError, KeyError, TypeError, OSError) as error:
        parser.error(str(error))
