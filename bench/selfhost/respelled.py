#!/usr/bin/env python3
"""Compare every program before and after a change of its spelling.

By default the change is `axiom fix --syntax --write` in a copy of the working
tree, which itself stays as it is:

    python3 bench/selfhost/respelled.py target/debug/axiom

With `--base REV` the programs of that revision are compared with the ones in the
working tree, to check a migration before the commit:

    python3 bench/selfhost/respelled.py target/debug/axiom --base HEAD

Takes the `.ax` files, the programs in string literals of the Rust sources and the
ones in here-documents of the shell scripts. Some new spellings have another tree, so
the LLVM IR can differ. Then a program with a `main` is the proof: it must do the same
in `axiom run` (`same_run`), and one without is listed as `other_ir`, to be read. Both
versions must have the same proofs (`different_proof`), or fail to build with the same
errors. With `--stage1 target/bootstrap/axiomc` the bootstrap compiler
builds both versions, too. A program that both versions cannot build proves little
and is counted as `refused`. Programs in text that did not change are not built.

The compiler contains its standard library and knows `std_bytes` by its text. So a
change of `src/stdlib` is only compared with `--new-axiom`, a compiler that was built
after it, and is `needs_new_axiom` otherwise.
"""

import argparse
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

from differential import HEADER, HOST, ITEM, LITERAL, MAIN, ROOT, unescape

HEREDOC = re.compile(
    r"<<(?P<quote>['\"]?)(?P<end>\w+)(?P=quote)[^\n]*\n(?P<text>.*?)^(?P=end)$",
    re.DOTALL | re.MULTILINE,
)
MODULE = re.compile(r"^\s*(?:pure\s+)?module\s+(\w+)", re.MULTILINE)
PLACE = re.compile(r"\b\d+:\d+\b|\bline \d+\b")
STEPS = re.compile(r"\bsteps=\d+")
PROOF = re.compile(r"^ +\S (?P<status>[A-Z].*?)  (?P<name>[\w.<>,:$]+)[# ].*?\((?P<done>\d+/\d+) ", re.M)
CODE = re.compile(r"\[([A-Z][A-Z0-9_]+)\]")
CONTRACT = re.compile(r"\b(?:requires|ensures|invariant|decreases|type)\b")
TIME = re.compile(r"\b\d+(?:\.\d+)? ?(?:ns|µs|us|ms|s)\b")
FAILURES = ("different_proof", "different_run", "different_error", "unpaired")


def embedded(path):
    """Yields the text and the line of what looks like a program in a file."""
    source = path.read_text(encoding="utf-8")
    shell = path.suffix == ".sh"
    for match in (HEREDOC if shell else LITERAL).finditer(source):
        if shell:
            text = match["text"]
            if not match["quote"]:
                text = re.sub(r"\\([\\$`])", r"\1", text)
        elif match["raw"] is not None:
            text = match["raw"]
        else:
            text = unescape(match["text"])
        if ITEM.search(text) and "{" in text:
            yield text, source.count("\n", 0, match.start()) + 1


def files(tree):
    found = [p for s in ("ax", "rs", "sh") for p in tree.rglob(f"*.{s}")]
    return sorted(p.relative_to(tree) for p in found)


def pairs(old, new):
    """Yields a name, the two texts, and the two files if the program is one."""
    before, after = set(files(old)), set(files(new))
    for file in sorted(before ^ after):
        yield file.as_posix(), None, None, None
    for file in sorted(before & after):
        a, b = old / file, new / file
        if file.suffix == ".ax":
            texts = [p.read_text(encoding="utf-8") for p in (a, b)]
            # An import can have changed, too.
            folders = [
                [p.read_bytes() for p in sorted(x.parent.glob("**/*.ax"))]
                for x in (a, b)
            ]
            if folders[0] != folders[1]:
                yield file.as_posix(), *texts, (a, b)
            continue
        if a.read_bytes() == b.read_bytes():
            continue
        olds, news = list(embedded(a)), list(embedded(b))
        if len(olds) != len(news):
            yield file.as_posix(), None, None, None
            continue
        for (x, line), (y, _) in zip(olds, news):
            # A template for `format!`, and not an f-string that is new.
            if "{{" in x and file.suffix == ".rs":
                x, y = (t.replace("{{", "{").replace("}}", "}") for t in (x, y))
            if x != y:
                yield f"{file.as_posix()}:{line}", x, y, None


def plain(text, folder):
    """Without what differs between two runs of one program, or after an edit."""
    text = text.replace(str(folder), "")
    text = STEPS.sub("STEPS", text)
    return TIME.sub("TIME", PLACE.sub("PLACE", text)).strip()


def failure(result):
    """What a failed build says: the proofs, the codes of the errors, or all of it."""
    code, text = result
    proofs = {m["name"]: m["status"] for m in PROOF.finditer(text)}
    # A new spelling can need more of the library.
    proofs = {n: s for n, s in proofs.items() if s != "Unchecked"}
    if code == 0:
        return code, proofs
    return code, proofs or sorted(CODE.findall(text)) or text


class Runner:
    def __init__(self, axioms, stage1, work, timeout):
        self.axioms, self.stage1 = axioms, stage1
        self.work, self.timeout = work, timeout

    def call(self, *args, cwd):
        ran = subprocess.run(
            args,
            cwd=cwd,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=self.timeout,
            check=False,
        )
        return ran.returncode, plain(ran.stdout + ran.stderr, cwd)

    def place(self, folder, text, path):
        folder.mkdir()
        if path is None:
            if not HEADER.match(text):
                text = "module sample\n" + text
            path = folder / "sample.ax"
            path.write_text(text, encoding="utf-8")
        else:
            # Without the folder in messages, which has another name for each tree.
            shutil.copytree(path.parent, folder / "source")
            path = folder / "source" / path.name
        return path

    def stage0_ir(self, axiom, folder, path):
        options = ("--emit-llvm", "--no-cache", "--no-native")
        output = folder / "program"
        code, text = self.call(axiom, "build", path, *options, "-o", output, cwd=folder)
        found = [p for p in folder.glob("*.ll") if p.name != "stage1.ll"]
        if found:
            return True, found[0].read_text(encoding="utf-8")
        return False, (code, text)

    def stage1_ir(self, _, folder, path):
        output = folder / "stage1.ll"
        code, text = self.call(self.stage1, "--llvm", path, output, cwd=folder)
        if code == 0 and output.exists():
            return True, output.read_text(encoding="utf-8")
        return False, (code, text)

    def compare(self, name, old, new, paths):
        row = {"program": name}
        if old is None:
            row.update(status="unpaired", detail="only one side has it, or not as many")
            return row
        if name.startswith("src/stdlib/") and self.axioms[0] == self.axioms[1]:
            row["status"] = "needs_new_axiom"
            return row
        folder = Path(tempfile.mkdtemp(dir=self.work))
        try:
            sides = []
            for side, text in enumerate((old, new)):
                path = paths and paths[side]
                place = folder / str(side)
                sides.append((self.axioms[side], place, self.place(place, text, path)))
            builders = [self.stage0_ir] + [self.stage1_ir] * bool(self.stage1)
            status = "refused"
            for build in builders:
                results = [build(*side) for side in sides]
                built = results[0][0] and results[1][0]
                if built:
                    same = results[0] == results[1] and status != "other_ir"
                    status = "same_ir" if same else "other_ir"
                elif results[0][0] != results[1][0] or failure(results[0][1]) != failure(
                    results[1][1]
                ):
                    row["status"] = "different_error"
                    row["detail"] = [
                        "built" if built else str(failure(text))[-1000:]
                        for built, text in results
                    ]
                    row["tool"] = build.__name__
                    return row
            if status != "refused" and CONTRACT.search(old):
                proofs = [
                    failure(self.call(axiom, "check", path, cwd=place))
                    for axiom, place, path in sides
                ]
                if proofs[0] != proofs[1]:
                    row["status"] = "different_proof"
                    row["detail"] = [str(proof)[-1000:] for proof in proofs]
                    return row
            if status != "refused" and MAIN.search(old) and not HOST.search(old):
                runs = [
                    self.call(axiom, "run", path, cwd=place)
                    for axiom, place, path in sides
                ]
                if runs[0] != runs[1]:
                    row.update(
                        status="different_run", detail=[t[-400:] for _, t in runs]
                    )
                    return row
                status = "same_run"
            row["status"] = status
        except subprocess.TimeoutExpired as error:
            row.update(status="timeout", detail=f"after {error.timeout}s")
        finally:
            shutil.rmtree(folder)
        return row


def export(target, revision=None):
    """Copies the tracked files of a revision or of the working tree."""
    target.mkdir()
    if revision:
        archive = subprocess.Popen(
            ("git", "archive", revision), cwd=ROOT, stdout=subprocess.PIPE
        )
        subprocess.run(("tar", "x", "-C", target), stdin=archive.stdout, check=True)
        if archive.wait():
            raise SystemExit(f"cannot read the revision {revision}")
        return target
    listed = ("git", "ls-files", "-z", "--cached", "--others", "--exclude-standard")
    names = subprocess.run(listed, cwd=ROOT, capture_output=True, check=True).stdout
    for name in names.decode().split("\0"):
        source = ROOT / name
        if source.suffix in (".ax", ".rs", ".sh") and source.is_file():
            (target / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(source, target / name)
    return target


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("axiom", type=Path)
    parser.add_argument("--new-axiom", type=Path)
    parser.add_argument("--stage1", type=Path)
    parser.add_argument("--base", help="the revision before the change")
    parser.add_argument("--filter", default="", help="only names with this text")
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1)
    parser.add_argument("--all", action="store_true", help="list every program")
    args = parser.parse_args()
    axiom = args.axiom.resolve()
    with tempfile.TemporaryDirectory() as work:
        work = Path(work).resolve()
        old, new = export(work / "old", args.base), export(work / "new")
        if not args.base:
            fixed = subprocess.run(
                (axiom, "fix", new, "--syntax", "--write"),
                capture_output=True,
                text=True,
                check=False,
            )
            # 2 means that something is left to do by hand.
            if fixed.returncode not in (0, 2):
                raise SystemExit(fixed.stderr)
        axioms = (axiom, (args.new_axiom or axiom).resolve())
        stage1 = args.stage1 and args.stage1.resolve()
        runner = Runner(axioms, stage1, work, args.timeout)
        chosen = [p for p in pairs(old, new) if args.filter in p[0]]
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            rows = list(pool.map(lambda p: runner.compare(*p), chosen))
    review = (*FAILURES, "other_ir", "timeout")
    counts = Counter(r["status"] for r in rows)
    shown = [r for r in rows if args.all or r["status"] in review]
    report = {"changed": len(rows), "counts": dict(counts), "programs": shown}
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return int(any(counts[status] for status in FAILURES))


if __name__ == "__main__":
    raise SystemExit(main())
