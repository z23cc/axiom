"""Collect documentation trials from a trusted external adapter."""

import json
import subprocess

from traces import loads, validate


TIMEOUT_SECONDS = 300


def collect(command, tasks, digest, run_id, model, compiler):
    if not isinstance(command, list) or not command:
        raise ValueError("expected a nonempty adapter command")

    trace = {
        "schema": "axiom.doc.trace.v1",
        "run_id": run_id,
        "model": model,
        "compiler": compiler,
        "corpus_sha256": digest,
        "trials": [],
    }
    for task in tasks:
        task_id = task["id"]
        request = json.dumps({"id": task_id, "query": task["query"]}) + "\n"
        try:
            result = subprocess.run(
                command,
                input=request.encode("utf-8"),
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                timeout=TIMEOUT_SECONDS,
                check=True,
            )
        except subprocess.TimeoutExpired:
            raise ValueError(f"adapter timed out for {task_id}") from None
        except (OSError, subprocess.CalledProcessError):
            raise ValueError(f"adapter failed for {task_id}") from None

        try:
            trial = loads(result.stdout.decode("utf-8"))
        except (ValueError, RecursionError):
            raise ValueError(f"invalid adapter response for {task_id}") from None
        if not isinstance(trial, dict) or trial.get("id") != task_id:
            raise ValueError(f"expected adapter trial for {task_id}")
        trace["trials"].append(trial)
        # Stop before spending another agent call on a malformed run.
        validate(trace, tasks, digest)
    return trace
