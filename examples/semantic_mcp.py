"""Run python3 examples/semantic_mcp.py SOCKET for one trusted local sessions server.

An operator initializes the workspace separately. This bridge owns one connection
and its private drafts until stdin closes. Restart after transport errors and
check receipt (if you supplied a commit_id) or head before retrying a lost commit.
"""

import json
import re
import socket
import sys
from contextlib import suppress


def fields(optional=(), **properties):
    return {
        "type": "object",
        "properties": properties,
        "required": [key for key in properties if key not in optional],
        "additionalProperties": False,
    }


TEXT = {"type": "string", "pattern": r"\s*\S[\s\S]*"}
HEX64 = {"type": "string", "pattern": "^[0-9a-f]{64}$", "maxLength": 64}
UINT64 = {"type": "integer", "minimum": 0, "maximum": 2**64 - 1}
SESSION = fields(session=TEXT)
NAMED = fields(session=TEXT, name=TEXT)
CHECKPOINT = {"type": "object"}


def edit_schema(batch):
    variants = {
        "add_fn": fields(fn_name=TEXT, code=TEXT),
        "remove_fn": fields(fn_name=TEXT),
        "add_test": fields(("path",), test_name=TEXT, path=TEXT, code=TEXT),
        "remove_test": fields(("path",), test_name=TEXT, path=TEXT),
    }
    if batch:
        variants[None] = fields(fn_name=TEXT, code=TEXT)
    else:
        variants["replace_body"] = fields(fn_name=TEXT, code=TEXT)
        variants["fill_hole"] = fields(fn_name=TEXT, code=TEXT, hole_id=TEXT)
    properties = {}
    for kind, variant in variants.items():
        if not batch:
            variant["properties"]["session"] = TEXT
            variant["required"].append("session")
        properties.update(variant["properties"])
        if kind is not None:
            variant["properties"]["kind"] = {"type": "string", "enum": [kind]}
            variant["required"].append("kind")
    properties["kind"] = {"type": "string", "enum": [k for k in variants if k is not None]}
    schema = fields(
        tuple(properties) if batch else ("fn_name", "test_name", "path", "code", "hole_id"),
        **properties,
    )
    schema["oneOf"] = list(variants.values())
    return schema


PATCH = edit_schema(False)
BATCH = fields(session=TEXT, edits={"type": "array", "minItems": 1, "items": edit_schema(True)})
COMMIT_ID = {"type": "string", "pattern": "^[A-Za-z0-9._-]+$", "maxLength": 128}
COMMIT = fields(
    optional=("expected_head", "expected_digest", "commit_id"),
    session=TEXT,
    expected_head=UINT64,
    expected_digest=HEX64,
    commit_id=COMMIT_ID,
)
COMMIT["dependentRequired"] = {
    "expected_digest": ["expected_head"],
    "commit_id": ["expected_head", "expected_digest"],
}

TOOLS = {
    "begin": ("Start a named private draft at the current head.", SESSION),
    "read": ("Read the draft source, files and base revision.", SESSION),
    "symbol": ("Read a draft function and pin it as a read dependency.", NAMED),
    "symbols": ("List functions in the private draft.", SESSION),
    "dependents": (
        (
            "Inspect a draft function's canonical name, identity, version and conservative "
            "direct and transitive callers."
        ),
        NAMED,
    ),
    "plan_rename": (
        (
            "Plan a local function rename without changing a clean draft. Review the declaration "
            "and caller bodies, apply with migrate_fn, then compare the preview digest."
        ),
        fields(session=TEXT, name=TEXT, new_name=TEXT),
    ),
    "plan_add_param": (
        (
            "On a clean draft, plan a rename with a fresh trailing u64 parameter and append "
            "default_value to direct calls. Review the plan before applying it with migrate_fn."
        ),
        fields(session=TEXT, name=TEXT, new_name=TEXT, param=TEXT, default_value=UINT64),
    ),
    "migrate_fn": (
        (
            "In a clean draft, replace a top-level function with a differently named declaration "
            "in the same module. Use symbol_id from dependents and supply caller body edits, "
            "or [] if none."
        ),
        fields(
            session=TEXT,
            name=TEXT,
            symbol_id=HEX64,
            code=TEXT,
            callers={"type": "array", "minItems": 0, "items": fields(fn_name=TEXT, code=TEXT)},
        ),
    ),
    "restore_body": (
        (
            "Stage one function body from a trusted checkpoint older than the draft base. "
            "The function identity and signature must match."
        ),
        fields(session=TEXT, name=TEXT, checkpoint=CHECKPOINT),
    ),
    "patch": ("Replace a body, fill a hole, or add or remove a function or test.", PATCH),
    "observe": ("Pin a function as a read dependency of the draft.", NAMED),
    "observe_transitive": ("Pin a function and its transitive dependencies.", NAMED),
    "add_fn": (
        "Append one entry function as the only edit in a draft.",
        fields(session=TEXT, code=TEXT),
    ),
    "add_test": ("Append a named test to the entry module.", fields(session=TEXT, code=TEXT)),
    "batch": (
        "Stage body replacements and declaration changes together in one draft check.",
        BATCH,
    ),
    "rebase": ("Replay the draft on the latest head without publishing.", SESSION),
    "impact": ("Inspect draft callers and proof changes relative to the private base.", SESSION),
    "preview": ("Review the candidate, head_revision and digest before publishing.", SESSION),
    "test": ("Run trusted candidate tests on an enabled server. Check success.", SESSION),
    "commit": (
        "Publish and end the draft. A commit_id requires both preview guards.",
        COMMIT,
    ),
    "receipt": ("Look up a commit by its commit_id.", fields(commit_id=COMMIT_ID)),
    "abort": ("Discard the private draft.", SESSION),
    "head": (
        "Read the committed workspace and optional function version.",
        fields(("name",), name=TEXT),
    ),
    "changes": ("List functions written since the given revision.", fields(since=UINT64)),
    "history": (
        "Read a page of published commits. Pass next_since as since for the next page.",
        fields(
            optional=("since", "limit"),
            since=UINT64,
            limit={"type": "integer", "minimum": 1, "maximum": 128},
        ),
    ),
}


def validate(value, schema, path="arguments"):
    kind = schema["type"]
    if kind == "object":
        if not isinstance(value, dict):
            raise ValueError(f"{path} must be an object")
        if schema is CHECKPOINT:
            # The sessions server validates the checkpoint format and its history.
            return
        for key in schema["required"]:
            if key not in value:
                raise ValueError(f"missing {path}.{key}")
        for key, item in value.items():
            if key not in schema["properties"]:
                raise ValueError(f"unexpected {path}.{key}")
            validate(item, schema["properties"][key], f"{path}.{key}")
        if "oneOf" in schema:
            # Edit variants are disjoint by kind. Batch body edits omit kind.
            for variant in schema["oneOf"]:
                tag = variant["properties"].get("kind")
                if value.get("kind") == (tag["enum"][0] if tag else None):
                    return validate(value, variant, path)
            raise ValueError(f"invalid edit kind for {path}")
        for key, dependencies in schema.get("dependentRequired", {}).items():
            if key in value and not all(field in value for field in dependencies):
                raise ValueError(f"{key} requires {' and '.join(dependencies)}")
    elif kind == "array":
        if not isinstance(value, list):
            raise ValueError(f"{path} must be an array")
        if len(value) < schema["minItems"]:
            raise ValueError(f"{path} must be a nonempty array")
        for index, item in enumerate(value):
            validate(item, schema["items"], f"{path}[{index}]")
    elif kind == "integer":
        if type(value) is not int or not schema["minimum"] <= value <= schema["maximum"]:
            raise ValueError(
                f"{path} must be an integer from {schema['minimum']} to {schema['maximum']}"
            )
    elif not isinstance(value, str) or (
        ("enum" in schema and value not in schema["enum"])
        or ("pattern" in schema and not re.fullmatch(schema["pattern"], value))
        or ("maxLength" in schema and len(value) > schema["maxLength"])
    ):
        raise ValueError(f"invalid string for {path}")


def unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate JSON key")
    return obj


def reject_constant(_value):
    raise ValueError("invalid JSON number")


def decode(line):
    return json.loads(
        line.decode("utf-8"), object_pairs_hook=unique_object, parse_constant=reject_constant
    )


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":"), allow_nan=False)


def forward(stream, name, arguments):
    line = encode(dict(op=name, **arguments)).encode("utf-8") + b"\n"
    if len(line) > 64 * 1024 * 1024:
        raise ValueError("sessions request exceeds 64 MiB")
    try:
        stream.write(line)
        stream.flush()
        data = stream.readline()
        if not data.endswith(b"\n"):
            raise ValueError("missing reply")
        reply = decode(data)
        if not isinstance(reply, dict) or type(reply.get("ok")) is not bool:
            raise ValueError("invalid sessions reply")
        if not reply["ok"]:
            error = reply.get("error")
            if not isinstance(error, dict) or not all(
                isinstance(error.get(key), str) for key in ("code", "message")
            ):
                raise ValueError("invalid sessions error")
        return reply
    except (OSError, ValueError, RecursionError):
        # A lost reply can mean a published commit. Never retry or reuse this stream.
        with suppress(OSError):
            stream.close()
        return {
            "ok": False,
            "error": {
                "code": "connection_lost",
                "message": "Outcome unknown. Restart and check receipt or head before retrying.",
            },
        }


def failure(request_id, code, message):
    return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}


class Bridge:
    def __init__(self, stream):
        self.stream = stream
        self.version = "2024-11-05"

    def handle(self, line):
        try:
            request = decode(line)
        except (ValueError, RecursionError):
            return failure(None, -32700, "Parse error")
        if (
            not isinstance(request, dict)
            or request.get("jsonrpc") != "2.0"
            or not isinstance(request.get("method"), str)
            or set(request) - {"jsonrpc", "id", "method", "params"}
        ):
            return failure(None, -32600, "Invalid request")
        if "id" not in request:
            return None
        request_id = request["id"]
        if type(request_id) not in (str, int):
            return failure(None, -32600, "Invalid request id")
        method = request["method"]
        if method not in ("initialize", "ping", "tools/list", "tools/call"):
            return failure(request_id, -32601, "Method not found")
        try:
            params = request.get("params", {})
            if not isinstance(params, dict) or not isinstance(params.pop("_meta", {}), dict):
                return failure(request_id, -32602, "expected object params and metadata")
            result = self.dispatch(method, params)
        except ValueError as exc:
            return failure(request_id, -32602, str(exc))
        return {"jsonrpc": "2.0", "id": request_id, "result": result}

    def dispatch(self, method, params):
        if method == "initialize":
            version = params.get("protocolVersion", "2024-11-05")
            if (
                set(params) - {"protocolVersion", "capabilities", "clientInfo"}
                or not isinstance(version, str)
                or not isinstance(params.get("capabilities", {}), dict)
                or not isinstance(params.get("clientInfo", {}), dict)
            ):
                raise ValueError("invalid initialize params")
            self.version = version if version in ("2024-11-05", "2025-06-18") else "2025-06-18"
            return {
                "protocolVersion": self.version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "axiom-sessions", "version": "1.0.0"},
            }
        if method == "tools/call":
            name = params.get("name")
            if (
                set(params) - {"name", "arguments"}
                or not isinstance(name, str)
                or name not in TOOLS
            ):
                raise ValueError("expected a known tool name and arguments")
            arguments = params.get("arguments", {})
            validate(arguments, TOOLS[name][1])
            reply = forward(self.stream, name, arguments)
            result = {
                "content": [{"type": "text", "text": encode(reply)}],
                "isError": not reply["ok"],
            }
            if self.version == "2025-06-18":
                result["structuredContent"] = reply
            return result
        if params:
            raise ValueError(f"{method} takes no parameters")
        if method == "ping":
            return {}
        return {
            "tools": [
                {"name": name, "description": description, "inputSchema": schema}
                for name, (description, schema) in TOOLS.items()
            ]
        }


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: python3 examples/semantic_mcp.py SOCKET")
    with socket.socket(socket.AF_UNIX) as client:
        client.connect(sys.argv[1])
        with client.makefile("rwb") as stream:
            # Let closing the stream release the connection and any drafts immediately.
            client.close()
            bridge = Bridge(stream)
            for line in sys.stdin.buffer:
                reply = bridge.handle(line)
                if reply is not None:
                    sys.stdout.buffer.write(json.dumps(reply).encode("ascii") + b"\n")
                    sys.stdout.buffer.flush()


if __name__ == "__main__":
    try:
        main()
    except OSError as error:
        sys.exit(f"semantic_mcp: {error}")
