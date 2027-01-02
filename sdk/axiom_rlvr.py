#!/usr/bin/env python3
"""
Axiom-RLVR: Zero-Dependency Millisecond Verifiable Program-Synthesis Gym.

Drives a resident pure-Axiom `./axiom session` process in `PATH=/nonexistent`
(zero external C compiler, zero external Z3 binary, zero Docker container).

State:
  Contract-only, token-budgeted `HoleCapsule` (focus + holes + callee SpecNodes
  without callee bodies + live anti-spec-hacking `spec_audit`).
Action:
  Structured semantic mutation (`fill_hole` or `replace_body`) on a locked `SpecHash`.
Reward (Dense Symbolic Process Oracle):
  -1.00 : Unauthorized SpecHash mutation (`SPEC_MUTATION_FORBIDDEN` — anti-spec-hacking!)
  +0.10 : Syntactically valid (`syntax_ok`)
  +0.20 : Tier 0 types, MVS ownership, explicit effects & linear typestates pass (`type_ok`)
  +0.20 : Proportional progress closing typed holes (`holes_closed / initial_holes`)
  +0.50 : Tier 1 SMT/Z3 formal proof passes with zero remaining holes & locked SpecHash
          (Total = +1.00, `done = True`).
"""
from __future__ import annotations

import json
import os
import subprocess
import time
from typing import Any, Callable, Dict, List, Optional, Tuple


EMPTY_ENV = {"PATH": "/nonexistent"}


class AxiomSessionClient:
    """Persistent NDJSON client for pure-Axiom `axiom session`."""

    def __init__(self, binary: str = "./target/bootstrap/axiomc-native", isolated_env: bool = True):
        self.binary = binary
        env = dict(EMPTY_ENV) if isolated_env else os.environ.copy()
        self.proc = subprocess.Popen(
            [binary, "session"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
            bufsize=1,
        )

    def call(self, payload: Dict[str, Any]) -> Dict[str, Any]:
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(json.dumps(payload) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"axiom session terminated unexpectedly: {err}")
        return json.loads(line)

    def close(self) -> None:
        if self.proc.poll() is None:
            try:
                self.call({"op": "quit"})
            except Exception:
                pass
            self.proc.wait(timeout=5)

    def __enter__(self) -> "AxiomSessionClient":
        return self

    def __exit__(self, *_exc: Any) -> None:
        self.close()


class AxiomRLVREnv:
    """Gym-style dense-process-reward RLVR environment over Axiom's semantic graph."""

    def __init__(
        self,
        entry_path: str,
        target: str,
        budget_tokens: int = 2000,
        binary: str = "./target/bootstrap/axiomc-native",
        max_steps: int = 16,
    ):
        self.entry_path = entry_path
        self.target = target
        self.budget_tokens = budget_tokens
        self.binary = binary
        self.max_steps = max_steps
        self.client: Optional[AxiomSessionClient] = None
        self.session_id = "rlvr_0"
        self.episode = 0
        self.step_count = 0
        self.initial_holes = 1
        self.locked_spec_hash = ""
        self.spec_audit: Dict[str, Any] = {}

    def _ensure_open(self) -> None:
        if self.client is None or self.client.proc.poll() is not None:
            self.client = AxiomSessionClient(self.binary)
            r = self.client.call({"op": "open", "entry": self.entry_path})
            if not r.get("ok"):
                raise RuntimeError(f"Failed to open workspace {self.entry_path}: {r}")

    def reset(self) -> Dict[str, Any]:
        self._ensure_open()
        assert self.client is not None
        if self.episode > 0:
            # Reclaim previous uncommitted episode slot in the resident server.
            self.client.call({"op": "rollback", "session": self.session_id})
        self.episode += 1
        self.step_count = 0
        self.session_id = f"rlvr_ep_{self.episode}"
        b = self.client.call({"op": "begin", "session": self.session_id})
        if not b.get("ok"):
            raise RuntimeError(f"Failed to begin RLVR session: {b}")
        cap = self.client.call({
            "op": "capsule",
            "session": self.session_id,
            "target": self.target,
            "budget": self.budget_tokens,
        })
        self.initial_holes = max(1, len(cap.get("holes", [])))
        self.locked_spec_hash = cap.get("focus", {}).get("spec_hash", "")
        self.spec_audit = cap.get("spec_audit", {})
        return cap

    def step(self, action: Dict[str, Any]) -> Tuple[Dict[str, Any], float, bool, Dict[str, Any]]:
        assert self.client is not None
        self.step_count += 1
        t0 = time.perf_counter()
        res = self.client.call({
            "op": "apply",
            "session": self.session_id,
            "kind": action.get("kind", "fill_hole"),
            "target": action.get("target", self.target),
            "code": action.get("code", ""),
            "allow_spec_change": False,
            "atomic": True,
        })
        dt_ms = (time.perf_counter() - t0) * 1000.0

        # Compute dense verifier-grounded process reward (anti-spec-hacking locked).
        reward = 0.0
        done = False
        code = res.get("code", "") or res.get("check", {}).get("code", "")
        if code == "SPEC_MUTATION_FORBIDDEN" or not res.get("spec_preserved", True):
            reward = -1.0
        else:
            if res.get("syntax_ok"):
                reward += 0.10
            if res.get("type_ok"):
                reward += 0.20
                holes_rem = int(res.get("holes_remaining", self.initial_holes))
                closed = max(0, self.initial_holes - holes_rem)
                reward += 0.20 * min(1.0, closed / float(self.initial_holes))
            if res.get("verified") and int(res.get("holes_remaining", 0)) == 0:
                reward += 0.50
                done = True

        if self.step_count >= self.max_steps:
            done = True

        obs = self.client.call({
            "op": "capsule",
            "session": self.session_id,
            "target": self.target,
            "budget": self.budget_tokens,
        })
        chk = res.get("check") or {}
        info = {
            "latency_ms": round(dt_ms, 2),
            "syntax_ok": bool(res.get("syntax_ok")),
            "type_ok": bool(res.get("type_ok")),
            "verified": bool(res.get("verified")),
            "spec_preserved": bool(res.get("spec_preserved", True)),
            "holes_remaining": res.get("holes_remaining"),
            "proven": res.get("proven", 0),
            "proof_cache_hits": res.get("proof_cache_hits", 0),
            "diagnostic_code": code,
            "counterexample": chk.get("counterexample", ""),
            "check": res.get("check"),
            "spec_hash": res.get("spec_hash", self.locked_spec_hash),
            "new_impl_hash": res.get("new_impl_hash", ""),
        }
        return obs, round(reward, 4), done, info

    def commit(self, flush: bool = False) -> Dict[str, Any]:
        assert self.client is not None
        return self.client.call({"op": "commit", "session": self.session_id, "flush": flush})

    def close(self) -> None:
        if self.client is not None:
            self.client.close()
            self.client = None


def best_first_tree_search(
    env: AxiomRLVREnv,
    propose_fn: Callable[[Dict[str, Any], List[Dict[str, Any]]], List[Dict[str, Any]]],
    max_expansions: int = 8,
) -> Tuple[bool, List[Dict[str, Any]]]:
    """Minimal verifier-guided tree search (AlphaVerus / Treefinement style)."""
    obs = env.reset()
    history: List[Dict[str, Any]] = []
    for _ in range(max_expansions):
        candidates = propose_fn(obs, history)
        best_r = -2.0
        for cand in candidates:
            obs, reward, done, info = env.step(cand)
            history.append({"action": cand, "reward": reward, "info": info})
            if reward > best_r:
                best_r = reward
            if done and info.get("verified"):
                return True, history
    return False, history


if __name__ == "__main__":
    import tempfile

    with tempfile.TemporaryDirectory() as td:
        demo_f = os.path.join(td, "rlvr_demo.ax")
        with open(demo_f, "w") as fh:
            fh.write(
                "module rlvr_demo\n"
                "fn clamp_sub(avail: u64, req: u64) -> u64\n"
                "  ensures |r| { r <= avail, if req <= avail { r == avail - req } else { r == avail } }\n"
                "{\n"
                "  ?body\n"
                "}\n"
                "fn main() -> u64 { clamp_sub(50, 8) }\n"
            )
        env = AxiomRLVREnv(demo_f, "?body")
        try:
            obs0 = env.reset()
            print(f"[Axiom-RLVR] SpecHash={env.locked_spec_hash[:12]} audit={env.spec_audit.get('summary')}")
            trajectory = [
                ("spec_hack", "0 } fn sneaky() -> u64 { 0"),
                ("syntax_err", "if req <= avail { avail -"),
                ("type_err", "true"),
                ("proof_fail", "avail"),
                ("verified", "if req <= avail { avail - req } else { avail }"),
            ]
            for label, expr in trajectory:
                _, r, done, info = env.step({"kind": "fill_hole", "target": "?body", "code": expr})
                cex_s = f" cex=[{info['counterexample']}]" if info["counterexample"] else ""
                print(
                    f"  step={label:<12} reward={r:+.2f} done={str(done):<5} "
                    f"syn={info['syntax_ok']} typ={info['type_ok']} ver={info['verified']} "
                    f"code={info['diagnostic_code']:<18} {info['latency_ms']:5.1f} ms{cex_s}"
                )
        finally:
            env.close()
