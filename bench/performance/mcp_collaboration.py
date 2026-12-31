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


def measure(axiom, count, mode="guarded", declarations=False):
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
        for i, call in enumerate(clients):
            call("begin", session="a")
            call(
                "add_fn", session="a", code=f"fn double{i}(x: u64) -> u64 {{ x +% x }}"
            )
            reply = call("commit", session="a")
            check(reply.get("revision") == i + 1, reply)

        def stage(i):
            call = clients[i]
            base = call("begin", session="a")["base_revision"]
            symbol = call("symbol", session="a", name=f"double{i}")
            check(symbol["version"] == i + 1, symbol)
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
            changes = clients[0]("changes", since=count)["changes"]
            check(
                len(changes) == count
                and {c["symbol"]: c["revision"] for c in changes} == expected,
                changes,
            )
            page = clients[0]("history", since=count, limit=count)
            check(len(page["entries"]) == count and not page["has_more"], page)
            for entry in page["entries"]:
                (write,) = entry["writes"]
                check(
                    write["action"] == "add"
                    and expected[write["symbol"]] == entry["revision"],
                    entry,
                )
        return {
            "declarations": declarations,
            "mode": mode,
            "clients": count,
            "revision": head["revision"],
            "digest": head["digest"],
            "stale_retries": sum(a for _, a in results),
            "publish_ms": elapsed * 1000,
        }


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
    args = parser.parse_args()
    print(json.dumps(measure(args.axiom, args.clients, args.mode, args.declarations)))
