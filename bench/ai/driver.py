"""Offline replay of reviewed Axiom function bodies or imported observations."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

TASKS = Path(__file__).with_name("tasks.json")
DEFAULT_SIGNATURE = "fn solve(x: u64, y: u64) -> u64"
CATEGORIES = ("arithmetic", "bitwise", "state_machine", "containers")
FLAGS = ("compile", "proof", "functional", "engine_agreement")
PURITY = ("UNDECLARED_EFFECT", "CALLBACK_EFFECT", "CONTRACT_EFFECT", "PURE_EFFECT_VIOLATION")


def summarize(attempts):
    if not attempts:
        raise ValueError("expected at least one attempt")
    first = attempts[0]
    metrics = {key + "_pass_at_1": first.get(key) for key in FLAGS[:3]}
    for key in ("proof_coverage", "engine_agreement", "purity_violations"):
        metrics[key] = first.get(key)
    cost = 0
    for index, row in enumerate(attempts):
        tokens = row.get("tokens")
        cost = None if cost is None or tokens is None else cost + tokens
        solved = (all(row.get(key) is True for key in FLAGS)
                  and row.get("purity_violations") == 0)
        if solved:
            break
    return dict(metrics, solved=solved, repair_rounds=index,
                tokens_to_solution=cost if solved else None)


def invoke(binary, directory, *args):
    try:
        return subprocess.run([binary, *args], cwd=directory, capture_output=True,
                              text=True, timeout=10, check=False)
    except subprocess.TimeoutExpired:
        return None


def check(result):
    if result is None:
        return {"error": "check timeout"}
    if result.returncode == 1 and "parse error" in result.stderr:
        return {"compile": False, "error": "parse error"}
    try:
        report = json.loads(result.stdout)
    except ValueError:
        return {"error": f"missing check JSON (exit {result.returncode})"}
    if report.get("status") == "FRONTEND_ERROR":
        error = report["tier0_diagnostics"][0]
        return {"compile": False, "error": "parse error" if error["code"] == "PARSE_ERROR" else error["message"]}
    if report.get("status") not in {"OK", "HAS_HOLES", "TIER0_ERROR", "PROOF_FAILED", "FALLBACK_SIM"}:
        return {"error": "unexpected check status"}
    diagnostics = report["tier0_diagnostics"]
    row = {"compile": report["status"] in {"OK", "PROOF_FAILED", "FALLBACK_SIM"} and not report["typed_holes"],
           "purity_violations": sum(d["code"] in PURITY for d in diagnostics),
           "diagnostics": [d["code"] for d in diagnostics]}
    for item in report["tier1_verifications"]:
        if not item["symbol"].startswith("sample.solve#"):
            continue
        status = item["status"]
        row["proof_status"] = status
        count = item["obligations_checked"]
        if count:
            row["proof_coverage"] = item["obligations_proven"] / count
            if status == "PROVEN" and item["obligations_proven"] == count:
                row["proof"] = True
        if status == "PROOF_FAILED":
            row["proof"] = False
    return row


def answer(result):
    if result is not None and result.returncode == 0:
        match = re.search(r"=> (\d+)\s*$", result.stdout)
        if match:
            return int(match[1])
    return None


def verdict(comparisons):
    if False in comparisons:
        return False
    return None if None in comparisons else True


def harness(case):
    if isinstance(case, dict):
        return case["call"], case["expected"]
    x, y, expected = case
    return f"solve({x}, {y})", expected


def validate_task(task):
    if task.get("category", "arithmetic") not in CATEGORIES:
        raise ValueError("invalid category")
    for key in ("setup", "signature", "requires", "ensures"):
        if key in task or key == "ensures":
            if not isinstance(task.get(key), str) or not task[key].strip():
                raise ValueError(f"invalid {key}")
    if not isinstance(task.get("cases"), list) or not task["cases"]:
        raise ValueError("expected nonempty cases")
    for case in task["cases"]:
        if isinstance(case, dict):
            if not isinstance(case.get("call"), str) or not case["call"].strip():
                raise ValueError("invalid case call")
            values = [case.get("expected")]
        elif "signature" not in task and isinstance(case, list) and len(case) == 3:
            values = case
        else:
            raise ValueError("invalid case for signature")
        if any(type(n) is not int or not 0 <= n < 2**64 for n in values):
            raise ValueError("expected u64 case values")


def replay(binary, task, body):
    header = "pure module sample\n"
    if "setup" in task:
        header += task["setup"] + "\n"
    header += task.get("signature", DEFAULT_SIGNATURE) + " "
    requires = "requires { " + task["requires"] + " } " if "requires" in task else ""
    block = "{\n" + body + "\n}\n"
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "sample.ax"
        path.write_text(header + requires + "ensures |r| { " + task["ensures"] + " } " + block)
        row = check(invoke(binary, directory, "check", path.name, "--json"))
        if not row.get("compile"):
            return row

        # The run command rejects failed proofs. Test the same body independently.
        outputs, correct, agree = [], [], []
        for case in task["cases"]:
            call, expected = harness(case)
            path.write_text(header + block + f"fn main() -> u64 {{ {call} }}\n")
            pair = [answer(invoke(binary, directory, "run", path.name, *flags))
                    for flags in ([], ["--jit"])]
            outputs.append(pair)
            correct.extend(None if n is None else n == expected for n in pair)
            agree.append(None if None in pair else pair[0] == pair[1])
        return dict(row, outputs=outputs, functional=verdict(correct),
                    engine_agreement=verdict(agree))


def validate(row):
    if not isinstance(row, dict):
        raise ValueError("expected an attempt object")
    for key in (*FLAGS, "hidden_tests"):
        if row.get(key) is not None and type(row[key]) is not bool:
            raise ValueError(f"invalid {key}")
    for key in ("tokens", "elapsed_ms", "purity_violations"):
        if row.get(key) is not None and (type(row[key]) is not int or row[key] < 0):
            raise ValueError(f"invalid {key}")
    fraction = row.get("proof_coverage")
    if fraction is not None and (type(fraction) not in (int, float) or not 0 <= fraction <= 1):
        raise ValueError("invalid proof_coverage")


def evaluate(data, binary):
    spec = TASKS.read_bytes()
    tasks = json.loads(spec)
    digest = hashlib.sha256(spec).hexdigest()
    if "tasks_sha256" in data and data["tasks_sha256"] != digest:
        raise ValueError("tasks_sha256 does not match tasks.json")
    if not isinstance(data["tasks"], dict) or set(data["tasks"]) != set(tasks):
        raise ValueError("provide attempts for every task in tasks.json")
    budget = data["max_attempts"]
    if type(budget) is not int or budget < 1:
        raise ValueError("max_attempts must be a positive integer")
    report = {key: data[key] for key in ("language", "model", "context", "max_attempts")}
    report.update(mode="replay" if binary else "import",
                  tasks_sha256=digest, tasks={})
    if binary:
        if data["language"] != "axiom":
            raise ValueError("only Axiom replay is supported")
        report["binary_sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
    groups = {}
    for name, task in tasks.items():
        validate_task(task)
        attempts = data["tasks"][name]
        if not isinstance(attempts, list) or not 1 <= len(attempts) <= budget:
            raise ValueError(f"invalid attempt count for {name}")
        rows = []
        for attempt in attempts:
            validate(attempt)
            if binary:
                row = replay(binary, task, attempt["body"])
                row["tokens"] = attempt.get("tokens")
            else:
                if "body" in attempt:
                    raise ValueError("replay bodies require --axiom")
                row = attempt
            rows.append(row)
        report["tasks"][name] = {"attempts": rows, "metrics": summarize(rows)}
        groups.setdefault(task.get("category", "arithmetic"), []).append(report["tasks"][name])
    report["pass_at_1"] = pass_at_1(report["tasks"].values())
    report["by_category"] = {
        category: dict(total=len(group), solved=sum(t["metrics"]["solved"] for t in group),
                       pass_at_1=pass_at_1(group))
        for category, group in groups.items()
    }
    return report


def pass_rate(values):
    known = len(values) - values.count(None)
    passed = values.count(True)
    return dict(passed=passed, known=known, unknown=len(values) - known,
                rate=passed / known if known else None)


def pass_at_1(group):
    return {key: pass_rate([task["metrics"][key + "_pass_at_1"] for task in group])
            for key in FLAGS[:3]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--axiom", type=Path, help="execute trusted bodies with this local CLI")
    args = parser.parse_args()
    try:
        raw = args.manifest.read_bytes()
        output = evaluate(json.loads(raw), args.axiom.resolve() if args.axiom else None)
        output["manifest_sha256"] = hashlib.sha256(raw).hexdigest()
        print(json.dumps(output, indent=2, sort_keys=True, allow_nan=False))
    except (ValueError, KeyError, TypeError, OSError) as error:
        parser.error(str(error))
