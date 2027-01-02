# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Write pure logic, declare effects, and verify contracts — compiled by a 100% self-hosted, zero-Rust, pure-assembly-bootstrapped Axiom compiler.**

Axiom is a programming language for software written with AI assistance. A person specifies properties, an agent supplies the implementation, and Z3 proves the contracts or returns a minimal counterexample.

- **100% Pure `.ax` + Assembly Repository (Zero `.c`, Zero `.h`, Zero Rust, Zero LLVM) across 5 Targets (`darwin-arm64`, `linux-x86_64`, `linux-arm64`, `win-x86_64` PE32+, and `wasm32`/`wasi`)**: The entire repository contains **zero C/header source files**. Stage 0 assembles directly from auditable pure-assembly seeds ([`axiomc-darwin-arm64.s`](bootstrap/seed/axiomc-darwin-arm64.s), [`axiomc-linux-x86_64.s`](bootstrap/seed/axiomc-linux-x86_64.s), [`axiomc-linux-arm64.s`](bootstrap/seed/axiomc-linux-arm64.s)). Stage 1–3 and user builds (`./axiom build` / `run` / `test`) run in an **empty `PATH="/nonexistent"`**, backed by the 100% pure-Axiom runtime & kernel-syscall engine (`boot_rt.ax` with segregated free-list + arena reclamation + `kqueue`/`signalfd4` + Windows PE32+ `KERNEL32.dll` dispatch), built-in SMT v3 solver (`boot_smt.ax`: multi-var QF_LIA + Arrays + Bounded Quantifiers), and flat-table SSA MIR + Octagon/Interval BCE + linear-scan register allocator + `Vec.data` LICM + ARM64 `csel`/NEON & x86_64 256-bit SSE2 optimizer (`boot_mir.ax`).
- **Single native binary (~1.0 MB on arm64)**: compiler, flat-table SSA MIR + proof-guided optimizer (`axiom mir`), built-in SMT v3 prover + Z3 fallback, structured JSON diagnostics (`code` / `source_line` / `hint` / `auto_fixable`), one-shot self-healing CLI (`axiom heal`), formatter, `fix --syntax`, native test runner, simulator, fuzzer, cluster simulator, spec inference, LSP 3.17 server, and **19-tool MCP server** (`axiom_heal` + 18 tools) in one zero-C executable (`target/bootstrap/axiomc-native`, invoked via `./axiom` or `./bootstrap/axiomc`).

[Documentation](docs/README.md) · [Self-Hosting Architecture](bootstrap/README.md) · [Try the Ledger](examples/ledger/README.md) · [AI Tools & MCP](docs/ai-tools.md)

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
| Strict 3-Way & AI Benchmarks | `sh benchmarks/run_bench.sh` & `python3 benchmarks/run_ai_bench.py` |
| AI Agent Tools & MCP | `./axiom heal FILE --write --json`, `./axiom primer`, `./axiom holes FILE --json`, `./axiom mcp` (19 tools), `./axiom lsp` |
| Format & Syntax Repair | `./axiom fmt FILE --write`, `./axiom fix DIR --syntax --write` |
| Simulation & Fuzzing | `./axiom sim FILE --json`, `./axiom fuzz FILE --fn FN`, `./axiom cluster-sim FILE --json` |
| Standalone Release Tarball | `make package` (`sh scripts/package-axiomc.sh`) |

## Repository Layout

- [`bootstrap/`](bootstrap/) — Pure-Axiom self-hosted compiler (`axiomc_self.ax`, 25 modules), flat-table SSA MIR & proof-guided BCE/LICM/linear-scan optimizer (`boot_mir.ax`), direct Mach-O arm64 / ELF64 x86_64 / ELF64 arm64 / Windows PE32+ x86_64 / Wasm32+WASI Preview 1 emitters, 100% pure-Axiom runtime + `--rt-obj-*` self-compiled runtime object (`boot_rt.ax`, zero `.c`/`.h` files), built-in SMT v3 solver (`boot_smt.ax`), triple-arch pure-assembly Stage-0 seeds (`bootstrap/seed/`), parallel test runner (`run-fast-tests.sh`), and 64 standalone compiler test suites (`bootstrap/tests/`).
- [`stdlib/`](stdlib/) — 16 pure-Axiom standard library modules including `std_crypto` (SHA-256, HMAC-SHA256, HKDF-SHA256, ChaCha20, Poly1305, ChaCha20-Poly1305 AEAD, X25519 Curve25519 ECDH, CRC-32C, Base64, Hex, `ct_eq`), `std_tls13` (RFC 8446 pure-Axiom linear Typestate TLS 1.3), `std_http`, `std_json`, `std_kv`, `std_math`, `std_bytes`, `std_collections`, and `std_tokenizer`.
- [`benchmarks/`](benchmarks/) — Strict bit-exact 3-way native benchmarks (`run_bench.sh`, Axiom zero-`cc` vs Clang `-O3`) and 14-task Track-C AI-Agent closed-loop benchmark (`run_ai_bench.py`, 14/14 passing in `PATH="/nonexistent"`).
- [`examples/`](examples/) — Verified showcases including the flagship zero-`cc` [Axiom HTTP+KV+WAL Server](examples/axiom_kv_http/README.md), [Axiom Ledger](examples/ledger/README.md), [Typestate](examples/typestate/README.md), and [RESP KV server](examples/resp_kv/).
- [`packages/`](packages/) — 100% pure-Axiom packages (`reactor`, `example`) backed directly by `boot_rt.ax` (zero C files).
- [`docs/`](docs/) — Language specification, agent primer, reference guides, and verification guides.

[Language Design](docs/DESIGN.md) · [Self-Hosting Guide](bootstrap/README.md) · [Release Notes](CHANGELOG.md) · [MIT License](LICENSE)
