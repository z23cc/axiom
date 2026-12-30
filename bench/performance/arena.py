"""Alternate two release builds and check the entire arena before comparing times."""
import argparse
import json
import math
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile

from gate import Gate, add_arguments

ENGINES = {
    "axiom-llvm": "Axiom (LLVM -O3)",
    "axiom-jit": "Axiom (ARM64 JIT)",
    "clang -O3": "C (clang -O3)",
    "rustc -O": "Rust (rustc -O)",
    "go": "Go (go build)",
    "python3": "Python 3",
}
WORKLOADS = {
    "soa_particles", "proven_vec_sum", "fused_iter_pipeline", "work_stealing_parallel",
    "hash_map_heavy", "json_str_pipeline", "channel_pipeline",
}


def measure(binary, cache):
    report = json.loads(subprocess.check_output(
        [binary, "compare", "--arena", "--json"], env={**os.environ, "TMPDIR": cache}
    ))
    expected = {ENGINES[tool] for tool in report["detected_tools"]}
    if not {"Axiom (LLVM -O3)", "C (clang -O3)"} <= expected:
        raise ValueError(f"{binary}: missing native comparison engine")
    checksums, times = {}, {}
    for workload in report["workloads"]:
        name = workload["id"]
        entries = workload["entries"]
        if name in checksums or len(entries) != len(expected) or {
            e["engine"] for e in entries
        } != expected:
            raise ValueError(f"{binary}: incomplete or duplicate results for {name}")
        checksums[name] = workload["expected_checksum"]
        for entry in entries:
            engine = entry["engine"]
            if entry["checksum"] != checksums[name]:
                raise ValueError(f"{binary}: {name} checksum mismatch for {engine}")
            if engine.startswith("Axiom "):
                for metric in ("compile_ms", "run_ms"):
                    value = entry[metric]
                    if not math.isfinite(value) or value < 0:
                        raise ValueError(f"{binary}: invalid {metric} for {name}")
                    times[name, engine, metric] = value
    if checksums.keys() != WORKLOADS:
        raise ValueError(f"{binary}: unexpected workload set")
    return ([report[k] for k in ("n", "passes", "par_n")], expected, checksums), times


def stats(values):
    return {"p50": median(values), "p95": sorted(values)[math.ceil(.95 * len(values)) - 1]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--max-regression-pct", type=float)
    add_arguments(parser)
    args = parser.parse_args()
    gate = Gate(parser, args)
    limit = args.max_regression_pct
    if args.runs < 1 or (limit is not None and (
        not math.isfinite(limit) or limit < 0 or args.runs < 5
    )):
        parser.error("use positive runs and at least 5 pairs for a nonnegative threshold")

    binaries = [args.baseline.resolve(), args.candidate.resolve()]
    samples = [{}, {}]
    with tempfile.TemporaryDirectory() as root:
        for i in range(2):
            Path(root, str(i)).mkdir()
        reference, _ = measure(binaries[0], str(Path(root, "0")))
        for trial in range(args.runs + 1):
            for i in ((1,) if not trial else (trial % 2, 1 - trial % 2)):
                identity, times = measure(binaries[i], str(Path(root, str(i))))
                if identity != reference:
                    raise ValueError("arena sizes, engines or checksums changed between runs")
                if trial:
                    for key, value in times.items():
                        samples[i].setdefault(key, []).append(value)

    results, failed = [], False
    for key in sorted(samples[0]):
        name, engine, metric = key
        gate.record(name, engine, metric, "exec" if metric == "run_ms" else "compile",
                    samples[0][key], samples[1][key])
        base, new = [stats(sample[key]) for sample in samples]
        delta = 100 * (new["p50"] / base["p50"] - 1) if base["p50"] else None
        if limit is not None and metric == "run_ms":
            failed |= delta is None or (delta > limit and not math.isclose(delta, limit, abs_tol=1e-10))
        results.append(dict(workload=name, engine=engine, metric=metric, baseline=base,
                            candidate=new, p50_change_pct=delta))
    print(json.dumps(dict(pairs=args.runs, checksums=reference[2], results=results), indent=2))
    return int(gate.failed() or failed)


if __name__ == "__main__":
    raise SystemExit(main())
