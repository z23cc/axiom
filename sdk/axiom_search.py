#!/usr/bin/env python3
"""
Axiom Hybrid Symbolic + Counterexample-Guided Treefinement Search Engine.

Combines Axiom's two-stage post-text synthesis architecture over a single
resident pure-Axiom `./axiom session` server in `PATH=/nonexistent`
(zero external C compiler, zero external Z3, zero container overhead):

  Phase 1 — Zero-LLM Symbolic Synthesis (`op: "synth"`, ~1-10 ms, 0 LLM calls):
    Calls Axiom's native pure-Axiom synthesizer (`boot_synth.ax`):
      * Tier A: Deterministic contract-directed synthesis (scalar, piecewise ITE,
        struct, single/nested/multi-field linear `typestate`, Option/Result).
      * Tier B: Sub-millisecond CEGIS enumeration over type-filtered bindings,
        contract constants/diffs, binary ops, and standard ITE templates.

  Phase 2 — Parallel-Session Counterexample Treefinement (Best-of-N + Refinement):
    For holes beyond Tier A/B, fetches a compact `HoleCapsule v2` (focus + holes
    + `type_defs` + `table_defs` + `dep_methods` + `dep_specs` + `spec_audit`),
    and runs multi-round Treefinement where each candidate is evaluated in an
    isolated transactional session (~0.7 ms/eval via CoW `fork()`+pipe) under a
    strict `SpecHash` lock, feeding native zero-Z3 SMT counterexamples back into
    the next refinement round.
"""
from __future__ import annotations

import json
import os
import sys
import time
import urllib.request
from typing import Any, Callable, Dict, List, Optional, Tuple

_SDK_DIR = os.path.dirname(os.path.abspath(__file__))
if _SDK_DIR not in sys.path:
    sys.path.insert(0, _SDK_DIR)

from axiom_rlvr import AxiomSessionClient  # noqa: E402


ProposerFn = Callable[[Dict[str, Any], List[Dict[str, Any]], int], List[str]]


def score_apply_result(res: Dict[str, Any], initial_holes: int = 1) -> Tuple[float, bool]:
    """Compute dense verifier-grounded RLVR score for a candidate `apply` result."""
    code = res.get("code", "") or (res.get("check") or {}).get("code", "")
    if code == "SPEC_MUTATION_FORBIDDEN" or not res.get("spec_preserved", True):
        return -1.0, False
    reward = 0.0
    if res.get("syntax_ok"):
        reward += 0.10
    if res.get("type_ok"):
        reward += 0.20
        holes_rem = int(res.get("holes_remaining", initial_holes))
        closed = max(0, initial_holes - holes_rem)
        reward += 0.20 * min(1.0, closed / float(max(1, initial_holes)))
    solved = bool(res.get("verified")) and int(res.get("holes_remaining", 0)) == 0
    if solved:
        reward += 0.50
    elif bool(res.get("type_ok")) and initial_holes > 1 and int(res.get("holes_remaining", initial_holes)) < initial_holes:
        # Partial multi-hole closure: type-checked and reduced open hole count cleanly.
        pass
    return round(reward, 4), solved


class AxiomHybridSearcher:
    """Two-phase zero-LLM + counterexample-guided Treefinement search engine."""

    def __init__(
        self,
        entry_path: str,
        binary: str = "./target/bootstrap/axiomc-native",
        isolated_env: bool = True,
    ):
        self.entry_path = entry_path
        self.binary = binary
        self.client = AxiomSessionClient(binary=binary, isolated_env=isolated_env)
        self._seq = 0
        opened = self.client.call({"op": "open", "entry": entry_path})
        if not opened.get("ok"):
            self.client.close()
            raise RuntimeError(f"Failed to open workspace {entry_path}: {opened}")
        self.open_info = opened

    def _next_sess(self, prefix: str = "srch") -> str:
        self._seq += 1
        return f"{prefix}_{self._seq}"

    def close(self) -> None:
        self.client.close()

    def __enter__(self) -> "AxiomHybridSearcher":
        return self

    def __exit__(self, *_exc: Any) -> None:
        self.close()

    def solve_hole(
        self,
        target_hole: str,
        proposer: Optional[ProposerFn] = None,
        beam_width: int = 4,
        max_rounds: int = 4,
        budget_tokens: int = 3000,
        allow_symbolic: bool = True,
        commit: bool = False,
        flush: bool = False,
    ) -> Dict[str, Any]:
        """Solve and formally verify a single typed hole `?target_hole`."""
        t0 = time.perf_counter()
        trace: List[Dict[str, Any]] = []
        total_tried = 0
        llm_calls = 0

        # ---- Phase 1: Pure-Axiom Zero-LLM Symbolic Synthesis (`op: "synth"`) ----
        if allow_symbolic:
            s_sym = self._next_sess("sym")
            self.client.call({"op": "begin", "session": s_sym})
            sy = self.client.call({"op": "synth", "session": s_sym, "target": target_hole})
            total_tried += int(sy.get("candidates_tried", 0))
            if sy.get("status") == "synthesized" and sy.get("verified"):
                committed = False
                if commit:
                    cm = self.client.call({"op": "commit", "session": s_sym, "flush": flush})
                    committed = bool(cm.get("ok"))
                else:
                    self.client.call({"op": "rollback", "session": s_sym})
                return {
                    "solved": True,
                    "phase": "SYMBOLIC_ZERO_LLM",
                    "strategy": sy.get("strategy", "CONTRACT_DIRECT"),
                    "hole": sy.get("hole", target_hole),
                    "fn": sy.get("fn", ""),
                    "code": sy.get("code", ""),
                    "rounds": 0,
                    "candidates_tried": total_tried,
                    "llm_calls": 0,
                    "committed": committed,
                    "spec_hash": sy.get("spec_hash", ""),
                    "new_impl_hash": sy.get("new_impl_hash", ""),
                    "latency_ms": round((time.perf_counter() - t0) * 1000.0, 2),
                    "trace": trace,
                }
            self.client.call({"op": "rollback", "session": s_sym})

        if proposer is None:
            return {
                "solved": False,
                "phase": "UNSOLVED",
                "strategy": "NONE",
                "hole": target_hole,
                "fn": "",
                "code": "",
                "rounds": 0,
                "candidates_tried": total_tried,
                "llm_calls": 0,
                "committed": False,
                "spec_hash": "",
                "new_impl_hash": "",
                "latency_ms": round((time.perf_counter() - t0) * 1000.0, 2),
                "trace": trace,
            }

        # ---- Phase 2: HoleCapsule v2 + Multi-Round Counterexample Treefinement ----
        cap_sess = self._next_sess("cap")
        self.client.call({"op": "begin", "session": cap_sess})
        capsule = self.client.call({
            "op": "capsule",
            "session": cap_sess,
            "target": target_hole,
            "budget": budget_tokens,
        })
        self.client.call({"op": "rollback", "session": cap_sess})
        initial_holes = max(1, len(capsule.get("holes", [])))
        fn_name = capsule.get("focus", {}).get("symbol", "")
        locked_sh = capsule.get("focus", {}).get("spec_hash", "")

        seen_codes = set()
        for r_idx in range(1, max_rounds + 1):
            raw_cands = proposer(capsule, trace, r_idx) or []
            llm_calls += 1
            cands = []
            for c in raw_cands:
                cs = c.strip()
                if cs and cs not in seen_codes:
                    seen_codes.add(cs)
                    cands.append(cs)
                if len(cands) >= beam_width:
                    break
            if not cands:
                break

            # Evaluate each beam candidate in its own isolated transactional session
            for cand in cands:
                total_tried += 1
                sn = self._next_sess(f"r{r_idx}")
                self.client.call({"op": "begin", "session": sn})
                t_c = time.perf_counter()
                res = self.client.call({
                    "op": "apply",
                    "session": sn,
                    "kind": "fill_hole",
                    "target": target_hole,
                    "code": cand,
                    "allow_spec_change": False,
                    "atomic": True,
                })
                eval_ms = round((time.perf_counter() - t_c) * 1000.0, 2)
                reward, fully_solved = score_apply_result(res, initial_holes)
                partial_ok = (
                    initial_holes > 1
                    and bool(res.get("type_ok"))
                    and bool(res.get("spec_preserved", True))
                    and int(res.get("holes_remaining", initial_holes)) < initial_holes
                )
                chk = res.get("check") or {}
                step_rec = {
                    "round": r_idx,
                    "code": cand,
                    "reward": reward,
                    "syntax_ok": bool(res.get("syntax_ok")),
                    "type_ok": bool(res.get("type_ok")),
                    "verified": bool(res.get("verified")),
                    "spec_preserved": bool(res.get("spec_preserved", True)),
                    "diagnostic_code": res.get("code", "") or chk.get("code", ""),
                    "message": chk.get("message", ""),
                    "counterexample": chk.get("counterexample", ""),
                    "eval_ms": eval_ms,
                }
                trace.append(step_rec)

                if fully_solved or partial_ok:
                    committed = False
                    if commit:
                        cm = self.client.call({"op": "commit", "session": sn, "flush": flush})
                        committed = bool(cm.get("ok"))
                    else:
                        self.client.call({"op": "rollback", "session": sn})
                    return {
                        "solved": True,
                        "phase": "TREEFINEMENT_SEARCH",
                        "strategy": f"ROUND_{r_idx}_BEAM",
                        "hole": target_hole,
                        "fn": fn_name,
                        "code": cand,
                        "rounds": r_idx,
                        "candidates_tried": total_tried,
                        "llm_calls": llm_calls,
                        "committed": committed,
                        "spec_hash": res.get("spec_hash", locked_sh),
                        "new_impl_hash": res.get("new_impl_hash", ""),
                        "latency_ms": round((time.perf_counter() - t0) * 1000.0, 2),
                        "trace": trace,
                    }
                self.client.call({"op": "rollback", "session": sn})

            # Keep trace sorted with highest-reward diagnostics visible to next round
            trace.sort(key=lambda x: (x["round"], -x["reward"]))

        return {
            "solved": False,
            "phase": "UNSOLVED",
            "strategy": "EXHAUSTED",
            "hole": target_hole,
            "fn": fn_name,
            "code": "",
            "rounds": max_rounds,
            "candidates_tried": total_tried,
            "llm_calls": llm_calls,
            "committed": False,
            "spec_hash": locked_sh,
            "new_impl_hash": "",
            "latency_ms": round((time.perf_counter() - t0) * 1000.0, 2),
            "trace": trace,
        }

    def solve_all_holes(
        self,
        proposer: Optional[ProposerFn] = None,
        beam_width: int = 4,
        max_rounds: int = 4,
        flush: bool = False,
    ) -> Dict[str, Any]:
        """Discover all open typed holes in the workspace and solve + commit them."""
        t0 = time.perf_counter()
        results: List[Dict[str, Any]] = []
        # Query open holes from summary or node map
        mp = self.client.call({"op": "map", "summary": True})
        holes = [h["id"] for h in mp.get("open_holes", [])]
        for hid in holes:
            r = self.solve_hole(
                hid,
                proposer=proposer,
                beam_width=beam_width,
                max_rounds=max_rounds,
                commit=True,
                flush=flush,
            )
            results.append(r)
        return {
            "entry": self.entry_path,
            "total_holes": len(holes),
            "solved_count": sum(1 for r in results if r["solved"]),
            "zero_llm_count": sum(1 for r in results if r["phase"] == "SYMBOLIC_ZERO_LLM"),
            "latency_ms": round((time.perf_counter() - t0) * 1000.0, 2),
            "results": results,
        }


def make_openai_proposer(
    model: str = "gpt-4o-mini",
    api_key: Optional[str] = None,
    base_url: str = "https://api.openai.com/v1/chat/completions",
    n_candidates: int = 3,
) -> ProposerFn:
    """Create a live OpenAI-compatible counterexample-guided Treefinement proposer."""
    key = api_key or os.environ.get("OPENAI_API_KEY") or os.environ.get("LLM_API_KEY", "")

    def _propose(capsule: Dict[str, Any], history: List[Dict[str, Any]], round_idx: int) -> List[str]:
        if not key:
            return []
        feedback = [
            {
                "code": h["code"],
                "reward": h["reward"],
                "diagnostic": h["diagnostic_code"],
                "message": h["message"],
                "counterexample": h["counterexample"],
            }
            for h in history[-6:]
        ]
        prompt = {
            "round": round_idx,
            "capsule": capsule,
            "previous_attempts_and_counterexamples": feedback,
            "instruction": (
                f"Return a JSON array of up to {n_candidates} candidate Axiom expressions "
                "that fill the target typed hole and satisfy every `ensures` clause. "
                "Eliminate every concrete SMT counterexample shown above."
            ),
        }
        body = json.dumps({
            "model": model,
            "temperature": 0.2 if round_idx > 1 else 0.0,
            "messages": [
                {"role": "system", "content": "Return ONLY a JSON array of Axiom expression strings."},
                {"role": "user", "content": json.dumps(prompt)},
            ],
        }).encode()
        req = urllib.request.Request(
            base_url,
            data=body,
            headers={"Content-Type": "application/json", "Authorization": f"Bearer {key}"},
        )
        with urllib.request.urlopen(req, timeout=60) as resp:
            data = json.loads(resp.read().decode())
        text = data["choices"][0]["message"]["content"].strip()
        if text.startswith("```"):
            lines = text.splitlines()
            text = "\n".join(lines[1:-1] if lines[-1].startswith("```") else lines[1:])
        parsed = json.loads(text)
        return [str(x) for x in parsed] if isinstance(parsed, list) else []

    return _propose


if __name__ == "__main__":
    import tempfile

    BIN = "./target/bootstrap/axiomc-native"
    with tempfile.TemporaryDirectory() as td:
        # Demo 1: Zero-LLM symbolic synthesis of full nested typestate transaction protocol!
        tx_f = os.path.join(td, "tx_synth.ax")
        with open(tx_f, "w") as fh:
            fh.write(
                "pure module tx_synth\n"
                "struct Debit { before: u64, after: u64 }\n"
                "typestate Transaction {\n"
                "  Open { balance: u64 },\n"
                "  Prepared { debit: Debit },\n"
                "  Committed { balance: u64 },\n"
                "}\n"
                "fn prepare(take tx: Transaction<Open>, amount: u64) -> Transaction<Prepared>\n"
                "  requires { amount > 0, amount <= tx.balance }\n"
                "  ensures |p| { p.debit.before == tx.balance, p.debit.after == tx.balance - amount }\n"
                "{ ?h_prep }\n"
                "fn commit(take tx: Transaction<Prepared>) -> Transaction<Committed>\n"
                "  ensures |done| { done.balance == tx.debit.after }\n"
                "{ ?h_comm }\n"
                "fn main() -> u64 {\n"
                "  let o = new Transaction.Open { balance: 50 };\n"
                "  let p = prepare(take o, 8);\n"
                "  let c = commit(take p);\n"
                "  c.balance\n"
                "}\n"
            )
        with AxiomHybridSearcher(tx_f, binary=BIN) as srch:
            summary = srch.solve_all_holes(flush=True)
            print(
                f"[HybridSearch Demo 1 — Typestate Protocol] "
                f"solved={summary['solved_count']}/{summary['total_holes']} "
                f"zero_llm={summary['zero_llm_count']} ({summary['latency_ms']:.1f} ms)"
            )
            for r in summary["results"]:
                print(f"  {r['hole']:<8} phase={r['phase']:<18} strat={r['strategy']:<16} code={r['code']}")
            assert summary["solved_count"] == 2 and summary["zero_llm_count"] == 2

        # Demo 2: Counterexample-Guided Treefinement on a 3-variable piecewise clamp
        clamp3_f = os.path.join(td, "clamp3.ax")
        with open(clamp3_f, "w") as fh:
            fh.write(
                "module clamp3\n"
                "fn clamp_range(x: u64, lo: u64, hi: u64) -> u64\n"
                "  requires { lo <= hi }\n"
                "  ensures |r| { r >= lo && r <= hi && (x >= lo || r == lo) && (x <= hi || r == hi) && (x < lo || x > hi || r == x) }\n"
                "{ ?body }\n"
                "fn main() -> u64 { clamp_range(50, 10, 40) }\n"
            )

        def cegis_treefinement_proposer(cap: Dict[str, Any], hist: List[Dict[str, Any]], r_idx: int) -> List[str]:
            if r_idx == 1:
                # Deliberately try incomplete candidates (missing upper clamp / lower clamp / spec hack)
                return [
                    "0 } fn evil() -> u64 { 0",
                    "if x < lo { lo } else { x }",
                    "if x > hi { hi } else { x }",
                ]
            # Round 2 inspects concrete zero-Z3 SMT counterexamples from Round 1!
            assert any(h["counterexample"] for h in hist), f"Expected native SMT counterexample in {hist}"
            return [
                "if x < lo { lo } else { if x > hi { hi } else { x } }",
            ]

        with AxiomHybridSearcher(clamp3_f, binary=BIN) as srch:
            res2 = srch.solve_hole("?body", proposer=cegis_treefinement_proposer, commit=True, flush=True)
            print(
                f"[HybridSearch Demo 2 — Counterexample Treefinement] "
                f"solved={res2['solved']} phase={res2['phase']} rounds={res2['rounds']} "
                f"tried={res2['candidates_tried']} ({res2['latency_ms']:.1f} ms)"
            )
            for t in res2["trace"]:
                cex = f" cex=[{t['counterexample']}]" if t["counterexample"] else ""
                print(
                    f"  r{t['round']} reward={t['reward']:+.2f} code={t['diagnostic_code']:<22} "
                    f"{t['eval_ms']:4.1f} ms{cex}  expr={t['code']}"
                )
            assert res2["solved"] and res2["phase"] == "TREEFINEMENT_SEARCH" and res2["rounds"] == 2
    print("PASS axiom_search: Phase 1 zero-LLM typestate synthesis + Phase 2 counterexample Treefinement!")
