"""Synchronous Axiom documentation queries over MCP stdio.

    with Docs() as docs:
        hits = docs.search("map", pure=True, limit=5)

Omit source for the standard library, or pass inline source and optionally
public_only. Each call returns the entire axiom.doc.query.v1 dictionary.
"""

import json
import subprocess


_PROTOCOL = "2024-11-05"
_FIELDS = {
    **dict.fromkeys(("kind", "module", "effect", "input", "returns", "level", "source"), str),
    "pure": bool,
    "public_only": bool,
    "budget": int,
    "limit": int,
}


class Docs:
    def __init__(self, axiom="axiom"):
        self._axiom = axiom
        self._process = None
        self._id = 0

    def __enter__(self):
        if self._process is not None:
            raise RuntimeError("Docs is already open")
        self._process = subprocess.Popen(
            [self._axiom, "mcp", "--profile", "full"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            encoding="utf-8",
        )
        try:
            info = self._request("initialize", {
                "protocolVersion": _PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name": "axiom_docs", "version": "1"},
            })
            if info.get("protocolVersion") != _PROTOCOL:
                raise RuntimeError("Unsupported MCP protocol version")
            self._send({"method": "notifications/initialized"})
            return self
        except BaseException:
            self.close()
            raise

    def __exit__(self, *_exc):
        self.close()

    def close(self):
        process, self._process = self._process, None
        if process is None:
            return
        with process:
            assert process.stdin is not None
            try:
                process.stdin.close()
            except BrokenPipeError:
                pass
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                process.kill()

    def _send(self, message):
        if self._process is None:
            raise RuntimeError("Use Docs inside a with block")
        stream = self._process.stdin
        assert stream is not None
        stream.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        stream.flush()

    def _request(self, method, params):
        self._id += 1
        self._send({"id": self._id, "method": method, "params": params})
        assert self._process is not None and self._process.stdout is not None
        for line in self._process.stdout:
            reply = json.loads(line)
            if not isinstance(reply, dict) or reply.get("jsonrpc") != "2.0":
                raise RuntimeError("Invalid JSON-RPC response")
            if "method" in reply and "id" not in reply:
                continue
            if reply.get("id") != self._id:
                raise RuntimeError("Unexpected JSON-RPC response id")
            if "error" in reply:
                raise RuntimeError(f"MCP {method}: {reply['error']}")
            if not isinstance(reply.get("result"), dict):
                raise RuntimeError("Missing MCP result")
            return reply["result"]
        raise RuntimeError(f"axiom mcp closed stdout during {method}")

    def _query(self, action, text, options):
        if not isinstance(text, str):
            raise TypeError("text must be a string")
        for name, value in options.items():
            if name not in _FIELDS or type(value) is not _FIELDS[name]:
                raise TypeError(f"Invalid documentation option: {name}")
        if "public_only" in options and "source" not in options:
            raise ValueError("public_only requires inline source")
        result = self._request("tools/call", {
            "name": "axiom_doc_" + action,
            "arguments": {"text": text, **options},
        })
        content = result.get("content")
        if not isinstance(content, list) or not content or not isinstance(content[0], dict):
            raise RuntimeError("Missing MCP text content")
        block = content[0]
        if block.get("type") != "text" or not isinstance(block.get("text"), str):
            raise RuntimeError("Invalid MCP text content")
        if result.get("isError"):
            raise RuntimeError(block["text"])
        data = json.loads(block["text"])
        if (not isinstance(data, dict) or data.get("schema") != "axiom.doc.query.v1"
                or not isinstance(data.get("results"), list)):
            raise RuntimeError("Expected axiom.doc.query.v1 results")
        return data

    def search(self, text="", **kwargs):
        return self._query("search", text, kwargs)

    def show(self, text, **kwargs):
        return self._query("show", text, kwargs)

    def contracts(self, text, **kwargs):
        return self._query("contracts", text, kwargs)

    def examples(self, text, **kwargs):
        return self._query("examples", text, kwargs)

    def context(self, text, **kwargs):
        return self._query("context", text, kwargs)

    def related(self, text, **kwargs):
        return self._query("related", text, kwargs)
