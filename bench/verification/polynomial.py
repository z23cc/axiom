"""Benchmark inference of cubic prefix identities for quadratic summands."""

import argparse
import hashlib
import json
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from series import measure

# Independent prefix identities for i terms. Clear denominators and move
# negative coefficients to the left to keep all arithmetic defined at i=0.
IDENTITIES = {
    "squares": ("i * i", "6 * {s} + 3 * i * i", "2 * i * i * i + i"),
    "next_squares": ("(i + 1) * (i + 1)", "6 * {s}", "2 * i * i * i + 3 * i * i + i"),
    "cubes": ("3 * i * i + 3 * i + 1", "{s}", "i * i * i"),
    "consecutive": ("i * (i + 1)", "3 * {s} + i", "i * i * i"),
    "odd_squares": ("(2 * i + 1) * (2 * i + 1)", "3 * {s} + i", "4 * i * i * i"),
    "weighted": (
        "2 * i * i + 3 * i + 4",
        "6 * {s}",
        "4 * i * i * i + 3 * i * i + 17 * i",
    ),
    "shifted": ("(i + 2) * (i + 2)", "6 * {s}", "2 * i * i * i + 9 * i * i + 13 * i"),
    "scaled": (
        "5 * i * i + 2 * i + 1",
        "6 * {s} + 9 * i * i",
        "10 * i * i * i + 5 * i",
    ),
}


def program(name, offset=False):
    term, left, right = IDENTITIES[name]
    param = ", start: u64" if offset else ""
    limit = ", start <= 1000000" if offset else ""
    initial = "start" if offset else "0"
    relation = left.format(s="(sum - start)" if offset else "sum") + " == " + right
    lhs = left.replace("i", "n").format(s="(r - start)" if offset else "r")
    rhs = right.replace("i", "n")
    header = f"""pure module sample
fn bounded(n: u64{param}) -> u64
    requires {{ n <= 1000000{limit} }}
    ensures |r| {{ {lhs} <= {rhs}, {lhs} >= {rhs} }}
{{
    let mut i: u64 = 0;
    let mut sum: u64 = {initial};
    while i < n invariant {{ i <= n }}"""
    body = f""" {{
        sum += {term};
        i += 1;
    }}
    sum
}}
"""
    manual = f" invariant {{ {relation} }} decreases {{ n - i }}"
    return header + body, header + manual + body


def programs():
    for name in IDENTITIES:
        yield name, "valid", *program(name)
    for name in ("squares", "cubes", "weighted"):
        yield name + "_offset", "valid", *program(name, offset=True)

    squares, complete = program("squares")
    cubes, _ = program("cubes")
    weighted, _ = program("weighted", offset=True)
    yield "handwritten", "protected", complete, None
    for name, source, old, new in (
        ("wrong_coefficient", cubes, "3 * i * i", "4 * i * i"),
        ("wrong_constant", cubes, "3 * i + 1", "3 * i + 2"),
        ("wrong_lower_bound", cubes, "r >= n * n * n", "r >= n * n * n + 1"),
        ("lost_offset", weighted, "sum: u64 = start", "sum: u64 = 0"),
        ("overflow", cubes, "n <= 1000000", "n <= 3000000"),
        ("stalled", squares, "i += 1", "i += 0"),
        ("false_invariant", squares, "i <= n", "i <= n, sum == i"),
    ):
        if source.count(old) != 1:
            raise ValueError(f"{name}: expected one mutation site")
        yield name, "invalid", source.replace(old, new), None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--require-all", action="store_true", help="fail on unresolved valid cases too"
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "sample.ax"
        for name, kind, source, manual in programs():
            row = {"case": name, "kind": kind, "source": source}
            try:
                row["outcome"] = measure(binary, path, row, manual)
            except (KeyError, TypeError, ValueError, subprocess.TimeoutExpired) as exc:
                row.update(outcome="error", error=str(exc))
            rows.append(row)
    if digest != hashlib.sha256(binary.read_bytes()).hexdigest():
        raise SystemExit("executable changed during measurement")
    totals = Counter(row["outcome"] for row in rows)
    print(
        json.dumps({"binary_sha256": digest, "totals": totals, "rows": rows}, indent=2)
    )
    if totals["error"] or (args.require_all and totals["unresolved"]):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
