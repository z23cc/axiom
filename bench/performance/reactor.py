"""Measure a burst of replies on already connected loopback TCP clients."""

import argparse
import asyncio
import json
import math
import signal
from time import perf_counter_ns


async def burst(port, clients):
    streams = []
    try:
        # Keep the listen backlog out of the measurement.
        for _ in range(clients):
            streams.append(await asyncio.open_connection("127.0.0.1", port))

        async def echo(reader, writer, index):
            message = f"{index:08d}".encode()
            start = perf_counter_ns()
            writer.write(message)
            await writer.drain()
            if await reader.read() != message:
                raise RuntimeError(f"incorrect echo from client {index}")
            return (perf_counter_ns() - start) / 1e6

        start = perf_counter_ns()
        times = await asyncio.gather(*(echo(*pair, i) for i, pair in enumerate(streams)))
        elapsed = (perf_counter_ns() - start) / 1e6
        times.sort()
        return {
            "clients": clients,
            "burst_ms": round(elapsed, 3),
            "p50_ms": round(times[math.ceil(clients * 0.50) - 1], 3),
            "p95_ms": round(times[math.ceil(clients * 0.95) - 1], 3),
            "p99_ms": round(times[math.ceil(clients * 0.99) - 1], 3),
        }
    finally:
        for _, writer in streams:
            writer.close()
        await asyncio.gather(*(w.wait_closed() for _, w in streams), return_exceptions=True)


async def run(args):
    server = await asyncio.create_subprocess_exec(args.echo, stdout=asyncio.subprocess.PIPE)
    try:
        assert server.stdout is not None
        line = await asyncio.wait_for(server.stdout.readline(), 5)
        if not line.startswith(b"listening on 127.0.0.1 port "):
            raise RuntimeError(f"echo server failed to start: {line!r}")
        port = int(line.split()[-1])
        for _ in range(args.runs):
            sample = await asyncio.wait_for(burst(port, args.clients), 20)
            print(json.dumps(sample), flush=True)
        server.send_signal(signal.SIGTERM)
        output, _ = await asyncio.wait_for(server.communicate(), 5)
        if server.returncode or not output.strip().endswith(b"[Axiom Native] 0"):
            raise RuntimeError(f"echo shutdown failed: {server.returncode}, {output!r}")
    finally:
        if server.returncode is None:
            server.kill()
            await server.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("echo", help="path to the native packages/reactor echo binary")
    parser.add_argument("--clients", type=int, default=128)
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    if not 1 <= args.clients <= 1024 or args.runs < 1:
        parser.error("choose 1–1024 clients and at least one run")
    asyncio.run(run(args))
