"""Grade reviewed AxiomBench Advanced captures offline, or replay suite controls."""

import argparse
import json
from pathlib import Path
import sys

import oracle
import prompts

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT.parent))
import captures
import driver


def suite():
    public = json.loads(prompts.PUBLIC.read_bytes(), object_pairs_hook=captures.unique)
    private = json.loads((ROOT / "grading.json").read_bytes(), object_pairs_hook=captures.unique)
    if public.keys() != private.keys():
        raise ValueError("grading data must cover all public tasks")
    tasks = {}
    for name, spec in private.items():
        cases = [oracle.case(name, args) for args in spec["inputs"]]
        tasks[name] = dict(public[name], ensures=spec["ensures"], cases=cases)
        driver.validate_task(tasks[name])
    return tasks, private


def load(path, public):
    raw = path.read_bytes()
    data = json.loads(raw, object_pairs_hook=captures.unique)
    if not isinstance(data, dict) or set(data) != {"model", "context", "prompts_sha256", "outputs"}:
        raise ValueError("expected model, context, prompts_sha256 and outputs")
    for key in ("model", "context"):
        if not isinstance(data[key], str) or not data[key].strip():
            raise ValueError(f"missing {key}")
    if data["prompts_sha256"] != public["prompts_sha256"]:
        raise ValueError("advanced prompt fingerprint mismatch")
    outputs = data["outputs"]
    if not isinstance(outputs, dict) or outputs.keys() != public["prompts"].keys():
        raise ValueError("expected every advanced task exactly once")
    for name, row in outputs.items():
        if (not isinstance(row, dict) or set(row) - {"body", "tokens"}
                or not isinstance(row.get("body"), str)):
            raise ValueError(f"invalid output for {name}")
        driver.validate(row)
    data["capture_sha256"] = captures.digest(raw)
    return data


def score(binary, tasks, data):
    report = {key: value for key, value in data.items() if key != "outputs"}
    rows = {}
    for name, task in tasks.items():
        output = data["outputs"][name]
        row = driver.replay(binary, task, output["body"])
        row["tokens"] = output.get("tokens")
        pairs = row.pop("outputs", [[None, None]] * len(task["cases"]))
        row["hidden"] = driver.pass_rate([
            driver.verdict([None if v is None else v == case["expected"] for v in pair])
            for pair, case in zip(pairs, task["cases"])
        ])
        rows[name] = row
    strict = captures.strict({"tasks": {k: {"attempts": [v]} for k, v in rows.items()}})
    rates = {flag: driver.pass_rate([row.get(flag) for row in rows.values()]) for flag in driver.FLAGS}
    rates["strict"] = driver.pass_rate(list(strict.values()))
    hidden = {key: sum(row["hidden"][key] for row in rows.values())
              for key in ("passed", "known", "unknown")}
    return dict(report, tasks=rows, strict=strict, pass_at_1=rates, hidden_cases=hidden)


def grade(binary, paths):
    public = prompts.export()
    tasks, private = suite()
    if paths:
        runs = [load(path, public) for path in paths]
        if len({r["context"] for r in runs}) != 1:
            raise ValueError("paired captures need the same context")
    else:
        runs = [dict(control=key, outputs={k: dict(body=t[key]) for k, t in private.items()})
                for key in ("reference", "mutant")]
    files = [ROOT / "grading.json", ROOT / "oracle.py", ROOT / "grade.py",
             ROOT.parent / "driver.py", ROOT.parent / "captures.py"]
    hashes = {p.name: captures.digest(p.read_bytes()) for p in files}
    fingerprint = captures.digest(binary.read_bytes())
    reports = [score(binary, tasks, data) for data in runs]
    if captures.digest(binary.read_bytes()) != fingerprint:
        raise ValueError("binary changed during replay")
    result = dict(prompts_sha256=public["prompts_sha256"], files_sha256=hashes,
                  binary_sha256=fingerprint, reports=reports)
    if len(reports) == 2:
        result["paired_strict"] = captures.paired(*(r["strict"] for r in reports))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("validate").add_argument("capture", type=Path)
    replay = commands.add_parser("replay", help="execute one or two reviewed captures locally")
    replay.add_argument("captures", nargs="+", type=Path)
    replay.add_argument("--reviewed", action="store_true", required=True)
    replay.add_argument("--axiom", type=Path, required=True)
    commands.add_parser("baseline").add_argument("--axiom", type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == "validate":
            result = load(args.capture, prompts.export())
            del result["outputs"]
        elif args.command == "baseline":
            result = grade(args.axiom.resolve(), [])
        elif len(args.captures) <= 2:
            result = grade(args.axiom.resolve(), args.captures)
        else:
            parser.error("expected one or two captures")
        print(json.dumps(result, indent=2, sort_keys=True, allow_nan=False))
    except (ValueError, TypeError, KeyError, OSError) as error:
        parser.error(str(error))
