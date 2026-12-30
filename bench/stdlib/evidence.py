"""Rebuild the local compiler, exercise the stdlib suites, and grade live SMT results."""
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


def main():
    check("cargo", "build", "--locked", "-j", "2", "--bin", "axiom")
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    ax = target / "debug" / ("axiom.exe" if os.name == "nt" else "axiom")
    boundary = {}
    for suite, required in SUITES.items():
        text = check("cargo", "test", "--locked", "-j", "2", "--color", "never",
                     "--test", suite, "--", "--format", "pretty", "--color", "never")
        passed = sorted(re.findall(r"^test (\w+) \.\.\. ok$", text, re.MULTILINE))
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
        name = v["symbol"].split("#")[0].split(".")[-1]
        row = strength.get(name)
        functions[name] = {"level": grade(v, row), "verification": v, "strength": row}
    if not functions or any(v["level"] == "L2" for v in functions.values()):
        sys.exit("std_math has missing or incomplete proofs")
    if any(functions[name]["level"] != "L4" for name in ("min", "max")):
        sys.exit("min or max lacks conclusive mutation evidence")
    print(json.dumps({"suites": boundary, "std_math": functions}, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
