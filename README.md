# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Write pure logic, declare effects, and verify contracts — compiled by a 100% self-hosted, zero-Rust, pure-assembly-bootstrapped Axiom compiler.**

Axiom is a programming language for software written with AI assistance. A person specifies properties, an agent supplies the implementation, and Z3 proves the contracts or returns a minimal counterexample.

- **100% Pure Self-Hosting & Zero-`cc` Native Toolchain across 3 OS/Arch Targets (`darwin-arm64`, `linux-x86_64`, `linux-arm64`, plus `wasm32`)**: Stage 0 assembles directly from auditable pure-assembly seeds ([`axiomc-darwin-arm64.s`](bootstrap/seed/axiomc-darwin-arm64.s), [`axiomc-linux-x86_64.s`](bootstrap/seed/axiomc-linux-x86_64.s), [`axiomc-linux-arm64.s`](bootstrap/seed/axiomc-linux-arm64.s)) with **zero C files**. Stage 1–3 and user builds (`./axiom build` / `run` / `test`) run in an **empty `PATH="/nonexistent"`** (~28–39 ms build, ~65–81 KB binaries, even for live HTTP/1.1 + RESP TCP servers!) powered by the pure-Axiom runtime & POSIX kernel-syscall engine (`boot_rt.ax`), built-in multi-variable QF_LIA SMT solver (`boot_smt.ax`), and flat-table SSA MIR + Octagon/Interval BCE + linear-scan register allocator + ARM64 NEON SIMD optimizer (`boot_mir.ax`).
- **Single native binary (~974 KB on arm64)**: compiler, flat-table SSA MIR + proof-guided optimizer (`axiom mir`), built-in multi-var SMT prover + Z3 fallback, structured JSON diagnostics (`code` / `source_line` / `hint` / `auto_fixable`), formatter, `fix --syntax`, native test runner, simulator, fuzzer, cluster simulator, spec inference, LSP 3.17 server, and **18-tool MCP server** in one zero-C executable (`target/bootstrap/axiomc-native`, invoked via `./axiom` or `./bootstrap/axiomc`).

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
| Full self-host + 65+ suites | `make bootstrap` (`sh bootstrap/rebuild-asm.sh`) |
| Verify Stage-2 == Stage-3 | `./axiom self-host` |
| Refresh triple-arch `.s` seeds | `make seed` (`sh bootstrap/update-seed.sh`) |
| Check / Build / Run / Test / MIR | `./axiom check FILE`, `./axiom build FILE -o out`, `./axiom run FILE`, `./axiom mir FILE --json` |
| Strict 3-Way & AI Benchmarks | `sh benchmarks/run_bench.sh` & `python3 benchmarks/run_ai_bench.py` |
| AI Agent Tools & MCP | `./axiom primer`, `./axiom holes FILE --json`, `./axiom slice FILE FN --json`, `./axiom mcp`, `./axiom lsp` |
| Format & Syntax Repair | `./axiom fmt FILE --write`, `./axiom fix DIR --syntax --write` |
| Simulation & Fuzzing | `./axiom sim FILE --json`, `./axiom fuzz FILE --fn FN`, `./axiom cluster-sim FILE --json` |
| Standalone Release Tarball | `make package` (`sh scripts/package-axiomc.sh`) |

## Repository Layout

- [`bootstrap/`](bootstrap/) — Pure-Axiom self-hosted compiler (`axiomc_self.ax`, 25 modules), flat-table SSA MIR & proof-guided BCE/linear-scan optimizer (`boot_mir.ax`), direct Mach-O arm64 / ELF64 x86_64 / ELF64 arm64 emitters, pure-Axiom runtime + POSIX TCP/Clock engine (`boot_rt.ax`), built-in SMT solver (`boot_smt.ax`), triple-arch pure-assembly Stage-0 seeds (`bootstrap/seed/`), and 65+ standalone compiler test suites (`bootstrap/tests/`).
- [`stdlib/`](stdlib/) — 15 pure-Axiom standard library modules (`std_bytes`, `std_codec`, `std_collections`, `std_compact`, `std_crypto`, `std_ffi`, `std_gguf`, `std_http`, `std_json`, `std_json_value`, `std_kv`, `std_math`, `std_result`, `std_tokenizer`, `std_tuple`).
- [`benchmarks/`](benchmarks/) — Strict bit-exact 3-way native benchmarks (`run_bench.sh`, Axiom zero-`cc` vs Clang `-O3`: Quicksort 1.18×, NEON 40M sum 1.30×, Collatz 1.50×, Sieve 2.09×) and Track-C AI-Agent closed-loop benchmark (`run_ai_bench.py`, 8/8 passing in `PATH="/nonexistent"`).
- [`runtime/`](runtime/) — Optional C FFI/Tensor/GPU fallback runtime (`axiom_core.c`, `ax_bytes_hw.c`, `ax_tensor.c`, `ax_net.c`, `ax_hal.c`, `ax_json.c`) plus the ~110-line portable POSIX shim (`ax_sys_shim.c`).
- [`examples/`](examples/) — Verified showcases including the flagship zero-`cc` [Axiom HTTP+KV+WAL Server](examples/axiom_kv_http/README.md), [Axiom Ledger](examples/ledger/README.md), [Typestate](examples/typestate/README.md), and [RESP KV server](examples/resp_kv/).
- [`packages/`](packages/) — Native C FFI & runtime integration packages (`reactor`, `reactor_tls`, `osio`, `proc`, `temporal`, `https`, `postgres`, `sqlite`, `redis`).
- [`docs/`](docs/) — Language specification, agent primer, reference guides, and verification guides.

[Language Design](docs/DESIGN.md) · [Self-Hosting Guide](bootstrap/README.md) · [Release Notes](CHANGELOG.md) · [MIT License](LICENSE)
