"""Compare validated migrations on two local Axiom builds over stdio."""

import argparse
import json
import subprocess
from statistics import median

from session_incremental import expect, request


def sample(binary, count, imported):
    prefix = "rates::" if imported else ""
    module = "rates" if imported else "app"
    source = f"module {module}\nfn fee(v: u64) -> u64 {{ v }}\n" + "".join(
        f"fn bill{i}() -> u64 {{ fee(1) }}\n" for i in range(count)
    )
    files = (
        {"app.ax": "module app\nimport rates;\n", "rates.ax": source}
        if imported
        else {"app.ax": source}
    )
    times = {}
    with subprocess.Popen(
        [binary, "sessions"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    ) as server:
        request(server, "open", entry="app.ax", files=files)
        request(server, "begin", session="a")
        plan = request(
            server,
            "plan_add_param",
            times,
            session="a",
            name=prefix + "fee",
            new_name="charge",
            param="bonus",
            default_value=3,
        )
        expected = [
            {"fn_name": name, "code": "{ charge(1, 3) }"}
            for name in sorted(f"{prefix}bill{i}" for i in range(count))
        ]
        expect(
            plan,
            base_revision=0,
            callers=expected,
            code="fn charge(v: u64, bonus: u64) -> u64 { v }",
        )
        fields = {key: plan[key] for key in ("name", "symbol_id", "code", "callers")}
        staged = request(server, "migrate_fn", times, session="a", **fields)
        preview = request(server, "preview", session="a")
        expect(preview, head_revision=0, digest=plan["digest"])
        result = request(
            server,
            "commit",
            session="a",
            expected_head=0,
            expected_digest=plan["digest"],
        )
        expect(result, revision=1, digest=plan["digest"])
        head = request(server, "head")
        expect(head, files=preview["files"], revision=1, digest=plan["digest"])
        history = request(server, "history", since=0)
        server.communicate(timeout=10)
        if server.returncode:
            raise RuntimeError("session process failed")
    return times, (plan, staged, preview, result, head, history)


def compare(binaries, count, rounds, imported):
    reference = None
    samples = [[], []]
    for iteration in range(rounds):
        for index in ((0, 1) if iteration % 2 == 0 else (1, 0)):
            times, outcome = sample(binaries[index], count, imported)
            if reference is None:
                reference = outcome
            elif outcome != reference:
                raise RuntimeError(
                    f"migration results differ for {binaries[index]} at round {iteration+1}"
                )
            samples[index].append(times)
    return {
        "callers": count,
        "location": "import" if imported else "entry",
        "rounds": rounds,
        "median_ms": [
            {
                "binary": binary,
                **{
                    op: median(row[op] for row in rows)
                    for op in ("plan_add_param", "migrate_fn")
                },
            }
            for binary, rows in zip(binaries, samples)
        ],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs=2, metavar="AXIOM")
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--callers", type=int, nargs="+", default=[1, 32, 128])
    args = parser.parse_args()
    if args.rounds < 1 or min(args.callers) < 1:
        parser.error("rounds and callers must be positive")
    for imported_module in (False, True):
        for size in args.callers:
            print(
                json.dumps(compare(args.binaries, size, args.rounds, imported_module)),
                flush=True,
            )
