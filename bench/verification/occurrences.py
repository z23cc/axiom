"""Check Vec occurrence counts across updates with the ordinary Axiom CLI."""

import argparse
import hashlib
import json
import subprocess
import tempfile
from collections import Counter
from pathlib import Path
from textwrap import indent

from threshold import invoke

COUNT = "r.filter(|x| x == key).count()"
PRESERVED = COUNT + " == old(v.filter(|x| x == key).count())"
SWAP_TEMPLATE = """    let t = v.get({i});
    v.set({i}, v.get({j}));
    v.set({j}, t);
"""
SWAP = SWAP_TEMPLATE.format(i=0, j=1)
OVERWRITE = "    v.set(0, v.get(1));\n"
PAIR = "r.get(0) == old(v.get(1)), r.get(1) == old(v.get(0))"


def program(body, post=PRESERVED, pre="v.len() >= 2", extra=""):
    requires = f"    requires {{ {pre} }}\n" if pre else ""
    return f"""pure module occurrences
fn update(take v: Vec<u64>, key: u64{extra}) -> Vec<u64>
{requires}    ensures |r| {{ {post} }}
{{
{body}    v
}}
"""


def cases():
    yield "positions", "control", program(SWAP, PAIR)
    yield "length_only", "control", program(OVERWRITE, "r.len() == old(v.len())")
    yield "wrong_positions", "invalid", program(OVERWRITE, PAIR)

    yield "swap", "valid", program(SWAP)
    yield "swap_literal", "valid", program(SWAP, PRESERVED.replace("== key", "== 7"))
    yield (
        "arbitrary_swap",
        "valid",
        program(
            SWAP_TEMPLATE.format(i="i", j="j"),
            pre="i < v.len(), j < v.len()",
            extra=", i: u64, j: u64",
        ),
    )
    yield (
        "compare_exchange",
        "valid",
        program("    if v.get(0) > v.get(1) {\n" + indent(SWAP, "    ") + "    }\n"),
    )
    yield "count_bound", "valid", program("", COUNT + " <= r.len()", pre="")
    yield "empty_count", "valid", program("", COUNT + " == 0", pre="v.len() == 0")
    yield "bounded_swap", "valid", program(SWAP, COUNT + " <= 2", pre="v.len() == 2")

    yield "overwrite", "invalid", program(OVERWRITE)
    yield (
        "overwrite_literal",
        "invalid",
        program(OVERWRITE, PRESERVED.replace("== key", "== 7")),
    )
    yield "lost_temporary", "invalid", program(OVERWRITE + "    v.set(1, v.get(0));\n")
    yield "duplicate_key", "invalid", program("    v.set(0, key);\n")
    yield (
        "strict_bound",
        "invalid",
        program("", COUNT + " < r.len()", pre="v.len() == 2"),
    )


def measure(binary, path, row):
    code, report = invoke(binary, path, row["source"], "check", "--no-cache")
    if report["tier0_diagnostics"] or report["typed_holes"]:
        raise ValueError(
            f"unexpected diagnostics or holes: {report['tier0_diagnostics']}"
        )
    (proof,) = report["tier1_verifications"]
    row["proof"] = proof
    if (
        not proof["symbol"].startswith("occurrences.update#")
        or proof["tier"] != "SMT_T1"
    ):
        raise ValueError("unexpected proof target or tier")
    status = proof["status"]
    proved = proof["obligations_proven"]
    checked = proof["obligations_checked"]
    if (
        type(proved) is not int
        or type(checked) is not int
        or not 0 <= proved <= checked
    ):
        raise ValueError("invalid obligation counts")
    if status == "PROVEN":
        if code or report["status"] != "OK" or proved != checked or not checked:
            raise ValueError("incomplete proof")
        if row["kind"] == "invalid":
            raise ValueError("false claim proved")
        return "control" if row["kind"] == "control" else "proven"
    if (
        code != 2
        or status not in ("PROOF_FAILED", "FALLBACK_SIM")
        or report["status"] != status
    ):
        raise ValueError(f"unexpected verdict: {status}")
    if row["kind"] == "invalid":
        return "withheld" if status == "FALLBACK_SIM" else "refuted"
    return "unresolved"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "occurrences.ax"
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
