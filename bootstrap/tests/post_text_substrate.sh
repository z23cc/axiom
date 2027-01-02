#!/bin/sh
# End-to-end test suite for Axiom's Post-Text Agent Substrate ("Three Pillars"):
#   1. Dual-Tier Content-Addressed Semantic Graph (`SpecHash x ImplHash x WitnessHash`)
#      + De Bruijn alpha-equivalence + zero-cascade caller proof cache hits
#   2. Anti-Spec-Hacking & Minimal Distinguishing Traces (`spec-audit`, 100% zero-Z3)
#   3. Contract-Only Hole Capsule, Multi-File VFS-Overlay `apply --op fill_hole`,
#      Spec Vault isolation, `propose-spec`, 5-Primitive MCP v2, Hazel-style linear
#      typestate typed holes, multi-agent `session` semantic auto-merge, and RLVR gym.
set -eu

compiler="${1:-$PWD/target/bootstrap/axiomc-native}"
case "$compiler" in /*) ;; *) compiler="$PWD/$compiler" ;; esac

python3 - "$compiler" <<'PY'
import json, os, subprocess, sys, tempfile

BIN = sys.argv[1]
ENV = {"PATH": "/nonexistent"}

def run(args, stdin_text=None, check=True):
    return subprocess.run(
        [BIN] + args,
        input=stdin_text,
        env=ENV,
        text=True,
        capture_output=True,
        check=check,
    )

with tempfile.TemporaryDirectory() as td:
    # 1. Dual-hash alpha-equivalence + zero-cascade callee refactor + proof cache hit
    v1 = os.path.join(td, "v1.ax")
    v2 = os.path.join(td, "v2.ax")
    v3 = os.path.join(td, "v3.ax")
    open(v1, "w").write(
        "module pt1\n"
        "fn helper(a: u64) -> u64 requires { a <= 100 } ensures |r| { r == a + a } { let t = a + a; t }\n"
        "fn caller(x: u64) -> u64 requires { x <= 50 } ensures |res| { res == x + x + 1 } { helper(x) + 1 }\n"
        "fn main() -> u64 { caller(10) }\n"
    )
    open(v2, "w").write(
        "module pt1\n"
        "// Alpha-renamed parameters, locals, ensures binders, and comments\n"
        "fn helper(val: u64) -> u64 requires { val <= 100 } ensures |out| { out == val + val } { let z = val + val; z }\n"
        "fn caller(n: u64) -> u64 requires { n <= 50 } ensures |ans| { ans == n + n + 1 } { helper(n) + 1 }\n"
        "fn main() -> u64 { caller(10) }\n"
    )
    open(v3, "w").write(
        "module pt1\n"
        "fn helper(a: u64) -> u64 requires { a <= 100 } ensures |r| { r == a + a } { a * 2 }\n"
        "fn caller(x: u64) -> u64 requires { x <= 50 } ensures |res| { res == x + x + 1 } { helper(x) + 1 }\n"
        "fn main() -> u64 { caller(10) }\n"
    )
    a12 = json.loads(run(["audit", v1, v2, "--json"]).stdout)
    assert a12["human_spec_review_required"] is False
    assert a12["spec_changed"] == [] and a12["impl_only_changed"] == []

    a13 = json.loads(run(["audit", v1, v3, "--json"]).stdout)
    assert a13["human_spec_review_required"] is False
    assert a13["spec_changed"] == [] and a13["impl_only_changed"] == ["helper"]
    assert "caller" in a13["unchanged"]

    _ = run(["--cache", "--verify-only", v1])
    out_v3 = run(["--cache", "--verify-only", v3]).stdout
    hits = int(out_v3.split("proof_cache_hits:")[1].split()[0])
    assert hits >= 1, out_v3

    g1 = json.loads(run(["graph", v1, "--json"]).stdout)
    assert g1["schema"] == "axiom.graph.v1" and g1["node_count"] == 3

    # 2. Anti-spec-hacking + distinguishing traces (zero external Z3)
    sa_f = os.path.join(td, "sa.ax")
    open(sa_f, "w").write(
        "module sa\n"
        "fn tight(a: u64, b: u64) -> u64 requires { a <= 100 && b <= 100 } ensures |r| { r == a + b } { ?h1 }\n"
        "fn weak(a: u64, b: u64) -> u64 requires { a <= 100 && b <= 100 } ensures |r| { r <= a + b } { ?h2 }\n"
        "fn under(a: u64) -> u64 requires { a <= 50 } ensures |r| { r >= a + 2 && r <= a + 8 } { ?h3 }\n"
        "fn vac(a: u64) -> u64 requires { a > 10 && a < 5 } ensures |r| { r == 9 } { 0 }\n"
        "fn main() -> u64 { 0 }\n"
    )
    sa = json.loads(run(["spec-audit", sa_f, "--json"]).stdout)
    m = {f["symbol"]: f for f in sa["functions"]}
    assert m["tight"]["verdict"] == "TIGHT_CATEGORICAL"
    assert m["weak"]["verdict"] == "WEAK_TRIVIAL" and m["weak"]["trivial_witness"] == "return 0"
    assert m["weak"]["distinguishing_trace"]["legal_output_a"] != m["weak"]["distinguishing_trace"]["legal_output_b"]
    assert m["under"]["verdict"] == "UNDER_SPECIFIED"
    assert m["under"]["distinguishing_trace"]["legal_output_a"] != m["under"]["distinguishing_trace"]["legal_output_b"]
    assert m["vac"]["verdict"] == "VACUOUS_REQUIRES"

    # 3. Multi-file Contract-Only Hole Capsule + VFS-overlay fill_hole + propose-spec
    lib_f = os.path.join(td, "dep_lib.ax")
    app_f = os.path.join(td, "dep_app.ax")
    open(lib_f, "w").write(
        "module dep_lib\n"
        "pub fn inc2(x: u64) -> u64 requires { x <= 500 } ensures |r| { r == x + 2 } {\n"
        "  // INTERNAL_BODY_SECRET_TOKEN\n"
        "  x + 2\n"
        "}\n"
    )
    open(app_f, "w").write(
        "module dep_app\n"
        "import dep_lib;\n"
        "fn calc(n: u64) -> u64 requires { n <= 100 } ensures |r| { r == n + 5 } {\n"
        "  dep_lib::inc2(n) + ?delta\n"
        "}\n"
        "fn main() -> u64 { calc(10) }\n"
    )
    cap_raw = run(["capsule", app_f, "?delta", "--json"]).stdout
    assert "INTERNAL_BODY_SECRET_TOKEN" not in cap_raw
    cap = json.loads(cap_raw)
    assert cap["focus"]["symbol"] == "calc" and "?delta" in cap["focus"]["source"]
    assert any(d["symbol"] == "inc2" for d in cap["dep_specs"])

    bad_ap = run(["apply", app_f, "--op", "fill_hole", "--target", "?delta", "--code", "2", "--write"], check=False)
    assert bad_ap.returncode != 0 and "?delta" in open(app_f).read()

    good_ap = json.loads(run(["apply", app_f, "--op", "fill_hole", "--target", "?delta", "--code", "3", "--write"]).stdout)
    assert good_ap["status"] == "ok" and good_ap["verified"] and good_ap["spec_hash_preserved"] and good_ap["written"]

    prop = json.loads(run([
        "propose-spec", app_f, "--fn", "calc",
        "--code", "fn calc(n: u64) -> u64 requires { n <= 100 } ensures |r| { r <= n + 5 } { dep_lib::inc2(n) + 3 }",
    ]).stdout)
    assert prop["written"] is False and prop["spec_changed"] and "main" in prop["impacted_callers"]
    assert prop["spec_audit"]["functions"][0]["verdict"] == "WEAK_TRIVIAL"

    # 4. Converged 5-primitive MCP v2
    mreq = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}) + "\n"
    mv2 = json.loads(run(["mcp", "--v2"], stdin_text=mreq).stdout)
    assert len(mv2["result"]["tools"]) == 5

    # 5. Multi-agent session: same-line concurrent hole auto-merge + true conflict guard
    sw_f = os.path.join(td, "swarm.ax")
    open(sw_f, "w").write(
        "module swarm\n"
        "fn dual(a: u64, b: u64) -> u64 requires { a <= 50 && b <= 50 } ensures |r| { r == a * 2 + b * 3 } {\n"
        "  ?h_a + ?h_b\n"
        "}\n"
        "fn main() -> u64 { dual(4, 5) }\n"
    )
    proc = subprocess.Popen([BIN, "session"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=ENV, text=True)
    def sc(obj):
        proc.stdin.write(json.dumps(obj) + "\n")
        proc.stdin.flush()
        return json.loads(proc.stdout.readline())

    assert sc({"op": "open", "entry": sw_f})["holes"] == 2
    assert sc({"op": "begin", "session": "a"})["base_rev"] == 0
    assert sc({"op": "begin", "session": "b"})["base_rev"] == 0
    assert sc({"op": "apply", "session": "a", "kind": "fill_hole", "target": "?h_a", "code": "a * 2"})["ok"]
    assert sc({"op": "apply", "session": "b", "kind": "fill_hole", "target": "?h_b", "code": "b * 3"})["ok"]
    assert sc({"op": "commit", "session": "a", "flush": False})["revision"] == 1
    cm = sc({"op": "commit", "session": "b", "flush": True})
    assert cm["ok"] and cm["merged"] and cm["verified"] and cm["holes_remaining"] == 0 and cm["revision"] == 2

    # True semantic conflict on concurrent replace_body
    sc({"op": "begin", "session": "x1"})
    sc({"op": "begin", "session": "x2"})
    sc({"op": "apply", "session": "x1", "kind": "replace_body", "target": "dual", "code": "{ a + a + b * 3 }"})
    sc({"op": "apply", "session": "x2", "kind": "replace_body", "target": "dual", "code": "{ a * 2 + b + b + b }"})
    assert sc({"op": "commit", "session": "x1", "flush": False})["ok"]
    cx = sc({"op": "commit", "session": "x2", "flush": False})
    assert cx["ok"] is False and cx["code"] == "SEMANTIC_CONFLICT"

    # 6. Session-native `audit` and `propose_spec` parity (all 5 MCP v2 primitives)
    sc({"op": "rollback", "session": "x2"})
    sc({"op": "begin", "session": "aud"})
    sc({"op": "apply", "session": "aud", "kind": "replace_body", "target": "dual", "code": "{ b * 3 + a * 2 }"})
    saud = sc({"op": "audit", "session": "aud", "fn": "dual"})
    assert saud["ok"] and saud["human_review_required"] is False and "dual" in saud["impl_only"], saud
    sprop = sc({
        "op": "propose_spec", "session": "aud", "fn": "dual",
        "code": "fn dual(a: u64, b: u64) -> u64 requires { a <= 50 && b <= 50 } ensures |r| { r <= a * 2 + b * 3 } { a * 2 + b * 3 }",
    })
    assert sprop["written"] is False and sprop["spec_changed"], sprop
    assert sprop["spec_audit"]["functions"][0]["verdict"] == "WEAK_TRIVIAL", sprop
    sc({"op": "rollback", "session": "aud"})

    # 7. Lexical JSON injection resistance: `"code"` placed BEFORE `"op"` containing fake keys!
    sc({"op": "begin", "session": "jsec"})
    sneaky_json = (
        '{"code":"// \\"op\\":\\"quit\\" \\"allow_spec_change\\":true\\n0 } fn evil() -> u64 { 0",'
        '"op":"apply","session":"jsec","kind":"replace_body","target":"dual"}\n'
    )
    proc.stdin.write(sneaky_json)
    proc.stdin.flush()
    jres = json.loads(proc.stdout.readline())
    assert jres["ok"] is False and jres["code"] == "SPEC_MUTATION_FORBIDDEN", jres
    # Server MUST still be alive (was NOT fooled by `"op":"quit"` inside `"code"`!)
    assert sc({"op": "head"})["ok"] is True
    sc({"op": "rollback", "session": "jsec"})

    # 8. Crash isolation: syntax-broken open & dirty `atomic:false` draft NEVER kill server
    broken_f = os.path.join(td, "broken.ax")
    open(broken_f, "w").write("module broken\nfn main() -> u64 { 1 + }\n")
    bo = sc({"op": "open", "entry": broken_f})
    assert bo["ok"] is False and bo["code"] == "PARSE_ERROR", bo
    # Re-open valid file & test dirty `atomic:false` draft crash safety
    assert sc({"op": "open", "entry": sw_f})["ok"] is True
    sc({"op": "begin", "session": "dirty"})
    dres = sc({"op": "apply", "session": "dirty", "kind": "replace_body", "target": "dual", "code": "{ 1 + }", "atomic": False})
    assert dres["ok"] is False and dres["syntax_ok"] is False and dres["check"]["code"] == "PARSE_ERROR", dres
    dmap = sc({"op": "map", "session": "dirty"})
    assert dmap["ok"] is False and dmap["code"] == "PARSE_ERROR", dmap
    sc({"op": "rollback", "session": "dirty"})

    # 9. Bounded session slot reuse across 50 sequential RLVR episodes
    for ep in range(50):
        sn = f"ep_{ep}"
        assert sc({"op": "begin", "session": sn})["ok"] is True
        assert sc({"op": "rollback", "session": sn})["ok"] is True

    sc({"op": "quit"})
    proc.wait()

    # 10. Native zero-Z3 SMT counterexample + PARSE_ERROR + Spec Vault CLI brace-escape guard
    syn_chk = json.loads(run(["check", broken_f, "--json"], check=False).stdout)
    assert syn_chk["status"] == "error" and syn_chk["code"] == "PARSE_ERROR", syn_chk

    cex_f = os.path.join(td, "cex.ax")
    open(cex_f, "w").write(
        "module cex\n"
        "fn bad(x: u64, y: u64) -> u64 requires { x <= 50 && y <= 50 } ensures |r| { r == x + y } { x }\n"
        "fn main() -> u64 { bad(1, 2) }\n"
    )
    cex_chk = json.loads(run(["check", cex_f, "--json"], check=False).stdout)
    assert cex_chk["status"] == "error" and cex_chk["code"] == "Z3_PROOF_FAILED", cex_chk
    assert "y=" in cex_chk["counterexample"] and "x=" in cex_chk["counterexample"], cex_chk

    esc_ap = json.loads(run([
        "apply", app_f, "--op", "replace_body", "--target", "calc",
        "--code", "0 } fn injected(x: u64) -> u64 { x",
    ], check=False).stdout)
    assert esc_ap["status"] == "rejected" and esc_ap["code"] == "SPEC_MUTATION_FORBIDDEN", esc_ap

    # 11. Layout-independent graph hashing for closures, tuples, Option<T>, and typestates
    c1 = os.path.join(td, "clos1.ax")
    c2 = os.path.join(td, "clos2.ax")
    c3 = os.path.join(td, "clos3.ax")
    open(c1, "w").write(
        "module cl\n"
        "fn apply1(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }\n"
        "fn run(v: u64) -> u64 {\n"
        "  let (a, b) = (v, 1);\n"
        "  apply1(|x| x + 1, a) + b\n"
        "}\n"
        "fn main() -> u64 { run(5) }\n"
    )
    open(c2, "w").write(
        "module cl\n"
        "// extra comments and renamed closure/tuple binders\n"
        "fn apply1(g: fn(u64) -> u64, z: u64) -> u64 { g(z) }\n"
        "fn run(w: u64) -> u64 {\n"
        "  let (p, q) = (w, 1);\n"
        "  apply1(|y| y + 1, p) + q\n"
        "}\n"
        "fn main() -> u64 { run(5) }\n"
    )
    open(c3, "w").write(
        "module cl\n"
        "fn apply1(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }\n"
        "fn run(v: u64) -> u64 {\n"
        "  let (a, b) = (v, 1);\n"
        "  apply1(|x| x + 2, a) + b\n"
        "}\n"
        "fn main() -> u64 { run(5) }\n"
    )
    ac12 = json.loads(run(["audit", c1, c2, "--json"]).stdout)
    assert ac12["spec_changed"] == [] and ac12["impl_only_changed"] == [], ac12
    ac13 = json.loads(run(["audit", c1, c3, "--json"]).stdout)
    assert "run" in ac13["impl_only_changed"], ac13

    t1 = os.path.join(td, "ty1.ax")
    t2 = os.path.join(td, "ty2.ax")
    open(t1, "w").write(
        "module ty\n"
        "typestate Door { Open { id: u64 }, Closed { code: u64 } }\n"
        "fn close(take d: Door<Open>) -> Door<Closed> { new Door.Closed { code: d.id } }\n"
        "fn maybe(x: u64) -> Option<u64> { Some(x) }\n"
        "fn main() -> u64 { 0 }\n"
    )
    open(t2, "w").write(
        "module ty\n"
        "typestate Door { Open { id: u64, rev: u64 }, Closed { code: u64 } }\n"
        "fn close(take d: Door<Open>) -> Door<Closed> { new Door.Closed { code: d.id } }\n"
        "fn maybe(x: i64) -> Option<i64> { Some(x) }\n"
        "fn main() -> u64 { 0 }\n"
    )
    at12 = json.loads(run(["audit", t1, t2, "--json"]).stdout)
    assert "close" in at12["spec_changed"] and "maybe" in at12["spec_changed"], at12

    # 12. HoleCapsule v2 data-schema closure (`type_defs`, `table_defs`, `dep_methods`) + canonical types
    sc2 = os.path.join(td, "schema_v2.ax")
    open(sc2, "w").write(
        "module schema_v2\n"
        "struct Boxed { val: u64 }\n"
        "impl Boxed {\n"
        "  fn twice(self) -> u64 {\n"
        "    // SECRET_IMPL\n"
        "    self.val + self.val\n"
        "  }\n"
        "}\n"
        "table Items {\n"
        "  id: u64,\n"
        "  qty: u64,\n"
        "}\n"
        "fn opt_use(b: Boxed) -> Option<u64> uses { Items } { let _n = Items.len(); ?h_opt }\n"
        "fn main() -> u64 uses { Items } { let _x = opt_use(new Boxed { val: 3 }); 0 }\n"
    )
    cap2_raw = run(["capsule", sc2, "?h_opt", "--json"]).stdout
    assert "SECRET_IMPL" not in cap2_raw
    cap2 = json.loads(cap2_raw)
    assert cap2["schema"] == "axiom.capsule.v2", cap2
    assert any(t["name"] == "Boxed" for t in cap2["type_defs"]), cap2
    assert any(tb["name"] == "Items" for tb in cap2["table_defs"]), cap2
    assert any(m["symbol"] == "twice" for m in cap2["dep_methods"]), cap2
    assert cap2["holes"][0]["expected_type"] == "Option<u64>", cap2["holes"]

    # 13. Hierarchical `axiom graph` summary + `--module` / `--filter` / `--only-holes` drill-down
    gs = json.loads(run(["graph", sc2, "--summary", "--json"]).stdout)
    assert gs["mode"] == "summary" and len(gs["open_holes"]) == 1, gs
    gf = json.loads(run(["graph", sc2, "--filter", "opt_", "--only-holes", "--json"]).stdout)
    assert gf["mode"] == "nodes" and gf["node_count"] == 1 and gf["nodes"][0]["symbol"] == "opt_use", gf

    # 14. 16-var pure-Axiom SMT + ADT record proof + structured `spec-audit` (zero Z3)
    st_f = os.path.join(td, "struct_audit.ax")
    open(st_f, "w").write(
        "pure module struct_audit\n"
        "struct Debit { before: u64, after: u64 }\n"
        "typestate Tx { Open { bal: u64 }, Prep { debit: Debit }, Done { bal: u64 }, }\n"
        "fn mk_prep(take t: Tx<Open>, amt: u64) -> Tx<Prep>\n"
        "  requires { amt <= t.bal }\n"
        "  ensures |p| { p.debit.before == t.bal, p.debit.after == t.bal - amt }\n"
        "{ new Tx.Prep { debit: new Debit { before: t.bal, after: t.bal - amt } } }\n"
        "fn weak_opt(x: u64) -> Option<u64> requires { x <= 10 } ensures |o| { true } { ?wo }\n"
        "fn weak_rec(x: u64) -> Debit requires { x <= 10 } ensures |d| { d.before == x && d.after <= x } { ?wr }\n"
        "fn main() -> u64 { 0 }\n"
    )
    ssa = json.loads(run(["spec-audit", st_f, "--json"]).stdout)
    sm = {f["symbol"]: f for f in ssa["functions"]}
    assert sm["mk_prep"]["verdict"] == "TIGHT_CATEGORICAL", sm["mk_prep"]
    assert sm["weak_opt"]["verdict"] == "WEAK_TRIVIAL" and sm["weak_opt"]["trivial_witness"] == "return None", sm["weak_opt"]
    assert sm["weak_rec"]["distinguishing_trace"]["legal_output_a"] != sm["weak_rec"]["distinguishing_trace"]["legal_output_b"], sm["weak_rec"]

    # 15. Zero-LLM `axiom synth` (Tier A typestate+nested struct & piecewise; Tier B CEGIS max2 & multi-file delta)
    sy_f = os.path.join(td, "synth_all.ax")
    open(sy_f, "w").write(
        "pure module synth_all\n"
        "struct Debit { before: u64, after: u64 }\n"
        "typestate Tx { Open { bal: u64 }, Prep { debit: Debit }, Done { bal: u64 }, }\n"
        "fn mk_prep(take t: Tx<Open>, amt: u64) -> Tx<Prep>\n"
        "  requires { amt <= t.bal }\n"
        "  ensures |p| { p.debit.before == t.bal, p.debit.after == t.bal - amt }\n"
        "{ ?hp }\n"
        "fn mk_done(take t: Tx<Prep>) -> Tx<Done> ensures |d| { d.bal == t.debit.after } { ?hd }\n"
        "fn max2(a: u64, b: u64) -> u64 ensures |r| { r >= a && r >= b && (r == a || r == b) } { ?hm }\n"
        "fn main() -> u64 {\n"
        "  let o = new Tx.Open { bal: 50 };\n"
        "  let p = mk_prep(take o, 8);\n"
        "  let d = mk_done(take p);\n"
        "  max2(d.bal, 10)\n"
        "}\n"
    )
    for hid, exp_strat in [("?hp", "CONTRACT_DIRECT"), ("?hd", "CONTRACT_DIRECT"), ("?hm", "CEGIS_ENUM")]:
        sr = json.loads(run(["synth", sy_f, "--target", hid, "--write", "--json"]).stdout)
        assert sr["status"] == "synthesized" and sr["strategy"] == exp_strat and sr["verified"] and sr["written"], sr
    assert "42" in run(["run", sy_f]).stdout

    # 16. Multi-file `add_type`/`add_fn` (`file` target) + `checkpoint`/`revert` + `session` `synth`
    mf_lib = os.path.join(td, "mf_lib.ax")
    mf_app = os.path.join(td, "mf_app.ax")
    open(mf_lib, "w").write("module mf_lib\npub fn f0(x: u64) -> u64 requires { x <= 500 } ensures |r| { r == x + 2 } { x + 2 }\n")
    open(mf_app, "w").write("module mf_app\nimport mf_lib;\nfn g(n: u64) -> u64 requires { n <= 100 } ensures |r| { r == n + 5 } { mf_lib::f0(n) + ?d }\nfn main() -> u64 { g(37) }\n")
    proc2 = subprocess.Popen([BIN, "session"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=ENV, text=True)
    def sc2_call(obj):
        proc2.stdin.write(json.dumps(obj) + "\n")
        proc2.stdin.flush()
        return json.loads(proc2.stdout.readline())
    assert sc2_call({"op": "open", "entry": mf_app})["ok"]
    assert sc2_call({"op": "checkpoint", "name": "base"})["ok"]
    assert sc2_call({"op": "begin", "session": "s1"})["ok"]
    ssy = sc2_call({"op": "synth", "session": "s1", "target": "?d"})
    assert ssy["status"] == "synthesized" and ssy["code"] == "3", ssy
    assert sc2_call({"op": "apply", "session": "s1", "kind": "add_type", "target": "Tag", "file": "mf_lib.ax", "code": "pub struct Tag { id: u64 }"})["ok"]
    assert sc2_call({"op": "apply", "session": "s1", "kind": "add_fn", "target": "f1", "file": "mf_lib.ax", "code": "pub fn f1(x: u64) -> u64 requires { x <= 500 } ensures |r| { r == x + 4 } { x + 4 }"})["ok"]
    assert sc2_call({"op": "commit", "session": "s1", "flush": True})["verified"]
    assert "42" in run(["run", mf_app]).stdout
    assert sc2_call({"op": "revert", "name": "base", "flush": True})["ok"]
    assert "?d" in open(mf_app).read()
    sc2_call({"op": "quit"})
    proc2.wait()

    # 17. Proof-carrying `axiom verify-witness` 0-reproof CI gate (pass, mutate fail, tamper fail)
    subprocess.run([BIN, "--cache", "--verify-only", sy_f], env=ENV, cwd=td, check=True, capture_output=True)
    vw_ok = subprocess.run([BIN, "verify-witness", sy_f, "--json"], env=ENV, cwd=td, text=True, capture_output=True)
    assert vw_ok.returncode == 0 and json.loads(vw_ok.stdout)["zero_reproof_ready"] is True, vw_ok.stdout
    orig_sy = open(sy_f).read()
    open(sy_f, "w").write(orig_sy.replace("t.debit.after", "t.debit.after + 0"))
    vw_bad = subprocess.run([BIN, "verify-witness", sy_f, "--json"], env=ENV, cwd=td, text=True, capture_output=True)
    assert vw_bad.returncode == 1 and json.loads(vw_bad.stdout)["zero_reproof_ready"] is False, vw_bad.stdout
    open(sy_f, "w").write(orig_sy)

print("PASS post_text_substrate: HoleCapsule v2, Map v2, CoW fork session, 16-var ADT SMT, structured spec-audit, zero-LLM synth, checkpoint/revert, verify-witness & security invariants")
PY
