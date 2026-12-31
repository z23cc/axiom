"""Measure the standard library's executable documentation examples."""

import os
import re
from pathlib import Path
import subprocess
import tempfile


def measure(axiom: str) -> dict[str, int]:
    """Return verified counts or raise ValueError if the run is inconclusive."""
    if not Path(axiom).is_absolute():
        raise ValueError("expected an absolute axiom binary path")

    try:
        with tempfile.TemporaryDirectory() as work:
            result = subprocess.run(
                [axiom, "doc", "--stdlib", "--test"],
                cwd=work,
                env=dict(os.environ, HOME=work, TMPDIR=work, TEMP=work, TMP=work),
                capture_output=True,
                encoding="utf-8",
                timeout=60,
                check=True,
            )
    except (OSError, subprocess.SubprocessError) as exc:
        raise ValueError(f"stdlib doctests could not complete: {exc}") from exc

    lines = result.stdout.splitlines()
    summaries = [line for line in lines if line.startswith("doc tests:")]
    cases = [line for line in lines if ": doctest " in line]
    passed = sum(bool(re.search(r": doctest \((?!ignore\))[a-z_]+\) \.\.\. ok$", line))
                 for line in cases)
    ignored = sum(line.endswith(": doctest (ignore) ... ignored") for line in cases)
    if (not passed or passed + ignored != len(cases)
            or summaries != [f"doc tests: {passed} passed, {ignored} ignored"]):
        raise ValueError("missing, empty or inconsistent stdlib doctest results")
    run = sum(line.endswith(": doctest (run) ... ok") for line in cases)
    no_run = sum(line.endswith(": doctest (no_run) ... ok") for line in cases)
    return {"passed": passed, "failed": 0, "ignored": ignored, "total": len(cases),
            "run": run, "no_run": no_run}
