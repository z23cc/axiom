"""Compare stdio patch, dependents and impact latency on two Axiom builds.

Each round opens a fresh workspace per build, alternating build order.
One private draft repeatedly drops and restores a call into an import.
JSON lines report per-request medians in ms, including stdio and server
validation but excluding setup and client-side result checks.
With --queries N > 1, dependents_first measures the first query after each
edit and dependents_warm pools the remaining N-1 requests per edit.
The impact field always measures the first request. With repeated queries,
impact_warm pools the remaining requests for that same draft.
"""

import argparse
import json
import subprocess
from statistics import median

from session_incremental import expect, request


def workspace(count):
    files = {
        f"prices{i}.ax": f"module rates{i}\npub fn fee() -> u64 {{ {i} }}\n"
        for i in range(count)
    }
    imports = "".join(f"import prices{i} as p{i};\n" for i in range(count))
    files["app.ax"] = (
        f"module app\n{imports}"
        "fn subtotal() -> u64 { p0::fee() }\n"
        "fn total() -> u64 { subtotal() }\n"
        "fn quote() -> u64 { total() }\n"
    )
    return files


def sample(binary, files, edits, queries=1):
    samples, results = [], []
    with subprocess.Popen(
        [binary, "sessions"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    ) as server:
        expect(request(server, "open", entry="app.ax", files=files), revision=0)
        for session in ("edit", "reader"):
            expect(request(server, "begin", session=session), base_revision=0)
        for step in range(edits):
            changed = step % 2 == 0
            times = {}
            patch = request(
                server,
                "patch",
                times,
                session="edit",
                kind="replace_body",
                fn_name="subtotal",
                code="{ 7 }" if changed else "{ p0::fee() }",
            )
            expect(patch, ok=True)
            deps = request(
                server, "dependents", times, session="edit", name="rates0::fee"
            )
            impact = request(server, "impact", times, session="edit")
            if queries > 1:
                for op, first, args in (
                    ("dependents", deps, {"name": "rates0::fee"}),
                    ("impact", impact, {}),
                ):
                    warm = times[op + "_warm"] = []
                    for query in range(2, queries + 1):
                        repeat = {}
                        reply = request(server, op, repeat, session="edit", **args)
                        if reply != first:
                            raise RuntimeError(
                                f"{binary}: {op} changed at edit {step + 1}, query {query}"
                            )
                        warm.append(repeat[op])
            expect(
                deps,
                direct_callers=[] if changed else ["subtotal"],
                transitive_callers=[] if changed else ["quote", "subtotal", "total"],
            )
            expect(
                impact,
                writes=["subtotal"],
                direct_callers=["total"],
                transitive_callers=["quote", "total"],
                proofs={
                    name: {
                        "before": "UNCHECKED",
                        "after": "UNCHECKED",
                        "inputs_changed": changed,
                    }
                    for name in ("subtotal", "total", "quote")
                },
            )
            samples.append(times)
            results.append((patch, deps, impact))
            if step == 0:
                reader = request(
                    server, "dependents", session="reader", name="rates0::fee"
                )
                expect(
                    reader,
                    direct_callers=["subtotal"],
                    transitive_callers=["quote", "subtotal", "total"],
                )
        preview = request(server, "preview", session="edit")
        expected = files.copy()
        if edits % 2:
            expected["app.ax"] = files["app.ax"].replace("p0::fee()", "7")
        expect(preview, files=expected, head_revision=0)
        head = request(server, "head")
        expect(head, revision=0, files=files)
        server.communicate(timeout=10)
        if server.returncode:
            raise RuntimeError("session process failed")
    return samples, (results, reader, preview, head)


def medians(rows, queries):
    result = {
        op: median(row[op] for row in rows) for op in ("patch", "dependents", "impact")
    }
    if queries > 1:
        result["dependents_first"] = result.pop("dependents")
        for field in ("dependents_warm", "impact_warm"):
            result[field] = median(elapsed for row in rows for elapsed in row[field])
    return result


def compare(binaries, count, rounds, edits, queries=1):
    files = workspace(count)
    reference = None
    samples = [[], []]
    for turn in range(rounds):
        for index in (0, 1) if turn % 2 == 0 else (1, 0):
            times, outcome = sample(binaries[index], files, edits, queries)
            if reference is None:
                reference = outcome
            elif outcome != reference:
                raise RuntimeError(
                    f"graph results differ for {binaries[index]} with {count} imports in round {turn + 1}"
                )
            samples[index].extend(times)
    return {
        "modules": count,
        "rounds": rounds,
        "edits": edits,
        **({"queries": queries} if queries > 1 else {}),
        "median_ms": [
            {"binary": binary, **medians(rows, queries)}
            for binary, rows in zip(binaries, samples)
        ],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "binaries", nargs=2, metavar="AXIOM", help="baseline and candidate paths"
    )
    parser.add_argument(
        "--modules",
        type=int,
        nargs="+",
        default=[1, 32, 128],
        help="unchanged import counts (default 1 32 128)",
    )
    parser.add_argument(
        "--rounds", type=int, default=4, help="paired rounds per size (default 4)"
    )
    parser.add_argument(
        "--edits", type=int, default=8, help="edits per draft (default 8)"
    )
    parser.add_argument(
        "--queries",
        type=int,
        default=1,
        help="requests per operation (dependents and impact) after each edit",
    )
    args = parser.parse_args()
    if args.queries < 1:
        parser.error("queries must be positive")
    if min(args.rounds, args.edits, *args.modules) < 1:
        parser.error("rounds, edits and modules must be positive")
    for size in args.modules:
        print(
            json.dumps(
                compare(args.binaries, size, args.rounds, args.edits, args.queries)
            ),
            flush=True,
        )
