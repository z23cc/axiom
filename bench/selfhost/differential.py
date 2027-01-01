#!/usr/bin/env python3
"""Find programs that the bootstrap compiler accepts and Stage-0 treats differently.

Collects the examples, the benchmarks and the programs in string literals of the
Rust tests. Each program that the bootstrap compiler accepts must pass
`axiom check`, if need be with the loop invariants of `axiom infer-specs`. If it
has a `main`, it must also print the same lines and return the same result as
`axiom run`, or both must fault. An endless program is listed as a timeout.

    python3 bench/selfhost/differential.py target/debug/axiom target/bootstrap/axiomc

Programs that the bootstrap compiler refuses are only counted. Programs that use
the network, the clock or other input of the host are checked but not run.
"""

import argparse
import concurrent.futures
import json
import os
import platform
import re
import shutil
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAIN = re.compile(r"\bfn\s+main\s*\(")
ITEM = re.compile(
    r"\b(?:fn|struct|enum|table|typestate|trait|impl|test|effect|type)\s+[\w\"]"
)
HEADER = re.compile(r"\A(?:\s|//[^\n]*\n)*(?:pure\s+)?module\s")
LITERAL = re.compile(
    r'\bb?r(?P<hashes>#*)"(?P<raw>.*?)"(?P=hashes)|(?<![\'\\])"(?P<text>(?:[^"\\]|\\.)*)"',
    re.DOTALL,
)
ESCAPE = re.compile(r"\\(\n\s*|.)", re.DOTALL)
HOST = re.compile(r"\b(?:Net|Clock|Rand|Io|Fs)\s*\.|axiom_tcp_|axiom_net_")
# Limits of the interpreter that say nothing about the program.
LIMIT = re.compile(r"fuel exhausted|calls deep|unknown function")
RESULT = "[Axiom Stage-1 Native] "


def unescape(text):
    simple = {"n": "\n", "t": "\t", "r": "\r", "0": "\0"}
    return ESCAPE.sub(
        lambda m: "" if m[1][0] == "\n" else simple.get(m[1], m[1]), text
    )


def programs():
    """Yields a name, the text and the original file, if it is one."""
    for folder in ("examples", "bench", "tests"):
        for path in sorted((ROOT / folder).rglob("*.ax")):
            yield (
                path.relative_to(ROOT).as_posix(),
                path.read_text(encoding="utf-8"),
                path,
            )
    seen = set()
    for folder in ("tests", "src"):
        for path in sorted((ROOT / folder).rglob("*.rs")):
            source = path.read_text(encoding="utf-8")
            for match in LITERAL.finditer(source):
                text = match["raw"]
                if text is None:
                    text = unescape(match["text"])
                if not ITEM.search(text) or "{" not in text:
                    continue
                # The braces of a template for `format!`.
                if "{{" in text:
                    text = text.replace("{{", "{").replace("}}", "}")
                if not HEADER.match(text):
                    text = "module sample\n" + text
                if text in seen:
                    continue
                seen.add(text)
                line = source.count("\n", 0, match.start()) + 1
                yield f"{path.relative_to(ROOT).as_posix()}:{line}", text, None


class Runner:
    def __init__(self, axiom, stage1, work, timeout):
        self.axiom, self.stage1 = axiom, stage1
        self.work, self.timeout = Path(work), timeout
        self.objects = []
        for unit in ("axiom_core", "ax_bytes_hw"):
            output = self.work / f"{unit}.o"
            source = ROOT / "runtime" / f"{unit}.c"
            subprocess.run(
                ["clang", "-O1", "-ffunction-sections", "-c", source, "-o", output],
                check=True,
            )
            self.objects.append(output)

    def call(self, *args, cwd=ROOT):
        return subprocess.run(
            args,
            cwd=cwd,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=self.timeout,
            check=False,
        )

    def native(self, ir, folder):
        exe = folder / "program"
        flags = (
            ["-Wl,-dead_strip"]
            if platform.system() == "Darwin"
            else ["-Wl,--gc-sections", "-lm", "-pthread"]
        )
        link = self.call(
            "clang", "-O1", "-Wno-override-module", ir, *self.objects, "-o", exe, *flags
        )
        if link.returncode:
            return None, link.stderr.strip()
        ran = self.call(exe, cwd=folder)
        if ran.returncode:
            return "fault", ran.stderr.strip()[-200:]
        *lines, last = ran.stdout.splitlines() or [""]
        if not last.startswith(RESULT):
            return None, "no result line"
        return (lines, last.removeprefix(RESULT)), ""

    def reference(self, path, folder):
        ran = self.call(self.axiom, "run", path, cwd=folder)
        if ran.returncode and LIMIT.search(ran.stdout + ran.stderr):
            exe = folder / "reference"
            options = ("--target", "native", "--no-cache", "-o", exe)
            built = self.call(self.axiom, "build", path, *options, cwd=folder)
            if built.returncode:
                return None, (built.stdout + built.stderr).strip()[-200:]
            ran = self.call(exe, cwd=folder)
        if ran.returncode:
            return "fault", (ran.stdout + ran.stderr).strip()[-200:]
        *lines, last = ran.stdout.splitlines() or [""]
        found = re.search(r" => (.*)|^\[Axiom Native\] (.*)", last)
        if not found:
            return None, "no result line"
        return (lines, found[1] or found[2]), ""

    @staticmethod
    def siblings(path):
        return "".join(p.read_text(encoding="utf-8") for p in path.parent.glob("*.ax"))

    def infer(self, path, folder):
        """Stage-0 infers loop invariants only on request, and writes them down."""
        copy = folder / "inferred"
        copy.mkdir()
        for source in path.parent.glob("*.ax"):
            shutil.copy(source, copy)
            self.call(self.axiom, "infer-specs", copy / source.name, "--write")
        return self.call(
            self.axiom, "check", copy / path.name, "--no-cache", "--json"
        )

    def compare(self, name, text, path):
        folder = Path(tempfile.mkdtemp(dir=self.work))
        row = {"program": name}
        if path is None:
            path = folder / "sample.ax"
            path.write_text(text, encoding="utf-8")
        ir = folder / "program.ll"
        has_main = bool(MAIN.search(text))
        args = ("--llvm", path, ir) if has_main else ("--verify-only", path)
        try:
            built = self.call(self.stage1, *args)
            if built.returncode:
                known = "[axiomc-self] error: " in built.stdout
                row["status"] = "refused" if known else "compiler_failure"
                row["detail"] = (built.stdout + built.stderr).strip()[-200:]
                return row
            check = self.call(self.axiom, "check", path, "--no-cache", "--json")
            if check.returncode and "while" in text + self.siblings(path):
                inferred = self.infer(path, folder)
                if inferred.returncode == 0:
                    row["inferred"] = True
                    check = inferred
                    path = folder / "inferred" / path.name
            if check.returncode:
                try:
                    unproven = json.loads(check.stdout).get("status") == "FALLBACK_SIM"
                except (ValueError, AttributeError):
                    unproven = False
                if unproven:
                    # Stage-0 found no error and no proof. Review what the
                    # bootstrap compiler says that it has proved.
                    row["status"] = "unproven_by_stage0"
                    row["detail"] = built.stdout.strip()[:200]
                    return row
                plain = self.call(self.axiom, "check", path, "--no-cache")
                lines = (plain.stdout + plain.stderr).splitlines()
                found = [x.strip() for x in lines if "✗" in x or "error" in x]
                row.update(status="false_accept", detail=" | ".join(found[:3]))
                return row
            try:
                row["check"] = json.loads(check.stdout).get("status")
            except (ValueError, AttributeError):
                row["check"] = None
            if not has_main:
                row["status"] = "checked"
                return row
            if HOST.search(text):
                row["status"] = "not_run"
                return row
            actual, why = self.native(ir, folder)
            if "Undefined symbols" in why or "undefined reference" in why:
                # It calls C code that is not in the core runtime.
                row["status"] = "not_run"
                return row
            expected, reason = self.reference(path, folder)
            if actual is None or expected is None or actual != expected:
                row.update(
                    status="different_result",
                    detail={
                        "bootstrap": actual or why,
                        "stage0": expected or reason,
                        "notes": [why, reason],
                    },
                )
            else:
                row["status"] = "same"
        except subprocess.TimeoutExpired as error:
            tool = Path(str(error.cmd[0])).name
            row.update(status="timeout", detail=f"{tool} after {error.timeout}s")
        return row


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("axiom", type=Path)
    parser.add_argument("stage1", type=Path)
    parser.add_argument("--filter", default="", help="only names with this text")
    parser.add_argument("--timeout", type=float, default=20)
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1)
    parser.add_argument("--all", action="store_true", help="list every program")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as work:
        runner = Runner(args.axiom.resolve(), args.stage1.resolve(), work, args.timeout)
        chosen = [p for p in programs() if args.filter in p[0]]
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            rows = list(pool.map(lambda p: runner.compare(*p), chosen))
    wrong = ("false_accept", "different_result", "compiler_failure")
    review = (*wrong, "unproven_by_stage0", "timeout")
    shown = [r for r in rows if args.all or r["status"] in review]
    counts = Counter(r["status"] for r in rows)
    report = {"scanned": len(rows), "counts": dict(counts), "programs": shown}
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return int(any(counts[status] for status in wrong))


if __name__ == "__main__":
    raise SystemExit(main())
