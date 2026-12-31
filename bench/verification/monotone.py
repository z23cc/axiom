"""Check whether adjacent order entails order at arbitrary positions."""

import argparse
import hashlib
import json
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from gather import measure

BOUNDS = "Range.new(0, ids.len()).all(|k| ids[k] < v.len())"


def cases():
    yield from mode_cases("direct")
    yield from mode_cases("gather")


def mode_cases(mode):
    indirect = mode == "gather"
    args = "v: Vec<u64>" + (", ids: Vec<u64>" if indirect else "")
    length = "ids.len()" if indirect else "v.len()"
    item = "v[ids[{}]]" if indirect else "v[{}]"
    prev, curr = item.format("k - 1"), item.format("k")
    first, last = item.format("i"), item.format("j")

    def source(fact, result, extra=""):
        pre = [BOUNDS] if indirect else []
        pre.extend(["i < j", f"j < {length}"])
        if fact:
            pre.append(fact)
        if extra:
            pre.append(extra)
        params = args + (", w: Vec<u64>" if extra else "")
        return f"""pure module gather
fn query({params}, i: u64, j: u64) -> bool
    requires {{ {", ".join(pre)} }}
    ensures |r| {{ r == true }}
{{
    {result}
}}
"""

    def adjacent(op, start=1, suffix=""):
        return f"Range.new({start}, {length}).all(|k| {prev} {op} {curr}{suffix})"

    for op, name in (("<=", "le"), ("<", "lt"), (">=", "ge"), (">", "gt")):
        yield (
            f"{mode}_{name}",
            "valid",
            source(adjacent(op), f"{first} {op} {last}"),
        )

    ordered = adjacent("<=")
    claim = f"{first} <= {last}"
    # The alternate vector is also in bounds. Its values remain unrelated.
    other_bound = BOUNDS.replace("v.len()", "w.len()") if indirect else "j < w.len()"
    for name, program in (
        ("reversed", source(ordered, f"{first} >= {last}")),
        ("ties", source(ordered, f"{first} < {last}")),
        ("unordered", source("", claim)),
        ("skip_head", source(adjacent("<=", start=2), claim)),
        ("local_only", source(f"{first} <= {item.format('i + 1')}", claim)),
        ("guarded", source(adjacent("<=", suffix=f" || {curr} == 0"), claim)),
        ("other_vector", source(ordered, claim.replace("v[", "w["), other_bound)),
    ):
        yield f"{mode}_{name}", "invalid", program


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "gather.ax"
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
