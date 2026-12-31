"""Check the insertion-sort proof CLI and replay positive samples in Axiom."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[2] / "examples/insertion_check/sort.ax"
MAX = 2**64 - 1
SAMPLES = (
    (),
    (MAX,),
    (MAX, 0),
    (0, 1, 2, 3, 4),
    (4, 3, 2, 1, 0),
    (7, 7, 7, 7),
    (3, 1, 3, 0, 1, 2),
    (MAX, 0, MAX, 2**63, 0, 1),
)
ORDERS = {">": "ascending", ">=": "ascending", "<": "descending", "<=": "descending"}


def replace(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"expected one occurrence of {old!r} in {SOURCE}")
    return source.replace(old, new)


def variant(source, op, ranks, rename=False):
    source = replace(source, "v.get(j - 1) > v.get(j)", f"v.get(j - 1) {op} v.get(j)")
    if ranks in ("outer", "both"):
        source = replace(
            source, "while i < v.len()", "while i < v.len() decreases { v.len() - i }"
        )
    if ranks in ("inner", "both"):
        source = replace(source, "v.get(j) {", "v.get(j) decreases { j } {")
    if rename:
        names = {"i": "end", "j": "pos", "t": "saved"}
        source = re.sub(r"\b[ijt]\b", lambda m: names[m[0]], source)
    return source


def cases():
    source = SOURCE.read_bytes().decode()
    for op, label in ((">", "gt"), (">=", "ge"), ("<", "lt"), ("<=", "le")):
        for ranks in ("none", "inner", "outer", "both"):
            yield f"{label}_{ranks}", variant(source, op, ranks), ORDERS[op]
    yield "renamed", variant(source, ">", "none", True), "ascending"
    yield "renamed_both", variant(source, "<=", "both", True), "descending"

    for name, old, new in (
        ("precondition", "-> Vec<u64> {", "-> Vec<u64> requires { v.len() > 0 } {"),
        ("wrong_start", "i: u64 = 0", "i: u64 = 1"),
        ("past_end", "i < v.len()", "i <= v.len()"),
        ("wrong_cursor", "mut j = i", "mut j = 0"),
        ("unguarded", "j > 0 && ", ""),
        ("skip_first", "j > 0 && ", "j > 1 && "),
        ("wrong_comparison", "> v.get(j)", "!= v.get(j)"),
        ("wrong_neighbor", "v.get(j - 1) >", "v.get(i) >"),
        ("lost_element", "let t = v.get(j - 1)", "let t = v.get(j)"),
        ("wrong_destination", "v.set(j, t)", "v.set(i, t)"),
        ("stuck_inner", "j -= 1", "j -= 0"),
        ("skip_outer", "i += 1", "i += 2"),
        ("wrong_inner_rank", "v.get(j) {", "v.get(j) decreases { i } {"),
        ("wrong_outer_rank", "i < v.len() {", "i < v.len() decreases { i } {"),
        (
            "extra_invariant",
            "i < v.len() {",
            "i < v.len() invariant { i <= v.len() } {",
        ),
        ("extra_write", "i += 1;", "v.set(i, 0); i += 1;"),
    ):
        yield name, replace(source, old, new), None
    yield "shadow_index", re.sub(r"\bt\b", "i", source), None


def sample_main(order):
    lines = ["", "fn main() -> u64 {"]
    for i, values in enumerate(SAMPLES, 1):
        lines.append(f"    let mut a{i} = Vec.new();")
        lines.extend(f"    a{i}.push({v});" for v in values)
        lines.append(f"    let b{i} = sort(take a{i});")
        lines.append(f"    if b{i}.len() != {len(values)} {{ return {i}; }}")
        for j, value in enumerate(sorted(values, reverse=order == "descending")):
            lines.append(f"    if b{i}.get({j}) != {value} {{ return {i}; }}")
    return "\n".join(lines + ["    0", "}", ""])


def invoke(path, source, *command):
    path.write_bytes(source)
    result = subprocess.run(
        [*command, path.name],
        cwd=path.parent,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if path.read_bytes() != source:
        raise ValueError("CLI changed the input source")
    return result


def check(binary, path, source, row):
    result = invoke(path, source, binary)
    row["exit"] = result.returncode
    if not result.stdout.strip():
        raise ValueError(f"missing JSON: {result.stderr[:300]}")
    report = json.loads(result.stdout)
    row["report"] = report
    expected = row["expected"]
    if (
        not isinstance(report, dict)
        or report.get("status") != expected
        or result.returncode != (0 if expected == "proven" else 3)
    ):
        raise ValueError(
            f"expected {expected}, received exit {result.returncode}: {report!r}"
        )
    if expected == "proven":
        if (
            report.get("order") != row["order"]
            or report.get("source_sha256") != row["source_sha256"]
        ):
            raise ValueError("wrong order or source digest")
        count = report.get("obligations")
        if type(count) is not int or count <= 0:
            raise ValueError("expected a positive obligation count")


def replay(axiom, path, source, row):
    inferred = invoke(path, source, axiom, "infer-specs", "--json")
    if inferred.returncode:
        raise ValueError("bounds inference failed")
    annotated = json.loads(inferred.stdout)["annotated_source"].encode()
    original, edits = re.subn(rb"invariant\s*\{[^{}]*\}", b"", annotated)
    if edits != 2 or original.split() != source.split():
        raise ValueError("expected only two invariant insertions")
    if "report" in row and row["report"]["annotated_source"].encode() != annotated:
        raise ValueError("inferred source differs from the checker report")
    result = invoke(path, annotated + sample_main(row["order"]).encode(), axiom, "run")
    if result.returncode == 0 and result.stdout.rstrip().endswith("=> 0"):
        row["samples_passed"] = len(SAMPLES)
        return
    raise ValueError(
        f"interpreter failed: {result.stdout[-500:]} {result.stderr[:200]}"
    )


def digest(binary):
    return hashlib.sha256(binary.read_bytes()).hexdigest() if binary else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "binary", nargs="?", type=Path, help="insertion_check executable"
    )
    parser.add_argument(
        "--axiom", type=Path, help="replay positive samples with axiom run"
    )
    args = parser.parse_args()
    if not args.binary and not args.axiom:
        parser.error("supply the checker binary or --axiom")
    binary = args.binary.resolve(strict=True) if args.binary else None
    axiom = args.axiom.resolve(strict=True) if args.axiom else None
    hashes = (digest(binary), digest(axiom))
    rows: list[dict] = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "insertion.ax"
        for name, text, order in cases():
            if not binary and not order:
                continue
            source = text.encode()
            row = {
                "case": name,
                "order": order,
                "expected": "proven" if order else "unsupported",
                "source_sha256": hashlib.sha256(source).hexdigest(),
            }
            try:
                if binary:
                    check(binary, path, source, row)
                if axiom and order:
                    replay(axiom, path, source, row)
            except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
                row["error"] = str(exc)
            rows.append(row)
    if hashes != (digest(binary), digest(axiom)):
        raise SystemExit("executable changed during measurement")
    totals = Counter(
        row["report"]["status"]
        for row in rows
        if "report" in row and "error" not in row
    )
    totals["samples_passed"] = sum(row.get("samples_passed", 0) for row in rows)
    totals["errors"] = sum("error" in row for row in rows)
    print(
        json.dumps(
            {
                "binary_sha256": hashes[0],
                "axiom_sha256": hashes[1],
                "totals": totals,
                "rows": rows,
            },
            indent=2,
        )
    )
    if totals["errors"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
