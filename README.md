# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Write pure logic, declare effects, and verify contracts — compiled by a 100% self-hosted, zero-Rust, pure-assembly-bootstrapped Axiom compiler.**

Axiom is a programming language for software written with AI assistance. A person specifies properties, an agent supplies the implementation, and Z3 proves the contracts or returns a minimal counterexample.

- **100% Pure Self-Hosting & Zero-`cc` User Executables (Zero Rust, Zero LLVM, Zero C Runtime, Zero `cc`/`ld`/`z3`)**: Stage 0 assembles directly from reviewed pure assembly seeds ([`bootstrap/seed/axiomc-darwin-arm64.s`](bootstrap/seed/axiomc-darwin-arm64.s) / [`bootstrap/seed/axiomc-linux-x86_64.s`](bootstrap/seed/axiomc-linux-x86_64.s)) with **zero C files**. Stage 1–3 run in an **empty `PATH`** (`PATH="/nonexistent"`): the 24-module compiler—carrying its own pure-Axiom runtime & syscall engine (`boot_rt.ax`), built-in multi-variable QF_LIA SMT solver (`boot_smt.ax`), and loop-weighted register allocator + strength-reduction optimizer—compiles both itself and everyday user programs (`./axiom build` / `run` / `test`) directly into standalone ad-hoc-signed Apple Silicon Mach-O (`--exe-arm64`) or static Linux ELF64 (`--exe-x86_64`) executables (~30 ms build, ~65 KB user binaries, automatic C-runtime fallback only for FFI/Net/Tensor).
- **Single native binary (~875 KB on arm64)**: compiler, built-in multi-var QF_LIA SMT prover + Z3 fallback, structured JSON diagnostics (`code` / `source_line` / `hint` / `auto_fixable`), formatter, `fix --syntax`, native test runner, deterministic simulator, fuzzer, cluster simulator, spec inference, LSP 3.17 server, and 17-tool MCP server in one zero-C executable (`target/bootstrap/axiomc-native`, invoked via `./axiom` or `./bootstrap/axiomc`).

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
| Refresh arm64 & x86_64 `.s` seeds | `make seed` (`sh bootstrap/update-seed.sh`) |
| Check / Build / Run / Test | `./axiom check FILE`, `./axiom build FILE -o out`, `./axiom run FILE`, `./axiom test FILE` |
| AI Agent Tools & MCP | `./axiom primer`, `./axiom holes FILE --json`, `./axiom slice FILE FN --json`, `./axiom mcp`, `./axiom lsp` |
| Format & Syntax Repair | `./axiom fmt FILE --write`, `./axiom fix DIR --syntax --write` |
| Simulation & Fuzzing | `./axiom sim FILE --json`, `./axiom fuzz FILE --fn FN`, `./axiom cluster-sim FILE --json` |
| Standalone Release Tarball | `make package` (`sh scripts/package-axiomc.sh`) |

## Repository Layout

- [`bootstrap/`](bootstrap/) — Pure-Axiom self-hosted compiler (`axiomc_self.ax`, 24 modules), direct ARM64/x86_64 executable & `.o` emitters, pure-Axiom runtime (`boot_rt.ax`), built-in SMT solver (`boot_smt.ax`), pure-assembly Stage-0 seeds (`bootstrap/seed/`), and 65+ standalone compiler test suites (`bootstrap/tests/`).
- [`stdlib/`](stdlib/) — 14 standard library modules (`std_bytes`, `std_codec`, `std_collections`, `std_compact`, `std_ffi`, `std_gguf`, `std_http`, `std_json`, `std_json_value`, `std_kv`, `std_math`, `std_result`, `std_tokenizer`, `std_tuple`).
- [`runtime/`](runtime/) — Lightweight C user-program runtime (`axiom_core.c`, `ax_bytes_hw.c`, `ax_tensor.c`, `ax_net.c`, `ax_hal.c`, `ax_json.c`) plus the ~110-line portable POSIX shim (`ax_sys_shim.c`).
- [`examples/`](examples/) — Verified showcases including the [Axiom Ledger](examples/ledger/README.md), [Typestate](examples/typestate/README.md), and [RESP KV server](examples/resp_kv/).
- [`packages/`](packages/) — Native C FFI & runtime integration packages (`reactor`, `reactor_tls`, `osio`, `proc`, `temporal`, `https`, `postgres`, `sqlite`, `redis`).
- [`docs/`](docs/) — Language specification, agent primer, reference guides, and verification guides.

[Language Design](docs/DESIGN.md) · [Self-Hosting Guide](bootstrap/README.md) · [Release Notes](CHANGELOG.md) · [MIT License](LICENSE)
