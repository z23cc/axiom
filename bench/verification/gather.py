"""Measure Tier 1 proofs for indirect reads through a vector of indices."""

import argparse
import hashlib
import json
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from threshold import invoke

BOUNDS = "Range.new(0, ids.len()).all(|i| ids[i] < v.len())"
PAIR = "k > 0, k < ids.len()"
PREV = "v[ids[i - 1]]"
CURR = "v[ids[i]]"
ORDERED = f"Range.new(1, ids.len()).all(|i| {PREV} <= {CURR})"
AT_K = "v[ids[k - 1]] <= v[ids[k]]"


def query(body, *pre, post="r == true", indexed=False):
    params = "v: Vec<u64>, ids: Vec<u64>" + (", k: u64" if indexed else "")
    requires = f"    requires {{ {', '.join(pre)} }}\n" if pre else ""
    return f"""pure module gather
fn query({params}) -> bool
{requires}    ensures |r| {{ {post} }}
{{
    {body}
}}
"""


def cases():
    expanded = (
        f"Range.new(1, ids.len()).all(|i| ({PREV} < {CURR} || {PREV} == {CURR})"
        f" && !({PREV} > {CURR}))"
    )
    for name, source in (
        (
            "index_bound",
            query("ids[k] < v.len()", BOUNDS, "k < ids.len()", indexed=True),
        ),
        ("ordered_pair", query(AT_K, BOUNDS, ORDERED, PAIR, indexed=True)),
        (
            "descending_pair",
            query(
                "v[ids[k - 1]] >= v[ids[k]]",
                BOUNDS,
                ORDERED.replace("<=", ">="),
                PAIR,
                indexed=True,
            ),
        ),
        ("empty", query(ORDERED, BOUNDS, "ids.len() == 0")),
        ("singleton", query(ORDERED, BOUNDS, "ids.len() == 1")),
        ("boolean_pair", query(AT_K, BOUNDS, expanded, PAIR, indexed=True)),
        ("boolean_equivalence", query(expanded, BOUNDS, post=f"r == {ORDERED}")),
    ):
        yield name, "valid", source

    # A universal order assumption cannot substitute for bounds on ids.
    for name, source in (
        ("bounds_only", query(ORDERED, BOUNDS)),
        (
            "strict_pair",
            query("v[ids[k - 1]] < v[ids[k]]", BOUNDS, ORDERED, PAIR, indexed=True),
        ),
        (
            "reverse_pair",
            query("v[ids[k - 1]] >= v[ids[k]]", BOUNDS, ORDERED, PAIR, indexed=True),
        ),
        ("missing_bounds", query(f"Range.new(0, ids.len()).all(|i| {CURR} == {CURR})")),
        ("unsafe_precondition", query(AT_K, ORDERED, PAIR, indexed=True)),
        ("unsafe_read", query("v[ids[k]] == v[ids[k]]", "k < ids.len()", indexed=True)),
        (
            "off_by_one",
            query(
                "v[ids[k]] == v[ids[k]]",
                BOUNDS.replace(" < ", " <= "),
                "k < ids.len()",
                indexed=True,
            ),
        ),
        ("unsafe_previous", query(ORDERED.replace("new(1,", "new(0,"), BOUNDS)),
    ):
        yield name, "invalid", source


def measure(binary, path, row):
    code, report = invoke(binary, path, row["source"], "check", "--no-cache")
    if report["tier0_diagnostics"] or report["typed_holes"]:
        raise ValueError(
            f"unexpected diagnostics or holes: {report['tier0_diagnostics']}"
        )
    (proof,) = report["tier1_verifications"]
    row["proof"] = proof
    if not proof["symbol"].startswith("gather.query#") or proof["tier"] != "SMT_T1":
        raise ValueError("unexpected target or tier")
    status = proof["status"]
    checked, proved = proof["obligations_checked"], proof["obligations_proven"]
    if (
        type(checked) is not int
        or type(proved) is not int
        or not 0 <= proved <= checked
    ):
        raise ValueError("invalid obligation counts")
    if status == "PROVEN":
        if code or report["status"] != "OK" or proved != checked or not checked:
            raise ValueError("incomplete proof")
        if row["kind"] != "valid":
            raise ValueError("invalid or unsafe claim proved")
        return "proven"
    if (
        code != 2
        or status not in ("PROOF_FAILED", "FALLBACK_SIM")
        or report["status"] != status
    ):
        raise ValueError(f"inconsistent verdict: {status}")
    if row["kind"] == "valid":
        return "unresolved"
    return "failed_proof" if status == "PROOF_FAILED" else "fallback"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "gather.ax"
        for name, kind, source in cases():
            row = {"case": name, "kind": kind, "source": source}
            try:
                row["outcome"] = measure(binary, path, row)
            except (
                KeyError,
                TypeError,
                ValueError,
                OSError,
                subprocess.TimeoutExpired,
            ) as exc:
                row.update(outcome="error", error=str(exc))
            rows.append(row)
    if digest != hashlib.sha256(binary.read_bytes()).hexdigest():
        raise SystemExit("executable changed during measurement")
    totals = Counter(row["outcome"] for row in rows)
    print(
        json.dumps({"binary_sha256": digest, "totals": totals, "rows": rows}, indent=2)
    )
    if totals["error"] or totals["unresolved"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
