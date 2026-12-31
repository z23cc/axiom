"""Check the CLI's real DocIR records against the published schema."""

import json
from pathlib import Path
import subprocess
import sys

from jsonschema import Draft202012Validator


def validate(validator, binary, *args):
    raw = subprocess.check_output([binary, "doc", *args, "--json"])
    index = json.loads(raw)
    validator.validate(index)
    symbols = index["symbols"]
    ids = [symbol["id"] for symbol in symbols]
    known = set(ids)
    if not ids or ids != sorted(known):
        raise ValueError(f"{args}: expected unique sorted IDs in a nonempty index")
    for symbol in symbols:
        if Path(symbol["source"]["file"]).is_absolute():
            raise ValueError(f"{symbol['id']}: absolute path in index")
        related = symbol["related"]
        if related != sorted(set(related)) or not known.issuperset(related):
            raise ValueError(f"{symbol['id']}: invalid related IDs")
    print(f"{args}: validated {len(ids)} records")
    return symbols


if __name__ == "__main__":
    schema = json.loads(Path(__file__).with_name("axiom.doc.v1.json").read_text())
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema)
    validate(validator, sys.argv[1], "--stdlib")
    validate(validator, sys.argv[1], "examples/reactor", "--public-only")
    project = validate(validator, sys.argv[1], "examples/devtools.ax", "--verify")
    seats = [item for item in project if item["path"] == "devtools::seats_left"]
    if len(seats) != 1 or seats[0]["verification"] != "proven":
        raise ValueError("expected proof evidence for devtools::seats_left")
