"""Run with python3 tests/semantic_git.py from the repository root."""

import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "examples" / "semantic_git.py"
ENTRY = "main.ax"
LEAF = "parts/nested/fee.ax"
FILES = {
    ENTRY: "module app\nimport parts::nested::fee as f;\nfn total() -> u64 { f::amount() + 1 }\n",
    LEAF: "module fee\r\n// café\r\npub fn amount() -> u64 { 42 }",
}


def head(files):
    # Match the length-prefixed UTF-8 framing of a multi-file snapshot.
    digest = hashlib.sha256(b"\xff")

    def append(text):
        data = text.encode()
        digest.update(len(data).to_bytes(8, "big"))
        digest.update(data)

    append(ENTRY)
    for path, source in sorted(files.items()):
        append(path)
        append(source)
    return dict(ok=True, revision=7, digest=digest.hexdigest(), entry=ENTRY,
                files=files, source=files[ENTRY])


@unittest.skipUnless(os.name == "posix", "requires Unix sockets and symlinks")
class SemanticGit(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        self.git("init", "-q")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "core.filemode", "true")
        self.git("config", "core.whitespace", "cr-at-eol")

        entry = self.repo / ENTRY
        leaf = self.repo / LEAF
        leaf.parent.mkdir(parents=True)
        entry.write_bytes(FILES[ENTRY].replace(" + 1", "").encode())
        leaf.write_bytes(b"module fee\npub fn amount() -> u64 { 10 }\n")
        leaf.chmod(0o755)
        (self.repo / "other.ax").write_bytes(b"module other\n")
        (self.repo / "keep.bin").write_bytes(b"\x00\xff\n")
        (self.repo / "link.ax").symlink_to(ENTRY)
        self.git("add", ".")
        self.git("commit", "-qm", "base")
        self.base = self.git("rev-parse", "HEAD").decode().strip()

        # Distinguish the requested base from HEAD, the real index and disk.
        entry.write_bytes(b"module later\n")
        self.git("commit", "-qam", "later")
        entry.write_bytes(b"module staged\n")
        self.git("add", ENTRY)
        entry.write_bytes(b"module unstaged\n")
        leaf.write_bytes(b"module local\n")
        (self.repo / "untracked.ax").write_bytes(b"module local_only\n")

    def git(self, *args, data=None, index=None):
        env = self.env.copy()
        if index is not None:
            env["GIT_INDEX_FILE"] = str(index)
        return subprocess.run(["git", *args], cwd=self.repo, env=env, input=data,
                              stdout=subprocess.PIPE, check=True, timeout=15).stdout

    def local_state(self):
        files = {}
        for path in self.repo.rglob("*"):
            rel = path.relative_to(self.repo)
            if rel.parts[0] == ".git" or path.is_dir():
                continue
            data = os.readlink(path) if path.is_symlink() else path.read_bytes()
            files[rel] = (path.lstat().st_mode, data)
        return self.git("rev-parse", "HEAD"), self.git("ls-files", "--stage", "-z"), files

    def export(self, response, *, revision=None, digest=None):
        self.assertTrue(SCRIPT.is_file(), str(SCRIPT))
        before = self.local_state()
        with socket.socket(socket.AF_UNIX) as listener:
            path = str(self.root / "s")
            listener.bind(path)
            self.addCleanup(os.unlink, path)
            listener.settimeout(10)
            listener.listen(1)
            args = [sys.executable, str(SCRIPT), path, self.base,
                    str(response["revision"] if revision is None else revision),
                    response["digest"] if digest is None else digest]
            with subprocess.Popen(args, cwd=self.repo, env=self.env,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                try:
                    conn, _ = listener.accept()
                    with conn, conn.makefile("rb") as requests:
                        conn.settimeout(10)
                        self.assertEqual(json.loads(requests.readline()), {"op": "head"})
                        conn.sendall(json.dumps(response).encode() + b"\n")
                        stdout, stderr = child.communicate(timeout=15)
                        self.assertEqual(requests.read(), b"")
                finally:
                    child.kill()
        self.assertEqual(self.local_state(), before)
        return child.returncode, stdout, stderr

    def test_patch_applies_to_exact_base_preserving_modes_bytes_and_other_files(self):
        code, patch, stderr = self.export(head(FILES))
        self.assertEqual(code, 0, stderr)
        index = self.root / "apply.index"
        self.git("read-tree", self.base, index=index)
        self.git("apply", "--cached", "-", data=patch, index=index)
        actual = self.git("ls-files", "--stage", "-z", index=index)
        self.assertEqual(self.git("show", ":" + LEAF, index=index), FILES[LEAF].encode())
        self.assertEqual(self.git("show", ":" + ENTRY, index=index), FILES[ENTRY].encode())

        # Build the expected index independently, replacing only the two blobs.
        self.git("read-tree", self.base, index=index)
        for path, mode in [(ENTRY, "100644"), (LEAF, "100755")]:
            oid = self.git("hash-object", "-w", "--stdin", data=FILES[path].encode())
            self.git("update-index", "--cacheinfo", mode, oid.decode().strip(), path, index=index)
        self.assertEqual(actual, self.git("ls-files", "--stage", "-z", index=index))

    def assert_rejected(self, response, **guards):
        code, stdout, stderr = self.export(response, **guards)
        self.assertGreater(code, 0, stderr)
        self.assertEqual(stdout, b"", stderr)

    def test_stale_revision(self):
        self.assert_rejected(head(FILES), revision=6)

    def test_wrong_digest(self):
        self.assert_rejected(head(FILES), digest="0" * 64)

    def test_untracked_target(self):
        self.assert_rejected(head({**FILES, "untracked.ax": "module replacement\n"}))

    def test_missing_target(self):
        self.assert_rejected(head({**FILES, "missing.ax": "module missing\n"}))

    def test_tracked_symlink(self):
        self.assert_rejected(head({**FILES, "link.ax": "module replacement\n"}))

    def test_traversal_to_an_existing_blob(self):
        self.assert_rejected(head({**FILES, "parts/../other.ax": "module replacement\n"}))

    def test_traversal_outside_repository(self):
        outside = self.root / "outside.ax"
        outside.write_bytes(b"module outside\n")
        self.assert_rejected(head({**FILES, "../outside.ax": "module replacement\n"}))
        self.assertEqual(outside.read_bytes(), b"module outside\n")


if __name__ == "__main__":
    unittest.main()
