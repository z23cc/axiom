"""Paired comparisons of two builds. All metrics are costs, lower is better."""
import json
import math
from pathlib import Path
import random
from statistics import median
import sys


P50_LIMITS = {
    "exec": (3, 5),
    "compile": (5, 10),
    "warm_compile": (3, 8),
    "rss": (5, 10),
}
P95_LIMITS = (8, 15)
MIN_PAIRS = (21, 101)
RESAMPLES = 2000


def _quantiles(values):
    ordered = sorted(values)
    return median(ordered), ordered[math.ceil(.95 * len(ordered)) - 1]


def _change(base, new):
    return (new - base) / base * 100


def _over(value, limit):
    return value > limit and not math.isclose(value, limit, abs_tol=1e-10)


def assess(baseline, candidate, metric):
    n = len(baseline)
    if metric not in P50_LIMITS or not n or len(candidate) != n:
        raise ValueError("expected a known metric and complete pairs")
    for values in (baseline, candidate):
        if any(not math.isfinite(v) or v < 0 for v in values):
            raise ValueError("expected finite nonnegative costs")
    if min(baseline) == 0:
        raise ValueError("cannot compute relative change from zero")

    # Preserve the common machine load of a pair. Taking percentiles of
    # per-trial ratios would answer a different question about tail latency.
    rng = random.Random(0xA710)
    changes = ([], [])
    for _ in range(RESAMPLES):
        indices = rng.choices(range(n), k=n)
        a, b = (_quantiles(values[i] for i in indices) for values in (baseline, candidate))
        for i in (0, 1):
            changes[i].append(_change(a[i], b[i]))

    result = {"pairs": n}
    base, new = _quantiles(baseline), _quantiles(candidate)
    for i, (name, limits) in enumerate((("p50", P50_LIMITS[metric]), ("p95", P95_LIMITS))):
        warn, block = limits
        delta = _change(base[i], new[i])
        ordered = sorted(changes[i])
        low = ordered[math.ceil(.025 * RESAMPLES) - 1]
        high = ordered[math.ceil(.975 * RESAMPLES) - 1]
        if n < MIN_PAIRS[i]:
            status = "insufficient"
        elif _over(low, block) and _over(delta, block):
            status = "fail"
        elif _over(delta, warn):
            status = "warn"
        else:
            status = "pass"
        result[name] = dict(baseline=base[i], candidate=new[i], delta_pct=delta,
                            lo_pct=low, hi_pct=high, status=status)
    order = ("insufficient", "pass", "warn", "fail")
    result["status"] = max(result["p50"]["status"], result["p95"]["status"], key=order.index)
    return result


def add_arguments(parser):
    parser.add_argument("--gate", choices=("advisory", "enforce"),
                        help="report paired regressions or also fail on confirmed regressions")
    parser.add_argument("--report", type=Path, help="write gate results and raw pairs to JSON")


class Gate:
    def __init__(self, parser, args):
        if args.gate == "enforce" and args.runs < MIN_PAIRS[0]:
            parser.error(f"--gate enforce requires at least {MIN_PAIRS[0]} pairs")
        self.mode = args.gate or ("advisory" if args.report else None)
        self.report = args.report
        self.results = []

    def record(self, case, mode, column, metric, baseline, candidate):
        if not self.mode:
            return
        row = assess(baseline, candidate, metric)
        row.update(case=case, mode=mode, column=column, metric=metric,
                   samples=list(zip(baseline, candidate)))
        self.results.append(row)
        summary = " ".join(
            f"{key} {row[key]['delta_pct']:+.2f}% {row[key]['status']}" for key in ("p50", "p95")
        )
        print(f"{case} {mode} {column} {summary}", file=sys.stderr)

    def failed(self):
        if not self.mode:
            return False
        if not self.results:
            raise ValueError("no measurements to compare")
        failures = sum(row["status"] == "fail" for row in self.results)
        if self.report:
            report = dict(mode=self.mode, failures=failures, results=self.results)
            self.report.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
        return self.mode == "enforce" and failures > 0
