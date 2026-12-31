"""Measure invariant inference for one counter and two additive accumulators."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

GUARD = "while i < n"
BOUND = " invariant { i <= n }"
RANK = " decreases { n - i }"
FULL = " invariant { i <= n, a == i * 2, b == i * 3 }"


def program(
    annotation=BOUND,
    *,
    steps=(2, 3, 1),
    initial=("0", "0"),
    requires="n <= U64.MAX / 5",
    ensures="r == n * 5",
):
    a, b = initial
    params = "".join(f", {v}: u64" for v in initial if v != "0")
    pre = f"    requires {{ {requires} }}\n" if requires else ""
    return f"""pure module loops
fn total(n: u64{params}) -> u64
{pre}    ensures |r| {{ {ensures} }}
{{
    let mut a: u64 = {a};
    let mut b: u64 = {b};
    let mut i: u64 = 0;
    {GUARD}{annotation} {{
        a += {steps[0]};
        b += {steps[1]};
        i += {steps[2]};
    }}
    a + b
}}
"""


def programs():
    yield "bare", "valid", program("")
    yield "bound", "valid", program()
    yield "one_relation", "valid", program(" invariant { i <= n, a == i * 2 }")
    yield "ranked", "valid", program(BOUND + RANK)
    yield (
        "other_rates",
        "valid",
        program(steps=(3, 8, 1), requires="n <= U64.MAX / 11", ensures="r == n * 11"),
    )
    for name, annotation in (("offset_bare", ""), ("offset_bound", BOUND)):
        yield (
            name,
            "valid",
            program(
                annotation,
                initial=("start", "0"),
                requires="n <= (U64.MAX - start) / 5",
                ensures="r == start + n * 5",
            ),
        )
    yield (
        "two_offsets",
        "valid",
        program(
            initial=("left", "right"),
            requires="right <= U64.MAX - left, n <= (U64.MAX - left - right) / 5",
            ensures="r == left + right + n * 5",
        ),
    )
    yield "complete", "protected", program(FULL + RANK)
    yield "wrong_step", "invalid", program(steps=(1, 3, 1))
    yield "wrong_contract", "invalid", program(ensures="r == n * 4")
    yield "extra_false_clause", "invalid", program(ensures="r == n * 5, r == n * 4")
    yield "wrong_invariant", "invalid", program(" invariant { i <= n, a == i }")
    yield "unbounded", "invalid", program(requires="")
    yield "stalled", "invalid", program(steps=(0, 0, 0))
    yield "stalled_ranked", "invalid", program(BOUND + RANK, steps=(0, 0, 0))


def invoke(binary, path, source, *flags):
    path.write_text(source, encoding="utf-8")
    proc = subprocess.run(
        [binary, *flags, "--json", path.name],
        cwd=path.parent,
        text=True,
        capture_output=True,
        timeout=60,
        check=False,
    )
    if proc.returncode not in (0, 2):
        raise ValueError(f"{flags} exit {proc.returncode}: {proc.stderr}")
    return proc.returncode, json.loads(proc.stdout)


def check(binary, path, source):
    code, data = invoke(binary, path, source, "check", "--no-cache")
    if data["tier0_diagnostics"] or data["typed_holes"]:
        raise ValueError("unexpected diagnostics or holes")
    (item,) = data["tier1_verifications"]
    if not item["symbol"].startswith("loops.total#"):
        raise ValueError("wrong function")
    status = item["status"]
    proved = (
        code == 0
        and data["status"] == "OK"
        and item["tier"] == "SMT_T1"
        and item["obligations_proven"] == item["obligations_checked"] > 0
    )
    if (status == "PROVEN") != proved or (code == 0) != proved:
        raise ValueError(f"inconsistent check: {item}")
    return {k: item[k] for k in ("status", "obligations_checked", "obligations_proven")}


def validate_edit(source, report):
    annotated = report["annotated_source"]
    clauses = report["inferred"]
    if report["inferred_count"] != len(clauses) or report["total_fns"] != 1:
        raise ValueError("inconsistent inference counts")
    if not clauses:
        if annotated != source:
            raise ValueError("unreported source change")
        return []
    if any(
        c["kind"] != "invariant" or c["fn"] != "total" or c["z3_proven"] is not True
        for c in clauses
    ):
        raise ValueError("only proved invariants may be added")
    # These generated programs have one fixed insertion site. Everything outside
    # the loop annotations must remain byte-identical, including all contracts.
    prefix, rest = source.split(GUARD)
    old, body = rest.split("{\n        a +=")
    prefix += GUARD
    suffix = "{\n        a +=" + body
    if not annotated.startswith(prefix) or not annotated.endswith(suffix):
        raise ValueError("signature, contract, guard or code changed")
    header = annotated[len(prefix) : -len(suffix)]
    if re.search(r"\brequires\b", header):
        raise ValueError("new precondition")
    additions = [c["clause"] for c in clauses]

    # The CLI may render several reported clauses inside one invariant block.
    # These cases only use arithmetic clauses without nested braces or commas.
    def annotations(text):
        blocks = re.findall(r"invariant\s*\{([^{}]+)\}", text)
        remainder = re.sub(r"invariant\s*\{[^{}]+\}", "", text)
        return [
            f.strip() for block in blocks for f in block.split(",")
        ], remainder.split()

    prior, rank = annotations(old)
    current, new_rank = annotations(header)
    if rank != new_rank:
        raise ValueError("code or decreases annotation changed")
    if current != prior + additions or len(set(current)) != len(current):
        raise ValueError(
            f"invariant mismatch: original={prior}, inferred={additions}, emitted={current}"
        )
    return additions


def manual(name, source):
    # Check that the original domain suffices with known inductive facts.
    a, b = ("i * 3", "i * 8") if name == "other_rates" else ("i * 2", "i * 3")
    if name.startswith("offset_"):
        a = "start + " + a
    if name == "two_offsets":
        a, b = "left + " + a, "right + " + b
    header = f"{GUARD} invariant {{ i <= n, a == {a}, b == {b} }}{RANK}"
    return re.sub(r"while i < n[^\n]+\{\n", header + " {\n", source)


def measure(binary, path, kind, source):
    before = check(binary, path, source)
    code, report = invoke(binary, path, source, "infer-specs")
    if code:
        raise ValueError("infer-specs failed")
    added = validate_edit(source, report)
    annotated = report["annotated_source"]
    after = check(binary, path, annotated)
    was = before["status"] == "PROVEN"
    now = after["status"] == "PROVEN"
    if report["proven_before"] != int(was) or report["proven_after"] != int(now):
        raise ValueError("inference disagrees with uncached verification")
    if kind == "invalid":
        if added or was or now:
            raise ValueError("invalid control proved or changed")
        outcome = "withheld"
    elif was:
        if added or not now:
            raise ValueError("already proved program changed or lost proof")
        outcome = "already_proven"
    elif kind == "protected":
        raise ValueError("complete handwritten proof not recognized")
    elif added and now:
        outcome = "newly_proven"
    elif not added and not now:
        outcome = "unresolved"
    else:
        raise ValueError("unverified edits or unstable verification")
    return {
        "before": before,
        "after": after,
        "added": added,
        "outcome": outcome,
        "annotated_source": annotated,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--require-all",
        action="store_true",
        help="also exit 1 for valid cases that remain unresolved",
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    fingerprint = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "loops.ax"
        for name, kind, source in programs():
            row = {"case": name, "kind": kind, "source": source}
            try:
                row.update(measure(binary, path, kind, source))
                if kind == "valid":
                    row["manual"] = check(binary, path, manual(name, source))
                    if row["manual"]["status"] != "PROVEN":
                        raise ValueError("handwritten control not verified")
            except (KeyError, ValueError, TypeError, subprocess.TimeoutExpired) as exc:
                row.update(outcome="error", error=str(exc))
            rows.append(row)
    if fingerprint != hashlib.sha256(binary.read_bytes()).hexdigest():
        raise SystemExit("executable changed during run")
    totals = Counter(row["outcome"] for row in rows)
    print(
        json.dumps(
            {"binary_sha256": fingerprint, "totals": totals, "rows": rows}, indent=2
        )
    )
    if totals["error"] or (args.require_all and totals["unresolved"]):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
