"""Compare paired, externally measured AxiomBench trials. Never run candidates."""

import argparse
import hashlib
import json
import re
from pathlib import Path

import driver

CONTROL = ("tasks_sha256", "hidden_suite_sha256", "model", "context",
           "max_attempts", "max_tokens")
LABELS = ("language", "condition", "trial")
OBSERVATIONS = (*driver.FLAGS, "hidden_tests")
FIELDS = {*OBSERVATIONS, "proof_coverage", "purity_violations", "tokens", "elapsed_ms"}


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def read_trial(raw):
    data = json.loads(raw, object_pairs_hook=unique_object)
    if not isinstance(data, dict) or set(data) != {*CONTROL, *LABELS, "tasks"}:
        raise ValueError(f"expected tasks and exactly these fields: {CONTROL + LABELS}")
    for key in (*LABELS, "model", "context"):
        if not isinstance(data[key], str) or not data[key].strip():
            raise ValueError(f"invalid {key}")
    digest = data["hidden_suite_sha256"]
    if not isinstance(digest, str) or not re.fullmatch("[0-9a-f]{64}", digest):
        raise ValueError("invalid hidden_suite_sha256")
    budget = data["max_tokens"]
    if type(budget) is not int or budget < 1:
        raise ValueError("max_tokens must be a positive integer")
    report = driver.evaluate(data, binary=None)
    for name, task in report["tasks"].items():
        spent = 0
        for row in task["attempts"]:
            extra = row.keys() - FIELDS
            if extra:
                raise ValueError(f"unexpected fields in {name}: {sorted(extra)}")
            spent += row.get("tokens") or 0
        if spent > budget:
            raise ValueError(f"max_tokens exceeded for {name}")
    return data


def outcomes(rows):
    rates = {key: driver.pass_rate([row.get(key) for row in rows]) for key in OBSERVATIONS}
    rates["proof_given_hidden_failure"] = driver.pass_rate(
        [row.get("proof") for row in rows if row.get("hidden_tests") is False])
    return rates


def costs(rows, key, correct):
    values = [row.get(key) for row in rows]
    missing = values.count(None)
    total = None if missing else sum(values)
    return dict(total=total, missing_attempts=missing,
                per_correct=total / correct if total is not None and correct else None)


def summarize(histories):
    # Held-out verdicts must not select the best attempt or stop the cost clock.
    first = outcomes([h[0] for h in histories])
    final = outcomes([h[-1] for h in histories])
    correct = final["hidden_tests"]["passed"]
    rows = [row for h in histories for row in h]
    repairs = len(rows) - len(histories)
    return dict(task_runs=len(histories), first=first, final=final,
                repair_rounds=dict(total=repairs, mean=repairs / len(histories)),
                tokens=costs(rows, "tokens", correct),
                elapsed_ms=costs(rows, "elapsed_ms", correct))


def compare(paths):
    controls = None
    groups = {}
    for path in paths:
        raw = path.read_bytes()
        try:
            data = read_trial(raw)
        except (ValueError, TypeError, KeyError) as error:
            raise ValueError(f"{path}: {error}") from error
        if controls is None:
            controls = {k: data[k] for k in CONTROL}
        for key, value in controls.items():
            if data[key] != value:
                raise ValueError(f"{path}: unmatched {key}")
        group = groups.setdefault((data["language"], data["condition"]), {})
        trial = data["trial"]
        if trial in group:
            raise ValueError(f"{path}: duplicate trial in group: {trial}")
        group[trial] = (hashlib.sha256(raw).hexdigest(), data["tasks"])

    results = []
    paired = next(iter(groups.values())).keys()
    for (language, condition), group in sorted(groups.items()):
        if group.keys() != paired:
            raise ValueError("all groups must have the same trial IDs")
        sources = {trial: group[trial][0] for trial in sorted(group)}
        histories = [h for _, tasks in group.values() for h in tasks.values()]
        results.append(dict(language=language, condition=condition,
                            manifests_sha256=sources, **summarize(histories)))
    return dict(controls=controls, groups=results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifests", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(compare(args.manifests), indent=2, sort_keys=True, allow_nan=False))
    except (ValueError, OSError) as error:
        parser.error(str(error))
