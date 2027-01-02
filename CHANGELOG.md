# Axiom release notes

## Unreleased — Post-Text Agent Substrate v2, Sub-ms CoW `fork()`+Pipe Sessions, 16-Var ADT-Record SMT, Zero-LLM Symbolic Synthesizer (`axiom synth`) & Proof-Carrying `verify-witness`

- **Schema-Complete `HoleCapsule v2` & Hierarchical `axiom_map v2` (`boot_graph.ax`, `boot_tools.ax`)**:
  Upgraded `axiom capsule` to `axiom.capsule.v2` projecting complete data-schema closure (`type_defs` for `struct`/`enum`/`typestate` + constructor syntax, `table_defs` for `uses` tables & `Key<Table>`, and `dep_methods` for `impl` methods without leaking bodies) plus accurate canonical type displays (`Option<T>`, `Result<T, E>`, `Transaction<Prepared>`, tuples, closures). Upgraded `axiom graph` and MCP `axiom_map` with automatic hierarchical summary mode for repos > 64 nodes plus `--summary`/`--full`/`--module`/`--filter`/`--only-holes` drill-down — shrinking the 29-module self-hosted compiler map by **104×** (`1,081 KB -> 10 KB`).
- **Sub-Millisecond Zero-`execve` CoW `fork()`+Pipe Verification & Warm Session Graph Cache (`boot_rt.ax`, `boot_sys.ax`, `boot_tools.ax`, `boot_session.ax`)**:
  Replaced shell+tempfile verification in `axiom session`, `apply`, `patch`, and `propose-spec` with direct in-memory CoW `fork()`+pipe execution (`tool_check_vfs_fast` & modular per-function `tool_verify_fn_vfs_fast`) plus warm in-session AST+`GraphNodes` caching (`s_ensure_loaded`). Cuts session `apply` latency by **~10×** (`7.2 ms -> 0.77 ms/step`), warm 29-module compiler `map` by **>500×** (`3,571 ms -> 7.2 ms`), and warm 29-module `capsule` by **>890×** (`3,646 ms -> 4.06 ms`).
- **16-Var Pure-Axiom SMT + Native ADT Record Proofs + Structured `spec-audit` (`boot_smt.ax`, `boot_prover.ax`, `boot_spec_audit.ax`)**:
  Doubled built-in `boot_smt.ax` capacity from 8 → 16 Int & 16 Bool variables and added exact ADT record reasoning (`declare-datatype R<def>`, `mk<def>`, `f<def>_<idx>`, record `ite`/equality), proving `examples/typestate/transaction.ax` (6/6) and 10-variable conservation contracts 100% offline in `PATH="/nonexistent"` (zero external Z3). Extended `spec-audit` with scalarized support for `struct` (nested up to 6 fields), single/multi-field `typestate`, `Option<T>`, and `Result<T, E>` (100% `TIGHT_CATEGORICAL` on `ticket.ax` 2/2 and `transaction.ax` 6/6, plus structured distinguishing traces and `return None` trivial witnesses).
- **Pure-Axiom Zero-LLM Symbolic Hole Synthesizer (`boot_synth.ax`, `axiom synth`) & Hybrid Treefinement (`sdk/axiom_search.py`, `benchmarks/run_track_e.py`)**:
  Added `./axiom synth` and `session` `{"op":"synth"}` combining Tier A deterministic contract-directed synthesis (scalar, piecewise ITE, `struct`, nested `typestate`, `Option`/`Result` — solving all 4 holes of `Transaction` in 13.9 ms with 0 LLM tokens) and Tier B sub-ms CEGIS enumeration with modular per-function verification (`prove_single_fn`, solving `max2`, `abs_diff`, and multi-file `?delta` with 0 LLM tokens). Added `sdk/axiom_search.py` layering Phase 2 parallel-session Counterexample-Guided Treefinement on top of Phase 1 `synth`, and the 16-task Track-E benchmark (`benchmarks/run_track_e.py`, 16/16 passing in `PATH="/nonexistent"`).
- **Multi-File `add_type`/`add_fn`, Transactional `checkpoint`/`revert` & Proof-Carrying `axiom verify-witness` CI Gate (`boot_session.ax`, `boot_graph.ax`, `axiomc_self.ax`)**:
  Added multi-file `file` targeting on `add_type`/`add_fn`, both session-draft and workspace-head `checkpoint`/`revert` in `axiom session`, and `./axiom verify-witness FILE --json` verifying `.axiom/graph/proofs/*.proven` cryptographic `SpecHash`/`ImplHash`/`WitnessHash` bundles in ~2 ms with zero re-proof (failing exit 1 on missing or tampered witnesses).

## Previous Unreleased — 100% Pure `.ax` + Assembly Repository (Zero `.c`/`.h`), Compiler Optimization v3, Full Windows PE32+ Runtime, Pure-Axiom Typestate TLS 1.3, `axiom heal` (19-Tool MCP) & 5-Platform CI

- **100% Pure `.ax` + Assembly Repository (0 `.c` / `.h` Files)**:
  Removed all remaining C runtime sources (`runtime/`) and all 8 legacy C FFI packages (`packages/{https,osio,postgres,proc,reactor_tls,redis,sqlite,temporal}`), keeping pure-Axiom `packages/reactor` and `packages/example`. Added `--rt-obj-arm64`, `--rt-obj-x86_64`, and `--rt-asm-linux-arm64` to self-compile `bootstrap/boot_rt.ax` directly into a standalone runtime object (`boot_rt.o`, ~91 KB). Upgraded `boot_rt.ax` with a segregated power-of-2 free-list allocator + large-block `munmap`, real `arena` slab reclamation, zero-copy `StrBuf`/`TCP` borrows, `kqueue(EVFILT_SIGNAL)` (Darwin) / `signalfd4` (Linux) graceful `SIGTERM` shutdown (`resp.sh` holds flat `7296 → 7296 KiB` RSS across 240,000 commands), pure-Axiom `JsonDoc`, `CancelScope`, and background-forking `HttpRouter` (`RawMem.call2`). All 64/64 test suites (including 9,514 ownership cases) and standalone packaging run 100% on pure-Axiom `boot_rt.o`.
- **Compiler Optimization v3 (`boot_arm64_asm.ax`, `boot_arm64_obj.ax`, `boot_x86_64_asm.ax`, `boot_x86_64_obj.ax`, `boot_mir.ax`, `std_crypto.ax`)**:
  Added ARM64 branchless `csel` lowering for pure single-variable `if/else` statements and scalar `if` expressions, single-instruction `tst r, #1`, `while`-loop inversion (eliminating unconditional backedges), loop-invariant `Vec.data` pointer hoisting into `x15` (LICM), MIR general interval upper-bound BCE + bounded monotonic loop-counter overflow elision (`sieve_2m` `BCE/OVF 3/6`, `collatz_2m` `1.33×` Clang `-O3`, `qsort_200k` `1.27×`, `vecsum_neon_40m` `1.24×`, X25519 `0.88 ms/op` / >1,140 ops/sec), and x86_64 2-way unrolled 256-bit SSE2 `_ax_sse2_sum_u64` (`pxor`/`movdqu`/`paddq`/`psrldq`/`movq`).
- **Full Windows x86_64 PE32+ Pure-Axiom Runtime (`--exe-win-x86_64`) & Pure-Axiom Linear Typestate TLS 1.3 (`stdlib/std_tls13.ax`)**:
  Wired a Microsoft x64 ABI `KERNEL32.dll` syscall dispatcher (`VirtualAlloc`, `VirtualFree`, `GetStdHandle`, `WriteFile`, `ExitProcess`) into `boot_x86_64_asm.ax` + `boot_x86_64_obj.ax` so zero-`cc` Windows `.exe` binaries run full `Vec`/`StrBuf`/`Map`/`Console.print`/`std_crypto`/`std_tls13` with zero Linux `syscall` instructions. Added `stdlib/std_tls13.ax` implementing RFC 8446 `TLS_CHACHA20_POLY1305_SHA256` with X25519, verified against RFC 8448 Section 3 key-schedule vectors, enforcing `ClientHello -> Handshake -> Established -> Closed` linear typestate transitions at compile time (rejecting pre-handshake leaks, AEAD nonce reuse, and unclosed sessions).
- **AI One-Shot Self-Healing Loop (`axiom heal` + 19th MCP Tool `axiom_heal` + 14/14 AI Benchmark) & 5-Platform CI**:
  Added `./axiom heal <file> [--write] [--json]` and 19th MCP tool `axiom_heal` combining syntax repair, formal verification, automatic counterexample shrinking, and contract inference in a single call. Expanded `benchmarks/run_ai_bench.py` to 14/14 tasks (100% passing in `PATH="/nonexistent"`). Upgraded `.github/workflows/ci.yml` to a 5-platform verification matrix (`ubuntu-latest` x86_64, `ubuntu-24.04-arm` aarch64, `macos-latest` arm64, live Node.js WASI execution, and native `windows-latest` PE32+ TLS 1.3 execution) with an enforced zero-`.c`/`.h` CI guard.

## Previous Unreleased — Peak Native Codegen, Modern Pure-Axiom Crypto & Crash-Safe Fsync WAL, SMT v3 (Arrays & Quantifiers), Windows PE32+ & WASI Preview 1

- **Peak Native Codegen Optimizations (`boot_arm64_asm.ax`, `boot_arm64_obj.ax`, `boot_x86_64_asm.ax`, `boot_mir.ax`)**:
  Added inline zero-call `Vec.push` / `Vec<u8>.push` fast paths (`len < cap`), ARM64 direct-`dst` ALU emission, single-instruction ARM64 `tbz`/`tbnz` bit-test branches, 1-cycle shifted-register wrapping multiply (`x *% 3/5/9` → `add dst, l, l, lsl #1/2/3`), zero-store `strb wzr`/`str xzr`, 2-way unrolled 256-bit ARM64 NEON `_ax_neon_sum_u64`, x86_64 inline `Vec.push` & `x *% 3/5/9`, and 48-bit physical `Vec`/`Table` length bounds in `boot_mir.ax` (eliding inner-loop `m += p` overflow checks in Sieve). Cuts `sieve_2m` from 13.60 ms → ~10.0 ms (1.6× vs Clang `-O3`), `collatz_2m` from 322 ms → ~284 ms (1.47×), and `vecsum_neon_40m` from 40.4 ms → ~32.1 ms (1.26×).
- **Pure-Axiom Outbound TCP/HTTP Client, Fsync WAL, `Net.sim_*`, and Cooperative `Channel`/`spawn` (`boot_rt.ax`, `boot_subset.ax`)**:
  Added cross-platform `open(O_APPEND|O_CREAT)`, `fsync`, and `connect` syscalls (Darwin ARM64, Linux x86_64, Linux ARM64) plus `Io.append_file_sync`, `Net.http_get`, `Net.http_post`, `Net.tcp_connect/send/recv/close`, `Net.sim_*`, and pure-Axiom FIFO `Channel` + cooperative `spawn`/`Task.join_all` (via `RawMem.call1`). Pure-Axiom clients, servers, fsync WALs, and `Channel`/`spawn` pipelines now compile and execute in `PATH="/nonexistent"`.
- **RFC-Verified Modern Pure-Axiom Cryptography (`stdlib/std_crypto.ax`) & Crash-Safe Disk WAL (`examples/axiom_kv_http/main.ax`)**:
  Added RFC 5869 HKDF-SHA256, RFC 8439 ChaCha20, Poly1305 (exact 5×26-bit limb arithmetic), ChaCha20-Poly1305 AEAD (`aead_seal`/`aead_open` with constant-time tag verification), RFC 7748 X25519 Curve25519 Diffie-Hellman (16×16-bit constant-time Montgomery ladder), and `hex_encode`/`hex_decode` — all verified bit-for-bit against official IETF RFC test vectors in `PATH="/nonexistent"`. Upgraded `examples/axiom_kv_http/main.ax` to persist CRC-32C + chained SHA-256 WAL records with `Io.append_file_sync`, replay & verify WAL integrity on crash-restart (refusing corrupted/tampered logs with exit 2), and handle RFC 9112 `Connection: close`.
- **Built-in Pure-Axiom SMT Solver v3 (`bootstrap/boot_smt.ax`) & Parallel Fast Test Driver (`bootstrap/run-fast-tests.sh`)**:
  Extended `boot_smt.ax` with McCarthy Array Read-Over-Write (`select`/`store`) + `Vec` (`mkvec`/`vlen`/`vdata`) + ground index congruence, sound `mod 2^64` bounds/congruence reasoning, and exact finite-range bounded quantifier unrolling (`forall`/`exists` over constant ranges `<= 16`), proving `Vec` ROW/non-interference/congruence and bounded `Range.all`/`Range.any` contracts 100% zero-Z3 in `PATH="/nonexistent"`. Added `bootstrap/run-fast-tests.sh` (`make test-fast`), running all 64 suites (including 9,514 ownership cases) in ~28s across CPU cores.
- **Direct Windows x86_64 PE32+ (`.exe`) & Expanded Wasm32 + WASI Preview 1 (`--exe-win-x86_64`, `--wasi`)**:
  Added direct Windows x86_64 PE32+ (`0x020B`, `IMAGE_FILE_MACHINE_AMD64`, `IMAGE_SUBSYSTEM_WINDOWS_CUI`, `NX_COMPAT`, `KERNEL32.dll` Import Directory/IAT for `ExitProcess`, `GetStdHandle`, `WriteFile`, `VirtualAlloc`, Microsoft x64 ABI entry `ax_win_start`) in `boot_x86_64_asm.ax` + `boot_x86_64_obj.ax`. Expanded `bootstrap/boot_wasm.ax` with wrapping/bitwise ops, signed `i64`, unary `-`, `break`/`continue`, `for` loops, and standalone WASI Preview 1 (`--wasi`: `wasi_snapshot_preview1.fd_write`, exported `memory` & `_start`), verified live on Node.js WASI and `llvm-objdump`. Expanded `benchmarks/run_ai_bench.py` to 12/12 zero-`cc` tasks.

## Previous Unreleased Milestones — Flat-Table SSA MIR + Proof-Guided BCE, Linear-Scan Regalloc, ARM64 NEON, Linux ARM64 ELF64, Pure-Axiom POSIX TCP & Crypto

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
  sample inputs to test the proof itself.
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
- No AI model had been measured writing Axiom in 0.1.0 (superseded by
  [benchmarks/run_ai_bench.py](benchmarks/run_ai_bench.py) and
  [benchmarks/run_llm_eval.py](benchmarks/run_llm_eval.py)).

### Earlier version numbers

The numbers 1.0 to 3.2 marked development snapshots. Their tags were removed
and they are not supported. To move a program from a snapshot, run
`axiom fix program.ax --syntax --write`. It replaces old spellings and
proves nothing, so run `axiom check` afterwards.
