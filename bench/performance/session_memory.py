"""Sample live session RSS in KiB with ps on macOS or Linux."""

import argparse
import json
import subprocess
from statistics import median
from time import perf_counter_ns

from session_incremental import expect, request


def sample(binary, count, drafts, location):
    functions = "".join(
        f"fn quote{i}(v: u64) -> u64 {{ v + {i} }}\n" for i in range(count)
    )
    prefix = "module app\n"
    files = {}
    if location == "entry":
        prefix += functions
    else:
        prefix += "import prices;\n"
        files["prices.ax"] = "module prices\n" + functions
    target, name = "app.ax", "subtotal"
    if location == "edit_import":
        files["app.ax"] = (
            prefix + "import rates;\nfn total() -> u64 { rates::subtotal() }\n"
        )
        target, name = "rates.ax", "rates::subtotal"
        prefix = "module rates\n"
    files[target] = prefix + "fn subtotal() -> u64 { 0 }\n"
    with subprocess.Popen(
        [binary, "sessions"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    ) as server:

        def rss():
            return int(
                subprocess.check_output(["ps", "-o", "rss=", "-p", str(server.pid)])
            )

        expect(request(server, "open", entry="app.ax", files=files), revision=0)
        for i in range(drafts):
            request(server, "begin", session=str(i))
        clean = rss()
        start = perf_counter_ns()
        for i in range(drafts):
            reply = request(
                server,
                "patch",
                session=str(i),
                kind="replace_body",
                fn_name=name,
                code=f"{{ {i + 1} }}",
            )
            expect(reply, ok=True)
        patch_batch_ms = (perf_counter_ns() - start) / 1_000_000
        edited = rss()
        for i in range(drafts):
            expected = prefix + f"fn subtotal() -> u64 {{ {i + 1} }}\n"
            expect(
                request(server, "read", session=str(i)),
                files={**files, target: expected},
            )
        expect(request(server, "head"), files=files, revision=0)
        server.communicate(timeout=10)
        if server.returncode:
            raise RuntimeError("session process failed")
    return clean, edited, patch_batch_ms


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs=2, metavar="AXIOM")
    parser.add_argument("--functions", type=int, default=256)
    parser.add_argument("--drafts", type=int, default=16)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument(
        "--edit-import",
        action="store_true",
        help="only edit a small imported module alongside a large unchanged import",
    )
    parser.add_argument(
        "--timings",
        action="store_true",
        help="include median wall time for one sequential patch per draft, including stdio and validation, excluding setup, RSS and reads",
    )
    args = parser.parse_args()
    if min(args.functions, args.drafts, args.rounds) < 1:
        parser.error("functions, drafts and rounds must be positive")
    for location in ("edit_import",) if args.edit_import else ("entry", "import"):
        rows = [[], []]
        for turn in range(args.rounds):
            for index in (0, 1) if turn % 2 == 0 else (1, 0):
                rows[index].append(
                    sample(args.binaries[index], args.functions, args.drafts, location)
                )
        for binary, samples in zip(args.binaries, rows):
            clean, edited, times = zip(*samples)
            timing = {"patch_batch_ms": median(times)} if args.timings else {}
            print(
                json.dumps(
                    {
                        "drafts": args.drafts,
                        "functions": args.functions,
                        "rounds": args.rounds,
                        "binary": binary,
                        "location": location,
                        "clean_kib": median(clean),
                        "edited_kib": median(edited),
                        **timing,
                    }
                )
            )
