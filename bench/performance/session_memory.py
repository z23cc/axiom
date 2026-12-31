"""Sample live session RSS in KiB with ps on macOS or Linux."""

import argparse
import json
import subprocess
from statistics import median

from session_incremental import expect, request


def sample(binary, count, drafts, imported):
    functions = "".join(
        f"fn quote{i}(v: u64) -> u64 {{ v + {i} }}\n" for i in range(count)
    )
    entry = "module app\n"
    files = {}
    if imported:
        entry += "import prices;\n"
        files["prices.ax"] = "module prices\n" + functions
    else:
        entry += functions
    files["app.ax"] = entry + "fn subtotal() -> u64 { 0 }\n"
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
        for i in range(drafts):
            reply = request(
                server,
                "patch",
                session=str(i),
                kind="replace_body",
                fn_name="subtotal",
                code=f"{{ {i + 1} }}",
            )
            expect(reply, ok=True)
        edited = rss()
        for i in range(drafts):
            expected = entry + f"fn subtotal() -> u64 {{ {i + 1} }}\n"
            expect(
                request(server, "read", session=str(i)),
                files={**files, "app.ax": expected},
            )
        expect(request(server, "head"), files=files, revision=0)
        server.communicate(timeout=10)
        if server.returncode:
            raise RuntimeError("session process failed")
    return clean, edited


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs=2, metavar="AXIOM")
    parser.add_argument("--functions", type=int, default=256)
    parser.add_argument("--drafts", type=int, default=16)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    if min(args.functions, args.drafts, args.rounds) < 1:
        parser.error("functions, drafts and rounds must be positive")
    for imported in (False, True):
        rows = [[], []]
        for turn in range(args.rounds):
            for index in (0, 1) if turn % 2 == 0 else (1, 0):
                rows[index].append(
                    sample(args.binaries[index], args.functions, args.drafts, imported)
                )
        for binary, samples in zip(args.binaries, rows):
            clean, edited = zip(*samples)
            print(
                json.dumps(
                    {
                        "drafts": args.drafts,
                        "functions": args.functions,
                        "rounds": args.rounds,
                        "binary": binary,
                        "location": "import" if imported else "entry",
                        "clean_kib": median(clean),
                        "edited_kib": median(edited),
                    }
                )
            )
