# Post-Text Agent Substrate (`graph`, `spec-audit`, `capsule`, `apply`, `synth`, `verify-witness`, `session`, `mcp --v2`)

The 100% pure-Axiom self-hosted compiler (`target/bootstrap/axiomc-native`, invoked via `./axiom`) implements a post-text semantic substrate designed for autonomous AI agents, zero-LLM symbolic hole synthesis, multi-agent concurrency, proof-carrying CI, and sub-millisecond RLVR — running offline in `PATH="/nonexistent"` with zero Rust, zero C runtime, and zero external `z3`.

## 1. Dual-Tier Content-Addressed Semantic Graph & Hierarchical Map v2 (`boot_graph.ax`)

Every function is indexed by three independent content-addressed SHA-256 hashes:

- **`SpecHash`**: De Bruijn alpha-equivalent hash of signature, parameter modes (`read`/`mut`/`take`), structural types (including `struct`, `enum`, `typestate`, `Option`, `Result`, tuples, and closures), sorted `uses` effects, and `requires`/`ensures` clauses (embedding callee `SpecHash`es). Independent of comments, whitespace, formatting, declaration order, and parameter/binder names.
- **`ImplHash`**: De Bruijn alpha-equivalent hash of the function body ABT, embedding callee **`SpecHash`** edges (never callee `ImplHash` or global function indices). Refactoring a callee body under an unchanged `SpecHash` leaves every caller's `SpecHash` and `ImplHash` unchanged.
- **`WitnessHash`**: Cryptographic hash binding `(SpecHash, ImplHash, proof_status)`, backed by a 0-ms content-addressed proof store in `.axiom/graph/proofs/`.

```sh
# Hierarchical summary map (auto-enabled for repos > 64 nodes; ~104x smaller on the 29-module compiler!)
./axiom graph bootstrap/axiomc_self.ax --summary --json

# Drill down by module, symbol prefix, or open typed holes
./axiom graph bootstrap/axiomc_self.ax --module boot_synth --filter tool_ --json
./axiom graph path/to/app.ax --only-holes --json

# Persist semantic graph objects (.axiom/graph/) or run spec-first diff audit
./axiom graph examples/pure_core.ax --write --json
./axiom audit old.ax new.ax --json

# Proof-carrying 0-reproof CI gate (verifies every contracted fn's WitnessHash in ~2 ms; exits 1 on missing/tampered proof)
./axiom verify-witness path/to/app.ax --json
```

When `human_spec_review_required` is `false` and `spec_changed` is `[]`, only internal implementations changed and callers require zero upstream re-proof.

## 2. 16-Var Pure-Axiom SMT, Native ADT Record Proofs & Structured `spec-audit` (`boot_smt.ax`, `boot_spec_audit.ax`)

Axiom's built-in pure-Axiom SMT solver (`boot_smt.ax`, zero external Z3) supports up to **16 Int variables and 16 Bool variables** plus exact native ADT record reasoning (`declare-datatype R<def>`, `mk<def>`, `f<def>_<idx>`, record `ite` and equality), proving full `struct` and linear `typestate` protocols (such as `examples/typestate/transaction.ax` 6/6) completely offline in `PATH="/nonexistent"`.

`./axiom spec-audit` scalarizes `struct` (nested up to 6 fields), single- and multi-field `typestate`, `Option<T>`, and `Result<T, E>` contracts in addition to `u64`/`i64`/`bool` — auditing contracts even while function bodies still contain unfilled typed holes (`?todo`):

```sh
./axiom spec-audit examples/typestate/transaction.ax --json
```

Verdicts:

- **`TIGHT_CATEGORICAL`**: `requires` is satisfiable and every valid input uniquely determines the output (`exists x, r1, r2. req(x) && ens(x, r1) && ens(x, r2) && r1 != r2` is UNSAT) — impossible to spec-hack (e.g., 2/2 on `ticket.ax` and 6/6 on `transaction.ax`).
- **`VACUOUS_REQUIRES`** (`risk: "critical"`): Precondition is UNSAT; any broken body would vacuously prove.
- **`WEAK_TRIVIAL`** (`risk: "high"`): Under-specified and satisfied by a trivial witness (such as `return 0`, `return 1`, `return true`, `return None`, zeroed struct, or returning an input unchanged), accompanied by a concrete structured `distinguishing_trace`.
- **`UNDER_SPECIFIED`** (`risk: "medium"`): Non-trivial but admits multiple legal outputs for the same input; returns a concrete `{ inputs, legal_output_a, legal_output_b, disambiguation_question }` so a human can tighten `ensures`.

## 3. Schema-Complete `HoleCapsule v2`, Spec Vault & 5-Tool MCP v2 (`boot_tools.ax`)

```sh
# Extract a schema-complete, contract-only HoleCapsule v2 (ZERO callee bodies)
./axiom capsule app.ax ?offset --budget 4000 --json

# Fill ONLY `?offset` in place via CoW fork+pipe VFS overlay with SpecHash lock
./axiom apply app.ax --op fill_hole --target ?offset --code "5" --write --json

# Propose a contract update for human audit (never writes silently)
./axiom propose-spec app.ax --fn compute --code "fn compute(...) ... { ... }"
```

- **`HoleCapsule v2` (`schema: "axiom.capsule.v2"`)** projects the focus function, typed hole context (with accurate canonical types such as `Option<u64>`, `Result<T, E>`, `Transaction<Prepared>`), transitive callee `SpecNode`s (signatures + contracts, zero bodies), live `spec_audit`, **and complete data-schema closure**: `type_defs` (`struct`/`enum`/`typestate` + constructor syntax), `table_defs` (column schemas for `uses` tables & `Key<Table>`), and `dep_methods` (available `impl` methods on referenced types).
- **`axiom apply`** supports `fill_hole`, `replace_body`, `add_fn`, and `add_type` (with optional multi-file `file` target in `axiom session`). It verifies via zero-`execve` CoW `fork()`+pipe on live `VfsOverlay` and hard-rejects unauthorized contract mutations or brace-escape injections with `SPEC_MUTATION_FORBIDDEN`.
- **`./axiom mcp --v2`** exposes the 5 converged agent primitives (`axiom_map`, `axiom_capsule`, `axiom_apply`, `axiom_propose_spec`, `axiom_audit`), cutting MCP tool-schema overhead by ~63% relative to the legacy 19-tool `./axiom mcp` profile.

## 4. Zero-LLM Symbolic Hole Synthesizer (`boot_synth.ax`) & Hybrid Treefinement (`sdk/axiom_search.py`)

`./axiom synth` solves and formally verifies typed holes directly inside the pure-Axiom compiler with **zero LLM tokens and zero external Z3**:

```sh
./axiom synth path/to/file.ax [--target ?hole] [--write] [--json]
```

- **Tier A (`CONTRACT_DIRECT`, ~1–3 ms, 0 search)**: Synthesizes scalar equalities (`r == e`), piecewise conditionals (`if c { r == e1 } else { r == e2 }`), `struct` and nested linear `typestate` constructors (e.g., all 4 holes of `Transaction`: `begin`, nested `prepare { debit: new Debit { ... } }`, `commit`, `rollback` in ~14 ms total), and `Option`/`Result` constructors directly from `ensures`.
- **Tier B (`CEGIS_ENUM`, ~5–20 ms)**: Uses modular per-function verification (`prove_single_fn`) so target functions are formally proven even while other functions still contain open holes; extracts contract constants & pairwise diffs (solving multi-file `dep_lib::inc2(n) + ?delta`) and enumerates type-filtered bindings, binary ops, and relational ITE templates (`max2`, `min2`, `sat_sub`, `abs_diff`, `clamp_sub`, `abs`).
- **Hybrid Search Engine (`sdk/axiom_search.py`)**: Runs Phase 1 (`{"op":"synth"}`, 0 LLM calls) first, then falls back to Phase 2 parallel-session Best-of-N / Counterexample-Guided Treefinement over `HoleCapsule v2` + native zero-Z3 SMT counterexamples (~1 ms/eval).

## 5. Sub-Millisecond Transactional Session Server (`boot_session.ax`), RLVR Gym & Benchmarks

`./axiom session` runs a resident NDJSON stdio server holding the multi-file workspace, warm AST+`GraphNodes` cache, and `SpecHash`/`ImplHash` graph in memory:

- **Operations**: `open`, `head`, `begin`, `map` (hierarchical + `module`/`filter`/`only_holes`/`summary`/`full`), `capsule` (`HoleCapsule v2`), `spec_audit`, `audit`, `synth`, `apply` (`fill_hole`|`replace_body`|`add_fn`|`add_type` + `file` target), `propose_spec`, `checkpoint`, `revert`, `commit`, `rollback`, `quit`.
- **Sub-ms CoW `fork()`+Pipe & Warm Cache**: Verification forks directly in memory (`~0.77 ms/step`, zero `/bin/sh`, zero `execve`, zero tempfiles); unchanged warm reads on the 29-module compiler take **~4 ms** (`capsule`) / **~7 ms** (`map --summary`).
- **Concurrent Semantic Auto-Merge & Checkpoints**: Concurrent agents editing disjoint functions — or disjoint typed holes (`?h_a + ?h_b`) on the same line — automatically rebase, merge, and re-verify on `commit` (`"merged": true`); true overlapping `replace_body` edits return `SEMANTIC_CONFLICT`. `checkpoint` / `revert` provide instant rollback at both session-draft and workspace-head scope.
- **SDK & Benchmarks** (all run offline in `PATH="/nonexistent"`):

```sh
python3 sdk/axiom_rlvr.py                          # Sub-ms RLVR dense process oracle gym
python3 sdk/axiom_search.py                        # Hybrid 0-LLM synth + counterexample Treefinement
python3 benchmarks/run_llm_eval.py                 # Track-D: 10/10 Post-Text & LLM A/B suite
python3 benchmarks/run_track_e.py                  # Track-E: 16/16 Active Synthesis & Substrate v2 suite
python3 benchmarks/run_llm_eval.py --mode llm --model gpt-4o-mini
```
