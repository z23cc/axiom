"""Measure Tier 1 verification of bounded Vec predicates via Axiom check."""

import argparse
import hashlib
import json
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

FIND = "Range.new(0, v.len()).any(|i| v[i] == x)"
ORDERED = "Range.new(1, v.len()).all(|i| v[i - 1] <= v[i])"
INDEX = "k > 0, k < v.len()"
VALUE_ARGS = "v: Vec<u64>, x: u64"
INDEX_ARGS = "v: Vec<u64>, k: u64"


def query(args, body, post="r == true", pre=""):
    requires = f"    requires {{ {pre} }}\n" if pre else ""
    return f"""pure module quantifiers
fn query({args}) -> bool
{requires}    ensures |r| {{ {post} }}
{{
    {body}
}}
"""


def cases():
    # Plain indexing controls keep a broken CLI from looking like a baseline
    # where the quantifier feature merely falls back.
    yield (
        "index_equal",
        "control_true",
        query(INDEX_ARGS, "v[k] == v.get(k)", pre="k < v.len()"),
    )
    yield (
        "index_unequal",
        "control_false",
        query(INDEX_ARGS, "v[k] != v.get(k)", pre="k < v.len()"),
    )

    witness = "k < v.len(), v.get(k) == x"
    for name, program in (
        ("contains", query(VALUE_ARGS, "v.contains(x)", f"r == {FIND}")),
        (
            "any_get",
            query(
                "v: Vec<u64>, x: u64",
                "Range.new(0, v.len()).any(|p| v.get(p) == x)",
                "r == v.contains(x)",
            ),
        ),
        (
            "absence",
            query(
                VALUE_ARGS,
                "!v.contains(x)",
                "r == Range.new(0, v.len()).all(|i| v.get(i) != x)",
            ),
        ),
        ("witness_any", query(VALUE_ARGS + ", k: u64", FIND, pre=witness)),
        (
            "witness_contains",
            query(VALUE_ARGS + ", k: u64", "v.contains(x)", pre=witness),
        ),
        (
            "ordered_pair",
            query(INDEX_ARGS, "v.get(k - 1) <= v.get(k)", pre=f"{INDEX}, {ORDERED}"),
        ),
        (
            "descending_pair",
            query(
                INDEX_ARGS,
                "v[k - 1] > v[k]",
                pre=f"{INDEX}, Range.new(1, v.len()).all(|i| v.get(i - 1) > v.get(i))",
            ),
        ),
        (
            "no_inversion",
            query(
                "v: Vec<u64>",
                "!Range.new(1, v.len()).any(|i| v.get(i - 1) > v.get(i))",
                f"r == {ORDERED}",
            ),
        ),
        (
            "interval",
            query(
                INDEX_ARGS + ", lo: u64, hi: u64",
                "v[k] >= lo && v.get(k) <= hi",
                pre="k < v.len(), Range.new(0, v.len()).all(|i| v.get(i) >= lo && v[i] <= hi)",
            ),
        ),
        (
            "boolean",
            query(
                "v: Vec<u64>",
                "Range.new(0, v.len()).all(|n| v.get(n) != 0 && v[n] < 8)",
                "r == Range.new(0, v.len()).all(|i| !(v[i] == 0 || v[i] >= 8))",
            ),
        ),
        ("singleton_ordered", query("v: Vec<u64>", ORDERED, pre="v.len() == 1")),
        ("empty_any", query(VALUE_ARGS, FIND, "r == false", "v.len() == 0")),
        ("empty_ordered", query("v: Vec<u64>", ORDERED, pre="v.len() == 0")),
    ):
        yield name, "valid", program

    for name, program in (
        ("negated_contains", query(VALUE_ARGS, "!v.contains(x)", f"r == {FIND}")),
        (
            "all_is_contains",
            query(
                VALUE_ARGS,
                "v.contains(x)",
                "r == Range.new(0, v.len()).all(|i| v[i] == x)",
            ),
        ),
        ("always_sorted", query("v: Vec<u64>", ORDERED)),
        (
            "excluded_head",
            query(
                VALUE_ARGS,
                "Range.new(1, v.len()).any(|i| v[i] == x)",
                pre="v.len() == 1, v[0] == x",
            ),
        ),
        (
            "strict_pair",
            query(INDEX_ARGS, "v[k - 1] < v[k]", pre=f"{INDEX}, {ORDERED}"),
        ),
    ):
        yield name, "invalid", program

    for name, program in (
        ("start_two", query(VALUE_ARGS, "Range.new(2, v.len()).any(|i| v[i] == x)")),
        (
            "dynamic_start",
            query(VALUE_ARGS + ", k: u64", "Range.new(k, v.len()).any(|i| v[i] == x)"),
        ),
        (
            "dynamic_end",
            query(VALUE_ARGS + ", k: u64", "Range.new(0, k).any(|i| v[i] == x)"),
        ),
        (
            "other_vector",
            query(VALUE_ARGS + ", w: Vec<u64>", "Range.new(0, v.len()).any(|i| w[i] == x)"),
        ),
        (
            "unsafe_previous",
            query(VALUE_ARGS, "Range.new(0, v.len()).any(|i| v[i - 1] == x)"),
        ),
        (
            "next_index",
            query(VALUE_ARGS, "Range.new(0, v.len()).any(|i| v.get(i + 1) == x)"),
        ),
        (
            "captured_index",
            query(VALUE_ARGS + ", k: u64", "Range.new(0, v.len()).any(|i| v[k] == x)"),
        ),
        (
            "arithmetic",
            query(VALUE_ARGS, "Range.new(0, v.len()).any(|i| v[i] + 1 == x)"),
        ),
        (
            "bool_capture",
            query(
                VALUE_ARGS + ", flag: bool",
                "Range.new(0, v.len()).any(|i| flag && v[i] == x)",
            ),
        ),
        ("bool_elements", query("v: Vec<bool>, x: bool", FIND)),
        (
            "unsupported_pre",
            query(
                VALUE_ARGS,
                "v.get(0) == x",
                pre="v.len() > 0, Range.new(2, v.len()).all(|i| v[i] == x)",
            ),
        ),
    ):
        yield name, "unsupported", program


def check(binary, path, source):
    path.write_bytes(source.encode())
    result = subprocess.run(
        [binary, "check", "--no-cache", "--json", path.name],
        cwd=path.parent,
        text=True,
        capture_output=True,
        timeout=60,
        check=False,
    )
    if path.read_bytes() != source.encode():
        raise ValueError("checker changed the source")
    if result.returncode not in (0, 2):
        raise ValueError(f"check exit {result.returncode}: {result.stderr[:300]}")
    report = json.loads(result.stdout)
    if (
        report["module"] != "quantifiers"
        or report["tier0_diagnostics"]
        or report["typed_holes"]
    ):
        raise ValueError(
            f"unexpected module, diagnostics or holes: {report['tier0_diagnostics']}"
        )
    (proof,) = report["tier1_verifications"]
    if (
        not proof["symbol"].startswith("quantifiers.query#")
        or proof["tier"] != "SMT_T1"
    ):
        raise ValueError("unexpected proof target or tier")
    status = proof["status"]
    checked, proved = proof["obligations_checked"], proof["obligations_proven"]
    if (
        type(checked) is not int
        or type(proved) is not int
        or not 0 <= proved <= checked
    ):
        raise ValueError("invalid obligation counts")
    if status == "PROVEN":
        if (
            result.returncode != 0
            or report["status"] != "OK"
            or not checked
            or proved != checked
        ):
            raise ValueError("incomplete proof")
    elif (
        status not in ("FALLBACK_SIM", "PROOF_FAILED")
        or report["status"] != status
        or result.returncode != 2
    ):
        raise ValueError(f"inconsistent verdict: {status}")
    if status == "PROOF_FAILED":
        counterexample = proof["counterexample"]
        if (
            proved == checked
            or not counterexample
            or counterexample["fault"] != "postcondition_violated"
        ):
            raise ValueError(f"expected a failing postcondition, got {counterexample}")
    return proof


def classify(kind, status):
    if kind == "unsupported":
        if status != "FALLBACK_SIM":
            raise ValueError("unsupported expression did not fall back")
        return "fallback"
    if status == "FALLBACK_SIM" and kind in ("valid", "invalid"):
        return "unresolved_" + kind
    expected = "PROVEN" if kind in ("valid", "control_true") else "PROOF_FAILED"
    if status != expected:
        raise ValueError(f"expected {expected}, got {status}")
    return {"valid": "proven", "invalid": "refuted"}.get(kind, "control")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--require-all",
        action="store_true",
        help="also fail on unresolved supported cases",
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "quantifiers.ax"
        for name, kind, source in cases():
            row = {"case": name, "kind": kind, "source": source}
            try:
                proof = check(binary, path, source)
                row["proof"] = proof
                row["outcome"] = classify(kind, proof["status"])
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
    if totals["error"] or (
        args.require_all
        and (totals["unresolved_valid"] or totals["unresolved_invalid"])
    ):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
