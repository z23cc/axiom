"""Measure the standard library's executable documentation examples."""

import os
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

    # The CLI exits nonzero on failure and only prints a pass count on success.
    lines = result.stdout.splitlines()
    summaries = [line for line in lines if line.startswith("doc tests:")]
    cases = [line for line in lines if ": doctest ..." in line]
    passed = sum(line.endswith(": doctest ... ok") for line in cases)
    if not passed or passed != len(cases) or summaries != [f"doc tests: {passed} passed"]:
        raise ValueError("missing, empty or inconsistent stdlib doctest results")
    return {"passed": passed, "failed": 0, "total": passed}
