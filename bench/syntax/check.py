"""Replay the reviewed, repository-local language corpus on one compiler."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent
GAPS = {
    "fail_payload_propagation": "cannot use `?` here",
    "union_unit_variant": "does not know which type",
    "union_named_payload": "supports up to 1 payload field",
    "union_option_inference": "does not know which type",
}


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def check(binary, path, case, row):
    path.write_text(case["source"])

    def invoke(command, *args):
        return subprocess.run(
            [binary, command, path, *args],
            check=False,
            capture_output=True,
            text=True,
            timeout=20,
        )

    proc = invoke("check", "--no-cache", "--json")
    info = json.loads(proc.stdout)
    errors = [
        d["code"] for d in info.get("tier0_diagnostics", []) if d["severity"] == "ERROR"
    ]
    row["warnings"] = [
        d["code"]
        for d in info.get("tier0_diagnostics", [])
        if d["severity"] == "WARNING"
    ]
    if "reject" in case:
        require(
            proc.returncode == (1 if case["reject"] == "PARSE_ERROR" else 2)
            and info["status"]
            == ("FRONTEND_ERROR" if case["reject"] == "PARSE_ERROR" else "TIER0_ERROR")
            and any(
                d["severity"] == "ERROR"
                and d["code"] == case["reject"]
                and [d["line"], d["col"]] == case["location"]
                for d in info["tier0_diagnostics"]
            ),
            info,
        )
        row["frontend"] = case["reject"]
        return
    require(
        not errors
        and info["status"] in {"OK", "HAS_HOLES", "PROOF_FAILED", "FALLBACK_SIM"}
        and proc.returncode in (0, 2),
        info,
    )
    row["frontend"] = "accepted"
    if "valid" in case:
        proofs = [r for r in info["tier1_verifications"] if r["status"] != "UNCHECKED"]
        require(len(proofs) == 1, info)
        proof = proofs[0]
        actual = proof["status"]
        row["proof"] = actual
        require(
            (proc.returncode, info["status"])
            == ((0, "OK") if actual == "PROVEN" else (2, actual)),
            info,
        )
        decisive = "PROVEN" if case["valid"] else "PROOF_FAILED"
        require(actual == decisive or actual == case["status"] == "FALLBACK_SIM", proof)
        if actual == "PROVEN":
            require(
                proc.returncode == 0
                and proof["tier"] == "SMT_T1"
                and proof["obligations_checked"] == proof["obligations_proven"] > 0,
                proof,
            )
        elif actual == "PROOF_FAILED":
            require(
                proc.returncode == 2
                and proof["counterexample"]["fault"] == "postcondition_violated",
                proof,
            )
        if "unique_witness" in case:
            require(
                proof["counterexample"]["minimal_counterexample"]
                == case["unique_witness"],
                proof,
            )
        return
    if case["expected"] is None:
        require(
            proc.returncode == 0
            and info["status"] == "HAS_HOLES"
            and [(h["id"], h["expected_type"]) for h in info["typed_holes"]]
            == [tuple(case["hole"])],
            info,
        )
        return
    require(proc.returncode == 0 and info["status"] == "OK", info)
    if "tests" in case:
        test = invoke("test")
        require(
            test.returncode == 0
            and f"test result: {case['tests']} passed; 0 failed" in test.stdout,
            test.stdout,
        )
        row["tests"] = case["tests"]
    for engine, flags in [("interpreter", []), ("jit", ["--jit"])]:
        proc = invoke("run", *flags)
        output = proc.stdout + proc.stderr
        gap = GAPS.get(case["name"])
        if (
            flags
            and proc.returncode == 1
            and gap
            and not proc.stdout
            and proc.stderr.startswith("JIT error:")
            and gap in proc.stderr
        ):
            row[engine] = "unsupported"
            continue
        prefix = "⚡ [Axiom Native Zero-Disk JIT " if flags else "[Deterministic World "
        answer = re.fullmatch(re.escape(prefix) + r"[^\n]*\] => (\d+)\s*", proc.stdout)
        require(
            proc.returncode == 0 and answer and int(answer[1]) == case["expected"],
            output[-500:],
        )
        row[engine] = "matched"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    names = set()
    with tempfile.TemporaryDirectory() as tmp:
        for suite, size in [("frontend", 129), ("contracts", 64), ("execution", 36)]:
            cases = json.loads((ROOT / (suite + ".json")).read_text())
            require(len(cases) == size, suite)
            for case in cases:
                name = case["name"]
                require(name not in names, name)
                names.add(name)
                row = {"name": name, "suite": suite}
                rows.append(row)
                try:
                    check(binary, Path(tmp) / "main.ax", case, row)
                except (
                    ValueError,
                    KeyError,
                    TypeError,
                    subprocess.TimeoutExpired,
                ) as error:
                    row["error"] = str(error)[:500]
    require(
        digest == hashlib.sha256(binary.read_bytes()).hexdigest(), "compiler changed"
    )
    summary = {
        key: Counter(r[key] for r in rows if key in r)
        for key in ["frontend", "proof", "interpreter", "jit"]
    }
    print(
        json.dumps(
            {"binary_sha256": digest, "summary": summary, "rows": rows}, indent=2
        )
    )
    return int(any("error" in r for r in rows))


if __name__ == "__main__":
    raise SystemExit(main())
