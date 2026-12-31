"""Compare the stable facts exposed by the four doc query views."""

_IDENTITY = ("id", "path", "verification")
_CLAUSES = ("requires", "ensures", "fails", "decreases")
_LISTS = ("parameters", "type_parameters", "fields", "bounds", "effects") + _CLAUSES


def _one(query, command, path):
    results, _ = query(command, path)
    if not isinstance(results, list) or len(results) != 1:
        raise ValueError(f"{command} {path}: expected exactly one record")
    return results[0]


def _validate(view, record, *, contracts=False):
    if not isinstance(record, dict):
        raise ValueError(f"{view}: expected a record")
    strings = _IDENTITY if contracts else _IDENTITY + ("kind", "signature")
    for key in strings:
        if not isinstance(record.get(key), str) or not record[key].strip():
            raise ValueError(f"{view}: missing or invalid {key}")

    metadata = record if contracts else record.get("metadata")
    if not isinstance(metadata, dict):
        raise ValueError(f"{view}: invalid metadata")
    for key in (_CLAUSES if contracts else _LISTS):
        if not isinstance(metadata.get(key), list):
            raise ValueError(f"{view}: missing or invalid {key}")
    if not contracts and ("returns" not in metadata or
                          not isinstance(metadata["returns"], (str, type(None)))):
        raise ValueError(f"{view}: missing or invalid returns")


def agrees(query, task, hit, context):
    """A search miss or disagreement scores false. Malformed views are errors."""
    path = task["expected"]
    show = _one(query, "show", path)
    contracts = _one(query, "contracts", path)
    _validate("show", show)
    _validate("contracts", contracts, contracts=True)
    _validate("context", context)
    if hit is None:
        return False
    _validate("search", hit)

    metadata = show["metadata"]
    return (
        show["path"] == path
        and metadata["returns"] == task["returns"]
        and all(show[key] == hit[key] == context[key]
                for key in _IDENTITY + ("kind", "signature", "metadata"))
        and all(contracts[key] == show[key] for key in _IDENTITY)
        and all(contracts[key] == metadata[key] for key in _CLAUSES)
    )
