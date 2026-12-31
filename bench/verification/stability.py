"""Check insertion_check stability reports against independently tagged swaps."""

import argparse
import hashlib
import json
import operator
import re
import subprocess
import tempfile
from collections import Counter
from itertools import product
from pathlib import Path

from insertion import cases, check, digest

COMPARE = {">": operator.gt, ">=": operator.ge, "<": operator.lt, "<=": operator.le}


def replay(keys, op):
    # Each tag is an original position. Moving tags keeps ties observable.
    tags = list(range(len(keys)))
    for end in range(len(keys)):
        j = end
        while j > 0 and COMPARE[op](keys[tags[j - 1]], keys[tags[j]]):
            tags[j - 1], tags[j] = tags[j], tags[j - 1]
            j -= 1
    return tags


def sample_counts(op):
    total = changed = 0
    for size in range(6):
        for keys in product(range(3), repeat=size):
            tags = replay(keys, op)
            stable = sorted(
                range(size), key=keys.__getitem__, reverse=op.startswith("<")
            )
            if [keys[i] for i in tags] != [keys[i] for i in stable]:
                raise ValueError("replayed keys are out of order")
            # A non-strict insertion crosses every earlier equal key.
            if (tags != stable) != (op in (">=", "<=") and len(set(keys)) < size):
                raise ValueError(f"unexpected tag order for {op} on {keys}")
            changed += tags != stable
            total += 1
    return {"inputs": total, "unstable": changed}


def validate(text, report, order):
    if order is None:
        if report.get("stability") is not None:
            raise ValueError("unsupported input received a stability claim")
        return "unsupported"

    (op,) = re.findall(r"v\.get\(\w+ - 1\) (>=?|<=?) v\.get\(\w+\)", text)
    if report.get("comparison", op) != op:
        raise ValueError("comparison does not match source")
    stability = report["stability"]
    count = stability["obligations"]
    witness = stability["witness"]
    if type(count) is not int:
        raise ValueError("non-integer stability obligation count")
    if op in (">", "<"):
        if stability["status"] != "proven" or count <= 0 or witness is not None:
            raise ValueError("strict comparison requires a stability proof")
        return "stable"

    if stability["status"] != "counterexample" or count != 0:
        raise ValueError("non-strict comparison requires a counterexample")
    for field in ("keys", "before", "after"):
        pair = witness[field]
        if (
            not isinstance(pair, list)
            or len(pair) != 2
            or any(type(v) is not int for v in pair)
        ):
            raise ValueError(f"invalid witness {field}")
    keys = witness["keys"]
    if keys != [0, 0] or witness["before"] != [0, 1]:
        raise ValueError("expected the equal-key witness with original position tags")
    after = replay(keys, op)
    if after != [1, 0] or witness["after"] != after:
        raise ValueError("witness did not replay as a reversal of equal keys")
    return "counterexample"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    initial = digest(binary)
    samples = {op: sample_counts(op) for op in COMPARE}
    rows: list[dict] = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "insertion.ax"
        for name, text, order in cases():
            source = text.encode()
            row = {
                "case": name,
                "order": order,
                "expected": "proven" if order else "unsupported",
                "source_sha256": hashlib.sha256(source).hexdigest(),
            }
            try:
                check(binary, path, source, row)
                row["outcome"] = validate(text, row["report"], order)
            except (
                OSError,
                KeyError,
                TypeError,
                ValueError,
                subprocess.TimeoutExpired,
            ) as exc:
                row.update(outcome="error", error=str(exc))
            rows.append(row)
    if initial != digest(binary):
        raise SystemExit("executable changed during measurement")
    totals = Counter(row["outcome"] for row in rows)
    print(
        json.dumps(
            {
                "binary_sha256": initial,
                "samples": samples,
                "totals": totals,
                "rows": rows,
            },
            indent=2,
        )
    )
    if totals["error"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
