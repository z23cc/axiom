"""Measure proof reuse and invalidation in one long-lived axiom sessions process."""
import argparse
import json
import math
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time


def source(callers, fee, rate):
    return f"""module fees
fn rate() -> u64 {rate}
fn fee(amount: u64, bps: u64) -> u64
    requires {{ amount <= 1000000, bps <= 10000 }}
    ensures |r| {{ r <= amount }}
{fee}
""" + "".join(f"""fn settle{i}(amount: u64) -> u64
    requires {{ amount <= 1000000 }}
    ensures |net| {{ net <= amount }}
{{ let f = fee(amount, rate()); amount - f }}
""" for i in range(callers))


def expect(reply, **fields):
    for key, value in fields.items():
        if type(reply.get(key)) is not type(value) or reply[key] != value:
            raise RuntimeError(f"expected {key}={value!r}, got {reply!r}")


def request(server, op, times=None, **fields):
    start = time.perf_counter_ns()
    server.stdin.write(json.dumps(dict(op=op, **fields)) + "\n")
    server.stdin.flush()
    reply = json.loads(server.stdout.readline())
    if times is not None:
        times[op] = (time.perf_counter_ns() - start) / 1e6
    if op != "patch":
        expect(reply, ok=True)
    return reply


def full_check(axiom, path, candidate, callers, reject):
    path.write_text(candidate, encoding="utf-8")
    start = time.perf_counter_ns()
    run = subprocess.run([axiom, "check", path, "--json", "--no-cache"],
                         stdout=subprocess.PIPE, timeout=120)
    report = json.loads(run.stdout)
    elapsed = (time.perf_counter_ns() - start) / 1e6
    expect(report, status="PROOF_FAILED" if reject else "OK")
    proofs = report["tier1_verifications"]
    statuses = {row["symbol"].split("#")[0]: row["status"] for row in proofs}
    expected = {"fees.rate": "UNCHECKED", "fees.fee": "PROVEN"}
    expected.update({f"fees.settle{i}": "PROOF_FAILED" if reject else "PROVEN"
                     for i in range(callers)})
    if (run.returncode != (2 if reject else 0) or len(proofs) != len(expected)
            or statuses != expected):
        raise RuntimeError(f"unexpected full check (exit {run.returncode}): {report}")
    return elapsed


def quantiles(values):
    ordered = sorted(values)
    return dict(p50=median(ordered), p95=ordered[math.ceil(.95 * len(ordered)) - 1],
                p99=ordered[math.ceil(.99 * len(ordered)) - 1])


def measure(axiom, server, path, callers, rounds):
    samples = {"contracted_fee": [], "inline_rate": [], "invalid_rate": []}
    fee, rate = "{ (amount * bps) / 10000 }", "{ 0 }"
    current = source(callers, fee, rate)
    expect(request(server, "open", source=current), revision=0)
    revision = 0
    for turn in range(1, rounds + 2):
        # Older bodies remain cached for undo. Every measured version must be new.
        for case, name, body, hits in (
            ("contracted_fee", "fee", f"{{ (amount * bps) / {10000 + turn} }}", callers + 1),
            ("inline_rate", "rate", f"{{ {turn} }}", 1),
            ("invalid_rate", "rate", f"{{ {10000 + turn} }}", None),
        ):
            reject = hits is None
            candidate = source(callers, body if name == "fee" else fee,
                               body if name == "rate" else rate)
            times = {}
            expect(request(server, "begin", times, session="s"), base_revision=revision)
            patch = request(server, "patch", times, session="s", kind="replace_body",
                            fn_name=name, code=body)
            times["full_check"] = full_check(axiom, path, candidate, callers, reject)
            expect(patch, ok=not reject)
            if reject:
                expect(patch["error"], code="rejected")
                expect(request(server, "read", session="s"), source=current, base_revision=revision)
                request(server, "abort", session="s")
            else:
                expect(patch, cache_hits=hits)
                preview = request(server, "preview", times, session="s")
                expect(preview, source=candidate, head_revision=revision, revision=revision + 1)
                commit = request(server, "commit", times, session="s",
                                 expected_head=revision, expected_digest=preview["digest"])
                revision += 1
                expect(commit, revision=revision, digest=preview["digest"])
                if name == "fee":
                    fee = body
                else:
                    rate = body
                current = candidate
            expect(request(server, "head"), revision=revision, source=current)
            if turn > 1:
                samples[case].append(dict(ms=times, cache_hits=patch.get("cache_hits")))

    results = []
    for case, rows in samples.items():
        latency = {op: quantiles(row["ms"][op] for row in rows) for op in rows[0]["ms"]}
        hits = None if case == "invalid_rate" else sum(row["cache_hits"] for row in rows)
        results.append(dict(case=case, callers=callers, rounds=rounds, full_matches=len(rows),
                            latency_ms=latency, cache_hits=hits, samples=rows,
                            cache_hit_rate=None if hits is None else hits / (rounds * (callers + 2))))
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axiom")
    parser.add_argument("--callers", type=int, default=8)
    parser.add_argument("--rounds", type=int, default=20)
    args = parser.parse_args()
    if args.callers < 1 or not 1 <= args.rounds <= 9999:
        parser.error("use at least one caller and 1..9999 rounds")
    with tempfile.TemporaryDirectory() as root:
        with subprocess.Popen([args.axiom, "sessions"], text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
            try:
                assert server.stdin is not None
                results = measure(args.axiom, server, Path(root) / "main.ax",
                                  args.callers, args.rounds)
                server.stdin.close()
                if server.wait(timeout=10):
                    raise RuntimeError(f"sessions exited with {server.returncode}")
            finally:
                if server.poll() is None:
                    server.kill()
    for result in results:
        print(json.dumps(result))


if __name__ == "__main__":
    main()
