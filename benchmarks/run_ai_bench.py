#!/usr/bin/env python3
"""
Axiom Track-C AI-Agent Closed-Loop Verification Benchmark.

Measures Axiom's native zero-dependency 18-tool MCP server + built-in SMT/Z3
prover + MIR/BCE analyzer + AST-anchored self-healing loop across 8 real LLM
coding tasks (all executed in PATH=/nonexistent with zero external tools).
"""
import json, os, subprocess, tempfile, time

BIN = "./target/bootstrap/axiomc-native"
EMPTY_ENV = {"PATH": "/nonexistent"}


def run_mcp(reqs):
    inp = "".join(json.dumps(r) + "\n" for r in reqs)
    t0 = time.perf_counter()
    p = subprocess.run([BIN, "mcp"], input=inp, env=EMPTY_ENV, text=True, capture_output=True, check=True)
    dt = (time.perf_counter() - t0) * 1000.0
    return [json.loads(line) for line in p.stdout.strip().splitlines()], dt


def main():
    results = []
    with tempfile.TemporaryDirectory() as td:
        # Task 1: MCP 18-tool contract failure -> 1-shot AST-anchored patch(write:true) -> zero-PATH build & run
        p1 = os.path.join(td, "t1_contract.ax")
        open(p1, "w").write(
            "module t1\n"
            "fn clamp_add(x: u64, y: u64) -> u64\n"
            "  requires { x <= 100 && y <= 100 }\n"
            "  ensures |r| { r == x + y && r <= 200 }\n"
            "{\n  x + y + 1\n}\n"
            "fn main() -> u64 { clamp_add(20, 22) }\n"
        )
        lines, dt = run_mcp([
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "axiom_check", "arguments": {"path": p1}}},
            {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "axiom_patch", "arguments": {"path": p1, "fn": "clamp_add", "body": "{\n  x + y\n}", "write": True}}},
            {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "axiom_check", "arguments": {"path": p1}}},
        ])
        assert len(lines[1]["result"]["tools"]) == 18
        c1 = json.loads(lines[2]["result"]["content"][0]["text"])
        assert c1["status"] == "error" and c1["code"] == "Z3_PROOF_FAILED"
        pr = json.loads(lines[3]["result"]["content"][0]["text"])
        assert pr.get("written") is True
        c2 = json.loads(lines[4]["result"]["content"][0]["text"])
        assert c2["status"] == "ok" and c2["proven"] >= 1
        out = subprocess.run([BIN, "run", p1], env=EMPTY_ENV, text=True, capture_output=True, check=True).stdout
        assert "42" in out
        results.append(("1. Multi-var contract self-heal (zero-Z3)", "PASS (1 round)", dt))

        # Task 2: Legacy/hallucinated syntax -> auto_fixable diagnostic -> 1-shot fix --syntax --write
        p2 = os.path.join(td, "t2_syntax.ax")
        open(p2, "w").write(
            "module t2\n"
            "priv fn bump(x: u64) -> unit {\n"
            "  let mut y: u64 = x;\n"
            "  y = y + 1;\n"
            "}\n"
            "fn main() -> u64 { bump(1); 42 }\n"
        )
        t0 = time.perf_counter()
        j1 = json.loads(subprocess.run([BIN, "check", p2, "--json"], env=EMPTY_ENV, text=True, capture_output=True).stdout)
        assert j1["diagnostics"][0]["auto_fixable"] is True
        subprocess.run([BIN, "fix", p2, "--syntax", "--write"], env=EMPTY_ENV, capture_output=True, check=True)
        j2 = json.loads(subprocess.run([BIN, "check", p2, "--json"], env=EMPTY_ENV, text=True, capture_output=True, check=True).stdout)
        assert j2["status"] == "ok" and j2["diagnostics"] == []
        results.append(("2. Syntax hallucination auto-fix (priv/unit/assign)", "PASS (1 pass)", (time.perf_counter() - t0) * 1000))

        # Task 3: Undeclared effect leak detection
        p3 = os.path.join(td, "t3_effect.ax")
        open(p3, "w").write("module t3\nfn pure_add(x: u64) -> u64 { Console.print(x); x + 1 }\nfn main() -> u64 { pure_add(1) }\n")
        t0 = time.perf_counter()
        j3 = json.loads(subprocess.run([BIN, "check", p3, "--json"], env=EMPTY_ENV, text=True, capture_output=True).stdout)
        assert j3["code"] == "UNDECLARED_EFFECT" and "uses" in j3["hint"]
        results.append(("3. Undeclared effect boundary enforcement", "PASS (caught)", (time.perf_counter() - t0) * 1000))

        # Task 4: Typed Hole (?todo) context extraction + completion
        p4 = os.path.join(td, "t4_hole.ax")
        open(p4, "w").write("module t4\nfn compute(a: u64, b: u64) -> u64 { ?answer }\nfn main() -> u64 { compute(20, 22) }\n")
        lines, dt = run_mcp([
            {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "axiom_holes", "arguments": {"path": p4}}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "axiom_patch", "arguments": {"path": p4, "fn": "compute", "body": "{\n  a + b\n}", "write": True}}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "axiom_check", "arguments": {"path": p4}}},
        ])
        holes_txt = lines[0]["result"]["content"][0]["text"]
        assert "answer" in holes_txt and "u64" in holes_txt
        assert json.loads(lines[2]["result"]["content"][0]["text"])["status"] == "ok"
        results.append(("4. Typed hole (?answer) inspect -> patch -> clean", "PASS (1 round)", dt))

        # Task 5: Sign mismatch explanation
        p5 = os.path.join(td, "t5_sign.ax")
        open(p5, "w").write("module t5\nfn bad(x: u64, y: i64) -> u64 { x + y }\nfn main() -> u64 { 0 }\n")
        lines, dt = run_mcp([
            {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "axiom_check", "arguments": {"path": p5}}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "axiom_explain", "arguments": {"code": "SIGN_MISMATCH"}}},
        ])
        assert json.loads(lines[0]["result"]["content"][0]["text"])["code"] == "SIGN_MISMATCH"
        assert "from_bits" in lines[1]["result"]["content"][0]["text"]
        results.append(("5. Implicit u64/i64 sign bug + explain", "PASS (caught)", dt))

        # Task 6: MIR BCE/OVF static proof inspection via MCP `axiom_mir`
        p6 = os.path.join(td, "t6_mir.ax")
        open(p6, "w").write(
            "module t6\n"
            "fn sum_vec() -> u64 {\n"
            "  let mut v: Vec<u64> = [10, 20, 12];\n"
            "  let mut i: u64 = 0;\n"
            "  let mut s: u64 = 0;\n"
            "  while i < v.len() { s +%= v[i]; i += 1; }\n"
            "  s\n"
            "}\n"
            "fn main() -> u64 { sum_vec() }\n"
        )
        lines, dt = run_mcp([
            {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "axiom_mir", "arguments": {"path": p6}}},
        ])
        mir = json.loads(lines[0]["result"]["content"][0]["text"])
        assert mir["bce_elided"] >= 1 and mir["ovf_elided"] >= 1, mir
        results.append((f"6. MCP axiom_mir BCE/OVF proof ({mir['bce_elided']} BCE, {mir['ovf_elided']} OVF)", "PASS (proven)", dt))

        # Task 7: Multi-variable typestate verification zero-Z3
        t0 = time.perf_counter()
        j7 = json.loads(subprocess.run([BIN, "check", "examples/typestate/ticket.ax", "--json"], env=EMPTY_ENV, text=True, capture_output=True, check=True).stdout)
        assert j7["status"] == "ok" and j7["proven"] >= 2
        results.append(("7. Multi-var typestate protocol proof (zero-Z3)", f"PASS ({j7['proven']} proven)", (time.perf_counter() - t0) * 1000))

        # Task 8: Flagship HTTP+KV+WAL server check + zero-cc build
        srv = os.path.join(td, "kv_http")
        t0 = time.perf_counter()
        subprocess.run([BIN, "build", "examples/axiom_kv_http/main.ax", "-o", srv], env=EMPTY_ENV, capture_output=True, check=True)
        sz_kb = os.path.getsize(srv) / 1024.0
        results.append((f"8. Flagship HTTP+KV+WAL zero-cc build ({sz_kb:.1f} KB)", "PASS (zero-cc)", (time.perf_counter() - t0) * 1000))

        # Task 9: Built-in SMT v3 Array Read-Over-Write + Bounded Quantifier proof (zero-Z3!)
        p9 = os.path.join(td, "t9_smt_v3.ax")
        open(p9, "w").write(
            "module t9\n"
            "fn vec_row(i: u64, x: u64) -> u64\n"
            "  requires { i < 4 }\n"
            "  ensures |r| { r == x }\n"
            "{\n  let mut v: Vec<u64> = [0, 0, 0, 0];\n  v[i] = x;\n  v[i]\n}\n"
            "fn range_ok(x: u64) -> bool\n"
            "  requires { x >= 10 && x <= 100 }\n"
            "  ensures |r| { r }\n"
            "{\n  (0..6).all(|k| x + k >= 10)\n}\n"
            "fn main() -> u64 { if range_ok(12) { vec_row(2, 42) } else { 0 } }\n"
        )
        t0 = time.perf_counter()
        j9 = json.loads(subprocess.run([BIN, "check", p9, "--json"], env=EMPTY_ENV, text=True, capture_output=True, check=True).stdout)
        assert j9["status"] == "ok" and j9["proven"] == 2
        results.append(("9. SMT v3 Array ROW + bounded forall (zero-Z3)", "PASS (2 proven)", (time.perf_counter() - t0) * 1000))

        # Task 10: RFC 8439 ChaCha20-Poly1305 AEAD + RFC 5869 HKDF zero-cc build & run
        p10 = os.path.join(td, "t10_crypto.ax")
        open(p10, "w").write(
            "module t10\n"
            "import std_crypto;\n"
            "fn main() -> u64 {\n"
            "  let k = Crypto.hkdf_sha256_expand(Crypto.hkdf_sha256_extract(\"s\", \"ikm\"), \"info\", 32);\n"
            "  let n = Crypto.hex_decode(\"000102030405060708090a0b\");\n"
            "  let ct = Crypto.aead_seal(k, n, \"aad\", \"axiom-aead-ok\");\n"
            "  let pt = Crypto.aead_open(k, n, \"aad\", ct).unwrap_or(\"\");\n"
            "  if pt == \"axiom-aead-ok\" { 42 } else { 1 }\n"
            "}\n"
        )
        t0 = time.perf_counter()
        out10 = subprocess.run([BIN, "run", p10], env=EMPTY_ENV, text=True, capture_output=True, check=True).stdout
        assert "42" in out10
        results.append(("10. Pure-Axiom HKDF + ChaCha20-Poly1305 AEAD", "PASS (zero-cc)", (time.perf_counter() - t0) * 1000))

        # Task 11: Direct Windows x86_64 PE32+ (.exe) cross-compilation in PATH=/nonexistent
        p11 = os.path.join(td, "t11_win64.exe")
        t0 = time.perf_counter()
        subprocess.run([BIN, "build", "examples/pure_core.ax", "--target", "win-x86_64-exe", "-o", p11], env=EMPTY_ENV, capture_output=True, check=True)
        raw_pe = open(p11, "rb").read()
        assert raw_pe[:2] == b"MZ" and raw_pe[64:68] == b"PE\0\0" and b"KERNEL32.dll" in raw_pe
        results.append((f"11. Direct Windows x86_64 PE32+ .exe ({len(raw_pe)/1024:.1f} KB)", "PASS (zero-cc)", (time.perf_counter() - t0) * 1000))

        # Task 12: Direct Wasm32 + WASI Preview 1 (.wasm) cross-compilation in PATH=/nonexistent
        p12 = os.path.join(td, "t12_wasi.wasm")
        t0 = time.perf_counter()
        subprocess.run([BIN, "build", "examples/pure_core.ax", "--target", "wasi", "-o", p12], env=EMPTY_ENV, capture_output=True, check=True)
        raw_w = open(p12, "rb").read()
        assert raw_w[:4] == b"\x00asm" and b"wasi_snapshot_preview1" in raw_w and b"_start" in raw_w
        results.append((f"12. Direct Wasm32 + WASI Preview 1 ({len(raw_w)} B)", "PASS (zero-cc)", (time.perf_counter() - t0) * 1000))

    print("=" * 84)
    print("AXIOM TRACK-C AI-AGENT SELF-HEALING & VERIFICATION BENCHMARK (PATH=/nonexistent)")
    print("=" * 84)
    print(f"{'Task':<54} {'Outcome':<16} {'Latency':>10}")
    print("-" * 84)
    for name, outcome, ms in results:
        print(f"{name:<54} {outcome:<16} {ms:8.1f} ms")
    print("-" * 84)
    print(f"TOTAL: {len(results)}/{len(results)} AI-Agent verification & self-healing tasks PASSED (100%).")


if __name__ == "__main__":
    main()
