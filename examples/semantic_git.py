"""Export a pinned Axiom sessions head as a Git patch from the repository root.

Only the temporary index is edited. Git stores the source blobs in the local
object database. Review the patch separately before deciding whether to apply it.
"""

import json
import os
import re
import socket
import subprocess
import sys
import tempfile
from pathlib import PurePosixPath


def fetch_head(address, revision, digest):
    if not re.fullmatch(r"[0-9]{1,20}", revision) or int(revision) >= 2**64:
        raise ValueError("expected an unsigned 64-bit revision")
    if not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise ValueError("expected a 64-digit lowercase hex digest")
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(30)
        client.connect(address)
        client.sendall(b'{"op":"head"}\n')
        with client.makefile("rb") as stream:
            head = json.loads(stream.readline())
    if not isinstance(head, dict) or head.get("ok") is not True:
        raise ValueError("could not read the committed sessions head")
    if type(head.get("revision")) is not int or head["revision"] != int(revision):
        raise ValueError("head revision mismatch")
    if head.get("digest") != digest:
        raise ValueError("head digest mismatch")
    files = head.get("files")
    if not isinstance(files, dict) or not files:
        raise ValueError("missing head files")
    return files


def source_path(name):
    if (
        PurePosixPath(name).suffix != ".ax"
        or re.search(r"[\\:\x00-\x1f\x7f-\x9f]", name)
        or any(
            p in ("", ".", "..", "<stdlib>") or p.lower() == ".git"
            for p in name.split("/")
        )
    ):
        raise ValueError(f"invalid source path {name!r}")
    return name.encode("utf-8")


def export(base, files, index):
    env = dict(os.environ, GIT_INDEX_FILE=index)

    def git(*args, data=b""):
        return subprocess.run(
            [
                "git",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.splitIndex=false",
                "-c",
                "core.sparseCheckout=false",
                *args,
            ],
            input=data,
            stdout=subprocess.PIPE,
            env=env,
            check=True,
        ).stdout

    if git("rev-parse", "--is-inside-work-tree", "--show-prefix") != b"true\n\n":
        raise ValueError("run from the repository root")
    if not base:
        raise ValueError("missing base commit")
    commit = git(
        "rev-parse", "--verify", "--end-of-options", base + "^{commit}"
    ).strip()
    git("read-tree", commit)

    # Match the exact bytes in the base tree, never Git pathspecs or worktree paths.
    modes = {}
    for record in git("ls-files", "--stage", "-z").split(b"\0"):
        if record:
            info, path = record.split(b"\t", 1)
            modes[path] = info.split()[0]
    sources = []
    for name, text in files.items():
        path = source_path(name)
        if modes.get(path) not in (b"100644", b"100755"):
            raise ValueError(
                f"expected a tracked regular file in the base commit: {name!r}"
            )
        if not isinstance(text, str):
            raise TypeError(f"invalid source text for {name!r}")
        sources.append((path, text.encode("utf-8")))

    updates = bytearray()
    for path, content in sources:
        blob = git("hash-object", "-w", "--no-filters", "--stdin", data=content).strip()
        updates.extend(modes[path] + b" " + blob + b"\t" + path + b"\0")
    git("update-index", "-z", "--index-info", data=updates)
    return git(
        "diff",
        "--cached",
        "--binary",
        "--full-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        commit,
        "--",
    )


def main():
    if len(sys.argv) != 5:
        raise ValueError(
            "usage: python3 examples/semantic_git.py SOCKET BASE_COMMIT REVISION DIGEST"
        )
    address, base, revision, digest = sys.argv[1:]
    files = fetch_head(address, revision, digest)
    with tempfile.TemporaryDirectory() as directory:
        patch = export(base, files, os.path.join(directory, "index"))
    sys.stdout.buffer.write(patch)


if __name__ == "__main__":
    try:
        main()
    except (OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"semantic_git: {error}")
