"""Suggest example-specific postconditions that provably reject surviving mutations."""

import argparse
import json
import re
import tempfile
from pathlib import Path

import driver
from compare import unique_object

SCALARS = ("u64", "i64", "bool")


def literal(value, kind):
    if kind == "bool" and type(value) is bool:
        return "true" if value else "false"
    if type(value) is int:
        if kind == "u64" and 0 <= value < 2**64:
            return str(value)
        if kind == "i64" and -(2**63) <= value < 2**63:
            return str(value)
    raise ValueError(f"expected a {kind} literal")


def equation(name, value, negate=False):
    """A condition on a bool is the bool itself."""
    if value in ("true", "false"):
        return name if (value == "true") != negate else f"!{name}"
    return f"{name} {'!=' if negate else '=='} {value}"


def constraints(params, result, examples):
    if not isinstance(examples, list) or not examples:
        raise ValueError("provide independent input/expected examples")
    points = {}
    for example in examples:
        if not isinstance(example, dict) or set(example) != {"inputs", "expected"}:
            raise ValueError("each example needs inputs and expected")
        inputs = example["inputs"]
        if not isinstance(inputs, dict) or inputs.keys() != params.keys():
            raise ValueError("inputs must match the parameter names")
        args = tuple(literal(inputs[k], t) for k, t in params.items())
        expected = literal(example["expected"], result)
        if points.setdefault(args, expected) != expected:
            raise ValueError("conflicting expectations for one input")

    clauses, probes = [], []
    for i, (args, expected) in enumerate(points.items()):
        guard = " || ".join(f"({equation(name, arg, negate=True)})" for name, arg in zip(params, args))
        clauses.append(f"{guard} || ({equation('r', expected)})")
        # A guarded ensures alone can pass vacuously outside the requires domain.
        probes.append(f"fn example{i}() -> {result} ensures |r| {{ {equation('r', expected)} }} "
                      f"{{ solve({', '.join(args)}) }}")
    return clauses, probes


def verify(binary, source, probes, stage):
    with tempfile.TemporaryDirectory() as directory:
        (Path(directory) / "sample.ax").write_text(source, encoding="utf-8")
        run = driver.invoke(binary, directory, "check", "sample.ax", "--strength", "--json")
    if run is None:
        raise ValueError(f"{stage} timed out")
    if run.returncode:
        raise ValueError(f"{stage} failed, check source, preconditions and expectations")
    report = json.loads(run.stdout)
    required = {"sample.solve"} | {f"sample.example{i}" for i in range(probes)}
    proved = {item["symbol"].split("#")[0] for item in report["tier1_verifications"]
              if item["status"] == "PROVEN" and item["tier"] == "SMT_T1"
              and item["obligations_checked"] == item["obligations_proven"] > 0}
    if report["status"] != "OK" or report["typed_holes"] or proved != required:
        raise ValueError(f"{stage} requires a complete SMT proof of solve and all example calls")
    rows = [row for row in report["contract_strength"] if row["function"] == "solve"]
    if len(rows) != 1 or rows[0]["vacuous"] is None:
        raise ValueError(f"{stage} strength check unavailable or inconclusive")
    return rows[0]


def site(mutant):
    return tuple(mutant[key] for key in ("line", "col", "from", "to"))


def suggest(binary, spec, examples):
    if not isinstance(spec, dict) or set(spec) - {"requires"} != {"params", "returns", "ensures", "body"}:
        raise ValueError("expected params, returns, optional requires, ensures and body")
    params, result = spec["params"], spec["returns"]
    if not isinstance(params, dict) or not params or result not in SCALARS:
        raise ValueError("expected nonempty params and a scalar return type")
    for name, kind in params.items():
        if not re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9]*", name) or name == "r" or kind not in SCALARS:
            raise ValueError("invalid scalar parameter or reserved result name r")
    for key in ("requires", "ensures", "body"):
        if key in spec and (not isinstance(spec[key], str) or not spec[key].strip()):
            raise ValueError(f"invalid {key}")
    clauses, probes = constraints(params, result, examples)
    signature = ", ".join(f"{k}: {t}" for k, t in params.items())
    header = f"pure module sample\nfn solve({signature}) -> {result}\n"
    if "requires" in spec:
        header += "requires { " + spec["requires"] + " }\n"

    def source(ensures):
        # Append on the same line so body coordinates identify the same mutations.
        return header + "ensures |r| { " + ensures + " }\n{\n" + spec["body"] + "\n}\n"

    original = spec["ensures"]
    candidate = ", ".join([original, *clauses])
    before = verify(binary, source(original), 0, "original")
    after = verify(binary, source(candidate) + "\n".join(probes), len(probes), "candidate")
    if [site(m) for m in before["mutants"]] != [site(m) for m in after["mutants"]]:
        raise ValueError("mutation sites changed during verification")
    survivors = [
        {**{key: old[key] for key in ("line", "col", "from", "to")}, "after": new["outcome"]}
        for old, new in zip(before["mutants"], after["mutants"]) if old["outcome"] == "survived"
    ]
    excluded = sum(m["after"] == "rejected_by_ensures" for m in survivors)
    return dict(suggestion=candidate if excluded else None, excluded=excluded,
                original_survivors=survivors, verified_examples=len(probes),
                truncated=before["truncated"] or after["truncated"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("function", type=Path)
    parser.add_argument("examples", type=Path)
    parser.add_argument("--axiom", type=Path, required=True)
    args = parser.parse_args()
    try:
        function, examples = (json.loads(p.read_bytes(), object_pairs_hook=unique_object)
                              for p in (args.function, args.examples))
        print(json.dumps(suggest(args.axiom.resolve(), function, examples), indent=2))
    except (KeyError, TypeError, ValueError, OSError) as error:
        parser.error(str(error))
