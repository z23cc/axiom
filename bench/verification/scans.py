"""Measure loop invariant inference on Vec scans with an arbitrary observed index."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from threshold import infer, invoke

BOUND = " invariant { i <= v.len() }"
RANK = " decreases { v.len() - i }"

MAXIMUM = """pure module scans
fn maximum(v: Vec<u64>, k: u64) -> u64
    requires { k < v.len() }
    ensures |r| { r >= v.get(k) }
{
    let mut best: u64 = 0;
    let mut i: u64 = 0;
    while i < v.len() invariant { i <= v.len(), k >= i || best >= v.get(k) } decreases { v.len() - i } {
        if v.get(i) > best { best = v.get(i); }
        i += 1;
    }
    best
}
"""

LOCATE = """pure module scans
fn locate(v: Vec<u64>, x: u64, k: u64) -> u64
    requires { k < v.len() }
    ensures |r| { r <= v.len(), r == v.len() || v.get(r) == x, k >= r || v.get(k) != x }
{
    let mut i: u64 = 0;
    while i < v.len() invariant { i <= v.len(), k >= i || v.get(k) != x } decreases { v.len() - i } {
        if v.get(i) == x { return i; }
        i += 1;
    }
    i
}
"""

COPY = """pure module scans
fn copy(v: Vec<u64>, k: u64) -> Vec<u64>
    requires { k < v.len() }
    ensures |r| { r.len() == v.len(), r.get(k) == v.get(k) }
{
    let mut out = Vec.new();
    let mut i: u64 = 0;
    while i < v.len() invariant { i <= v.len(), out.len() == i, k >= i || out.get(k) == v.get(k) } decreases { v.len() - i } {
        out.push(v.get(i));
        i += 1;
    }
    out
}
"""

MINIMUM = (
    MAXIMUM.replace("maximum", "minimum")
    .replace(">= v.get(k)", "<= v.get(k)")
    .replace("best: u64 = 0", "best: u64 = U64.MAX")
    .replace("> best", "< best")
)
MASK = (
    COPY.replace("fn copy", "fn mask")
    .replace("== v.get(k)", "== (v.get(k) & 255)")
    .replace("push(v.get(i))", "push(v.get(i) & 255)")
)


def strip_annotations(manual, keep=""):
    source, count = re.subn(r" invariant \{[^{}]+\}" + re.escape(RANK), keep, manual)
    if count != 1:
        raise ValueError("expected one annotated loop")
    return source


def renamed(source):
    names = {
        "v": "values",
        "k": "probe",
        "i": "pos",
        "x": "needle",
        "best": "record",
        "out": "dest",
        "r": "result",
    }
    return re.sub(r"\b\w+\b", lambda m: names.get(m[0], m[0]), source)


def programs():
    for name, manual in (
        ("maximum", MAXIMUM),
        ("minimum", MINIMUM),
        ("locate", LOCATE),
        ("copy", COPY),
        ("mask", MASK),
    ):
        yield name, "valid", strip_annotations(manual), manual
        if name in ("minimum", "locate", "mask"):
            yield (
                name + "_renamed",
                "valid",
                renamed(strip_annotations(manual)),
                renamed(manual),
            )
        if name in ("maximum", "locate", "copy"):
            yield name + "_protected", "protected", manual, None

    for name, manual, keep in (
        ("maximum_bound", MAXIMUM, BOUND),
        ("locate_rank", LOCATE, RANK),
        ("copy_partial", COPY, " invariant { i <= v.len(), out.len() == i }" + RANK),
    ):
        yield name, "valid", strip_annotations(manual, keep), manual

    for name, manual, old, new in (
        ("wrong_maximum", MAXIMUM, "> best", "< best"),
        ("wrong_minimum", MINIMUM, "< best", "> best"),
        ("wrong_match", LOCATE, "v.get(i) == x", "v.get(i) != x"),
        ("skipped_first", LOCATE, "v.get(i) == x", "i > 0 && v.get(i) == x"),
        ("wrong_copy", COPY, "push(v.get(i))", "push(v.get(0))"),
        ("extra_push", COPY, "out.push(v.get(i));", "out.push(v.get(i)); out.push(0);"),
        ("wrong_mask", MASK, "& 255);", "& 127);"),
        ("stalled", MAXIMUM, "i += 1;", "i += 0;"),
        (
            "false_bound",
            COPY,
            "while i < v.len()",
            "while i < v.len() invariant { i < v.len() }",
        ),
    ):
        source = strip_annotations(manual)
        if source.count(old) != 1 or manual.count(old) != 1:
            raise ValueError(f"{name}: expected one mutation site")
        yield name, "invalid", source.replace(old, new), manual.replace(old, new)


def check(binary, path, source, function):
    code, report = invoke(binary, path, source, "check", "--no-cache")
    if report["tier0_diagnostics"] or report["typed_holes"]:
        raise ValueError("unexpected diagnostics or holes")
    (proof,) = report["tier1_verifications"]
    if not proof["symbol"].startswith(f"scans.{function}#"):
        raise ValueError("wrong verification target")
    status = proof["status"]
    if status == "PROVEN":
        if not (
            code == 0
            and report["status"] == "OK"
            and proof["tier"] == "SMT_T1"
            and proof["obligations_checked"] == proof["obligations_proven"] > 0
        ):
            raise ValueError("incomplete proof")
    elif code != 2 or status not in ("PROOF_FAILED", "FALLBACK_SIM"):
        raise ValueError(f"unexpected verdict: {status}")
    return {
        key: proof[key]
        for key in ("status", "obligations_checked", "obligations_proven")
    }


def validate_edit(source, report, function):
    candidate = report["annotated_source"]
    clauses = report["inferred"]
    if report["total_fns"] != 1 or report["inferred_count"] != len(clauses):
        raise ValueError("inconsistent inference counts")
    if not clauses:
        if source != candidate:
            raise ValueError("source changed without reported clauses")
        return []
    if any(
        c["kind"] != "invariant" or c["fn"] != function or c["z3_proven"] is not True
        for c in clauses
    ):
        raise ValueError("only proved invariant insertions are permitted")

    # One loop per input. Freeze everything through its original annotations.
    marker = "{\n        "
    prefix, body = source.split(marker)
    prefix = prefix.rstrip()
    suffix = marker + body
    if not candidate.startswith(prefix) or not candidate.endswith(suffix):
        raise ValueError("signature, contract, annotations or code changed")
    inserted = candidate[len(prefix) : -len(suffix)]
    facts = [c["clause"] for c in clauses]
    if len(set(facts)) != len(facts) or any(
        not f.strip() or re.search(r"[{};]|\brequires\b", f) for f in facts
    ):
        raise ValueError("invalid or duplicate invariant")
    separator = r"\s*(?:,|\}\s*invariant\s*\{)\s*"
    pattern = (
        r"\s+invariant\s*\{\s*" + separator.join(map(re.escape, facts)) + r"\s*\}\s*"
    )
    if not re.fullmatch(pattern, inserted):
        raise ValueError(f"reported {facts!r}, emitted {inserted!r}")
    return facts


def measure(binary, path, row, manual):
    source = row["source"]
    (function,) = re.findall(r"^fn (\w+)\(", source, re.MULTILINE)
    row["before"] = check(binary, path, source, function)
    first = infer(binary, path, source)
    candidate = first["annotated_source"]
    row["annotated_source"] = candidate
    row["added"] = validate_edit(source, first, function)
    row["after"] = check(binary, path, candidate, function)
    was = row["before"]["status"] == "PROVEN"
    now = row["after"]["status"] == "PROVEN"
    if (first["proven_before"], first["proven_after"]) != (int(was), int(now)):
        raise ValueError("proof counts disagree with uncached checks")
    again = infer(binary, path, candidate)
    if validate_edit(candidate, again, function) or (
        again["proven_before"],
        again["proven_after"],
    ) != (int(now), int(now)):
        raise ValueError("second inference changed source or verdict")
    row["idempotent"] = True
    if manual:
        row["manual_source"] = manual
        row["manual"] = check(binary, path, manual, function)
        # A bare loop may fall back even when its mutation still satisfies
        # the contract. Check the same mutation with the original facts too.
        expected = "PROOF_FAILED" if row["kind"] == "invalid" else "PROVEN"
        if row["manual"]["status"] != expected:
            raise ValueError(f"expected {expected} for annotated control")
    if row["kind"] == "invalid":
        if was or now or row["added"]:
            raise ValueError("negative control proved or edited")
        return "withheld"
    if was:
        if not now or row["added"]:
            raise ValueError("existing proof changed")
        return "already_proven"
    if row["kind"] == "protected":
        raise ValueError("missing handwritten proof")
    if now != bool(row["added"]):
        raise ValueError("unverified edit or unstable proof")
    return "newly_proven" if now else "unresolved"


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
        path = Path(tmp) / "scans.ax"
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
