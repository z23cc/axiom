# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Write pure logic, declare effects, and verify contracts — compiled by a 100% self-hosted, zero-Rust, pure-assembly-bootstrapped Axiom compiler.**

Axiom is a programming language for software written with AI assistance. A person specifies properties, an agent supplies the implementation, and Z3 proves the contracts or returns a minimal counterexample.

- **100% Pure `.ax` + Assembly Repository (Zero `.c`, Zero `.h`, Zero Rust, Zero LLVM) across 5 Targets (`darwin-arm64`, `linux-x86_64`, `linux-arm64`, `win-x86_64` PE32+, and `wasm32`/`wasi`)**: The entire repository contains **zero C/header source files**. Stage 0 assembles directly from auditable pure-assembly seeds ([`axiomc-darwin-arm64.s`](bootstrap/seed/axiomc-darwin-arm64.s), [`axiomc-linux-x86_64.s`](bootstrap/seed/axiomc-linux-x86_64.s), [`axiomc-linux-arm64.s`](bootstrap/seed/axiomc-linux-arm64.s)). Stage 1–3 and user builds (`./axiom build` / `run` / `test`) run in an **empty `PATH="/nonexistent"`**, backed by the 100% pure-Axiom runtime & kernel-syscall engine (`boot_rt.ax` with segregated free-list + arena reclamation + `kqueue`/`signalfd4` + Windows PE32+ `KERNEL32.dll` dispatch), built-in SMT v3 solver (`boot_smt.ax`: multi-var QF_LIA + Arrays + Bounded Quantifiers), and flat-table SSA MIR + Octagon/Interval BCE + linear-scan register allocator + `Vec.data` LICM + ARM64 `csel`/NEON & x86_64 256-bit SSE2 optimizer (`boot_mir.ax`).
- **Single native binary (~1.5 MB on arm64)**: compiler, hierarchical dual-tier `SpecHash × ImplHash × WitnessHash` semantic graph (`axiom graph` / `axiom audit` / `axiom verify-witness`), 16-var zero-Z3 ADT-record SMT v3 prover & structured distinguishing-trace engine (`axiom spec-audit`), schema-complete `HoleCapsule v2` & sub-ms CoW `fork()`+pipe Spec-Vault `apply` / `propose-spec`, pure-Axiom zero-LLM symbolic hole synthesizer (`axiom synth`), resident multi-agent transactional `axiom session` server (`checkpoint`/`revert`, warm AST+graph cache), flat-table SSA MIR + proof-guided optimizer (`axiom mir`), structured JSON diagnostics, one-shot `axiom heal`, formatter, `fix --syntax`, native test runner, simulator, fuzzer, cluster simulator, spec inference, LSP 3.17 server, and **5-tool converged MCP v2 (`axiom mcp --v2`) + 19-tool legacy MCP** in one zero-C executable (`target/bootstrap/axiomc-native`, invoked via `./axiom` or `./bootstrap/axiomc`).

[Documentation](docs/README.md) · [Post-Text Agent Substrate](docs/post-text-substrate.md) · [Self-Hosting Architecture](bootstrap/README.md) · [Try the Ledger](examples/ledger/README.md) · [AI Tools & MCP](docs/ai-tools.md)

## Build and verify in seconds (Zero Rust, Zero LLVM, Zero C Runtime)

Requirements: `cc` (only to assemble the Stage-0 `.s` seed; Stage 1–3 run with `PATH="/nonexistent"` — no `cc`, `ld`, `as`, `clang`, `z3`, or C runtime needed!). Add `z3` to run the full 65+ test suite (`make bootstrap`).

```sh
# Fast 3-stage pure-assembly self-hosting fixed point (~3s)
make build
# Or run the full 3-stage self-hosting build + all 65+ test suites
make bootstrap

# Check and run an example
./axiom check examples/pure_core.ax --json
./axiom run examples/pure_core.ax
```

[`examples/pure_core.ax`](examples/pure_core.ax) reserves stock only if the full order fits, returning `42` for 50 available and 8 requested:

```axiom
pure module pure_core

pub fn remaining(available: u64, requested: u64) -> u64
    ensures |r| { r <= available, if requested <= available { r == available - requested } else { r == available } }
{
    if requested <= available { available - requested } else { available }
}

fn main() -> u64 {
    remaining(50, 8)
}
```

## Pure-Assembly Self-Hosting & Toolchain Commands

| Goal | Command |
| --- | --- |
| Fast 3-stage self-host build | `make build` (`sh bootstrap/rebuild-asm.sh --fast`) |
| Full self-host + 65+ suites | `make bootstrap` (`sh bootstrap/rebuild-asm.sh`) or parallel `make test-fast` (~28s) |
| Cross-compile (zero-`cc`) | `./axiom build FILE --target <arm64-exe\|x86_64-exe\|linux-arm64-exe\|win-x86_64-exe\|wasi>` |
| Verify Stage-2 == Stage-3 | `./axiom self-host` |
| Refresh triple-arch `.s` seeds | `make seed` (`sh bootstrap/update-seed.sh`) |
| Check / Build / Run / Test / MIR | `./axiom check FILE`, `./axiom build FILE -o out`, `./axiom run FILE`, `./axiom mir FILE --json` |
| Strict 3-Way, Track-C, Track-D & Track-E Benchmarks | `sh benchmarks/run_bench.sh`, `python3 benchmarks/run_ai_bench.py`, `python3 benchmarks/run_llm_eval.py` & `python3 benchmarks/run_track_e.py` |
| Post-Text Semantic Graph, Audit & Witness CI Gate | `./axiom graph FILE [--summary\|--module M\|--only-holes] --json`, `./axiom audit OLD NEW --json`, `./axiom spec-audit FILE --json`, `./axiom verify-witness FILE --json` |
| HoleCapsule v2, Zero-LLM Synth & Transactional Session | `./axiom capsule FILE ?hole --json`, `./axiom synth FILE --target ?hole --write --json`, `./axiom apply FILE --op fill_hole --target ?hole --code EXPR --write`, `./axiom propose-spec`, `./axiom session`, `./axiom mcp --v2` (5-tool) |
| AI Agent Tools, RLVR Gym, Hybrid Search & Legacy MCP | `./axiom heal FILE --write --json`, `./axiom holes FILE --json`, `python3 sdk/axiom_rlvr.py`, `python3 sdk/axiom_search.py`, `./axiom mcp` (19 tools), `./axiom lsp` |
| Format & Syntax Repair | `./axiom fmt FILE --write`, `./axiom fix DIR --syntax --write` |
| Simulation & Fuzzing | `./axiom sim FILE --json`, `./axiom fuzz FILE --fn FN`, `./axiom cluster-sim FILE --json` |
| Standalone Release Tarball | `make package` (`sh scripts/package-axiomc.sh`) |

## Repository Layout

- [`bootstrap/`](bootstrap/) — Pure-Axiom self-hosted compiler (`axiomc_self.ax`, 29 modules), hierarchical dual-tier content-addressed semantic graph (`boot_graph.ax`: De Bruijn `SpecHash × ImplHash × WitnessHash` + 0-reproof `verify-witness` gate), 16-var zero-Z3 ADT-record SMT v3 prover (`boot_smt.ax`), structured anti-spec-hacking & distinguishing-trace engine (`boot_spec_audit.ax`), pure-Axiom zero-LLM symbolic hole synthesizer (`boot_synth.ax`), sub-ms CoW `fork()`+pipe multi-agent transactional session server (`boot_session.ax`), flat-table SSA MIR & proof-guided BCE/LICM/linear-scan optimizer (`boot_mir.ax`), direct Mach-O arm64 / ELF64 x86_64 / ELF64 arm64 / Windows PE32+ x86_64 / Wasm32+WASI Preview 1 emitters, 100% pure-Axiom runtime (`boot_rt.ax`, zero `.c`/`.h` files), triple-arch pure-assembly Stage-0 seeds (`bootstrap/seed/`), parallel test runner (`run-fast-tests.sh`), and 71 standalone compiler test suites (`bootstrap/tests/`).
- [`sdk/`](sdk/) — Zero-dependency sub-millisecond RLVR verifiable program-synthesis gym (`sdk/axiom_rlvr.py`) and Hybrid 0-LLM Symbolic + Counterexample-Guided Treefinement search engine (`sdk/axiom_search.py`), driving `./axiom session` in `PATH="/nonexistent"`.
- [`stdlib/`](stdlib/) — 18 pure-Axiom standard library modules including `std_crypto` (SHA-256, HMAC-SHA256, HKDF-SHA256, ChaCha20, Poly1305, ChaCha20-Poly1305 AEAD, X25519 Curve25519 ECDH, Ed25519, CRC-32C, Base64, Hex, `ct_eq`), `std_tls13` (RFC 8446 pure-Axiom linear Typestate TLS 1.3), `std_sync`, `std_thread`, `std_http`, `std_json`, `std_kv`, `std_math`, `std_bytes`, `std_collections`, and `std_tokenizer`.
- [`benchmarks/`](benchmarks/) — Strict bit-exact 3-way native benchmarks (`run_bench.sh`, Axiom zero-`cc` vs Clang `-O3`), 14-task Track-C AI-Agent benchmark (`run_ai_bench.py`), 10-task Track-D Post-Text & LLM A/B benchmark (`run_llm_eval.py`), and 16-task Track-E Active Synthesis & Post-Text Substrate v2 benchmark (`run_track_e.py`, 16/16 passing in `PATH="/nonexistent"`).
- [`examples/`](examples/) — Verified showcases including the flagship zero-`cc` [Axiom HTTP+KV+WAL Server](examples/axiom_kv_http/README.md), [Axiom Ledger](examples/ledger/README.md), [Typestate](examples/typestate/README.md), and [RESP KV server](examples/resp_kv/).
- [`packages/`](packages/) — 100% pure-Axiom packages (`reactor`, `example`) backed directly by `boot_rt.ax` (zero C files).
- [`docs/`](docs/) — Language specification, agent primer, reference guides, and verification guides.

[Language Design](docs/DESIGN.md) · [Self-Hosting Guide](bootstrap/README.md) · [Release Notes](CHANGELOG.md) · [MIT License](LICENSE)
