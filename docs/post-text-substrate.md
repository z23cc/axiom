# Post-Text Agent Substrate (`graph`, `spec-audit`, `capsule`, `apply`, `session`, `mcp --v2`)

The 100% pure-Axiom self-hosted compiler (`target/bootstrap/axiomc-native`, invoked via `./axiom`) implements a post-text semantic substrate designed for autonomous AI agents, multi-agent concurrency, and RLVR program synthesis — running offline in `PATH="/nonexistent"` with zero Rust, zero C runtime, and zero external `z3`.

## 1. Dual-Tier Content-Addressed Semantic Graph (`boot_graph.ax`)

Every function is indexed by three independent content-addressed SHA-256 hashes:

- **`SpecHash`**: De Bruijn alpha-equivalent hash of signature, parameter modes (`read`/`mut`/`take`), structural types, sorted `uses` effects, and `requires`/`ensures` clauses (embedding callee `SpecHash`es). Independent of comments, whitespace, formatting, declaration order, and parameter/binder names.
- **`ImplHash`**: De Bruijn alpha-equivalent hash of the function body ABT, embedding callee **`SpecHash`** edges (never callee `ImplHash` or global function indices). Refactoring a callee body under an unchanged `SpecHash` leaves every caller's `SpecHash` and `ImplHash` unchanged.
- **`WitnessHash`**: Hash binding `(SpecHash, ImplHash, proof_status)`, backed by a 0-ms content-addressed proof cache in `.axiom/graph/proofs/`.

```sh
# Inspect or persist the workspace semantic graph (.axiom/graph/)
./axiom graph examples/pure_core.ax --write --json

# Spec-first audit diff across two revisions
./axiom audit old.ax new.ax --json
```

When `human_spec_review_required` is `false` and `spec_changed` is `[]`, only internal implementations changed and callers require zero upstream re-proof.

## 2. Anti-Spec-Hacking & Minimal Distinguishing Traces (`boot_spec_audit.ax`)

Built directly on Axiom's zero-Z3 SMT solver (`boot_smt.ax` with `SmtModel` extraction), `./axiom spec-audit` audits contracts even while function bodies still contain unfilled typed holes (`?todo`):

```sh
./axiom spec-audit path/to/file.ax [--fn NAME] --json
```

Verdicts:

- **`TIGHT_CATEGORICAL`**: `requires` is satisfiable and every valid input uniquely determines the output (`exists x, r1, r2. req(x) && ens(x, r1) && ens(x, r2) && r1 != r2` is UNSAT) — impossible to spec-hack.
- **`VACUOUS_REQUIRES`** (`risk: "critical"`): Precondition is UNSAT; any broken body would vacuously prove.
- **`WEAK_TRIVIAL`** (`risk: "high"`): Under-specified and satisfied by a trivial witness (such as `return 0`, `return 1`, `return true`, or returning an input unchanged), accompanied by a concrete `distinguishing_trace`.
- **`UNDER_SPECIFIED`** (`risk: "medium"`): Non-trivial but admits multiple legal outputs for the same input; returns a concrete `{ inputs, legal_output_a, legal_output_b, disambiguation_question }` so a human can tighten `ensures`.

## 3. Contract-Only Hole Capsule, Spec Vault & 5-Tool MCP v2 (`boot_tools.ax`)

```sh
# Extract a contract-only, token-budgeted Hole/Symbol Capsule (ZERO callee bodies)
./axiom capsule app.ax ?offset --budget 4000 --json

# Fill ONLY `?offset` in place via multi-file VFS overlay with SpecHash lock
./axiom apply app.ax --op fill_hole --target ?offset --code "5" --write --json

# Propose a contract update for human audit (never writes silently)
./axiom propose-spec app.ax --fn compute --code "fn compute(...) ... { ... }"
```

- **`axiom capsule`** resolves typed holes (including inside linear `typestate` functions) and transitive dependencies, projecting only dependency `SpecNode`s (signatures + contracts) rather than callee bodies.
- **`axiom apply`** supports `fill_hole`, `replace_body`, and `add_fn`. It verifies the entire multi-file workspace via in-memory `VfsOverlay` (`--overlay`) and hard-rejects unauthorized contract mutations with `SPEC_MUTATION_FORBIDDEN`.
- **`./axiom mcp --v2`** exposes the 5 converged agent primitives (`axiom_map`, `axiom_capsule`, `axiom_apply`, `axiom_propose_spec`, `axiom_audit`), cutting MCP tool-schema overhead by ~63% relative to the legacy 19-tool `./axiom mcp` profile.

## 4. Multi-Agent Transactional Session Server (`boot_session.ax`) & RLVR Gym

`./axiom session` runs a resident NDJSON stdio server holding the multi-file workspace and `SpecHash`/`ImplHash` graph in memory:

- Operations: `open`, `head`, `begin`, `map`, `capsule`, `spec_audit`, `apply`, `commit`, `rollback`, `quit`.
- **Concurrent Semantic Auto-Merge**: Two agents forked from the same `base_rev` can concurrently edit disjoint functions — or even fill disjoint typed holes (`?h_a + ?h_b`) on the same line of the same file — and `commit` automatically rebases, merges, and re-verifies the combined workspace (`"merged": true`). True overlapping `replace_body` edits return `SEMANTIC_CONFLICT`.
- **RLVR Gym (`sdk/axiom_rlvr.py`) & Track-D Benchmark (`benchmarks/run_llm_eval.py`)**:

```sh
python3 sdk/axiom_rlvr.py
python3 benchmarks/run_llm_eval.py                 # 10/10 offline suite (PATH=/nonexistent)
python3 benchmarks/run_llm_eval.py --mode llm --model gpt-4o-mini
```
