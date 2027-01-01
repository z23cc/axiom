"""Check threshold loop inference, publication and idempotence via the Axiom CLI."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

BODY = "{\n        if "


def program(
    *,
    stride=1,
    later=0,
    offset=False,
    annotations="bound",
    renamed=False,
    overflow=False,
):
    n, cap, i, a = (
        ("length", "limit", "index", "sum") if renamed else ("n", "cap", "i", "a")
    )
    params = f"{n}: u64, {cap}: u64" + (", start: u64" if offset else "")
    first = "start" if offset else "0"
    pre = ""
    if (offset or stride > 1) and not overflow:
        room = "(U64.MAX - start)" if offset else "U64.MAX"
        maximum = max(stride, later)
        bound = f"{room} / {maximum}" if maximum > 1 else room
        # No constraint on the threshold for two-rate programs. The branch
        # that uses it must prove it cannot exceed the processed count.
        limit = "" if later else f", {cap} <= {bound}"
        pre = f"    requires {{ {n} <= {bound}{limit} }}\n"

    def value(count):
        growth = count if stride == 1 else f"{count} * {stride}"
        return f"start + {growth}" if offset else growth

    def relation(result, count):
        suffix = f" + ({count} - {cap}) * {later}" if later else ""
        return f"if {count} < {cap} {{ {result} == {value(count)} }} else {{ {result} == {value(cap)}{suffix} }}"

    upper = f" invariant {{ {i} <= {n} }}"
    rank = f" decreases {{ {n} - {i} }}"
    fact = f" invariant {{ {relation(a, i)} }}"
    header = {
        "bare": "",
        "bound": upper,
        "ranked": upper + rank,
        "complete": upper + fact + rank,
    }
    prefix = f"""pure module sample
fn bounded({params}) -> u64
{pre}    ensures |r| {{ {relation("r", n)} }}
{{
    let mut {i}: u64 = 0;
    let mut {a}: u64 = {first};
    while {i} < {n}"""
    other = f" else {{ {a} += {later}; }}" if later else ""
    body = f""" {{
        if {i} < {cap} {{ {a} += {stride}; }}{other}
        {i} += 1;
    }}
    {a}
}}
"""
    return prefix + header[annotations] + body, prefix + header["complete"] + body


def programs():
    for name, options in (
        ("bound", {}),
        ("bare", {"annotations": "bare"}),
        ("renamed", {"renamed": True}),
        ("ranked", {"annotations": "ranked"}),
        ("twice", {"stride": 2}),
        ("triple", {"stride": 3}),
        ("eight", {"stride": 8}),
        ("offset", {"offset": True}),
        ("offset_triple", {"offset": True, "stride": 3}),
    ):
        yield name, "valid", *program(**options)
    source, complete = program()
    yield "complete", "protected", complete, None
    for name, old, new in (
        ("wrong_contract", "r == cap", "r == n"),
        ("wrong_update", "a += 1", "a += 2"),
        ("inclusive_guard", "i < cap", "i <= cap"),
        ("stalled", "i += 1", "i += 0"),
        ("skipped_index", "i += 1", "i += 2"),
        ("bad_invariant", "i <= n", "i <= n, a == i"),
    ):
        if source.count(old) != 1:
            raise ValueError(f"expected one mutation site for {name}")
        yield name, "invalid", source.replace(old, new), None
    yield "overflow", "invalid", program(stride=3, overflow=True)[0], None
    for early, late in [(1, 3), (3, 1), (2, 5), (5, 2), (4, 7), (8, 3)]:
        source, complete = program(stride=early, later=late, offset=True)
        name = f"rates_{early}_{late}"
        yield name, "valid", source, complete
        wrong = source.replace(
            f"else {{ a += {late}; }}", f"else {{ a += {late + 1}; }}"
        )
        yield f"{name}_wrong", "invalid", wrong, None


def invoke(binary, path, source, *flags):
    path.write_bytes(source.encode())
    result = subprocess.run(
        [binary, *flags, path.name, "--json"],
        cwd=path.parent,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if path.read_bytes() != source.encode():
        raise ValueError(f"{flags[0]} changed the input file")
    if result.returncode not in (0, 2):
        raise ValueError(f"{flags[0]} exit {result.returncode}: {result.stderr}")
    return result.returncode, json.loads(result.stdout)


def check(binary, path, source):
    code, report = invoke(binary, path, source, "check", "--no-cache")
    if report["tier0_diagnostics"] or report["typed_holes"]:
        raise ValueError("unexpected diagnostics or typed holes")
    (row,) = report["tier1_verifications"]
    if not row["symbol"].startswith("sample.bounded#"):
        raise ValueError("unexpected function")
    status = row["status"]
    if status == "PROVEN":
        if not (
            code == 0
            and report["status"] == "OK"
            and row["tier"] == "SMT_T1"
            and row["obligations_checked"] == row["obligations_proven"] > 0
        ):
            raise ValueError("incomplete proof")
    elif code != 2 or status not in ("PROOF_FAILED", "FALLBACK_SIM"):
        raise ValueError(f"unexpected verdict: {status}")
    return {
        key: row[key] for key in ("status", "obligations_checked", "obligations_proven")
    }


def extends_clause(source, annotated, marker, facts):
    """Whether only `facts` came to the end of the handwritten invariant before `marker`."""
    header = source[: source.index(marker)]
    at = header.rfind("invariant {")
    if at < header.rfind("while ") or len(set(facts)) != len(facts):
        return False
    depth, end = 0, source.index("{", at)
    while True:
        depth += {"{": 1, "}": -1}.get(source[end], 0)
        if depth == 0:
            break
        end += 1
    kept = source[:end].rstrip()
    return annotated == f"{kept}, {', '.join(facts)} {source[end:]}"


def additions(source, report):
    annotated = report["annotated_source"]
    clauses = report["inferred"]
    if report["inferred_count"] != len(clauses) or report["total_fns"] != 1:
        raise ValueError("inconsistent inference counts")
    if not clauses:
        if annotated != source:
            raise ValueError("source changed without a reported clause")
        return []
    if any(
        c["kind"] != "invariant" or c["fn"] != "bounded" or c["z3_proven"] is not True
        for c in clauses
    ):
        raise ValueError("only verified loop invariants may be added")
    # Preserve the entire handwritten header, including preconditions and rank.
    # Use the reported text itself so nested if expressions can contain braces.
    texts = [c["clause"] for c in clauses]
    if extends_clause(source, annotated, BODY, texts):
        return texts
    prefix, suffix = source.split(BODY)
    prefix = prefix.rstrip()
    suffix = BODY + suffix
    if not annotated.startswith(prefix) or not annotated.endswith(suffix):
        raise ValueError("original declaration, annotations or body changed")
    inserted = annotated[len(prefix) : -len(suffix)]
    separator = r"\s*(?:,|\}\s*invariant\s*\{)\s*"
    pattern = (
        r"\s+invariant\s*\{\s*" + separator.join(map(re.escape, texts)) + r"\s*\}\s*"
    )
    if len(set(texts)) != len(texts) or not re.fullmatch(pattern, inserted):
        raise ValueError(f"expected invariant insertions {texts!r}, got {inserted!r}")
    return texts


def infer(binary, path, source):
    code, report = invoke(binary, path, source, "infer-specs")
    if code:
        raise ValueError("infer-specs failed")
    return report


def measure(binary, path, row, manual):
    source = row["source"]
    if manual:
        row["manual"] = check(binary, path, manual)
        if row["manual"]["status"] != "PROVEN":
            raise ValueError("manual control did not prove")
    row["before"] = check(binary, path, source)
    first = infer(binary, path, source)
    candidate = first["annotated_source"]
    row["annotated_source"] = candidate
    row["added"] = additions(source, first)
    row["after"] = check(binary, path, candidate)
    was = row["before"]["status"] == "PROVEN"
    now = row["after"]["status"] == "PROVEN"
    if (first["proven_before"], first["proven_after"]) != (int(was), int(now)):
        raise ValueError("inference disagrees with uncached proof counts")
    again = infer(binary, path, candidate)
    if additions(candidate, again) or (
        again["proven_before"],
        again["proven_after"],
    ) != (int(now), int(now)):
        raise ValueError("second inference changed the source, clauses or verdict")
    row["idempotent"] = True
    if row["kind"] == "invalid":
        if was or now or row["added"]:
            raise ValueError("negative control proved or changed")
        return "withheld"
    if was:
        if row["added"] or not now:
            raise ValueError("already proven source changed or lost proof")
        return "already_proven"
    if row["kind"] == "protected":
        raise ValueError("complete handwritten control not proven initially")
    if now != bool(row["added"]):
        raise ValueError("unverified change or unstable check")
    return "newly_proven" if now else "unresolved"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--require-all", action="store_true", help="also fail on unresolved valid loops"
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "sample.ax"
        for name, kind, source, manual in programs():
            row = {"case": name, "kind": kind, "source": source}
            try:
                row["outcome"] = measure(binary, path, row, manual)
            except (ValueError, TypeError, KeyError, subprocess.TimeoutExpired) as exc:
                row.update(outcome="error", error=str(exc))
            rows.append(row)
    if hashlib.sha256(binary.read_bytes()).hexdigest() != digest:
        raise SystemExit("executable changed during measurement")
    totals = Counter(row["outcome"] for row in rows)
    print(
        json.dumps({"binary_sha256": digest, "totals": totals, "rows": rows}, indent=2)
    )
    if totals["error"] or (args.require_all and totals["unresolved"]):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
