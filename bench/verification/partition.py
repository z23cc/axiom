"""Benchmark local boundary proofs for bisection over a Vec."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from scans import measure

# Comparison at r - 1 and at r, respectively. No ordering premise on v.
BOUNDS = {
    "ascending_lower": ("<", ">="),
    "ascending_upper": ("<=", ">"),
    "descending_lower": (">", "<="),
    "descending_upper": (">=", "<"),
}


def program(name):
    left, right = BOUNDS[name]
    header = f"""pure module scans
fn partition(v: Vec<u64>, key: u64) -> u64
    ensures |r| {{ r <= v.len(), r == 0 || v.get(r - 1) {left} key, r == v.len() || v.get(r) {right} key }}
{{
    let mut lo: u64 = 0;
    let mut hi: u64 = v.len();
    while lo < hi decreases {{ hi - lo }}"""
    body = f""" {{
        let mid = lo + (hi - lo) / 2;
        if v.get(mid) {left} key {{ lo = mid + 1; }} else {{ hi = mid; }}
    }}
    lo
}}
"""
    facts = (
        " invariant { lo <= hi, hi <= v.len(), "
        f"lo == 0 || v.get(lo - 1) {left} key, "
        f"hi == v.len() || v.get(hi) {right} key }}"
    )
    return header + body, header + facts + body


def renamed(source):
    names = {
        "partition": "bisect",
        "v": "values",
        "key": "needle",
        "lo": "left",
        "hi": "right",
        "mid": "center",
        "r": "answer",
    }
    return re.sub(r"\b\w+\b", lambda m: names.get(m[0], m[0]), source)


def programs():
    for name in BOUNDS:
        source, manual = program(name)
        yield name, "valid", source, manual
        yield name + "_renamed", "valid", renamed(source), renamed(manual)
        yield name + "_protected", "protected", manual, None

    for name, base, old, new in (
        ("include_equal", "ascending_lower", "v.get(mid) < key", "v.get(mid) <= key"),
        ("exclude_equal", "descending_upper", "v.get(mid) >= key", "v.get(mid) > key"),
        ("wrong_successor", "ascending_lower", "v.get(r) >= key", "v.get(r) > key"),
        (
            "wrong_predecessor",
            "descending_lower",
            "v.get(r - 1) > key",
            "v.get(r - 1) < key",
        ),
        ("stalled_lo", "ascending_lower", "lo = mid + 1", "lo = mid"),
        ("stalled_hi", "ascending_lower", "hi = mid;", "hi = mid + 1;"),
        ("underflow", "ascending_lower", "hi = mid;", "hi = mid - 1;"),
        ("relative_mid", "ascending_lower", "lo + (hi - lo)", "(hi - lo)"),
        ("past_end", "ascending_lower", "\n    lo\n", "\n    lo + 1\n"),
        (
            "false_bound",
            "ascending_lower",
            "while lo < hi",
            "while lo < hi invariant { lo < hi }",
        ),
    ):
        source, manual = program(base)
        if source.count(old) != 1 or manual.count(old) != 1:
            raise ValueError(f"{name}: expected a single mutation site")
        yield name, "invalid", source.replace(old, new), manual.replace(old, new)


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
