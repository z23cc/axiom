"""Rebuild the local compiler, exercise the stdlib suites, and grade live SMT results."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
SUITES = {
    "std_math": ["interpreter_and_supported_jit", "llvm", "wasm_in_node"],
    "std_collections": ["collections_interpreter_and_jit", "collections_llvm", "collections_wasm"],
    "std_codec": ["interpreter", "llvm", "wasm"],
    "std_byte_utils": ["interpreter", "llvm", "node_wasm"],
}


def grade(verification, strength):
    """Called only after the executable boundary cases have passed on all required engines."""
    n = verification.get("obligations_checked")
    if (verification.get("status") != "PROVEN" or type(n) is not int or n <= 0
            or verification.get("obligations_proven") != n):
        return "L2"
    if (not strength or strength.get("vacuous") is not False
            or strength.get("truncated") is not False or strength.get("warning") is not None):
        return "L3"
    outcomes = {m.get("outcome") for m in strength.get("mutants", [])}
    classified = {"equivalent", "rejected_by_ensures", "rejected_by_safety"}
    if "rejected_by_ensures" in outcomes and outcomes <= classified:
        return "L4"
    return "L3"


def check(*args):
    return subprocess.check_output(args, text=True, cwd=ROOT, timeout=300)


def independent(ax, folder, name, count):
    """Export from this checkout and replay only the pinned, complete proof."""
    out = folder / name
    source_hash = hashlib.sha256((ROOT / "src/stdlib/std_math.ax").read_bytes()).hexdigest()
    proof = json.loads(check(ax, "prove", "src/stdlib/std_math.ax", "--fn", name,
                             "--alethe", out, "--json"))
    digest = proof.get("manifest_sha256")
    expected = {"function": name, "property": "tier1", "obligations": count,
                "manifest_sha256": digest}

    def matches(report, status):
        return (report.get("status") == status and type(report.get("obligations")) is int
                and all(report.get(k) == v for k, v in expected.items()))

    if count <= 0 or not digest or proof.get("alethe") != "VALID" or not matches(proof, "PROVEN"):
        raise ValueError(f"{name}: incomplete export")
    raw = (out / "manifest.json").read_bytes()
    if (hashlib.sha256(raw).hexdigest() != digest
            or json.loads(raw).get("sources", {}).get("std_math") != source_hash):
        raise ValueError(f"{name}: evidence does not match the checked source")
    replay = json.loads(check(ax, "replay-proof", out, "--digest", digest, "--json"))
    if not matches(replay, "VALID"):
        raise ValueError(f"{name}: independent replay failed")
    return replay


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--alethe", type=Path, metavar="NEW_DIR",
                        help="require independent export and replay for min and max")
    folder = parser.parse_args().alethe
    if folder is not None:
        folder = folder.resolve()
        folder.mkdir()
    check("cargo", "build", "--locked", "-j", "2", "--bin", "axiom")
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    ax = target / "debug" / ("axiom.exe" if os.name == "nt" else "axiom")
    boundary = {}
    for suite, required in SUITES.items():
        text = check("cargo", "test", "--locked", "-j", "2", "--color", "never",
                     "--test", "execution", "--", f"{suite}::", "--format", "pretty", "--color", "never")
        passed = sorted(re.findall(rf"^test {suite}::(\w+) \.\.\. ok$", text, re.MULTILINE))
        missing = set(required) - set(passed)
        if missing:
            sys.exit(f"{suite} missing boundary checks {sorted(missing)}")
        boundary[suite] = {"level": "L2", "passed": passed}

    report = json.loads(check(ax, "check", "src/stdlib/std_math.ax",
                              "--json", "--strength", "--no-cache"))
    if report["status"] != "OK":
        sys.exit("std_math failed static checking")
    strength = {row["function"]: row for row in report["contract_strength"]}
    functions = {}
    for v in report["tier1_verifications"]:
        symbol = v["symbol"].split("#")[0]
        if "$" in symbol:  # the Option methods that std_math uses come from std_result
            continue
        name = symbol.split(".")[-1]
        row = strength.get(name)
        functions[name] = {"level": grade(v, row), "verification": v, "strength": row}
    if not functions or any(v["level"] == "L2" for v in functions.values()):
        sys.exit("std_math has missing or incomplete proofs")
    if any(functions[name]["level"] != "L4" for name in ("min", "max")):
        sys.exit("min or max lacks conclusive mutation evidence")
    if folder is not None:
        for name in ("min", "max"):
            entry = functions[name]
            verification = entry["verification"]
            if not isinstance(verification, dict):
                sys.exit(f"{name} missing verification details")
            count = verification["obligations_checked"]
            entry["replay"] = independent(ax, folder, name, count)
            entry["level"] = "L5"
    print(json.dumps({"suites": boundary, "std_math": functions}, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
