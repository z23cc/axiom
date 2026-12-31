"""Join a syntax_inventory log with check.py results for the same checkout."""

import argparse
import csv
import json
import sys
from collections import defaultdict
from pathlib import Path


def matrix(log, report):
    rows = {}
    for row in report["rows"]:
        if "error" in row or row["name"] in rows:
            raise ValueError(row["name"])
        rows[row["name"]] = row
    pending = {name for name, row in rows.items() if row["frontend"] == "accepted"}
    cases = defaultdict(list)
    for line in log:
        if not line.startswith("{"):
            continue
        entry = json.loads(line)
        name = entry["case"]
        pending.remove(name)
        for node in sorted(set(entry["nodes"])):
            cases[node].append(name)
    if pending or not cases:
        raise ValueError(f"Incomplete inventory, missing {sorted(pending)}")
    for node, names in sorted(cases.items()):
        yield [
            node,
            len(names),
            *(
                sum(rows[name].get(key) == value for name in names)
                for key, value in COLUMNS
            ),
            " ".join(sorted(names)),
        ]


COLUMNS = [
    ("proof", "PROVEN"),
    ("proof", "PROOF_FAILED"),
    ("proof", "FALLBACK_SIM"),
    ("interpreter", "matched"),
    ("jit", "matched"),
    ("jit", "unsupported"),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", type=Path)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    with args.inventory.open() as log:
        data = list(matrix(log, json.loads(args.report.read_text())))
    writer = csv.writer(sys.stdout)
    writer.writerow(["variant", "inputs", *(f"{k}_{v}" for k, v in COLUMNS), "cases"])
    writer.writerows(data)


if __name__ == "__main__":
    main()
