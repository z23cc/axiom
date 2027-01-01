"""Check invariant inference for coupled arithmetic progressions in both orders."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from threshold import check, extends_clause, infer

# Initial term, positive stride, initial sum. Each case runs in both orders.
CASES = {
    "triangle": ("0", 1, "0"),
    "odd": ("1", 2, "0"),
    "thirds": ("2", 3, "0"),
    "offset": ("3", 4, "start"),
    "seeded": ("seed", 5, "0"),
    "both": ("seed", 7, "start"),
}


def program(seed, k, start, term_first):
    params = [v for v in (seed, start) if not v.isdecimal()]
    signature = "n: u64" + "".join(f", {v}: u64" for v in params)
    domain = ", ".join(f"{v} <= 1000000" for v in ["n", *params])

    def sides(result, index):
        # Multiply the sum by two. Moving k*i to the left avoids i-1 at zero.
        left = f"2 * {result}"
        right = (f"2 * {start} + " if start != "0" else "") + f"2 * {seed} * {index}"
        if term_first:
            return left, f"{right} + {k} * {index} * ({index} + 1)"
        return f"{left} + {k} * {index}", f"{right} + {k} * {index} * {index}"

    lhs, rhs = sides("r", "n")
    prefix = f"""pure module sample
fn bounded({signature}) -> u64
    requires {{ {domain} }}
    ensures |r| {{ {lhs} <= {rhs}, {lhs} >= {rhs} }}
{{
    let mut i: u64 = 0;
    let mut term: u64 = {seed};
    let mut sum: u64 = {start};
    while i < n invariant {{ i <= n }}"""
    first, second = "sum += term;", f"term += {k};"
    if term_first:
        first, second = second, first
    body = f""" {{
        {first}
        {second}
        i += 1;
    }}
    sum
}}
"""
    left, right = sides("sum", "i")
    manual = f" invariant {{ term == {seed} + {k} * i, {left} == {right} }} decreases {{ n - i }}"
    return prefix + body, prefix + manual + body


def programs():
    for name, args in CASES.items():
        for order in ("sum_first", "term_first"):
            yield f"{name}_{order}", "valid", *program(*args, order == "term_first")

    square, complete = program(*CASES["odd"], False)
    triangle, _ = program(*CASES["triangle"], True)
    dynamic, _ = program(*CASES["both"], True)
    yield "handwritten", "protected", complete, None
    for name, source, old, new in (
        ("wrong_stride", square, "term += 2", "term += 3"),
        (
            "wrong_order",
            triangle,
            "term += 1;\n        sum += term;",
            "sum += term;\n        term += 1;",
        ),
        ("wrong_bound", square, "2 * r + 2 * n >=", "2 * r + 2 * n >"),
        ("lost_offset", dynamic, "sum: u64 = start", "sum: u64 = 0"),
        ("overflow", square, "n <= 1000000", "n <= 5000000000"),
        ("stalled", square, "i += 1", "i += 0"),
        ("bad_invariant", triangle, "i <= n", "i <= n, term == 0"),
    ):
        if source.count(old) != 1:
            raise ValueError(f"{name}: expected one mutation site")
        yield name, "invalid", source.replace(old, new), None


def validate_edit(source, report):
    candidate = report["annotated_source"]
    clauses = report["inferred"]
    if report["total_fns"] != 1 or report["inferred_count"] != len(clauses):
        raise ValueError("inconsistent inference counts")
    if not clauses:
        if source != candidate:
            raise ValueError("source changed without a reported invariant")
        return []
    if any(
        c["kind"] != "invariant" or c["fn"] != "bounded" or c["z3_proven"] is not True
        for c in clauses
    ):
        raise ValueError("only proved loop invariants are permitted")

    # Leave the supplied contract, annotations and either update order intact.
    marker = "{\n        "
    facts = [c["clause"] for c in clauses]
    if extends_clause(source, candidate, marker, facts):
        return facts
    prefix, body = source.split(marker)
    prefix = prefix.rstrip()
    suffix = marker + body
    if not candidate.startswith(prefix) or not candidate.endswith(suffix):
        raise ValueError("original header, annotations or code changed")
    inserted = candidate[len(prefix) : -len(suffix)]
    separator = r"\s*(?:,|\}\s*invariant\s*\{)\s*"
    pattern = (
        r"\s+invariant\s*\{\s*" + separator.join(map(re.escape, facts)) + r"\s*\}\s*"
    )
    if len(set(facts)) != len(facts) or not re.fullmatch(pattern, inserted):
        raise ValueError(f"inferred {facts!r} but emitted {inserted!r}")
    return facts


def measure(binary, path, row, manual):
    source = row["source"]
    row["before"] = check(binary, path, source)
    report = infer(binary, path, source)
    candidate = report["annotated_source"]
    row["annotated_source"] = candidate
    row["added"] = validate_edit(source, report)
    row["after"] = check(binary, path, candidate)
    was = row["before"]["status"] == "PROVEN"
    now = row["after"]["status"] == "PROVEN"
    if (report["proven_before"], report["proven_after"]) != (int(was), int(now)):
        raise ValueError("inference disagrees with uncached checks")
    again = infer(binary, path, candidate)
    if validate_edit(candidate, again) or (
        again["proven_before"],
        again["proven_after"],
    ) != (int(now), int(now)):
        raise ValueError("second inference changed the source or verdict")
    row["idempotent"] = True
    if manual:
        row["manual_source"] = manual
        row["manual"] = check(binary, path, manual)
        if row["manual"]["status"] != "PROVEN":
            raise ValueError("manual proof missing")
    if row["kind"] == "invalid":
        if was or now or row["added"]:
            raise ValueError("negative control proved or edited")
        return "withheld"
    if was:
        if not now or row["added"]:
            raise ValueError("existing proof lost or changed")
        return "already_proven"
    if row["kind"] == "protected":
        raise ValueError("handwritten control not proven")
    if now != bool(row["added"]):
        raise ValueError("unverified edit or unstable proof")
    return "newly_proven" if now else "unresolved"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--require-all", action="store_true", help="also fail on unresolved valid loops"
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
        raise SystemExit("binary changed during measurement")
    totals = Counter(row["outcome"] for row in rows)
    print(
        json.dumps({"binary_sha256": digest, "totals": totals, "rows": rows}, indent=2)
    )
    if totals["error"] or (args.require_all and totals["unresolved"]):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
