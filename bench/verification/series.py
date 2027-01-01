"""Measure inference of quadratic invariants for sums of affine terms."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from threshold import check, extends_clause, infer

# term, left and right sides of the integer identity for the first i terms.
# Keeping factors of two avoids division and avoids i - 1 at zero.
IDENTITIES = {
    "square": ("2 * i + 1", "{s}", "i * i"),
    "triangle": ("i", "2 * {s} + i", "i * i"),
    "triangle_next": ("i + 1", "2 * {s}", "i * (i + 1)"),
    "three_two": ("3 * i + 2", "2 * {s}", "3 * i * i + i"),
    "four_three": ("4 * i + 3", "{s}", "2 * i * i + i"),
    "five_one": ("5 * i + 1", "2 * {s} + 3 * i", "5 * i * i"),
    "seven_four": ("7 * i + 4", "2 * {s}", "7 * i * i + i"),
}
BODY = "{\n        sum +="


def program(name, offset=False):
    term, lhs, rhs = IDENTITIES[name]
    param = ", start: u64" if offset else ""
    limit = ", start <= 1000000" if offset else ""
    first = "start" if offset else "0"
    invariant = lhs.format(s="(sum - start)" if offset else "sum") + " == " + rhs
    left = lhs.replace("i", "n").format(s="(r - start)" if offset else "r")
    right = rhs.replace("i", "n")
    prefix = f"""pure module sample
fn bounded(n: u64{param}) -> u64
    requires {{ n <= 1000000{limit} }}
    ensures |r| {{ {left} <= {right}, {left} >= {right} }}
{{
    let mut i: u64 = 0;
    let mut sum: u64 = {first};
    while i < n invariant {{ i <= n }}"""
    body = f""" {{
        sum += {term};
        i += 1;
    }}
    sum
}}
"""
    manual = f" invariant {{ {invariant} }} decreases {{ n - i }}"
    return prefix + body, prefix + manual + body


def programs():
    for name in IDENTITIES:
        yield name, "valid", *program(name)
    for name in ("square", "triangle", "three_two"):
        yield name + "_offset", "valid", *program(name, offset=True)

    square, full = program("square")
    yield "handwritten", "protected", full, None
    triangle, _ = program("triangle")
    for name, source, old, new in (
        ("wrong_coefficient", square, "2 * i + 1", "3 * i + 1"),
        ("wrong_constant", square, "2 * i + 1", "2 * i"),
        ("wrong_bound", square, "r >= n * n", "r >= n * n + 1"),
        ("overflow", square, "n <= 1000000", "n <= 5000000000"),
        ("stalled", triangle, "i += 1", "i += 0"),
        ("skip", square, "i += 1", "i += 2"),
        ("bad_invariant", square, "i <= n", "i <= n, sum == i"),
    ):
        if source.count(old) != 1:
            raise ValueError(f"{name}: expected exactly one mutation site")
        yield name, "invalid", source.replace(old, new), None


def validate_edit(source, report):
    clauses = report["inferred"]
    candidate = report["annotated_source"]
    if report["inferred_count"] != len(clauses) or report["total_fns"] != 1:
        raise ValueError("inconsistent inference counts")
    if not clauses:
        if candidate != source:
            raise ValueError("source changed without an inferred clause")
        return []
    if any(
        c["fn"] != "bounded" or c["kind"] != "invariant" or c["z3_proven"] is not True
        for c in clauses
    ):
        raise ValueError("only proven loop invariants may be added")

    # Restrict edits to the gap between the handwritten annotations and body.
    added = [c["clause"] for c in clauses]
    if extends_clause(source, candidate, BODY, added):
        return added
    prefix, tail = source.split(BODY)
    prefix = prefix.rstrip()
    suffix = BODY + tail
    if not candidate.startswith(prefix) or not candidate.endswith(suffix):
        raise ValueError("signature, contract, handwritten annotations or code changed")
    inserted = candidate[len(prefix) : -len(suffix)]
    separator = r"\s*(?:,|\}\s*invariant\s*\{)\s*"
    pattern = (
        r"\s+invariant\s*\{\s*" + separator.join(map(re.escape, added)) + r"\s*\}\s*"
    )
    if len(set(added)) != len(added) or not re.fullmatch(pattern, inserted):
        raise ValueError(f"reported {added!r}, emitted {inserted!r}")
    return added


def measure(binary, path, row, manual):
    source = row["source"]
    row["before"] = check(binary, path, source)
    first = infer(binary, path, source)
    candidate = first["annotated_source"]
    row["annotated_source"] = candidate
    row["added"] = validate_edit(source, first)
    row["after"] = check(binary, path, candidate)
    was = row["before"]["status"] == "PROVEN"
    now = row["after"]["status"] == "PROVEN"
    if (first["proven_before"], first["proven_after"]) != (int(was), int(now)):
        raise ValueError("reported proof counts disagree with uncached checks")
    second = infer(binary, path, candidate)
    if validate_edit(candidate, second) or (
        second["proven_before"],
        second["proven_after"],
    ) != (int(now), int(now)):
        raise ValueError("second inference changed the source, clauses or verdict")
    row["idempotent"] = True
    if manual:
        row["manual_source"] = manual
        row["manual"] = check(binary, path, manual)
        if row["manual"]["status"] != "PROVEN":
            raise ValueError("manual control not verified")
    if row["kind"] == "invalid":
        if was or now or row["added"]:
            raise ValueError("negative control was proved or changed")
        return "withheld"
    if was:
        if not now or row["added"]:
            raise ValueError("existing proof lost or source changed")
        return "already_proven"
    if row["kind"] == "protected":
        raise ValueError("handwritten proof missing")
    if now != bool(row["added"]):
        raise ValueError("unverified edit or unstable verification")
    return "newly_proven" if now else "unresolved"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--require-all", action="store_true", help="fail on unresolved valid series too"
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
    if hashlib.sha256(binary.read_bytes()).hexdigest() != digest:
        raise SystemExit("binary changed during measurement")
    totals = Counter(r["outcome"] for r in rows)
    print(
        json.dumps({"binary_sha256": digest, "totals": totals, "rows": rows}, indent=2)
    )
    if totals["error"] or (args.require_all and totals["unresolved"]):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
