# Axiom release notes

## Unreleased — Flat-Table SSA MIR + Proof-Guided BCE, Linear-Scan Regalloc, ARM64 NEON, Linux ARM64 ELF64, Pure-Axiom POSIX TCP & Crypto

- **Flat-Table Typed SSA MIR, Octagon/Interval Proof-Guided BCE & Linear-Scan Regalloc (`bootstrap/boot_mir.ax`)**:
  Added a dedicated flat-SoA mid-end (`MirFns`, `MirBlocks`, `MirInsts`, `OptNodes`) exposed via `--mir`, `./axiom mir <path> [--json]`, and 18th MCP tool `axiom_mir`. Runs sound interval + relational difference-bound abstract interpretation seeded from `requires`, `for`/`while`/`if` guards, and early-exit branches to statically prove and elide `Vec`/`Vec<u8>`/`table` bounds checks (`OPT_NO_BOUNDS`), arithmetic overflow/underflow checks (`OPT_NO_OVF`), and divide-by-zero / `i64 MIN/-1` checks (`OPT_NO_DIV0`) across both ARM64 and x86_64. Added loop-aware live-interval priority-ordered register coloring (register sharing across non-overlapping locals), inline zero-call `Vec`/`Vec<u8>` `len`/`get`/`set` fast paths, and ARM64 128-bit NEON (`_ax_neon_sum_u64`) vectorized reductions.
- **Linux ARM64 Direct Static ELF64 Backend (`--asm-linux-arm64`, `--exe-linux-arm64`, `--test-exe-linux-arm64`)**:
  Added direct Linux AArch64 static ELF64 (`EM_AARCH64 = 183`) executable emission (zero `cc`/`ld`/`libc`), Linux AArch64 `svc #0` kernel syscall dispatch across `boot_rt.ax`, and verified pure-assembly Stage-0 seed (`bootstrap/seed/axiomc-linux-arm64.s`) in `update-seed.sh` & `rebuild-asm.sh`.
- **Pure-Axiom POSIX Multi-Client TCP Server, Clock & Crypto Stdlib (`boot_rt.ax`, `stdlib/std_crypto.ax`)**:
  Implemented direct kernel-syscall POSIX networking (`socket`/`setsockopt`/`bind`/`listen`/`getsockname`/`accept`/`poll`/`sendto`/`shutdown`) and wall/monotonic clocks across Darwin ARM64, Linux x86_64, and Linux ARM64 in `boot_rt.ax`, plus pure-Axiom `stdlib/std_crypto.ax` (FIPS 180-4 SHA-256, RFC 2104 HMAC-SHA256, Castagnoli CRC-32C, RFC 4648 Base64, constant-time equality). Real TCP servers (`examples/resp_kv/server.ax` and the new flagship [`examples/axiom_kv_http/main.ax`](examples/axiom_kv_http/main.ax) HTTP/1.1 + KV + SHA-256 WAL server) now compile and serve live traffic in `PATH="/nonexistent"` (~81 KB binary, zero `cc`/C runtime).
- **Strict 3-Way Native & AI-Agent Benchmarks (`benchmarks/run_bench.sh`, `benchmarks/run_ai_bench.py`)**:
  Added reproducible bit-exact benchmarks comparing Axiom zero-`cc` native vs Clang `-O3` (`qsort_200k` 1.18×, `vecsum_neon_40m` 1.30×, `collatz_2m` 1.50×, `sieve_2m` 2.09×; 28–32 ms builds, 64.6 KB binaries) and an 8-task Track-C AI-Agent closed-loop verification benchmark (8/8 passing in `PATH="/nonexistent"`).
- **Zero-`cc` Direct Executables for User Programs (`--exe-arm64` / `--exe-x86_64` / `--test-exe-*`)**:
  Extended `bootstrap/boot_rt.ax` with full user-program runtime primitives (string formatting/slicing/`trim`/`replace`/`split`/`to_lower`/`to_upper`, pure IEEE-754 `f64` encoding/formatting, `Vec`/`Vec<u8>`/`Map`/`StrMap` removal/cloning/sum, `StrBuf`, arena hooks) and `boot_loader.ax` (`link_boot_rt`). `./axiom build`, `./axiom run`, and `./axiom test` now emit standalone zero-C executables directly (~32 ms build, ~65 KB binary on arm64, zero `cc`/`ld`/`z3`) with automatic fallback to C linking only for external FFI, `Net`, `Tensor`, or `Channel` programs. Standalone packaged bundles (`scripts/package-axiomc.sh`) ship `stdlib/boot_rt.ax` and verify user compilation & execution in `PATH="/nonexistent"`.
- **Upgraded Built-in Pure-Axiom SMT Solver (`bootstrap/boot_smt.ax`)**:
  Expanded from 1-variable LIA to a sound multi-variable QF_LIA + Bool + `ite` + constant-multiplication + `Option<Int>` solver (up to 8 Int vars and 8 Bool vars) with parse-time Boolean constant folding, unit-equality substitution, Fourier-Motzkin elimination with exact 128-bit signed integer GCD floor tightening, early opposite-inequality pruning, and AST-verified concrete integer counterexample synthesis. Proves `examples/pure_core.ax`, `examples/typestate/ticket.ax`, and >80% of `stdlib/std_math.ax` queries with zero external `z3` process.
- **ARM64 & x86_64 Backend Optimizations (`boot_arm64_asm.ax`, `boot_arm64_obj.ax`, `boot_x86_64_asm.ax`)**:
  Added loop-depth-weighted frequency register allocation across all locals (ARM64 `x19..x28` + independent `d8..d15` for `f64`; x86_64 `rbx, r12..r15`), constant-constant folding, identity elimination, power-of-2 strength reduction (`/ 2^k` → `lsr`/`shr`, `% 2^k` → `and #mask`, `*% 2^k` → `lsl`/`shl`, checked `* 2^k` → shift overflow check), general ARM64 contiguous bitmask `and`/`orr`/`eor #mask` object encoding, and x86_64 zero-spill register-RHS ALU fast path (~2× faster hot loops; −4,970 instructions in the self-hosted compiler).
- **AI-First Structured Diagnostics & MCP Closed-Loop (`boot_tools.ax`)**:
  Upgraded `check --json` and MCP `axiom_check` with canonical `code`, `severity`, `module`, `source_line`, `hint`, `auto_fixable`, and `diagnostics[]` array; extended `explain` and `fix --syntax` (compound assignment, `-> unit`, `priv` auto-rewrites); fixed `patch` to anchor at `AstNodes[Fns[fi].body].tok` (preserving `requires`/`ensures`/`uses` clauses) and added `write: true` support to MCP `axiom_patch`.
- **100% Pure Self-Hosting Foundation**:
  Added pure-Axiom self-hosting runtime (`bootstrap/boot_rt.ax`) implementing all
  compiler runtime functions (`mmap` chunk allocator, O(1) length-headed strings,
  `Vec`/`Vec<u8>`/`Map`/`StrMap`/`StrBuf`/`Out`, FIPS 180-4 SHA-256, Apple Silicon
  Mach-O CodeDirectory signer, IEEE-754 `f64` parser, and direct kernel syscalls on
  Darwin arm64 & Linux x86_64) via `RawMem` intrinsics, plus minimal portable C shim
  (`runtime/ax_sys_shim.c`). The self-hosted compiler now links **zero C files**.
- Added direct standalone executable emitters (`--exe-arm64` Mach-O `MH_EXECUTE` and
  `--exe-x86_64` static `ET_EXEC` ELF64) in `boot_arm64_obj.ax` and `boot_x86_64_obj.ax`.
  Stage 1–3 self-hosting (`bootstrap/rebuild-asm.sh` and `./axiom self-host`) now runs
  in `PATH="/nonexistent"` (zero `cc`, zero `as`, zero `ld`, zero `z3`) to a bit-for-bit
  executable fixed point (`stage2 == stage3`, ~825 KB on arm64).
- Added built-in pure-Axiom SMT-LIB2 prover (`bootstrap/boot_smt.ax`) with exact 128-bit
  signed arithmetic and `define-fun` expansion, proving all 8 self-hosting compiler
  contracts with zero external `z3` process (with automatic Z3 fallback for general proofs).
- Removed the Rust compiler workspace (`crates/`, `src/`, `Cargo.toml`, `Cargo.lock`,
  and Cargo integration harnesses). Axiom is now built and evolved solely via its
  pure-Axiom self-hosted compiler (`bootstrap/axiomc_self.ax`).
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
