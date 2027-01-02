# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Write pure logic, declare effects, and verify contracts — compiled by a 100% self-hosted, zero-Rust, pure-assembly-bootstrapped Axiom compiler.**

Axiom is a programming language for software written with AI assistance. A person specifies properties, an agent supplies the implementation, and Z3 proves the contracts or returns a minimal counterexample.

- **Zero Rust / Zero LLVM bootstrap & testing**: Stage 0 assembles directly from reviewed pure assembly seeds ([`bootstrap/seed/axiomc-darwin-arm64.s`](bootstrap/seed/axiomc-darwin-arm64.s) / [`bootstrap/seed/axiomc-linux-x86_64.s`](bootstrap/seed/axiomc-linux-x86_64.s)); Stage 1–3 compile the entire 22-module, 1,044-function compiler directly into Mach-O / ELF64 `.o` object files (`--obj-arm64` / `--obj-x86_64`) to a bit-for-bit fixed point (`stage2.o == stage3.o`), and all 65+ compiler test suites + 9,514 ownership tests execute natively on the self-hosted backend with zero LLVM IR and zero `clang` dependency.
- **Single native binary**: compiler, Z3 prover, formatter, `fix --syntax`, native test runner, deterministic simulator, fuzzer, cluster simulator, spec inference, LSP 3.17 server, and 17-tool MCP server in one executable (`target/bootstrap/axiomc-native`, invoked via `./axiom` or `./bootstrap/axiomc`).

[Documentation](docs/README.md) · [Self-Hosting Architecture](bootstrap/README.md) · [Try the Ledger](examples/ledger/README.md) · [AI Tools & MCP](docs/ai-tools.md)

## Build and verify in seconds (Zero Rust)

Requirements: `cc` (Clang/GCC), system linker, and `z3` on `PATH` on macOS arm64 or Linux x86_64.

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
| Refresh arm64 & x86_64 `.s` seeds | `make seed` (`sh bootstrap/update-seed.sh`) |
| Check / Build / Run / Test | `./axiom check FILE`, `./axiom build FILE -o out`, `./axiom run FILE`, `./axiom test FILE` |
| AI Agent Tools & MCP | `./axiom primer`, `./axiom holes FILE --json`, `./axiom slice FILE FN --json`, `./axiom mcp`, `./axiom lsp` |
| Format & Syntax Repair | `./axiom fmt FILE --write`, `./axiom fix DIR --syntax --write` |
| Simulation & Fuzzing | `./axiom sim FILE --json`, `./axiom fuzz FILE --fn FN`, `./axiom cluster-sim FILE --json` |
| Standalone Release Tarball | `make package` (`sh scripts/package-axiomc.sh`) |

## Repository Layout

- [`bootstrap/`](bootstrap/) — Pure-Axiom self-hosted compiler (`axiomc_self.ax`, 23 modules), direct ARM64/x86_64 assembly & `.o` emitters, pure-assembly Stage-0 seeds (`bootstrap/seed/`), and 65+ standalone compiler test suites (`bootstrap/tests/`).
- [`stdlib/`](stdlib/) — 14 standard library modules (`std_bytes`, `std_codec`, `std_collections`, `std_compact`, `std_ffi`, `std_gguf`, `std_http`, `std_json`, `std_json_value`, `std_kv`, `std_math`, `std_result`, `std_tokenizer`, `std_tuple`).
- [`runtime/`](runtime/) — Lightweight C runtime (`axiom_core.c`, `ax_bytes_hw.c`, `ax_tensor.c`, networking/HAL).
- [`examples/`](examples/) — Verified showcases including the [Axiom Ledger](examples/ledger/README.md), [Typestate](examples/typestate/README.md), and [RESP KV server](examples/resp_kv/).
- [`packages/`](packages/) — Native integration packages (SQLite, PostgreSQL, Redis, HTTPS, OS I/O, processes, temporal, reactor).
- [`docs/`](docs/) — Language specification, agent primer, reference guides, and verification guides.

[Language Design](docs/DESIGN.md) · [Self-Hosting Guide](bootstrap/README.md) · [Release Notes](CHANGELOG.md) · [MIT License](LICENSE)
