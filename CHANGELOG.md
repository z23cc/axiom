# Axiom release notes

## Unreleased — 100% Pure Self-Hosting (Zero Rust, Zero LLVM, Pure-Assembly Bootstrap)

- Removed the Rust compiler workspace (`crates/`, `src/`, `Cargo.toml`, `Cargo.lock`,
  and Cargo integration harnesses). Axiom is now built and evolved solely via its
  pure-Axiom self-hosted compiler (`bootstrap/axiomc_self.ax`) and lightweight C runtime.
- Removed the legacy LLVM IR backend (`bootstrap/boot_llvm.ax`, 2,845 lines) and all
  `clang` / `.ll` dependencies across `bootstrap/rebuild-asm.sh`, `bootstrap/check.sh`,
  all 65+ `bootstrap/tests/` suites (including the 9,514-case ownership matrix), and CI.
- Fixed an ARM64 inline-expansion bug in `bootstrap/boot_arm64_asm.ax` where `f64`
  parameters of inlined pure-leaf functions (e.g., generic `second<str, f64>`) were moved
  into GPRs instead of FP registers `d2..d5`, and added `# audit declassify` emission
  parity in `bootstrap/boot_x86_64_asm.ax`.
- Moved all 14 standard library modules to top-level [`stdlib/`](stdlib/).
- Replaced the Stage-0 LLVM IR seed (`axiomc.ll`) with verified pure-assembly seeds
  for Apple Silicon (`bootstrap/seed/axiomc-darwin-arm64.s`) and Linux x86_64
  (`bootstrap/seed/axiomc-linux-x86_64.s`), achieving zero-Rust, zero-LLVM 3-stage
  bit-for-bit self-hosting (`stage2.o == stage3.o`).
- Added root `./axiom` launcher, `Makefile`, and `bootstrap/update-seed.sh` for
  advancing pure-assembly self-hosting seeds.

## 0.1.0

The first release of Axiom. It is a source release. Build the compiler with
Cargo as shown in the [README](README.md).

### What it contains

- A language in which functions are pure by default. A signature lists its
  effects in `uses` and marks each argument that it changes with `mut`.
  Declarations are private unless they start with `pub`.
- Contracts with `requires` and `ensures`, checked by Z3. A failed proof
  prints a counterexample, and `axiom check` runs each proven function on
  sample inputs to test the proof itself. Read the
  [verification policy](docs/verification-and-execution.md) for the meaning
  of each verdict.
- An interpreter, native builds through LLVM, a JIT, direct machine code
  with `--fast`, and WebAssembly.
- A [bootstrap compiler](bootstrap/README.md) for a subset of the language.
  It is written in Axiom and rebuilds itself without Rust.
- A standard library, [native packages](packages/README.md), and
  [editor and MCP support](docs/ai-tools.md) for AI agents.

### Platforms

Continuous integration runs on macOS arm64 and Linux x86-64. You need stable
Rust and Cargo, Z3, Clang and the SQLite development libraries.

### Known limits

- Versions below 1.0 can change the language and the library without a
  compatible path. The notes of each release list such changes.
- A successful `axiom check` can include functions without a contract. They
  appear as `UNCHECKED`. A `FALLBACK_SIM` function was tested but not proven,
  and `axiom build` rejects it.
- An exported native library crashes its host on recursion that is too deep
  for the stack. A native program stops and prints the reason.
- A generic type with a field such as `Vec<Point>`, where `Point` is a
  struct, runs only in the interpreter.
- WebAssembly has no `Vec<f32>` and no `pop` on `Vec<u8>`.
- The bootstrap compiler does not read `axiom.lock`, and it does not prove
  function bodies that have only `requires`.
- No AI model has been measured writing Axiom yet. The
  [AI benchmark](bench/ai/README.md) ships with handwritten fixtures.

### Earlier version numbers

The numbers 1.0 to 3.2 marked development snapshots. Their tags were removed
and they are not supported. To move a program from a snapshot, run
`axiom fix program.ax --syntax --write`. It replaces old spellings and
proves nothing, so run `axiom check` afterwards.
