"""Compare proof coverage on fixed identities and deliberately wrong variants."""
import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

# Each row is a postcondition RHS, a correct body and an incorrect body.
# x and y are unrestricted u64. A shift by 64 or more stops, so k is below 64.
CASES = {
    "alignment": ("x & (18446744073709551615 ^ ((1 << k) - 1))",
                  "x - (x % (1 << k))", "x % (1 << k)"),
    "project_twice": ("x % (1 << k)",
                      "(x % (1 << k)) % (1 << k)", "(x % (1 << k)) % 2"),
    "distribute_xor": ("(x ^ y) % (1 << k)",
                       "(x % (1 << k)) ^ (y % (1 << k))", "(x % (1 << k)) ^ y"),
    "zero_extend": ("x & ((1 << k) - 1)",
                    "x % (1 << k)", "x % (1 << (k ^ 1))"),
    "merge_fields": ("(x & (18446744073709551615 ^ ((1 << k) - 1))) | (y & ((1 << k) - 1))",
                     "(x ^ (x % (1 << k))) | (y % (1 << k))", "x | (y % (1 << k))"),
    "choose_lane": ("(if x < y { x } else { y }) & ((1 << k) - 1)",
                    "if x < y { x % (1 << k) } else { y % (1 << k) }",
                    "if x < y { x % (1 << k) } else { y }"),
    "bounded_count": ("x & ((1 << (k & 7)) - 1)",
                      "x % (1 << (k & 7))", "x % (1 << (k & 3))"),
    "clear_parity": ("(x & ((1 << k) - 1)) & 18446744073709551614",
                     "(x % (1 << k)) & 18446744073709551614", "(x % (1 << k)) & 1"),
}


def programs():
    for name, (rhs, good, bad) in CASES.items():
        for variant, body in (("valid", good), ("mutant", bad)):
            yield name, variant, (
                "pure module transfer\nfn f(x: u64, y: u64, k: u64) -> u64\nrequires { k < 64 }\n"
                f"ensures |r| {{ r == ({rhs}) }}\n{{ {body} }}\n"
            )


def measure(binary, path):
    proc = subprocess.run([binary, "check", "--no-cache", "--json", path],
                          capture_output=True, text=True, timeout=60)
    if proc.returncode not in (0, 2):
        raise RuntimeError(proc.stderr)
    report = json.loads(proc.stdout)
    if report["tier0_diagnostics"]:
        raise ValueError(report["tier0_diagnostics"])
    row, = report["tier1_verifications"]
    status = row["status"]
    if status not in ("PROVEN", "PROOF_FAILED", "FALLBACK_SIM") or (
            (proc.returncode == 0) != (status == "PROVEN")):
        raise ValueError(row)
    return row


def replay(binary, path, case, counterexample):
    if counterexample["fault"] != "postcondition_violated":
        raise ValueError(counterexample)
    witness = counterexample["minimal_counterexample"]
    args = ", ".join(str(int(witness[key])) for key in ("x", "y", "k"))
    rhs, good, bad = CASES[case]
    # Compare all three expressions at the reported input without assuming the contract.
    path.write_text(
        "pure module transfer\nfn compare(x: u64, y: u64, k: u64) -> u64 {\n"
        f"    let expected = {rhs};\n"
        f"    if ({good}) == expected && ({bad}) != expected {{ 1 }} else {{ 0 }}\n"
        f"}}\nfn main() -> u64 {{ compare({args}) }}\n"
    )
    for flags in ([], ["--jit"]):
        proc = subprocess.run([binary, "run", path, *flags], capture_output=True,
                              text=True, timeout=60, check=True)
        if not re.search(r"=> 1\s*$", proc.stdout):
            raise ValueError((case, flags, witness, proc.stdout))
    return ["interpreter", "jit"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "transfer.ax"
        for case, kind, source in programs():
            path.write_text(source)
            result = measure(binary, path)
            if kind == "mutant" and result["status"] == "PROOF_FAILED":
                result["replayed"] = replay(binary, path, case, result["counterexample"])
            rows.append(dict(case=case, kind=kind, source=source, **result))
    totals = {k: Counter(r["status"] for r in rows if r["kind"] == k)
              for k in ("valid", "mutant")}
    print(json.dumps(dict(binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                          totals=totals, rows=rows), indent=2))
    if totals["valid"]["PROOF_FAILED"] or totals["mutant"]["PROVEN"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
