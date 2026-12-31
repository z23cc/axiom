"""Generate and independently check Batcher odd-even merge networks."""

import argparse
import hashlib
import json
import subprocess
import tempfile
from itertools import product
from pathlib import Path

COUNTS = {2: 1, 4: 5, 8: 19, 16: 63}
EXITS = {"proven": 0, "counterexample": 2, "unsupported": 3}


def merge(lo, size, stride):
    gap = 2 * stride
    if gap < size:
        yield from merge(lo, size, gap)
        yield from merge(lo + stride, size, gap)
        for i in range(lo + stride, lo + size - stride, gap):
            yield i, i + stride
    else:
        yield lo, lo + stride


def batcher(lo, size):
    if size > 1:
        half = size // 2
        yield from batcher(lo, half)
        yield from batcher(lo + half, half)
        yield from merge(lo, size, 1)


def cases():
    for width, count in COUNTS.items():
        pairs = list(batcher(0, width))
        if len(pairs) != count or not all(0 <= i < j < width for i, j in pairs):
            raise ValueError("invalid generated comparator sequence")
        yield f"batcher_{width}", width, pairs, "proven"
        mid = count // 2
        yield (
            f"deleted_{width}",
            width,
            pairs[:mid] + pairs[mid + 1 :],
            "counterexample",
        )
        yield f"bad_swap_{width}", width, pairs, "unsupported"


def render(width, pairs, bad_swap):
    source = f"""pure module network
fn sort(take v: Vec<u64>) -> Vec<u64> requires {{ v.len() == {width} }} {{
"""
    for index, (i, j) in enumerate(pairs):
        saved = j if bad_swap and index == 0 else i
        source += f"""    if v.get({i}) > v.get({j}) {{
        let t = v.get({saved});
        v.set({i}, v.get({j}));
        v.set({j}, t);
    }}
"""
    return source + "    v\n}\n"


def replay(values, pairs, bad_swap=False):
    result = list(values)
    for index, (i, j) in enumerate(pairs):
        if result[i] > result[j]:
            result[i], result[j] = result[j], result[i]
            if bad_swap and index == 0:
                result[j] = result[i]
    return result


def oracle(width, pairs, expected):
    # Exhaust all binary inputs for positive cases. For each negative, retain
    # the first concrete failure, independent of the checker's chosen input.
    for values in product((0, 1), repeat=width):
        output = replay(values, pairs, expected == "unsupported")
        if output != sorted(values):
            if expected == "proven":
                raise ValueError(f"generated network failed on {values}")
            return {"input": list(values), "output": output}
    if expected != "proven":
        raise ValueError("mutation had no binary witness")
    return None


def validate(report, code, width, pairs, expected):
    if (
        not isinstance(report, dict)
        or report.get("status") != expected
        or code != EXITS[expected]
    ):
        raise ValueError(
            f"expected {expected}/{EXITS[expected]}, got {code}: {report!r}"
        )
    if expected == "unsupported":
        return
    if report.get("permutation") is not True:
        raise ValueError("compare-exchanges must preserve the input multiset")
    counts = {"width": width, "comparators": len(pairs)}
    if expected == "proven":
        counts["binary_inputs"] = 2**width
    for field, value in counts.items():
        if type(report.get(field)) is not int or report[field] != value:
            raise ValueError(f"wrong {field}")
    if expected == "counterexample":
        for field in ("input", "output"):
            vector = report.get(field)
            if (
                not isinstance(vector, list)
                or len(vector) != width
                or any(type(v) is not int or not 0 <= v < 2**64 for v in vector)
            ):
                raise ValueError(f"invalid {field} vector")
        values = report["input"]
        output = replay(values, pairs)
        if output != report["output"] or output == sorted(values):
            raise ValueError("counterexample did not replay as a sorting failure")


def run(binary, path, source, row, pairs):
    result = subprocess.run(
        [binary, path.name],
        cwd=path.parent,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if path.read_bytes() != source:
        raise ValueError("checker modified the input")
    row["exit"] = result.returncode
    if not result.stdout.strip():
        raise ValueError(f"no JSON output: {result.stderr[:300]}")
    row["report"] = json.loads(result.stdout)
    validate(row["report"], result.returncode, row["width"], pairs, row["expected"])
    if (
        row["expected"] != "unsupported"
        and row["report"].get("source_sha256") != row["source_sha256"]
    ):
        raise ValueError("checker reported a different source digest")


def check_sample(axiom, path, source, row):
    sample = row["witness"]
    if sample is None:
        values = list(reversed(range(row["width"])))
        sample = {"input": values, "output": sorted(values)}
    elif row["expected"] == "counterexample" and "report" in row:
        # Replay the checker's validated witness, even if our oracle found another.
        sample = row["report"]
    lines = ["fn main() -> u64 {", "    let mut a = Vec.new();"]
    lines.extend(f"    a.push({v});" for v in sample["input"])
    lines.append("    let b = sort(take a);")
    lines.append(f"    if b.len() != {row['width']} {{ return 99; }}")
    for i, value in enumerate(sample["output"]):
        lines.append(f"    if b.get({i}) != {value} {{ return {i + 1}; }}")
    lines.extend(["    0", "}", ""])
    path.write_bytes(source + "\n".join(lines).encode())
    result = subprocess.run(
        [axiom, "run", path.name],
        cwd=path.parent,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    if result.returncode or not result.stdout.rstrip().endswith("=> 0"):
        raise ValueError(
            f"interpreter replay failed: {result.stdout[-300:]} {result.stderr[:300]}"
        )
    row["replayed"] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path, help="sort_check executable")
    parser.add_argument("--emit", type=Path, help="write generated .ax files here")
    parser.add_argument("--axiom", type=Path, help="replay samples with this Axiom CLI")
    args = parser.parse_args()
    if not args.binary and not args.emit:
        parser.error("provide a binary or --emit DIRECTORY")
    binary = args.binary.resolve(strict=True) if args.binary else None
    axiom = args.axiom.resolve(strict=True) if args.axiom else None
    digest = hashlib.sha256(binary.read_bytes()).hexdigest() if binary else None
    if args.emit:
        args.emit.mkdir(parents=True, exist_ok=True)

    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        for name, width, pairs, expected in cases():
            source = render(width, pairs, expected == "unsupported").encode()
            row = {
                "case": name,
                "width": width,
                "comparators": len(pairs),
                "expected": expected,
                "source_sha256": hashlib.sha256(source).hexdigest(),
                "witness": oracle(width, pairs, expected),
            }
            path = Path(tmp) / f"{name}.ax"
            path.write_bytes(source)
            if args.emit:
                dest = args.emit / path.name
                if dest.exists():
                    if dest.read_bytes() != source:
                        raise SystemExit(f"refusing to replace {dest}")
                else:
                    with dest.open("xb") as output:
                        output.write(source)
            try:
                if binary:
                    run(binary, path, source, row, pairs)
                if axiom:
                    check_sample(axiom, Path(tmp) / "network.ax", source, row)
            except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
                row["error"] = str(exc)
            rows.append(row)
    if binary and digest != hashlib.sha256(binary.read_bytes()).hexdigest():
        raise SystemExit("executable changed during measurement")
    errors = sum("error" in row for row in rows)
    print(
        json.dumps({"binary_sha256": digest, "errors": errors, "rows": rows}, indent=2)
    )
    if errors:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
