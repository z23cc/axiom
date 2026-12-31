"""Exercise the stdio bridge with a scripted Unix socket. Run python3 tests/semantic_mcp.py."""

import json
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "examples" / "semantic_mcp.py"
SESSION = {"session": "draft"}
FUNCTION = dict(SESSION, name="fees::sum")
ADD_PARAM = dict(FUNCTION, new_name="amount", param="scale", default_value=0)
MIGRATION = dict(
    FUNCTION,
    symbol_id="ab" * 32,
    code="pub fn amount() -> u64 { 42 }",
    callers=[{"fn_name": "total", "code": "{ fees::amount() }"}],
)
BODY = {"fn_name": "fees::sum", "code": "{\n  42 // ✓\n}"}
PATCH = dict(SESSION, **BODY, kind="replace_body")
FILL = dict(SESSION, kind="fill_hole", fn_name="fees::sum", hole_id="fee", code="42")
GUARDS = dict(SESSION, expected_head=0, expected_digest="af" * 32)
COMMIT_ID = "Az0._-" + "a" * 122


def rpc(i, method, **params):
    return {"jsonrpc": "2.0", "id": i, "method": method, "params": params}


def call(i, name, arguments):
    return rpc(i, "tools/call", name=name, arguments=arguments)


def line(message):
    if isinstance(message, bytes):
        return message
    return json.dumps(message).encode() + b"\n"


@unittest.skipUnless(hasattr(socket, "AF_UNIX"), "requires Unix sockets")
class SemanticMcp(unittest.TestCase):
    def exchange(self, requests, exchanges=()):
        with tempfile.TemporaryDirectory(
            dir="/tmp"
        ) as directory, tempfile.TemporaryFile() as stdin:
            address = str(Path(directory) / "s")
            stdin.writelines(map(line, requests))
            stdin.seek(0)
            with socket.socket(socket.AF_UNIX) as server:
                server.bind(address)
                server.listen()
                server.settimeout(5)
                proc = subprocess.Popen(
                    [sys.executable, "-B", SCRIPT, address],
                    stdin=stdin,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                )
                try:
                    peer, _ = server.accept()
                    with peer, peer.makefile("rb") as stream:
                        peer.settimeout(5)
                        for expected, reply in exchanges:
                            self.assertEqual(json.loads(stream.readline()), expected)
                            data = line(reply)
                            if data:
                                peer.sendall(data)
                            if not data.endswith(b"\n"):
                                peer.shutdown(socket.SHUT_WR)
                        stdout, stderr = proc.communicate(timeout=5)
                        self.assertEqual(stream.read(), b"", "unexpected extra socket request")
                    server.setblocking(False)
                    with self.assertRaises(BlockingIOError, msg="unexpected reconnect"):
                        server.accept()
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.communicate()
        self.assertEqual(proc.returncode, 0, stderr)
        self.assertEqual(stderr, b"")
        responses = [json.loads(row) for row in stdout.splitlines()]
        for response in responses:
            self.assertEqual(response["jsonrpc"], "2.0")
            self.assertNotEqual("result" in response, "error" in response)
        return responses

    def test_tools_share_one_connection_and_preserve_replies(self):
        operations = [
            ("head", {}),
            ("head", {"name": "f"}),
            ("begin", SESSION),
            ("read", SESSION),
            ("symbols", SESSION),
            ("symbol", FUNCTION),
            ("dependents", FUNCTION),
            ("plan_rename", dict(FUNCTION, new_name="amount")),
            ("plan_rename", dict(FUNCTION, new_name="sum")),
            ("plan_add_param", ADD_PARAM),
            ("plan_add_param", dict(ADD_PARAM, default_value=2**64 - 1)),
            ("plan_add_param", dict(ADD_PARAM, new_name="sum")),
            ("migrate_fn", MIGRATION),
            ("migrate_fn", dict(MIGRATION, callers=[])),
            ("migrate_fn", dict(MIGRATION, symbol_id="0" * 64)),
            (
                "restore_body",
                dict(FUNCTION, checkpoint={"revision": 0, "files": {"fees.ax": BODY["code"]}}),
            ),
            ("restore_body", dict(FUNCTION, checkpoint={})),
            ("observe", FUNCTION),
            ("observe_transitive", FUNCTION),
            ("patch", PATCH),
            ("patch", FILL),
            (
                "patch",
                dict(
                    SESSION,
                    kind="add_test",
                    test_name="ok",
                    path="lib.ax",
                    code='test "ok" { assert(true); }',
                ),
            ),
            ("patch", dict(SESSION, kind="remove_fn", fn_name="fees::sum")),
            (
                "batch",
                dict(
                    SESSION,
                    edits=[
                        BODY,
                        {"kind": "remove_test", "test_name": "ok"},
                        {"kind": "add_fn", "fn_name": "f", "code": "fn f() -> u64 { 0 }"},
                    ],
                ),
            ),
            ("add_fn", dict(SESSION, code="fn twice() -> u64 { 2 }")),
            ("add_test", dict(SESSION, code='test "value" { assert(true); }')),
            ("batch", dict(SESSION, edits=[BODY])),
            ("rebase", SESSION),
            ("impact", SESSION),
            ("preview", SESSION),
            ("test", SESSION),
            ("commit", GUARDS),
            ("commit", dict(GUARDS, commit_id=COMMIT_ID)),
            ("receipt", {"commit_id": COMMIT_ID}),
            ("receipt", {"commit_id": "1"}),
            ("changes", {"since": 2**64 - 1}),
            ("history", {}),
            ("history", {"since": 0, "limit": 1}),
            ("history", {"limit": 128}),
            ("abort", SESSION),
        ]
        requests = [
            rpc(
                "init",
                "initialize",
                protocolVersion="2025-06-18",
                capabilities={},
                clientInfo={"name": "test", "version": "1"},
            ),
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            rpc(0, "ping"),
            rpc("list", "tools/list", _meta={"progressToken": 2}),
        ]
        exchanges = []
        for i, (name, args) in enumerate(operations, 1):
            requests.append(call(i, name, args))
            reply = {"ok": True, "index": i, "source": BODY["code"]}
            if name == "dependents":
                reply = {
                    "ok": True,
                    "name": FUNCTION["name"],
                    "path": "fees.ax",
                    "symbol_id": MIGRATION["symbol_id"],
                    "version": 0,
                    "base_revision": 1,
                    "direct_callers": ["total"],
                    "transitive_callers": ["report", "total"],
                    "conservative": True,
                }
            if name in ("plan_rename", "plan_add_param"):
                if args["new_name"] == "amount":
                    reply = {
                        "ok": True,
                        "base_revision": 1,
                        "name": MIGRATION["name"],
                        "new_name": "amount",
                        "symbol_id": MIGRATION["symbol_id"],
                        "code": MIGRATION["code"],
                        "callers": MIGRATION["callers"],
                        "digest": "cd" * 32,
                    }
                    if name == "plan_add_param":
                        reply["code"] = "pub fn amount(scale: u64) -> u64 { 42 }"
                        reply["callers"] = [
                            {
                                "fn_name": "total",
                                "code": f"{{ fees::amount({args['default_value']}) }}",
                            }
                        ]
                else:
                    reply = {"ok": False, "error": {"code": "rejected", "message": "same name"}}
            if name == "migrate_fn":
                if args["symbol_id"] == MIGRATION["symbol_id"]:
                    reply = {"ok": True, "cache_hits": 2}
                else:
                    reply = {"ok": False, "error": {"code": "rejected", "message": "wrong ID"}}
            if name == "restore_body":
                if args["checkpoint"]:
                    reply = {"ok": True, "cache_hits": 1}
                else:
                    reply = {
                        "ok": False,
                        "error": {"code": "rejected", "message": "invalid checkpoint"},
                    }
            if name == "history":
                reply = {
                    "ok": True,
                    "head_revision": 0,
                    "floor": 0,
                    "entries": [],
                    "next_since": 0,
                    "has_more": False,
                }
            if name == "commit" and "commit_id" not in args:
                reply = {
                    "ok": False,
                    "error": {"code": "conflict", "symbol": "f", "message": "changed"},
                }
            exchanges.append((dict(op=name, **args), reply))
        init, ping, listing, *calls = self.exchange(requests, exchanges)
        self.assertEqual(init["id"], "init")
        self.assertEqual(init["result"]["protocolVersion"], "2025-06-18")
        self.assertEqual(init["result"]["capabilities"], {"tools": {}})
        self.assertEqual(ping, {"jsonrpc": "2.0", "id": 0, "result": {}})
        schemas = {t["name"]: t["inputSchema"] for t in listing["result"]["tools"]}
        self.assertEqual(set(schemas), {name for name, _ in operations})
        for schema in schemas.values():
            self.assertEqual(schema["type"], "object")
            self.assertFalse(schema["additionalProperties"])
        self.assertEqual(schemas["symbol"]["required"], ["session", "name"])
        self.assertEqual(schemas["dependents"], schemas["symbol"])
        rename = schemas["plan_rename"]
        self.assertEqual(rename["required"], ["session", "name", "new_name"])
        self.assertEqual(rename["properties"]["new_name"]["type"], "string")
        add_param = schemas["plan_add_param"]
        self.assertEqual(add_param["required"], [*rename["required"], "param", "default_value"])
        self.assertEqual(add_param["properties"]["param"]["type"], "string")
        self.assertEqual(
            add_param["properties"]["default_value"],
            {"type": "integer", "minimum": 0, "maximum": 2**64 - 1},
        )
        migration = schemas["migrate_fn"]
        self.assertEqual(migration["required"], ["session", "name", "symbol_id", "code", "callers"])
        self.assertEqual(migration["properties"]["symbol_id"]["pattern"], "^[0-9a-f]{64}$")
        callers = migration["properties"]["callers"]
        self.assertEqual(callers["minItems"], 0)
        self.assertEqual(callers["items"]["required"], ["fn_name", "code"])
        self.assertFalse(callers["items"]["additionalProperties"])
        restore = schemas["restore_body"]
        self.assertEqual(restore["required"], ["session", "name", "checkpoint"])
        self.assertEqual(restore["properties"]["checkpoint"], {"type": "object"})
        self.assertEqual(schemas["receipt"]["required"], ["commit_id"])
        self.assertEqual(schemas["history"]["required"], [])
        self.assertEqual(
            schemas["history"]["properties"]["limit"],
            {"type": "integer", "minimum": 1, "maximum": 128},
        )
        self.assertEqual(
            schemas["commit"]["dependentRequired"]["commit_id"],
            ["expected_head", "expected_digest"],
        )
        self.assertEqual(
            schemas["commit"]["properties"]["commit_id"],
            schemas["receipt"]["properties"]["commit_id"],
        )
        self.assertEqual(len(calls), len(exchanges))
        for i, (response, (_, expected)) in enumerate(zip(calls, exchanges), 1):
            self.assertEqual(response["id"], i)
            result = response["result"]
            self.assertEqual(result["isError"], not expected["ok"])
            self.assertEqual(result["structuredContent"], expected)
            self.assertEqual(result["content"][0]["type"], "text")
            self.assertEqual(json.loads(result["content"][0]["text"]), expected)

    def test_bad_arguments_and_notifications_never_reach_socket(self):
        invalid = [
            ("open", {"source": ""}),
            ("restore", {}),
            ("checkpoint", {}),
            ("head", {"op": "open"}),
            ("head", {"socket": "/tmp/other"}),
            ("head", {"name": None}),
            ("head", []),
            ([], {}),
            ("read", {}),
            ("symbols", FUNCTION),
            ("symbol", SESSION),
            ("dependents", SESSION),
            ("dependents", dict(FUNCTION, op="head")),
            ("plan_rename", FUNCTION),
            ("plan_rename", dict(SESSION, new_name="amount")),
            ("plan_rename", dict(FUNCTION, new_name=None)),
            ("plan_rename", dict(FUNCTION, new_name="  ")),
            ("plan_rename", dict(FUNCTION, new_name="amount", callers=[])),
            ("plan_add_param", dict(ADD_PARAM, param=" ")),
            ("plan_add_param", dict(ADD_PARAM, param=1)),
            ("plan_add_param", dict(ADD_PARAM, code="extra")),
            ("migrate_fn", dict(MIGRATION, callers=None)),
            ("migrate_fn", dict(MIGRATION, callers=[{"fn_name": "total"}])),
            ("migrate_fn", dict(MIGRATION, callers=[dict(BODY, kind="replace_body")])),
            ("migrate_fn", dict(MIGRATION, callers=[["total", "{ 1 }"]])),
            ("restore_body", FUNCTION),
            ("restore_body", dict(SESSION, checkpoint={})),
            ("restore_body", dict(FUNCTION, checkpoint=[])),
            ("restore_body", dict(FUNCTION, checkpoint=None)),
            ("restore_body", dict(FUNCTION, checkpoint={}, op="restore")),
            ("begin", {"session": "  "}),
            ("abort", {"session": 1}),
            ("patch", dict(PATCH, kind="other")),
            ("patch", dict(PATCH, kind="remove_fn")),
            ("patch", dict(PATCH, kind="add_test")),
            ("patch", dict(SESSION, kind="remove_test", test_name="x", path=1)),
            (
                "batch",
                dict(SESSION, edits=[{"kind": "remove_test", "test_name": "x", "code": "bad"}]),
            ),
            ("batch", dict(SESSION, edits=[dict(BODY, kind="replace_body")])),
            ("patch", dict(PATCH, hole_id="x")),
            ("patch", dict(PATCH, kind="fill_hole")),
            ("patch", dict(FILL, code=None)),
            ("batch", dict(SESSION, edits=[])),
            ("batch", dict(SESSION, edits=[["f", "x"]])),
            ("batch", dict(SESSION, edits=[BODY, dict(BODY, op="head")])),
            ("test", dict(SESSION, command="echo")),
            ("commit", dict(SESSION, expected_digest="0" * 64)),
            ("commit", dict(GUARDS, expected_digest="A" * 64)),
            ("commit", dict(GUARDS, expected_digest=None)),
            ("commit", dict(GUARDS, expected_head=False)),
            ("commit", dict(GUARDS, expected_head=None)),
            ("commit", dict(SESSION, commit_id="a")),
            ("commit", dict(SESSION, expected_head=0, commit_id="a")),
            ("commit", dict(SESSION, expected_digest="0" * 64, commit_id="a")),
            ("receipt", {}),
            ("receipt", dict(SESSION, commit_id="a")),
            ("changes", {"since": -1}),
            ("changes", {"since": 2**64}),
            ("changes", {"since": 1.0}),
            ("history", {"since": -1}),
            ("history", {"since": 2**64}),
            ("history", {"limit": 0}),
            ("history", {"limit": 129}),
            ("history", {"limit": True}),
            ("history", {"limit": None}),
            ("history", SESSION),
        ]
        for key in ADD_PARAM:
            invalid.append(("plan_add_param", {k: v for k, v in ADD_PARAM.items() if k != key}))
        for value in (None, False, -1, 2**64, 1.0, "1"):
            invalid.append(("plan_add_param", dict(ADD_PARAM, default_value=value)))
        for key in MIGRATION:
            invalid.append(("migrate_fn", {k: v for k, v in MIGRATION.items() if k != key}))
        for bad_id in (None, "a" * 63, "a" * 65, "A" * 64, "z" * 64, "a" * 64 + "\n"):
            invalid.append(("migrate_fn", dict(MIGRATION, symbol_id=bad_id)))
        for bad_id in (None, 1, "", "a/b", "a b", "a\n", "é", COMMIT_ID + "a"):
            invalid.append(("commit", dict(GUARDS, commit_id=bad_id)))
            invalid.append(("receipt", {"commit_id": bad_id}))
        requests = [call(i, name, args) for i, (name, args) in enumerate(invalid)]
        notification = call(999, "commit", GUARDS)
        del notification["id"]
        requests += [notification, rpc("last", "tools/call", name="head")]
        *errors, last = self.exchange(requests, [({"op": "head"}, {"ok": True})])
        self.assertEqual(len(errors), len(invalid))
        for i, error in enumerate(errors):
            self.assertEqual(error["id"], i)
            self.assertEqual(error["error"]["code"], -32602)
        self.assertEqual(last["id"], "last")
        self.assertFalse(last["result"]["isError"])

    def test_protocol_errors_and_recovery(self):
        requests = [
            b"{\n",
            b"\xff\n",
            b'{"method":"ping","method":"ping"}\n',
            b'{"id":NaN}\n',
            [],
            {},
            rpc(None, "ping"),
            rpc(True, "ping"),
            rpc(1, "unknown"),
            dict(rpc(2, "tools/call"), params=[]),
            rpc(3, "initialize", protocolVersion="2024-11-05"),
            rpc(4, "ping"),
        ]
        *errors, init, ping = self.exchange(requests)
        self.assertEqual(
            [r["error"]["code"] for r in errors], [-32700] * 4 + [-32600] * 4 + [-32601, -32602]
        )
        self.assertEqual(init["result"]["protocolVersion"], "2024-11-05")
        self.assertEqual(ping["result"], {})

    def test_lost_or_invalid_reply_never_retries_or_reconnects(self):
        for reply in (b"", b'{"ok":true}', b"bad\n", {"ok": 1}, {"ok": False}):
            with self.subTest(reply=reply):
                responses = self.exchange(
                    [call(1, "commit", GUARDS), call(2, "head", {})],
                    [(dict(op="commit", **GUARDS), reply)],
                )
                self.assertEqual(len(responses), 2)
                for response in responses:
                    result = response["result"]
                    self.assertTrue(result["isError"])
                    payload = json.loads(result["content"][0]["text"])
                    self.assertEqual(payload["error"]["code"], "connection_lost")


if __name__ == "__main__":
    unittest.main()
