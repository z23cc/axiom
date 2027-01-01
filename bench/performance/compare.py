"""Compare two release binaries on macOS arm64 or Linux x86_64. Write samples to stdout."""

import argparse
import csv
import json
import os
import re
import subprocess
import sys
import tempfile
from math import ceil
from pathlib import Path
from platform import machine
from statistics import median
from time import perf_counter_ns

from gate import Gate, add_arguments

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RUNTIME_CASES = {
    "xor_sum": 28006062988800,
    "mod_fill": 248999187750,
    "repeat_sum": 249999750000000,
    "sort_keys": 2148657166,
    "stride_sum": 9999763249250,
    "conditional_push": 54000000000000,
    "affine": 21501022780,
    "channel": 200000 * 199999 // 2,
    "map_reads": 8 * 50000 * 50001 // 2,
    "scan": 123456789012345 * 400000 % (1 << 64),
}


def fixtures(folder):
    # Stress a long basic block and a long chain of callers independently.
    functions = [
        f"fn step{i}(x: u64) -> u64 {{ let y = (x *% {i + 1}) +% {i}; (y ^ (y >> 11)) *% 33 }}"
        for i in range(500)
    ]
    calls = [f"x = step{i}(x);" for i in range(500)]
    many = [
        "module many",
        *functions,
        "fn main() -> u64 { let mut x: u64 = 1;",
        *calls,
        "x }",
    ]
    (folder / "many.ax").write_text("\n".join(many))
    chain = ["module chain", "fn f0(x: u64) -> u64 { match x { 0 => 1, _ => 2, } }"]
    chain.extend(f"fn f{i}(x: u64) -> u64 {{ f{i - 1}(x) }}" for i in range(1, 1001))
    chain.append("fn main() -> u64 { f1000(0) }")
    (folder / "chain.ax").write_text("\n".join(chain))

    # Exercise both checked indexing and proven capacity in the same SSA.
    copies = ["module vector_loops"]
    for i in range(100):
        copies.append(
            f"fn copy{i}(v: Vec<u64>) -> u64 {{ let n = v.len(); let mut out = Vec.with_capacity(n); "
            f"for j in 0..n {{ out.push(v[j] +% {i}); }} out.wrapping_sum() }}"
        )
    copies.append("fn main() -> u64 { let mut v: Vec<u64> = []; for j in 0..64 { v.push(j); }")
    copies.append(" +% ".join(f"copy{i}(v)" for i in range(100)) + " }")
    (folder / "vector_loops.ax").write_text("\n".join(copies))

    for name, cap, count in (
        ("sparse", 4000000, 128),
        ("threshold", 917503, 917504),
        ("dense", 750000, 750000),
    ):
        (folder / f"{name}.ax").write_text(f"""module maps
fn main() -> u64 {{
    let mut answer: u64 = 0;
    arena {{
        let mut m = Map<u64, u64>.with_capacity({cap});
        for i in 0..{count} {{ m[i] = i; }}
        m[7] = 55;
        answer = m.get_or(7, 0) + m.len();
    }}
    answer
}}
""")

    # Repeated imports should not cause repeated parsing of shared.ax.
    (folder / "shared.ax").write_text("module shared\n" + "\n".join("pub " + f for f in functions[:100]))
    imports = []
    for i in range(150):
        imports.append(f"import part{i};")
        (folder / f"part{i}.ax").write_text(
            f"module part{i}\nimport shared as s;\npub fn value() -> u64 {{ s::step0({i}) }}"
        )
    (folder / "project.ax").write_text(
        "module project\n"
        + "\n".join(imports)
        + "\nfn main() -> u64 { part1::value() }"
    )


def run(command, cache):
    env = dict(os.environ, TMPDIR=str(cache), AXIOM_PROOF_CACHE_DIR=str(cache))
    start = perf_counter_ns()
    with subprocess.Popen(command, stdout=subprocess.PIPE, env=env) as child:
        assert child.stdout is not None
        output = child.stdout.read().decode()
        _, status, usage = os.wait4(child.pid, 0)
        elapsed = (perf_counter_ns() - start) / 1e6
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode:
            raise RuntimeError((command, child.returncode, output))
    return (
        output,
        elapsed,
        usage.ru_maxrss / (2**20 if sys.platform == "darwin" else 1024),
    )


def measure(version, folder, case, mode, expected, trial):
    src = folder / f"{case}.ax"
    jit_ms = exec_ms = ""
    if mode == "aot":
        args = {"dynamic_fill": ["1572999"], "window": ["7", "1572999"]}.get(case, [])
        out, wall, rss = run([folder / case, *args], folder)
    elif mode == "build":
        _, wall, rss = run(
            [version, "build", src, "--no-cache", "-o", folder / "cc"], folder
        )
        return wall, rss, "", ""
    elif mode == "check":
        out, wall, rss = run([version, "check", src, "--incremental", "--json"], folder)
        info = json.loads(out)
        if (
            not info["ok"]
            or info["files"] != 152
            or info["z3_invocations"] != 0
            or info["z3_cache_hits"] != (0 if trial < 0 else 251)
        ):
            raise RuntimeError(info)
        return wall, rss, "", ""
    else:
        cmd = [version, "run", src, "--jit"]
        if mode == "cold":
            with tempfile.TemporaryDirectory(dir=folder) as fresh:
                out, wall, rss = run(cmd, fresh)
            if "fn-cache hits=0" not in out:
                raise RuntimeError(out)
        else:
            out, wall, rss = run(cmd, folder)
        compile_time = re.search(r"compile=([.0-9]+)", out)
        exec_time = re.search(r"exec=([.0-9]+)", out)
        if not compile_time or not exec_time:
            raise RuntimeError(f"missing JIT timings: {out}")
        jit_ms = float(compile_time[1])
        exec_ms = float(exec_time[1]) / 1000
    if int(out.split()[-1]) != expected:
        raise RuntimeError((case, expected, out))
    return wall, rss, jit_ms, exec_ms


def compare(root, versions, runs, selected=None):
    measurements = []
    dirs = [root / "baseline", root / "candidate"]
    sources = {
        "ledger": ROOT / "examples/systems/soa_perf_bench.ax",
        "v32": ROOT / "examples/archive/v32_systems_velocity.ax",
        "self": ROOT / "bootstrap/axiomc_self.ax",
        **{path.stem: path for path in (ROOT / "bootstrap").glob("boot_*.ax")},
        "arena": HERE / "arena.ax",
        "reserve": HERE / "reserve.ax",
        "multi_fill": HERE / "multi_fill.ax",
        "dynamic_fill": HERE / "dynamic_fill.ax",
        "window": HERE / "window.ax",
        "checked_map": HERE / "checked_map.ax",
        "reduction": HERE / "reduction.ax",
        **{name: HERE / f"{name}.ax" for name in RUNTIME_CASES},
    }
    for folder in dirs:
        folder.mkdir()
        fixtures(folder)
        for name, path in sources.items():
            (folder / f"{name}.ax").write_bytes(path.read_bytes())

    writer = csv.writer(sys.stdout)
    writer.writerow(
        [
            "case",
            "mode",
            "version",
            "trial",
            "wall_ms",
            "rss_mib",
            "jit_compile_ms",
            "jit_exec_ms",
        ]
    )
    cases = [
        ("many", 15084688124778634724, ("cold", "warm")),
        ("chain", 1, ("cold", "warm")),
        ("v32", 2611, ("cold", "warm")),
        ("project", None, ("check",)),
        ("dynamic_fill", 412387904493, ("aot",)),
        ("window", 412387904493, ("aot",)),
        ("vector_loops", sum(i + j for i in range(100) for j in range(64)), ("cold", "warm")),
        ("checked_map", 301080591, ("cold", "warm")),
        ("ledger", 500014500000, ("aot",)),
        ("self", None, ("build",)),
        # A different prefix on every iteration keeps the checked reduction
        # inside the timed loop. Cover every possible remainder after unrolling.
        ("reduction", sum(n * (n - 1) // 2 + 7 for n in range(65539 - 255, 65540)), ("warm",)),
    ]
    for name, expected in [
        *RUNTIME_CASES.items(),
        ("arena", 8001600),
        ("reserve", 321791),
        ("multi_fill", 1000015),
        ("sparse", 183),
        ("threshold", 917559),
        ("dense", 750055),
    ]:
        cases.append((name, expected, ("aot", "warm")))
    if selected:
        unknown = set(selected) - {name for name, _, _ in cases}
        if unknown:
            raise ValueError(f"unknown workloads: {sorted(unknown)}")
        cases = [case for case in cases if case[0] in selected]
    for name, expected, modes in cases:
        for mode in modes:
            if mode == "aot":
                for version, folder in zip(versions, dirs):
                    run(
                        [
                            version,
                            "build",
                            folder / f"{name}.ax",
                            "--no-cache",
                            "-o",
                            folder / name,
                        ],
                        folder,
                    )
            samples = [[], []]
            # One untimed warm-up each. Alternate order to limit drift.
            for trial in range(-1, runs):
                for i in [0, 1] if trial % 2 else [1, 0]:
                    row = measure(versions[i], dirs[i], name, mode, expected, trial)
                    if trial >= 0:
                        samples[i].append(row)
                        writer.writerow([name, mode, dirs[i].name, trial, *row])
            for folder, group in zip(dirs, samples):
                print(
                    name,
                    mode,
                    folder.name,
                    *(f"{median(col):.4f}/{sorted(col)[ceil(0.95 * runs) - 1]:.4f}"
                      for col in zip(*group) if col[0] != ""),
                    file=sys.stderr,
                )
            measurements.append((name, mode, samples))
    if selected and "self" not in selected:
        return measurements
    for folder in dirs:
        run([folder / "cc", dirs[0] / "self.ax", folder / "next.ll"], folder)
    ir = [(f / "next.ll").read_bytes() for f in dirs]
    if not ir[0] or ir[0] != ir[1]:
        raise RuntimeError("bootstrap output differs")
    return measurements


def evaluate(gate, measurements):
    for name, mode, samples in measurements:
        columns = [(1, "rss_mib", "rss")]
        if mode in ("cold", "warm"):
            columns.append((2, "jit_compile_ms", "compile" if mode == "cold" else "warm_compile"))
            # Compiler stress fixtures can execute in less than one timer tick.
            if name in RUNTIME_CASES or name in (
                "checked_map", "reduction", "arena", "dense", "threshold", "multi_fill"
            ):
                columns.append((3, "jit_exec_ms", "exec"))
        else:
            columns.append((0, "wall_ms", "exec" if mode == "aot" else "compile"))
        for index, column, metric in columns:
            base, new = ([row[index] for row in group] for group in samples)
            gate.record(name, mode, column, metric, base, new)
    return gate.failed()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs=2)
    parser.add_argument("--runs", type=int, default=11)
    parser.add_argument("--case", action="append", help="only run this workload (repeatable)")
    add_arguments(parser)
    args = parser.parse_args()
    gate = Gate(parser, args)
    if (sys.platform, machine()) not in {
        ("darwin", "arm64"),
        ("linux", "x86_64"),
    } or args.runs < 1:
        parser.error("requires a supported JIT host and at least one run")
    with tempfile.TemporaryDirectory() as temp:
        measurements = compare(Path(temp), [p.resolve() for p in args.binaries], args.runs, args.case)
    raise SystemExit(int(evaluate(gate, measurements)))
