"""Race two reviewed cross-module renames with shared callers on a trusted Unix server."""

import argparse
import json
import socket
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path

from mcp_collaboration import check, connect, launch


def measure(axiom, count):
    names = ["base", "extra"]
    replacements = ["subtotal", "surcharge"]
    callers = [f"price{i}" for i in range(count)]
    entry = (
        "module app\nimport rates as r;\n"
        + "".join(
            f"fn {name}() -> u64 {{ r::base() + r::extra() }}\n" for name in callers
        )
        + 'test "prices" { assert(price0() == 12); }\n'
    )
    rates = "module rates\npub fn base() -> u64 { 10 }\npub fn extra() -> u64 { 2 }\n"
    with tempfile.TemporaryDirectory(dir="/tmp") as root, ExitStack() as stack:
        path = str(Path(root) / "s")
        server = launch(
            stack,
            axiom,
            "sessions",
            "--socket",
            path,
            "--state-dir",
            root,
            "--require-tests",
        )
        deadline = time.monotonic() + 10
        while not Path(path).exists():
            check(
                server.poll() is None and time.monotonic() < deadline, "startup failed"
            )
            time.sleep(0.01)
        with socket.socket(socket.AF_UNIX) as admin:
            admin.settimeout(10)
            admin.connect(path)
            request = {
                "op": "open",
                "entry": "app.ax",
                "files": {"app.ax": entry, "rates.ax": rates},
            }
            admin.sendall(json.dumps(request).encode() + b"\n")
            with admin.makefile("rb") as stream:
                reply = json.loads(stream.readline())
                check(reply["ok"], reply)

        clients = [connect(stack, path) for _ in names]

        def stage(i, revision):
            call = clients[i]
            call("begin", session="work")
            plan = call(
                "plan_rename",
                session="work",
                name="rates::" + names[i],
                new_name=replacements[i],
            )
            check(
                plan["base_revision"] == revision
                and [e["fn_name"] for e in plan["callers"]] == sorted(callers),
                plan,
            )
            call(
                "migrate_fn",
                session="work",
                **{k: plan[k] for k in ("name", "symbol_id", "code", "callers")},
            )
            preview = call("preview", session="work")
            check(
                preview["digest"] == plan["digest"]
                and preview["head_revision"] == revision,
                preview,
            )
            return plan

        def publish(i):
            plan = plans[i]
            return clients[i](
                "commit",
                session="work",
                expected_head=plan["base_revision"],
                expected_digest=plan["digest"],
                commit_id=names[i],
            )

        with ThreadPoolExecutor(2) as pool:
            start = time.perf_counter()
            plans = list(pool.map(stage, range(2), [0, 0]))
            planned = time.perf_counter()
            results = list(pool.map(publish, range(2)))
        check(sum(r["ok"] for r in results) == 1, results)
        loser = next(i for i, r in enumerate(results) if not r["ok"])
        check(results[loser]["error"]["code"] == "stale_head", results)
        # A new plan must carry the winner's edits through every shared caller.
        plans[loser] = stage(loser, 1)
        results[loser] = publish(loser)
        finished = time.perf_counter()
        head = clients[0]("head")
        check(
            head["revision"] == 2
            and head["source"]
            == entry.replace("r::base()", "r::subtotal()").replace(
                "r::extra()", "r::surcharge()"
            ),
            head,
        )
        history = clients[0]("history", since=0)["entries"]
        check(len(history) == 2, history)
        for i, result in enumerate(results):
            receipt = clients[i]("receipt", commit_id=names[i])
            record = history[receipt["revision"] - 1]
            check(
                result["ok"]
                and receipt["revision"]
                == result["revision"]
                == plans[i]["base_revision"] + 1
                and receipt["digest"]
                == plans[i]["digest"]
                == record["digest"]
                == result["digest"],
                result,
            )
            expected = {name: "write" for name in callers}
            expected["rates::" + names[i]] = "remove"
            expected["rates::" + replacements[i]] = "add"
            check(
                {w["symbol"]: w["action"] for w in record["writes"]} == expected, record
            )
        return {
            "callers": count,
            "revision": 2,
            "replanned": names[loser],
            "plan_and_stage_ms": (planned - start) * 1000,
            "publish_and_retry_ms": (finished - planned) * 1000,
        }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axiom")
    parser.add_argument(
        "--callers", type=int, default=10, choices=range(1, 129), metavar="1..128"
    )
    args = parser.parse_args()
    print(json.dumps(measure(args.axiom, args.callers)))
