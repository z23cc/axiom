"""Strict JSON decoding and validation for externally recorded doc search trials."""

import json
import math


def _object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def _finite(token):
    value = float(token)
    if not math.isfinite(value):
        raise ValueError(f"non-finite JSON number {token}")
    return value


def loads(text):
    return json.loads(
        text, object_pairs_hook=_object, parse_constant=_finite, parse_float=_finite
    )


def _fields(obj, path, keys):
    if not isinstance(obj, dict) or obj.keys() != keys:
        raise ValueError(f"{path} must contain exactly {', '.join(sorted(keys))}")


def _nonblank(value, path):
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{path} must be a nonblank string")


def _entries(value, path):
    if not isinstance(value, list) or not value:
        raise ValueError(f"{path} must be a nonempty list")
    for index, item in enumerate(value):
        yield item, f"{path}[{index}]"


def _attempt(attempt, path):
    _fields(attempt, path, {"api", "compiled", "proven", "context_bytes", "evidence"})
    if attempt["api"] is not None:
        _nonblank(attempt["api"], f"{path}.api")
    _nonblank(attempt["evidence"], f"{path}.evidence")
    compiled, proven = attempt["compiled"], attempt["proven"]
    if compiled is not None and not isinstance(compiled, bool):
        raise ValueError(f"{path}.compiled must be boolean or null")
    if proven is not None and (compiled is not True or not isinstance(proven, bool)):
        raise ValueError(f"{path}.proven must be null or a boolean when compiled is true")
    size = attempt["context_bytes"]
    if type(size) is not int or size < 0:
        raise ValueError(f"{path}.context_bytes must be a nonnegative integer")


def validate(trace, tasks, digest):
    """Return the unchanged trace or raise ValueError for a corpus or schema mismatch."""
    metadata = {"run_id", "model", "compiler", "corpus_sha256"}
    _fields(trace, "trace", metadata | {"schema", "trials"})
    if trace["schema"] != "axiom.doc.trace.v1":
        raise ValueError("expected schema axiom.doc.trace.v1")
    for key in metadata:
        _nonblank(trace[key], key)
    if trace["corpus_sha256"] != digest:
        raise ValueError("corpus_sha256 does not match the corpus")

    remaining = {task["id"] for task in tasks}
    for trial, path in _entries(trace["trials"], "trials"):
        _fields(trial, path, {"id", "attempts"})
        task_id = trial["id"]
        _nonblank(task_id, f"{path}.id")
        if task_id not in remaining:
            raise ValueError(f"{path}.id unknown or repeated: {task_id!r}")
        remaining.remove(task_id)
        for attempt, location in _entries(trial["attempts"], f"{path}.attempts"):
            _attempt(attempt, location)
    return trace
