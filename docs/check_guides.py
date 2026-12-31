"""From the repository root: python3 -B docs/check_guides.py /path/to/axiom"""

import argparse
import html
import json
import re
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import unquote, urlsplit

FENCE = re.compile(r"\s*(`{3,}|~{3,})(.*)")
CODE_SPAN = re.compile(r"(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)")
INLINE = re.compile(
    r"(?<!\\)\[(?:[^\]\\]|\\.)*\]\(\s*"
    r"(?P<url><[^>]*>|(?:[^()\s]|\([^()]*\))*)"
    r"""(?:\s+(?:"[^"]*"|'[^']*'|\([^()]*\)))?\s*\)"""
)


def read_page(path, guide=True):
    examples = []
    lines = path.read_text(encoding="utf-8").splitlines()
    prose = lines.copy()
    numbered = enumerate(lines, 1)
    for start, line in numbered:
        match = FENCE.fullmatch(line)
        if not match:
            continue
        marker, info = match.groups()
        axiom = guide and line == "```axiom"
        if guide and not axiom and info.strip().lower().startswith("axiom"):
            raise ValueError(f"{path}:{start}: expected exact ```axiom opening fence")

        # Consume the entire fence, even for shell snippets. Keep prose line numbers.
        prose[start - 1] = ""
        for end, body in numbered:
            prose[end - 1] = ""
            closing = body.strip()
            if closing.startswith(marker) and not closing.strip(marker[0]):
                break
        else:
            if guide:
                raise ValueError(f"{path}:{start}: unclosed {marker} fence")
            break
        if axiom:
            if body != "```":
                raise ValueError(f"{path}:{end}: expected exact ``` closing fence")
            code = "\n".join(lines[start : end - 1]) + "\n"
            if not code.strip():
                raise ValueError(f"{path}:{start}: empty axiom example")
            examples.append((start, code))

    if guide and path.name != "README.md" and not examples:
        raise ValueError(f"{path}:1: missing ```axiom example")
    return "\n".join(prose), examples


def anchors(prose):
    ids = set()
    for line in prose.splitlines():
        heading = re.match(r"^ {0,3}#{1,6}\s+(.+)", line)
        if heading:
            title = re.sub(r"\[([^]]+)\]\([^)]+\)", r"\1", heading[1])
            slug = re.sub(
                r"[^\w -]",
                "",
                html.unescape(re.sub(r"\s+#+$", "", title.strip())).lower(),
            ).replace(" ", "-")
            name, suffix = slug, 0
            while name in ids:
                suffix += 1
                name = f"{slug}-{suffix}"
            ids.add(name)
        ids.update(
            re.findall(r"""<(?:a|h[1-6])\s+(?:id|name)=["']([^"']+)["']""", line)
        )
    return ids


def check_links(path, prose, headings):
    # Brackets inside code spans can look like links or close a link label early.
    prose = CODE_SPAN.sub("x", prose)
    for match in INLINE.finditer(prose):
        url = match["url"].strip("<>")
        parts = urlsplit(url)
        if parts.scheme or parts.netloc:
            continue
        target = path
        if parts.path:
            relative = unquote(parts.path)
            base = Path.cwd() if relative.startswith("/") else path.parent
            target = base / relative.lstrip("/")
        number = prose.count("\n", 0, match.start()) + 1
        location = f"{path}:{number}"
        if not target.exists():
            raise ValueError(f"{location}: missing link target {url}")
        if parts.fragment:
            if target.is_dir():
                target /= "README.md"
            target = target.resolve()
            if target not in headings:
                headings[target] = anchors(read_page(target, guide=False)[0])
            if unquote(parts.fragment) not in headings[target]:
                raise ValueError(f"{location}: missing anchor in {url}")


def check_proof(report):
    coverage = report.get("proof_coverage") if isinstance(report, dict) else None
    if not isinstance(coverage, dict) or report.get("status") != "OK":
        raise ValueError(
            f"expected OK and proof_coverage from check --json, got {report}"
        )
    fields = (
        "proven",
        "obligations_checked",
        "obligations_proven",
        "proof_failed",
        "fallback_sim",
    )
    if (
        any(type(coverage.get(key)) is not int for key in fields)
        or coverage["proven"] < 1
        or coverage["obligations_checked"] < 1
        or coverage["obligations_proven"] != coverage["obligations_checked"]
        or coverage["proof_failed"]
        or coverage["fallback_sim"]
    ):
        raise ValueError(
            f"expected a proof with all checked obligations proven and no fallback, got {coverage}"
        )


def run_example(binary, code):
    with tempfile.TemporaryDirectory() as directory:
        source = Path(directory) / "guide.ax"
        source.write_text(code, encoding="utf-8")

        def invoke(command, *options):
            result = subprocess.run(
                [binary, command, source, *options],
                cwd=directory,
                check=False,
                capture_output=True,
                text=True,
                timeout=60,
            )
            if result.returncode:
                raise ValueError(
                    f"axiom {command} exited {result.returncode}\n"
                    f"{result.stdout}{result.stderr}".rstrip()
                )
            return result.stdout

        report = json.loads(invoke("check", "--json"))
        check_proof(report)
        invoke("build", "-o", source.with_suffix(".bin"))
        invoke("run")
        if any(
            symbol["kind"] == "test" for symbol in report.get("symbols", [])
        ) or re.search(r"(?m)^\s*test\s+", code):
            invoke("test")
        expected = len(re.findall(r"(?m)^[ \t]*///[ \t]*```[ \t]*axiom[ \t]*$", code))
        if expected:
            output = invoke("doc", "--test", "-o", source.parent / "api")
            # A blank line can detach a comment while the CLI still exits successfully.
            if f"doc tests: {expected} passed, 0 ignored" not in output.splitlines():
                raise ValueError(f"expected {expected} doc test(s) to pass, got {output.strip()}")


def check_guides(binary):
    paths = [Path("docs/README.md")]
    for section in ("book", "reference", "cookbook"):
        root = Path("docs") / section
        pages = sorted(root.rglob("*.md"))
        if not pages:
            raise ValueError(f"{root}:1: missing or empty guide section")
        paths.extend(pages)

    pages = {path: read_page(path) for path in paths}
    headings = {path.resolve(): anchors(prose) for path, (prose, _) in pages.items()}
    for path, (prose, _) in pages.items():
        check_links(path, prose, headings)

    count = 0
    for path, (_, examples) in pages.items():
        for number, code in examples:
            try:
                run_example(binary, code)
            except (
                ValueError,
                KeyError,
                TypeError,
                OSError,
                subprocess.TimeoutExpired,
            ) as error:
                raise ValueError(f"{path}:{number}: {error}") from error
            count += 1
    if not count:
        raise ValueError("no axiom examples found")
    print(f"Checked links in {len(paths)} pages and verified {count} Axiom examples.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axiom", type=Path)
    args = parser.parse_args()
    try:
        check_guides(args.axiom.resolve())
    except (ValueError, OSError) as error:
        parser.exit(1, f"{error}\n")
