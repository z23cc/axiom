"""Compare CPU, auto, measured and Metal dispatch of @gpu maps, with cold and warm calls kept apart."""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
from decimal import Decimal

KERNELS = ("light", "light2", "straight", "looped", "select")
MODES = ("cpu", "auto", "measured", "metal")


def run(binary, kernel, rows, calls, mode):
    env = {**os.environ, "AXIOM_GPU_DEVICE": mode, "AXIOM_GPU_TRACE": "1"}
    env.pop("AXIOM_GPU_THREADS", None)
    done = subprocess.run([binary, str(KERNELS.index(kernel)), str(rows), str(calls)],
                          env=env, capture_output=True, text=True, check=True)
    times, checksum = [], None
    for line in done.stdout.splitlines():
        if line.startswith("CALL_NS"):
            times.append(int(line.split()[-1]))
        elif line.startswith("[Axiom Native]"):
            checksum = int(line.split()[-1])
    traces = [dict(item.split("=", 1) for item in line.split()[1:])
              for line in done.stderr.splitlines() if line.startswith("[axiom-gpu]")]
    if checksum is None or not len(times) == len(traces) == calls:
        raise ValueError(f"{kernel}/{rows}/{mode}: incomplete output")
    devices = {(t["device"], t["reason"]) for t in traces}
    if len(devices) != 1:
        raise ValueError(f"{kernel}/{rows}/{mode}: device changed between calls: {devices}")
    return checksum, times, traces, devices.pop()


def crossovers(results, calls):
    """Lowest tested size starting a suffix of at least two actual Metal wins."""
    pairs = {}
    for row in results:
        if row["requested"] in ("cpu", "metal"):
            sizes = pairs.setdefault(row["kernel"], {})
            pair = sizes.setdefault(row["rows"], {})
            mode = row["requested"]
            pair[mode] = None if mode in pair else row

    def threshold(sizes, count):
        wins = []
        for size, pair in sorted(sizes.items(), reverse=True):
            if any(not pair.get(mode) or pair[mode]["device"] != mode for mode in ("cpu", "metal")):
                break
            cpu, metal = pair["cpu"], pair["metal"]

            def cost(row):
                warm = Decimal(str(row["warm_us"]))
                if count is None:
                    return warm
                return Decimal(str(row["first_us"])) + (count - 1) * warm

            if cost(metal) >= cost(cpu):
                break
            wins.append(size)
        return wins[-1] if len(wins) >= 2 else None

    return {kernel: dict(first=threshold(sizes, 1), warm=threshold(sizes, None),
                         batch=threshold(sizes, calls)) for kernel, sizes in pairs.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axiom", type=Path)
    parser.add_argument("--rows", type=int, nargs="+",
                        default=[65535, 65536, 131072, 262144, 524288, 1048576, 2097152])
    parser.add_argument("--kernels", nargs="+", choices=KERNELS, default=KERNELS)
    parser.add_argument("--runs", type=int, default=5, help="processes per case")
    parser.add_argument("--calls", type=int, default=11, help="calls per process, the first is cold")
    args = parser.parse_args()
    if args.runs < 1 or args.calls < 2 or min(args.rows) < 1:
        parser.error("use positive rows and runs and at least 2 calls")

    if len(set(args.rows)) != len(args.rows):
        parser.error("specify each row count once and use --runs for repetitions")

    results = []
    with tempfile.TemporaryDirectory() as root:
        binary = str(Path(root, "crossover"))
        subprocess.run([args.axiom.resolve(), "build", Path(__file__).with_suffix(".ax"),
                        "--no-cache", "-o", binary], check=True, stdout=subprocess.DEVNULL)
        for kernel in args.kernels:
            for rows in args.rows:
                samples = {mode: [] for mode in MODES}
                for trial in range(args.runs):
                    shift = trial % len(MODES)
                    for mode in MODES[shift:] + MODES[:shift]:
                        samples[mode].append(run(binary, kernel, rows, args.calls, mode))
                checksums = {s[0] for group in samples.values() for s in group}
                if len(checksums) != 1:
                    raise ValueError(f"{kernel}/{rows}: checksum mismatch: {checksums}")
                for mode, group in samples.items():
                    devices = {s[3] for s in group}
                    if len(devices) != 1:
                        raise ValueError(f"{kernel}/{rows}/{mode}: device changed between runs")
                    (device, reason), = devices
                    result = dict(kernel=kernel, rows=rows, requested=mode, device=device,
                                  reason=reason, checksum=group[0][0],
                                  first_us=median(s[1][0] for s in group) / 1e3,
                                  warm_us=median(t for s in group for t in s[1][1:]) / 1e3)
                    if device == "metal":
                        for key in ("init_ns", "pipeline_ns", "dispatch_ns"):
                            if key in group[0][2][0]:
                                result["first_" + key[:-3] + "_us"] = median(
                                    int(s[2][0][key]) for s in group) / 1e3
                    results.append(result)
    print(json.dumps(dict(runs=args.runs, calls=args.calls, results=results,
                          crossover_rows=crossovers(results, args.calls)), indent=2))


if __name__ == "__main__":
    main()
