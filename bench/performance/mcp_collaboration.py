"""Drive trusted scripted MCP clients through one durable Axiom session service on Unix."""

import argparse
import json
import select
import socket
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path

BRIDGE = Path(__file__).resolve().parents[2] / "examples" / "semantic_mcp.py"


def check(condition, detail):
    if not condition:
        raise RuntimeError(detail)


def launch(stack, *args, **options):
    process = stack.enter_context(subprocess.Popen(args, **options))
    stack.callback(process.terminate)
    return process


def connect(stack, path):
    proc = launch(
        stack,
        sys.executable,
        "-B",
        BRIDGE,
        path,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )

    def request(method, **params):
        message = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
        print(json.dumps(message), file=proc.stdin, flush=True)
        check(select.select([proc.stdout], [], [], 150)[0], "MCP reply timeout")
        reply = json.loads(proc.stdout.readline())
        check("result" in reply, reply)
        return reply["result"]

    request(
        "initialize",
        protocolVersion="2025-06-18",
        capabilities={},
        clientInfo={"name": "session-bench", "version": "1"},
    )
    print(
        json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        file=proc.stdin,
        flush=True,
    )

    def call(tool, **args):
        result = request("tools/call", name=tool, arguments=args)["structuredContent"]
        if not result["ok"] and not (
            tool == "commit" and result["error"]["code"] == "stale_head"
        ):
            raise RuntimeError(result)
        return result

    return call


def check_additions(call, since, expected):
    changes = call("changes", since=since)["changes"]
    check(
        len(changes) == len(expected)
        and {c["symbol"]: c["revision"] for c in changes} == expected,
        changes,
    )
    page = call("history", since=since, limit=len(expected))
    check(len(page["entries"]) == len(expected) and not page["has_more"], page)
    recorded = {}
    for entry in page["entries"]:
        (write,) = entry["writes"]
        check(write["action"] == "add", entry)
        recorded[write["symbol"]] = entry["revision"]
    check(recorded == expected, page)


def measure(axiom, count, mode="guarded", declarations=False, parallel_functions=False):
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
                server.poll() is None and time.monotonic() < deadline,
                "server failed to start",
            )
            time.sleep(0.01)
        with socket.socket(socket.AF_UNIX) as admin:
            admin.settimeout(10)
            admin.connect(path)
            source = (
                'module app\nfn fee() -> u64 { 2 }\ntest "fee" { assert(fee() == 2); }'
            )
            admin.sendall(json.dumps({"op": "open", "source": source}).encode() + b"\n")
            with admin.makefile("rb") as stream:
                check(json.loads(stream.readline())["ok"], "open failed")
        clients = [connect(stack, path) for _ in range(count)]
        names = [f"double{i}" for i in range(count)]
        functions = {name: f"fn {name}(x: u64) -> u64 {{ x +% x }}" for name in names}

        def stage_function(i):
            call = clients[i]
            base = call("begin", session="a")["base_revision"]
            check(base == (0 if parallel_functions else i), "unexpected function base")
            call("add_fn", session="a", code=functions[names[i]])

        def publish_function(i):
            reply = clients[i]("commit", session="a")
            check(reply["ok"], reply)
            return reply["revision"]

        versions = {}
        if parallel_functions:
            with ThreadPoolExecutor(count) as pool:
                # Finish every draft at revision zero before any commit can advance it.
                list(pool.map(stage_function, range(count)))
                start = time.perf_counter()
                revisions = list(pool.map(publish_function, range(count)))
                function_ms = (time.perf_counter() - start) * 1000
            check(sorted(revisions) == list(range(1, count + 1)), revisions)
            versions = dict(zip(names, revisions))
            check_additions(clients[0], 0, versions)
        else:
            for i, name in enumerate(names):
                stage_function(i)
                versions[name] = publish_function(i)
                check(versions[name] == i + 1, versions)

        def stage(i):
            call = clients[i]
            base = call("begin", session="a")["base_revision"]
            symbol = call("symbol", session="a", name=names[i])
            check(symbol["version"] == versions[names[i]], symbol)
            code = f'test "check{i}" {{ assert(double{i}(5) == 10); }}'
            if declarations:
                call(
                    "patch",
                    session="a",
                    kind="add_test",
                    test_name=f"check{i}",
                    code=code,
                )
            else:
                call("add_test", session="a", code=code)
            return base

        # Capture every initial guard before any writer starts publishing.
        for i in range(count):
            check(stage(i) == count, "unexpected initial base")
        previews = (
            [call("preview", session="a") for call in clients]
            if mode == "guarded"
            else []
        )

        def publish(i):
            call = clients[i]
            for attempt in range(count):
                if attempt:
                    stage(i)
                if mode == "automatic":
                    result = call("commit", session="a")
                    if result["ok"]:
                        return result["revision"], attempt
                    continue
                preview = (
                    call("preview", session="a")
                    if attempt or not previews
                    else previews[i]
                )
                result = call(
                    "commit",
                    session="a",
                    expected_head=preview["head_revision"],
                    expected_digest=preview["digest"],
                    commit_id=f"test{i}",
                )
                if result["ok"]:
                    receipt = call("receipt", commit_id=f"test{i}")
                    check(
                        receipt["digest"] == preview["digest"] == result["digest"]
                        and receipt["revision"] == result["revision"],
                        receipt,
                    )
                    return result["revision"], attempt
            raise RuntimeError("more stale revisions than competing writers")

        start = time.perf_counter()
        # A single coordinator can delay preview until each prepared draft's turn.
        with ThreadPoolExecutor(1 if mode == "coordinated" else count) as pool:
            results = list(pool.map(publish, range(count)))
        elapsed = time.perf_counter() - start
        check(
            sorted(r for r, _ in results) == list(range(count + 1, 2 * count + 1)),
            results,
        )
        head = clients[0]("head")
        if parallel_functions:
            check(
                all(head["source"].count(code) == 1 for code in functions.values()),
                "missing or duplicate function in final source",
            )
        check(
            head["revision"] == 2 * count
            and head["source"].count('test "') == count + 1
            and all(
                f'test "check{i}" {{ assert(double{i}(5) == 10); }}' in head["source"]
                for i in range(count)
            ),
            "incorrect final revision or suite size",
        )
        if declarations:
            expected = {
                f"test:7:main.ax:check{i}": r for i, (r, _) in enumerate(results)
            }
            check_additions(clients[0], count, expected)
        report = {
            "declarations": declarations,
            "mode": mode,
            "clients": count,
            "revision": head["revision"],
            "digest": head["digest"],
            "stale_retries": sum(a for _, a in results),
            "publish_ms": elapsed * 1000,
        }
        if parallel_functions:
            report.update(parallel_functions=True, function_publish_ms=function_ms)
        return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axiom")
    parser.add_argument("--clients", type=int, default=10, choices=range(2, 33))
    parser.add_argument(
        "--mode", choices=("guarded", "coordinated", "automatic"), default="guarded"
    )
    parser.add_argument(
        "--declarations",
        action="store_true",
        help="Stage versioned test declarations and check history after timing",
    )
    parser.add_argument(
        "--parallel-functions",
        action="store_true",
        help="Time concurrent unguarded add_fn commits from revision zero without retries",
    )
    args = parser.parse_args()
    result = measure(
        args.axiom, args.clients, args.mode, args.declarations, args.parallel_functions
    )
    print(json.dumps(result))
