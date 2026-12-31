"""Export a pinned Axiom sessions head as a Git patch from the repository root.

With --write, format and verify before publishing to a clean worktree. Git stores the source blobs in the local
object database. Review the patch separately before deciding whether to apply it.
"""

from contextlib import ExitStack
import json
import os
import re
import socket
import stat
import subprocess
import sys
import tempfile
from pathlib import Path, PurePosixPath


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
    return head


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


def export(base, head, index, write):
    files = head["files"]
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
    records = {}
    for record in git("ls-files", "--stage", "-z").split(b"\0"):
        if record:
            info, path = record.split(b"\t", 1)
            modes[path] = info.split()[0]
            records[path] = info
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

    if write:
        originals = {
            path.decode(): (records[path], git("cat-file", "blob", records[path].split()[1]))
            for path, _ in sources
        }
        write_worktree(commit, head.get("entry"), files, originals)
        return b""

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


def formatted(entry, files, originals):
    if not isinstance(entry, str) or entry not in files:
        raise ValueError("invalid entry")
    candidate = files.copy()
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "source.ax"
        for name, text in files.items():
            if originals[name][1] == text.encode():
                continue
            source.write_bytes(text.encode())
            candidate[name] = subprocess.check_output(["axiom", "fmt", source]).decode()
    # fmt checks AST equivalence. Open the exact output as one linked project too.
    request = dict(op="open", entry=entry, files=candidate)
    result = subprocess.check_output(
        ["axiom", "sessions"], input=(json.dumps(request) + "\n").encode()
    )
    reply = json.loads(result)
    if reply.get("ok") is not True:
        raise ValueError(f"formatted project rejected: {reply}")
    return candidate


def check_git(commit, originals):
    def git(*args):
        return subprocess.check_output(["git", "-c", "core.hooksPath=/dev/null", *args])

    if git("rev-parse", "--verify", "HEAD").strip() != commit:
        raise ValueError("HEAD differs from base commit")
    staged = set(git("ls-files", "--stage", "-z").split(b"\0"))
    for name, (record, _) in originals.items():
        if record + b"\t" + name.encode() not in staged:
            raise ValueError(f"index differs from base: {name}")
    return Path(os.fsdecode(git("rev-parse", "--absolute-git-dir").removesuffix(b"\n")))


def parent_fd(stack, name):
    # Anchor the operation to a real directory, even if a parent is later replaced.
    parent = None
    for part in (".", *PurePosixPath(name).parts[:-1]):
        parent = os.open(part, os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
        stack.callback(os.close, parent)
    return parent


def clean_mode(parent, leaf, original):
    record, content = original
    fd = os.open(leaf, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
    with os.fdopen(fd, "rb") as stream:
        mode = os.fstat(fd).st_mode
        if (not stat.S_ISREG(mode) or bool(mode & stat.S_IXUSR) != record.startswith(b"100755")
                or stream.read() != content):
            raise ValueError(f"worktree differs from base: {leaf}")
        return stat.S_IMODE(mode)


def write_worktree(commit, entry, files, originals):
    if "GIT_INDEX_FILE" in os.environ:
        raise ValueError("write requires the normal repository index")
    check_git(commit, originals)
    candidate = formatted(entry, files, originals)
    with ExitStack() as stack:
        changes = {}
        for name, text in candidate.items():
            parent = parent_fd(stack, name)
            leaf = PurePosixPath(name).name
            mode = clean_mode(parent, leaf, originals[name])
            if text.encode() != originals[name][1]:
                changes[name] = (parent, leaf, mode)
        if not changes:
            return
        git_dir = check_git(commit, originals)
        backup = Path(tempfile.mkdtemp(prefix="axiom-originals-", dir=git_dir))
        print(f"Originals retained in {backup}", file=sys.stderr)
        pending = []
        for name, (parent, leaf, mode) in changes.items():
            old = backup / "old" / name
            new = backup / "new" / name
            for dest in (old, new):
                dest.parent.mkdir(parents=True, exist_ok=True)
            new.write_bytes(candidate[name].encode())
            new.chmod(mode)
            pending.append((name, parent, leaf, old, new))
        # Move originals aside before comparing again. Never replace a file
        # created concurrently, even when restoring after a failed publication.
        moved = []
        try:
            for name, parent, leaf, old, _ in pending:
                os.rename(leaf, old, src_dir_fd=parent)
                moved.append((parent, leaf, old))
                if clean_mode(None, old, originals[name]) != changes[name][2]:
                    raise ValueError(f"mode changed during write: {name}")
            check_git(commit, originals)
            for _, parent, leaf, _, new in pending:
                os.link(new, leaf, dst_dir_fd=parent)
                new.unlink()
        except BaseException:
            for parent, leaf, old in moved:
                try:
                    os.link(old, leaf, dst_dir_fd=parent, follow_symlinks=False)
                except OSError as error:
                    print(f"Inspect {old} before recovery: {error}", file=sys.stderr)
            raise


def main():
    args = sys.argv[1:]
    write = len(args) == 5 and args[-1] == "--write"
    if write:
        args.pop()
    if len(args) != 4:
        raise ValueError(
            "usage: python3 examples/semantic_git.py SOCKET BASE_COMMIT REVISION DIGEST [--write]"
        )
    address, base, revision, digest = args
    head = fetch_head(address, revision, digest)
    with tempfile.TemporaryDirectory() as directory:
        patch = export(base, head, os.path.join(directory, "index"), write)
    sys.stdout.buffer.write(patch)


if __name__ == "__main__":
    try:
        main()
    except (OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"semantic_git: {error}")
