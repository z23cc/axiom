"""Measure proposed Axiom postconditions against independent finite relations."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
DOMAIN = "requires { x < 4, y < 4 }"
GROUPS = ("correct", "too_strong", "too_weak", "wrong_unique")
ENUMERATE = """
fn main() -> u64 {
    let mut mask: u64 = 0;
    for i in 0..64 {
        if accepts(i / 16, (i / 4) % 4, i % 4) { mask = mask | (1 << i); }
    }
    mask
}
"""


def unique(pairs):
    data = {}
    for key, value in pairs:
        if key in data:
            raise ValueError(f"duplicate key: {key}")
        data[key] = value
    return data


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def export():
    public = json.loads((ROOT / "public.json").read_bytes(), object_pairs_hook=unique)
    prompts = {}
    for name, text in public.items():
        prompts[name] = (
            "Write only the Boolean expression replacing /* SPEC */ in Axiom. "
            "Use only x, y, r, decimal integers, true, false, arithmetic, comparisons, "
            "bitwise or logical operators, parentheses and if/else expressions. "
            "No comments, helper functions, extra clauses or Markdown. "
            "The condition must admit exactly the required result for every legal input "
            "and be defined for every possible u64 result.\n"
            f"{text}\nfn solve(x: u64, y: u64) -> u64 {DOMAIN} ensures |r| {{ /* SPEC */ }}"
        )
    raw = json.dumps(prompts, sort_keys=True, separators=(",", ":")).encode()
    return {"prompts": prompts, "prompts_sha256": digest(raw)}


def controls(task):
    good, wrong = task["correct"], task["wrong_unique"]
    return {
        "correct": good,
        "too_strong": f"({good}) && x < 3",
        "too_weak": f"({good}) || ({wrong})",
        "wrong_unique": wrong,
    }


def expression(text):
    # Restrict substitutions in both the predicate and ensures templates.
    if not isinstance(text, str) or not text.strip() or len(text) > 4096:
        return False
    if "//" in text or "/*" in text or "*/" in text:
        return False
    stack = []
    for token in re.findall(r"[a-zA-Z_0-9]+|\S", text):
        if token in ("(", "{"):
            stack.append(")" if token == "(" else "}")
        elif token in (")", "}"):
            if not stack or token != stack.pop():
                return False
        elif (
            token not in ("x", "y", "r", "if", "else", "true", "false")
            and not token.isdecimal()
            and token not in "+-*/%&|^!=<>"
        ):
            return False
    return not stack


def implementation(name, body, clause):
    return f"fn {name}(x: u64, y: u64) -> u64 {DOMAIN} ensures |r| {{ {clause} }} {{ {body} }}\n"


def proof_source(task, clause):
    source = (
        "pure module sample\n"
        f"fn bounded(x: u64, y: u64, r: u64) -> bool {DOMAIN} "
        f"ensures |ok| {{ !ok || r < 4 }} {{ {clause} }}\n"
    )
    source += implementation("reference", task["reference"], clause)
    for name, body in task["mutants"].items():
        source += implementation(name, body, clause)
    return source


def invoke(binary, source, *args):
    with tempfile.TemporaryDirectory() as tmp:
        (Path(tmp) / "sample.ax").write_text(source, encoding="utf-8")
        try:
            return subprocess.run(
                [binary, *args],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            )
        except subprocess.TimeoutExpired:
            return None


def proofs(run, names):
    outcomes = dict.fromkeys(names, "unknown")
    if run is None or run.returncode not in (0, 2):
        return outcomes
    try:
        doc = json.loads(run.stdout)
        if doc["typed_holes"] or doc["status"] not in (
            "OK",
            "PROOF_FAILED",
            "FALLBACK_SIM",
        ):
            return outcomes
        for item in doc["tier1_verifications"]:
            name = item["symbol"].split("#")[0]
            if not name.startswith("sample.") or item["tier"] != "SMT_T1":
                continue
            name = name.removeprefix("sample.")
            if name not in outcomes:
                continue
            if (
                item["status"] == "PROVEN"
                and item["obligations_checked"] == item["obligations_proven"] > 0
            ):
                outcomes[name] = "proven"
            elif (
                item["status"] == "PROOF_FAILED"
                and (item["counterexample"] or {}).get("fault")
                == "postcondition_violated"
            ):
                outcomes[name] = "rejected"
    except (ValueError, KeyError, TypeError, AttributeError):
        return dict.fromkeys(names, "unknown")
    return outcomes


def relation(mask, table):
    counts = {
        "admits_expected": 0,
        "excludes_wrong": 0,
        "empty": 0,
        "unique": 0,
        "ambiguous": 0,
        "exact": 0,
    }
    witness = None
    for i in range(16):
        x, y = divmod(i, 4)
        expected = table[x][y]
        allowed = [r for r in range(4) if mask & (1 << (4 * i + r))]
        counts["admits_expected"] += expected in allowed
        counts["excludes_wrong"] += all(r == expected for r in allowed)
        counts["empty"] += not allowed
        counts["unique"] += len(allowed) == 1
        counts["ambiguous"] += len(allowed) > 1
        counts["exact"] += allowed == [expected]
        if witness is None and allowed != [expected]:
            witness = {"x": x, "y": y, "expected": expected, "allowed": allowed}
    return dict(counts, first_mismatch=witness)


def grade(binary, task, clause):
    names = ["bounded", "reference", *task["mutants"]]
    if not expression(clause):
        return {
            "passed": False,
            "error": "unsupported expression",
            "table": None,
            "proofs": proofs(None, names),
        }
    run = invoke(binary, proof_source(task, clause), "check", "sample.ax", "--json")
    outcomes = proofs(run, names)
    source = (
        "pure module sample\n"
        f"fn accepts(x: u64, y: u64, r: u64) -> bool {{ {clause} }}\n" + ENUMERATE
    )
    run = invoke(binary, source, "run", "sample.ax")
    table = None
    if run is not None and run.returncode == 0:
        match = re.search(r"=> (\d+)\s*$", run.stdout)
        if match and int(match[1]) < 2**64:
            table = relation(int(match[1]), task["table"])
    passed = (
        table is not None
        and table["exact"] == 16
        and outcomes["bounded"] == outcomes["reference"] == "proven"
        and all(outcomes[m] == "rejected" for m in task["mutants"])
    )
    return {"passed": passed, "table": table, "proofs": outcomes}


def summarize(rows):
    check = [value["proofs"] for value in rows.values()]
    tables = [row["table"] for row in rows.values() if row["table"] is not None]
    mutants = [
        v for p in check for k, v in p.items() if k not in ("bounded", "reference")
    ]
    return {
        "passed": sum(row["passed"] for row in rows.values()),
        "tasks": len(rows),
        "tables_unknown": len(rows) - len(tables),
        "known_inputs": 16 * len(tables),
        "inputs": {
            key: sum(table[key] for table in tables)
            for key in (
                "admits_expected",
                "excludes_wrong",
                "empty",
                "unique",
                "ambiguous",
                "exact",
            )
        },
        "bounded_proven": sum(p["bounded"] == "proven" for p in check),
        "reference_proven": sum(p["reference"] == "proven" for p in check),
        "mutants_rejected": mutants.count("rejected"),
        "mutants_proven": mutants.count("proven"),
        "proofs_unknown": sum(v == "unknown" for p in check for v in p.values()),
    }


def evaluate(binary, capture=None):
    public = export()
    raw = (ROOT / "controls.json").read_bytes()
    tasks = json.loads(raw, object_pairs_hook=unique)
    if tasks.keys() != public["prompts"].keys():
        raise ValueError("public and grading tasks differ")
    fingerprint = digest(binary.read_bytes())
    result = {
        "prompts_sha256": public["prompts_sha256"],
        "controls_sha256": digest(raw),
        "grader_sha256": digest(Path(__file__).read_bytes()),
        "binary_sha256": fingerprint,
    }
    if capture is None:
        groups = {
            group: {k: controls(t)[group] for k, t in tasks.items()} for group in GROUPS
        }
    else:
        data = capture.read_bytes()
        item = json.loads(data, object_pairs_hook=unique)
        if not isinstance(item, dict) or set(item) != {"prompts_sha256", "contracts"}:
            raise ValueError("expected prompts_sha256 and contracts")
        if item["prompts_sha256"] != public["prompts_sha256"]:
            raise ValueError("wrong prompt digest")
        if (
            not isinstance(item["contracts"], dict)
            or item["contracts"].keys() != tasks.keys()
        ):
            raise ValueError("supply every contract exactly once")
        result["capture_sha256"] = digest(data)
        groups = {"capture": item["contracts"]}
    result["groups"] = {}
    for group, clauses in groups.items():
        rows = {
            name: grade(binary, task, clauses[name]) for name, task in tasks.items()
        }
        result["groups"][group] = {"tasks": rows, "summary": summarize(rows)}
    if fingerprint != digest(binary.read_bytes()):
        raise ValueError("Axiom executable changed during evaluation")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("prompts")
    commands.add_parser("baseline").add_argument("--axiom", type=Path, required=True)
    score = commands.add_parser("score")
    score.add_argument("capture", type=Path)
    score.add_argument("--axiom", type=Path, required=True)
    score.add_argument("--reviewed", action="store_true", required=True)
    args = parser.parse_args()
    try:
        if args.command == "prompts":
            report = export()
        else:
            report = evaluate(args.axiom.resolve(), getattr(args, "capture", None))
        print(json.dumps(report, indent=2, sort_keys=True, allow_nan=False))
    except (OSError, ValueError) as error:
        parser.error(str(error))
