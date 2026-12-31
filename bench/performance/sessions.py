"""Race private drafts against one real Unix sessions server."""
import argparse
import json
import socket
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path


def request(stream, op, **fields):
    stream.write(json.dumps(dict(op=op, **fields)).encode() + b"\n")
    stream.flush()
    reply = json.loads(stream.readline())
    if not reply["ok"] and not (op == "commit" and reply["error"]["code"] == "conflict"):
        raise RuntimeError(reply)
    return reply


def source(values):
    return "module demo\n" + "".join(
        f"fn f{i}() -> u64 {{ {value} }}\n" for i, value in enumerate(values)
    )


def race(stream, index, name, value):
    start = time.perf_counter_ns()
    reply = request(stream, "commit", session="work")
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if reply["ok"]:
        revision = reply.get("revision")
        if type(revision) is not int:
            raise RuntimeError(reply)
    else:
        if reply["error"]["symbol"] != name:
            raise RuntimeError(reply)
        revision = None
    return index, value, revision, elapsed


def measure(clients, rounds):
    values = [0] * len(clients)
    request(clients[0], "open", source=source(values))
    revision = 0
    with ThreadPoolExecutor(len(clients)) as pool:
        for turn in range(rounds * 2):
            shared = turn % 2 == 1
            edits = []
            for i, client in enumerate(clients):
                target = 0 if shared else i
                value = turn * len(clients) + i + 1
                name = f"f{target}"
                begin = request(client, "begin", session="work")
                if begin["base_revision"] != revision:
                    raise RuntimeError(begin)
                request(client, "patch", session="work", kind="replace_body",
                        fn_name=name, code=f"{{ {value} }}")
                edits.append((client, target, name, value))
            # All clients now hold validated drafts from the same revision.
            start = time.perf_counter_ns()
            pending = [pool.submit(race, *edit) for edit in edits]
            results = [future.result() for future in pending]
            elapsed = (time.perf_counter_ns() - start) / 1e6
            winners = []
            for target, value, published, _ in results:
                if published is not None:
                    values[target] = value
                    winners.append(published)
            count = 1 if shared else len(clients)
            if sorted(winners) != list(range(revision + 1, revision + count + 1)):
                raise RuntimeError(results)
            revision += count
            head = request(clients[0], "head")
            if head["revision"] != revision or head["source"] != source(values):
                raise RuntimeError(head)
            print(json.dumps(dict(case="shared" if shared else "disjoint",
                                  round=turn // 2, revision=revision, commits=count,
                                  conflicts=len(clients)-count, batch_ms=elapsed,
                                  request_ms=[r[3] for r in results])))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axiom")
    parser.add_argument("--clients", type=int, default=10)
    parser.add_argument("--rounds", type=int, default=10)
    args = parser.parse_args()
    if not 2 <= args.clients <= 32 or args.rounds < 1:
        parser.error("use 2..32 clients and at least one round")
    with tempfile.TemporaryDirectory(dir="/tmp") as root:
        path = str(Path(root) / "s")
        with subprocess.Popen([args.axiom, "sessions", "--socket", path]) as server:
            try:
                with ExitStack() as stack:
                    clients = []
                    deadline = time.monotonic() + 10
                    for _ in range(args.clients):
                        sock = stack.enter_context(socket.socket(socket.AF_UNIX))
                        sock.settimeout(30)
                        while True:
                            try:
                                sock.connect(path)
                                break
                            except (FileNotFoundError, ConnectionRefusedError):
                                if server.poll() is not None or time.monotonic() >= deadline:
                                    raise
                                time.sleep(0.01)
                        clients.append(stack.enter_context(sock.makefile("rwb")))
                    measure(clients, args.rounds)
            finally:
                server.kill()


if __name__ == "__main__":
    main()
