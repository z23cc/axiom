"""Alternate release builds after a single leaf edit and an unchanged rebuild."""

import argparse
import csv
import re
import sys
import tempfile
from pathlib import Path

from compare import run


def program(count, dense, edit):
    lines = ["module edits"]
    result = 1
    for k in range(count):
        mask = k + 19 + (edit if k == 0 else 0)
        lines.append(f"fn h{k}(x:u64) -> u64 {{ (x *% {k + 3}) ^ {mask} }}")
        if dense or k == 0:
            result = ((result * (k + 3)) & ((1 << 64) - 1)) ^ mask
    lines.append("fn main() -> u64 { let mut x = 1;")
    lines.extend(f"x = h{k}(x);" for k in range(count if dense else 1))
    lines.append("x }")
    return "\n".join(lines), result


def measure(compilers, count, dense, runs, output):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for label, _ in compilers:
            (root / label).mkdir()
        source = root / "edit.ax"
        for trial in range(runs + 1):
            text, expected = program(count, dense, trial)
            source.write_text(text)
            for mode in ("edit", "unchanged"):
                for label, compiler in compilers if trial % 2 else compilers[::-1]:
                    cache = root / label
                    binary = cache / "out"
                    log, wall, rss = run(
                        [compiler, "build", source, "--fast", "-o", binary], cache
                    )
                    result, _, _ = run([binary], cache)
                    if int(result.split()[-1]) != expected:
                        raise RuntimeError((label, trial, expected, result))
                    # Some targets omit the hit count from their build summary.
                    hits = re.search(r"fn-cache hits: (\d+)", log)
                    if trial:
                        output.writerow(
                            [
                                "dense" if dense else "sparse",
                                count,
                                trial,
                                mode,
                                label,
                                wall,
                                rss,
                                binary.stat().st_size,
                                hits[1] if hits else "",
                            ]
                        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--runs", type=int, default=10)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    compilers = [("base", args.baseline.resolve()), ("new", args.candidate.resolve())]
    output = csv.writer(sys.stdout)
    output.writerow(
        [
            "case",
            "helpers",
            "trial",
            "mode",
            "version",
            "wall_ms",
            "rss_mib",
            "bytes",
            "fn_cache_hits",
        ]
    )
    for count, dense in [(512, True), (2048, False), (8000, False)]:
        measure(compilers, count, dense, args.runs, output)


if __name__ == "__main__":
    main()
