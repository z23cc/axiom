"""Run with python3 tests/semantic_write.py [path/to/axiom] on Unix."""

import json
import os
from pathlib import Path
import runpy
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from semantic_git import ENTRY, LEAF, SCRIPT, head


AXIOM = "axiom"
BASE = {
    ENTRY: "module app\nimport parts::nested::fee as f;\nfn total() -> u64 { f::amount() }\n",
    LEAF: "module fee\npub fn amount() -> u64 { 10 }\n",
}
DRAFT = {
    ENTRY: "module app\nimport parts::nested::fee as f;\nfn total()->u64 {\nf::amount() + 1\n}\n",
    LEAF: "module fee\npub fn amount()->u64 {\n42\n}\n",
}


class SemanticWrite(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        binary = shutil.which(AXIOM)
        if binary is None:
            self.fail(f"missing axiom executable: {AXIOM}")
        (self.root / "axiom").symlink_to(Path(binary).resolve())
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                        PATH=str(self.root) + os.pathsep + os.environ["PATH"])
        self.git("init", "-q")
        for path, text in BASE.items():
            dest = self.repo / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(text)
        self.git("add", ".")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                 "commit", "-qm", "base")
        self.base = self.git("rev-parse", "HEAD").decode().strip()

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, env=self.env, timeout=15)

    def contents(self):
        return {path: (self.repo / path).read_bytes() for path in BASE}

    def write_head(self, files):
        response = head(files)
        before = self.git("ls-files", "--stage", "-z")
        address = str(self.root / "s")
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(address)
            listener.settimeout(10)
            listener.listen(1)
            args = [sys.executable, str(SCRIPT), address, self.base,
                    str(response["revision"]), response["digest"], "--write"]
            with subprocess.Popen(args, cwd=self.repo, env=self.env,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                try:
                    conn, _ = listener.accept()
                    with conn, conn.makefile("rb") as requests:
                        conn.settimeout(10)
                        self.assertEqual(json.loads(requests.readline()), {"op": "head"})
                        conn.sendall(json.dumps(response).encode() + b"\n")
                    _, stderr = child.communicate(timeout=30)
                finally:
                    child.kill()
        self.assertEqual(self.git("rev-parse", "HEAD").decode().strip(), self.base)
        self.assertEqual(self.git("ls-files", "--stage", "-z"), before)
        return child.returncode, stderr

    def test_formats_both_sources_and_only_writes_the_worktree(self):
        code, stderr = self.write_head(DRAFT)
        self.assertEqual(code, 0, stderr)
        self.assertEqual(self.contents(), {
            ENTRY: b"module app\nimport parts::nested::fee as f;\nfn total() -> u64 {\n    f::amount() + 1\n}\n",
            LEAF: b"module fee\npub fn amount() -> u64 {\n    42\n}\n",
        })

    def assert_rejected(self, files):
        before = self.contents()
        code, stderr = self.write_head(files)
        self.assertGreater(code, 0, stderr)
        self.assertEqual(self.contents(), before)

    def test_local_change_in_second_file_preserves_both_files(self):
        (self.repo / LEAF).write_text(BASE[LEAF] + "// local\n")
        self.assert_rejected(DRAFT)

    def test_save_after_preflight_is_restored_at_the_original_path(self):
        export = runpy.run_path(str(SCRIPT))["export"]
        before = self.contents()
        staged = self.git("ls-files", "--stage", "-z")
        rename = os.rename
        saved = b"// saved during write\n"

        def save_then_rename(src, dst, **kwargs):
            if src == ENTRY and "src_dir_fd" in kwargs:
                fd = os.open(src, os.O_WRONLY | os.O_APPEND, dir_fd=kwargs["src_dir_fd"])
                with os.fdopen(fd, "ab") as stream:
                    stream.write(saved)
            return rename(src, dst, **kwargs)

        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(self.repo)
        with mock.patch.dict(os.environ, self.env, clear=True), mock.patch.object(
            os, "rename", save_then_rename
        ), self.assertRaisesRegex(ValueError, "worktree differs from base"):
            export(self.base, head(DRAFT), self.root / "index", write=True)
        self.assertEqual(self.contents(), {**before, ENTRY: before[ENTRY] + saved})
        self.assertEqual(self.git("ls-files", "--stage", "-z"), staged)
        self.assertEqual(self.git("rev-parse", "HEAD").decode().strip(), self.base)

    def test_staged_change_even_when_worktree_matches_base(self):
        (self.repo / LEAF).write_text(BASE[LEAF] + "// staged\n")
        self.git("add", LEAF)
        (self.repo / LEAF).write_text(BASE[LEAF])
        self.assert_rejected(DRAFT)

    def test_formattable_but_invalid_project_is_not_written(self):
        self.assert_rejected({**DRAFT, LEAF: DRAFT[LEAF].replace("amount", "renamed")})


if __name__ == "__main__":
    if len(sys.argv) > 1 and not sys.argv[1].startswith("-"):
        AXIOM = sys.argv.pop(1)
    unittest.main()
