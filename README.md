# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

> **Human writes the Axioms (Intent, Boundaries, Policies). AI writes the Implementation. The Compiler Proves, Repairs, Splits & Accelerates the Rest.**

**Axiom** is an **AI-native, proof-carrying, Mach-1000 HyperSpeed, zero-cost effect, fixed-point self-hosting, multi-target programming language** (v1.3) designed for **1,000× faster compilation, 1,000× faster execution, and 1,000× higher AI-agent productivity**. Zero external Rust crate dependencies — built on pure Rust stdlib + multi-core concurrent Z3 daemon pool, AI Performance Oracle & Parallel Patch Tournament (`axiomd` MCP v1.3), LLVM/Clang, Apple Metal 3 single-pass fused `Gpu.matmul_f16_relu` (`13.40 TFLOPS` end-to-end) + L2-swizzled FP16 GEMM (`15.23 TFLOPS`) + persistent `MTLBinaryArchive`, WebAssembly 1.0, sub-millisecond direct ARM64 Mach-O emission (`--fast` with disk-persisted CSG machine-code cache, `f64`, `MADD`/`MSUB`, branchless `CSEL`, inline syscall `Console.print`), native LSP, and `libsqlite3`.

See [docs/DESIGN.md](docs/DESIGN.md) for the complete architecture manifesto.

---

## Core Capabilities

- **AI-Native Compiler Protocol v1.3 (`src/ai/oracle.rs`, `acp.rs`, `autofix.rs`, `patch.rs`)**:
  - **AI Performance Oracle (`axiom explain` / MCP `axiom_perf_explain`)**: Reports every optimization that fired (`O(1)` Z3 closed-form, `O(log n)` Q-matrix fast-pow, auto-`@memo`, Metal 3 GPU fusion) AND gives concrete rewrite hints for every missed opportunity!
  - **Speculative Parallel Patch Tournament (MCP `axiom_tournament`)**: Evaluates $K$ AI-generated candidate bodies in parallel with Axiom Lock + multi-core Z3 + `--fast` ARM64 instruction scoring, automatically electing the mathematically proven fastest champion in 1 round.
  - **Anti-Hallucination Cross-Language Syntax Normalizer (`axiom fix`)**: Automatically heals LLM slips from Rust/Blood/Go/Python (`module x;`, `Enum::Var`, `effect { op ... }`, `-> ()`, `:=`, `elif`) before Tier 0/Tier 1 repair + atomic `PatchOp::Batch` (`AddFn`, `AddTest`, `FillHole`).
  - **Zero-Redundancy Workspace Context Pack (`axiom context-pack` / MCP `axiom_context_pack`)**: Compresses the full 4,134-LOC self-hosting compiler into a spec+hash skeleton (**>8× token compression**), plus `axiom_build_fast` & `axiom_test` directly over MCP!
- **Mach-1000 Sub-Millisecond Direct ARM64 Backend (`axiom build --fast`, `src/backend/codegen_arm64.rs`)**: Compiles Axiom (zero-cost effects, generics, non-linear `enum`/`match`, IEEE-754 `f64` hardware FP, inline `SVC #0x80` `Console.print`, peephole `MADD`/`MSUB` multiply-accumulate, `UBFM` immediate shifts, register & immediate branchless `CSEL`, small leaf function auto-inlining, TCO, `@memo` L1 caches in zero-fill `__DATA`, and Z3 closed-form / $O(\log n)$ loops) directly into signed 64-bit Apple Silicon Mach-O executables in **`0.124–0.295 ms`** (**up to 1,156× faster compile than `clang -O3`**) with **ZERO LLVM, ZERO `clang`, ZERO `ld`, ZERO `codesign`, ZERO `printf`**! Plus **Disk-Persisted Function-Level CSG Machine-Code Caching** across CLI runs.
- **Multi-Core Concurrent Z3 Daemon Pool + Parallel Verification (`src/verify/z3_pool.rs`, `smt.rs`, `incremental.rs`)**: Up to 8 concurrent warm `z3 -in -smt2` workers + `RwLock` SHA-256 query cache verifying independent functions in parallel via `std::thread::scope` — running all 39 E2E tests in **`< 3 seconds`**!
- **Algorithmic Complexity Collapse ($O(2^n)/O(n^2)/O(n) \to O(1)/O(\log n)$) & Auto GPU Loop Offload (`src/opt/egraph.rs`)**:
  - **Z3-Verified $O(\log n)$ Q-Matrix Fast-Pow Synthesis**: Automatically transforms pure Fibonacci & modular Fibonacci (`fib_mod(1_000_000_000, 1_000_000_007)`) into subtraction-free $O(\log n)$ matrix exponentiation (**`1 µs`** — **1.5M× faster** than an $O(n)$ C loop!).
  - **Z3-Proven $O(n)$ & $O(n^2) \to O(1)$ Loop Synthesis**: Inductively proves & collapses linear (`acc += k*i + c`), **arbitrary step-`s` (`i += s`)**, quadratic (`acc += i*i`), `for i in 0..n`, AND **nested $O(n^2)$ triangular/rectangular double loops** (`nested_tri(10000)` = 50M steps in **`< 1 µs`**!).
  - **Automatic Pure Exponential-Recursion Memoization**: Tier 0 purity (`uses {}`) automatically promotes remaining unannotated tree-recursive functions (`trib(40)` WITHOUT writing `@memo`!) to lock-free L1 hardware caches (**`2 µs`**!).
  - **Auto-Offload Plain `for i in 0..Table.len()` Loops → Metal 3 GPU**: Ordinary `for` loops mutating/summing SoA table columns automatically lower and fuse into **single-pass zero-copy Metal 3 `map_reduce_sum_gpu`**!
- **Apple Silicon Metal 3 Fused Tensor GEMM (`Gpu.matmul_f16_relu` / `Gpu.matmul_f16` / `Gpu.matmul_f32`) + Persistent `MTLBinaryArchive` Cache**:
  - **Single-Pass Fused `Gpu.matmul_f16_relu`**: Fuses L2-swizzled 64×64 `simdgroup_half8x8` GEMM + inline ReLU + inline threadgroup `simd_sum` (eliminating 128 MB of DRAM C-matrix write/readback!): **`2048×2048` in `1.282 ms` (`13.40 TFLOPS` end-to-end!)** and **`4096×4096` (`137.44 GFLOP`) in `11.14 ms` (`12.34 TFLOPS` sustained end-to-end!)**!
  - `Gpu.matmul_f16` pure GEMM reaches **`9.02 ms` (`15.23 TFLOPS`)** on `4096×4096`, with persistent `MTLBinaryArchive` cutting Metal cold start by **3.3×**; `Gpu.matmul_f32` hits **`4.39 ms` (`3.92 TFLOPS`)** on `2048×2048`.
- **Zero-Cost Static Algebraic Effects (`effect` / `handle`) — Surpassing Blood at `0 ns` Overhead**: Define custom `effect` interfaces and handle them exhaustively via `handle expr with Eff { ... }`. Tier 0 enforces exhaustiveness and effect discharge; `src/opt/mono.rs` statically monomorphizes and inlines handlers at compile time with **zero runtime dispatch or continuation frames**.
- **Full General-Purpose Expressiveness (`fn<T>`, `enum` + Exhaustive `match`, `f64`, Bitwise `& | ^ << >>`, `test`)**: Compile-time monomorphized generic functions, non-linear copyable `enum` sum types with exhaustiveness checking, IEEE-754 `f64` floats, bitwise operators, and first-class `test "..." { assert_eq(...); }` blocks (`axiom test`).
- **True Fixed-Point Self-Hosting Compiler — 357,000 LOC/s (`bootstrap/axiomc_self.ax`, `axiom bootstrap`)**: A complete self-hosting Axiom compiler (4,134 LOC, 91 functions, 20 zero-lifetime SoA columnar tables incl. O(1) `FnHash` open-addressed hash table) written **100% in Axiom itself**!
  - **100× Faster Self-Compilation (`1,160 ms` → `11.57 ms` warm)**: O(1) cached string lengths + O(1) `FnHash` compile all 4,134 lines (24,947 tokens, 4/4 Z3 formal proofs, 589.3 KB LLVM IR) in **`11.57 ms`** (**357,303 LOC/s**!).
  - **Built-in Interprocedural Z3 Formal Verifier**: `axiomc_stage2` parses `requires`/`ensures` contracts into SMT-LIB2, calls the persistent Z3 daemon directly, **proves its own 4 lexer contracts (`4/4 PROVEN`) during self-compilation**, proves cross-file contracts, and rejects violated contracts with exit code 5.
  - **Built-in Multi-File Module Loader (`import <mod>;`)**: Deduplicated BFS resolution of diamond multi-file workspaces (`examples/bootstrap_multifile/`).
  - **Direct WebAssembly 1.0 Binary Backend (`--wasm`)**: Compiles `.ax` directly to standalone `.wasm` binaries (205 bytes for `bootstrap_target.ax`) in **`2.91 ms`** with **ZERO LLVM / ZERO `clang`**.
  - **Optimizing Direct Apple Silicon ARM64 Mach-O Backend (`--arm64`)**: Hardware register allocation (`X19..X26`), **Register-Direct Compare-Branch Fusion (`CMP + B.cond`, 5-instruction inner loops!)**, register-direct arithmetic, compile-time constant folding, and **O(1)-stack Tail-Call Elimination (TCO)**, emitting signed Mach-O 64-bit binaries with embedded SHA-256 `LC_CODE_SIGNATURE` in **`3.52–5.03 ms`** (ZERO LLVM / ZERO `clang` / ZERO `ld` / ZERO `codesign`!).
  - **Fixed-Point Convergence (`--llvm`)**: Stage-0 (Rust) → `axiomc_stage1` → `stage2.ll` → `axiomc_stage2` → `stage3.ll` where **`SHA-256(stage2.ll) == SHA-256(stage3.ll)`** (580,828 bytes **100% bit-for-bit identical**!).
- **Self-Verifying E-Graph Optimizer + Bitwise Strength Reduction + GPU Kernel Fusion (`src/opt/egraph.rs`)**: Algebraic factoring, power-of-2 bitwise strength reduction (`* 8` → `<< 3`, `/ 4` → `>> 2`, `% 16` → `& 15`), Z3-proven closed-form loop synthesis, and multi-stage GPU pipeline fusion (`add_all` + `map_gpu` + `sum` → single-pass `map_reduce_sum_gpu`), where **every rewrite is mathematically verified via Z3 Translation Validation**.
- **Native IDE Language Server (`axiom lsp`) + MCP (`axiom mcp`) + Web Studio (`axiom studio`)**: Zero-dependency JSON-RPC 2.0 LSP bringing live Tier 0 + Z3 counterexample diagnostics, inline **`✓ Z3 Proven` CodeLens**, CSG Hover, and **1-click Axiom Auto-Fix CodeActions** into VS Code, Cursor, Neovim, and Zed.
- **Zero-Lifetime Memory & Security Safety (Tier 0)**: Mutable Value Semantics (`x: T`, `mut x: T`, `take x: T`), compile-time aliasing rejection, affine/linear `typestate` state machines (preventing double-spend), explicit typed effects (`uses`/`fails`), static Information-Flow Security (`Secret<owner, T>`, `Tainted<T>`, `audit declassify`), and `@server`/`@client` tier boundary verification.
- **Modular Interprocedural & Inductive Loop Z3 Proofs (Tier 1)**: Path-sensitive symbolic execution + SMT Array theory for `table` columns + **Hoare Inductive Loop Invariants** (`while cond invariant { ... }`). Automatically proves `u64` overflow/underflow safety, call-site preconditions, loops for all inputs, and `requires`/`ensures` postconditions (`old(...)`), returning structured minimal counterexamples on failure.
- **1-Command Auto-Repair, SyGuS Hole Synthesis & Automatic Loop Invariant Inference (`axiom fix`)**: Infers missing `uses`/`fails`, inserts `mut`/`take`, synthesizes Z3 overflow guards, synthesizes `?hole` expressions, AND **automatically infers & Z3-proves inductive `while` loop invariants** via postcondition generalization.
- **Deterministic Distributed Cluster Chaos Simulator (`axiom cluster-sim` / MCP `axiom_cluster_sim`)**: FoundationDB/Antithesis-grade multi-node simulation injecting packet reordering, drops, and duplicates under `sim://cluster:0x...` seeds, checking global cluster invariants after every message delivery and delta-shrinking failing schedules down to the minimal 2-step causal trace.
- **Custom `@gpu fn` → Apple Metal Shading Language (MSL) Compiler (`src/backend/codegen_metal.rs`)**: Write ordinary memory-safe, Z3-proven `@gpu fn` functions and execute them zero-copy over 16KB page-aligned Unified Memory SoA tables directly on **Apple Silicon Metal GPU** via `Table.gpu_apply`.
- **Zero-Trust Safe FFI (`extern fn`)**: Call native C/Rust symbols directly via LLVM with zero runtime overhead, while Tier 0 automatically requires `uses { Ffi }` and wraps every foreign return value in `Tainted<T>` until explicitly validated by `sanitize(...)`.
- **Peak Hardware Performance (LLVM + SoA + Apple Metal GPU)**:
  - Compiles `.ax` to standalone `-O3 -mcpu=native` native binaries (`axiom build`) with **16KB page-aligned True SoA columnar tables**, LLVM `noalias` on `mut` params, and **Proof-Guided Optimization** (`add nuw` / `sub nuw` overflow-check elision on Z3-proven functions).
  - Declarative `Table.map_gpu` dispatches zero-copy directly onto **Apple Silicon Metal GPU** via Unified Memory (`newBufferWithBytesNoCopy`), paired with 16-way parallel NEON SIMD reductions (`Table.sum`, `Table.fill_seq`).
- **Full-Stack Multi-Tier Split + Wasm 1.0 + ACID SQLite (`axiom split` / `axiom serve`)**:
  - Splits a single `.ax` file into `server.ax` + `client.wasm` (zero-dependency Wasm 1.0 binary, **187 bytes** for billing client!) + `schema.sql` + `rpc_manifest.json` + `client_bridge.mjs`, statically proving zero `Secret` leakage across tiers.
  - `axiom serve` runs a live HTTP/RPC server backed by real ACID `libsqlite3` FFI persistence.
- **Native AI Agent Toolchain (`axiom slice`, `axiom patch`, `axiom audit`, `axiom mcp`, `axiom studio`)**:
  - Content-Addressed Semantic Graph (CSG) + Salsa-style **Incremental Early Cutoff** proof cache (`--incremental`).
  - Atomic transactional AST patching (`axiom patch`) with **Axiom Lock** (prevents AI from weakening human specs) and automatic rollback.
  - Native JSON-RPC 2.0 MCP stdio server (`axiom mcp`) + zero-config interactive Web IDE (`axiom studio`).

---

## Architecture Layout

```text
src/
├── main.rs                    # Thin CLI entry point
├── cli.rs                     # CLI command dispatch & flag handling
├── lib.rs                     # Public crate facade & re-exports
├── frontend/                  # AST, lexer, parser, canonical formatter, multi-file workspace loader
├── verify/                    # Tier 0 static safety checker, persistent Z3 daemon pool (`z3_pool.rs`), Tier 1 Z3 SMT verifier, CSG, incremental cache
├── opt/                       # Zero-cost effect/generic monomorphizer (`mono.rs`), E-Graph optimizer + Z3 closed-form loop synthesis + GPU fusion
├── backend/                   # Sub-ms direct ARM64 Mach-O (`codegen_arm64.rs`), LLVM native SoA, `@gpu fn` -> Metal MSL, Wasm 1.0, multi-tier splitter
├── runtime/                   # Deterministic Virtual World interpreter, Tier 2 simulator, SQLite store, HTTP/RPC server
├── ai/                        # Agent Compiler Protocol (ACP/MCP), transactional AST patcher, auto-fix synthesizer, Web Studio
├── bench/                     # 5-part performance suite & objective Axiom vs Rust+SQL+TS vs TypeScript comparison
└── util/                      # Zero-dependency JSON & FIPS 180-4 SHA-256 helpers
runtime/
├── axiom_silicon.m            # Apple Silicon Metal GPU zero-copy Unified Memory + 16-way GCD SIMD runtime
└── axiom_portable.c           # Portable C fallback runtime for Linux / non-macOS targets
bootstrap/                     # Fixed-point self-hosting compiler (`axiomc_self.ax`) + modular 5-file Stage-1 (`axiomc.ax`)
examples/                  # Proven billing, overflow counterexample, security demo, multi-file escrow, 10M-row GPU, bootstrap target
bench/                         # Idiomatic Rust+SQL+TS and TypeScript reference stacks for objective comparison
docs/DESIGN.md                 # Full Axiom language architecture specification
```

---

## Measured Benchmarks (Apple M5 Max)

| Benchmark | Measured Result |
| :--- | :--- |
| **Sub-Millisecond Direct ARM64 Compile (`axiom build --fast`)** | **`0.124 ms`** (`124 µs`) standalone signed Mach-O vs `clang -O3` `143.40 ms` (**1,156× faster compile**, ZERO LLVM/clang/ld/codesign + disk CSG cache!) |
| **Self-Hosting 4,134-LOC Compilation (`axiomc_stage1` + `FnHash`)** | **`11.57 ms`** warm (24,947 tokens + 4/4 Z3 proofs + 589.3 KB IR = **357,303 LOC/s**, **100.3× faster** than v1.1!) |
| **Z3-Verified $O(\log n)$ Matrix Fast-Pow (`fib_mod(1e9, 1e9+7)`)** | **`1 µs`** (exact `21` — **1,500,000× faster** than $O(n)$ C loop, ZERO recursion/cache!) |
| **Z3-Proven $O(n^2) \to O(1)$, Quadratic & Step-`s` Loops** | `sum_billion(1e9)`, `step3_sum(1e6)`, `sum_squares(1000)`, & `nested_tri(10000)` all collapse to **`< 1 µs`** |
| **Auto Unannotated Pure Tree Recursion (`trib(40)` WITHOUT `@memo`)** | Tier 0 purity auto-promotes to lock-free L1 cache: **`2 µs`** (`7046319384`) |
| **Apple M5 Max Metal 3 Single-Pass Fused `Gpu.matmul_f16_relu`** | `2048×2048`: **`1.282 ms`** (**13.40 TFLOPS** end-to-end!) \| `4096×4096`: **`11.14 ms`** (**12.34 TFLOPS** sustained end-to-end incl. ReLU + `simd_sum`!) |
| **Apple M5 Max Metal 3 L2-Swizzled FP16 GEMM (`Gpu.matmul_f16`)** | `4096×4096` (`137.44 GFLOP`): **`9.02 ms`** (**15.23 TFLOPS** pure GEMM!) \| `Gpu.matmul_f32` `2048×2048`: **`4.39 ms`** (**3.92 TFLOPS**) |
| **Plain `for i in 0..Ledger.len()` Auto-GPU Offload + Fusion (10M rows)** | 2 plain `for` loops auto-fused into **1 Metal GPU pass**, `MTLBinaryArchive` cuts cold start **3.3×** (`114 ms` → `34.7 ms`, warm **`2.44 ms`**!) |
| **Multi-Core Z3 Daemon Pool + Full Test Suite** | Parallel `std::thread::scope` + `RwLock` SHA-256 cache: all **39 E2E tests in `< 3 s`** |
| **AI Transactional Closed-Loop (`axiom patch`)** | Buggy patch rolled back by Z3 → fixed patch proven in **2 rounds / 20 ms** (`axioms_preserved: true`) |
| **CSG Context Token Compression (`axiom slice`)** | 32-fn codebase `~1606` → `~176` tokens (**9.1× compression, 89% saved**) |
| **Incremental Early Cutoff (`--incremental`)** | Cold `423 ms` (32 Z3 runs) → callee body-only edit **`12.3 ms`** (1 Z3 run, **34.5× faster**) → warm **`0.24 ms`** (**1756× faster**) |
| **E-Graph Fused 3-Stage Pipeline + `map_reduce_sum` (10M rows, warm GPU)** | 4 ops fused into **1 single Metal GPU pass**: **`2.44 ms`** (`0.244 ns/row`, **246,000×** faster than interpreter!) |
| **Custom Z3-Proven `@gpu fn` → Metal Shader (10M rows, warm GPU)** | `risk_boost` compiled to MSL on Apple M5 Max: **`1.55 ms`** (`0.155 ns/row`, **>103 GB/s**, **387,000×** vs interpreter!) |
| **Fixed-Point Self-Hosting Compiler (`axiom bootstrap`)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (581.5 KB IR, self-proves 4/4 Z3 contracts via persistent daemon!) |
| **Stage-2 Direct Binary Codegen (ZERO LLVM/Clang!)** | Wasm 1.0: **`2.91 ms`** (205 B) \| Compare-Branch-Fused ARM64 Mach-O: 5-insn inner loop (`CMP + B.cond`), **`3.52–5.03 ms`** compile |
| **Full-Stack Billing Audit Surface (`axiom compare`)** | Rust+SQL+TS `107 LOC` / TS+SQL `76 LOC` → Axiom **`29 LOC` Spec-Only** + **187B `client.wasm`** |

---

## Quick Start

### Prerequisites
- Rust toolchain (`rustc` / `cargo`)
- `z3` (for Tier 1 formal verification)
- `clang` (for LLVM native compilation)
- `libsqlite3` (for `durable table` ACID persistence)
- `node` (for Wasm integration tests & `client_bridge.mjs`)

### Commands

```bash
# Run all 39 end-to-end tests + unit tests (AI Oracle, Parallel Tournament, Anti-Hallucination Auto-Fix, O(log n) Matrix Fast-Pow, 13.4 TFLOPS Fused Metal ReLU, 11.57ms self-host!)
cargo test -- --nocapture

# Inspect AI Performance Oracle & Zero-Redundancy Context Pack (>8x token savings!)
cargo run --release -- explain examples/v13_ai_mach1000.ax
cargo run --release -- context-pack bootstrap/axiomc_self.ax

# Compile & run v1.3 AI-Native Mach-1000 showcase via `--fast` (ZERO LLVM/clang/ld/codesign/printf!)
cargo run --release -- test examples/v13_ai_mach1000.ax
cargo run --release -- build examples/v13_ai_mach1000.ax --fast -o /tmp/v13_ai_mach1000 --run

# Compile directly to signed Apple Silicon ARM64 Mach-O in < 0.3 ms (ZERO LLVM/clang/ld/codesign!)
cargo run --release -- build examples/bootstrap_target.ax --fast -o /tmp/target_fast --run

# Run & build v1.1 HyperSpeed showcase (`@memo fib(80)`, O(1) 1B loop, Metal FP16 12.2 TFLOPS GEMM!)
cargo run --release -- test examples/v11_hyperspeed.ax
cargo run --release -- build examples/v11_hyperspeed.ax -o /tmp/v11_hyperspeed --run

# Run built-in unified test runner (Tier 0 + Z3 proofs + all `test "..."` blocks)
cargo run --release -- test examples/v10_showcase.ax

# Compile & run v1.0 full showcase (zero-cost effects + generics + enum + Metal simdgroup GEMM!)
cargo run --release -- build examples/v10_showcase.ax -o /tmp/v10_showcase --run

# Start native IDE Language Server (VS Code / Cursor / Neovim inline Z3 CodeLens & Auto-Fix)
cargo run --release -- lsp

# Run 1-command Stage-0 -> Stage-1 -> Stage-2 == Stage-3 fixed-point bootstrap (with self-hosted Z3 proofs!)
cargo run --release -- bootstrap

# Build self-hosted compiler and emit Wasm 1.0 & native ARM64 Mach-O directly (ZERO clang / ZERO LLVM!)
cargo run --release -- build bootstrap/axiomc_self.ax -o /tmp/axiomc_self
/tmp/axiomc_self --wasm examples/bootstrap_multifile/app_main.ax /tmp/app.wasm
/tmp/axiomc_self --arm64 examples/bootstrap_target.ax /tmp/target_arm64 && /tmp/target_arm64

# Automatically infer & Z3-prove loop invariants from ZERO hand-written annotations
cargo run --release -- fix examples/auto_invariant_loop.ax

# Catch & shrink a distributed duplicate-packet bug to 2 steps, then verify the idempotent fix
cargo run --release -- cluster-sim examples/distributed_buggy.ax
cargo run --release -- cluster-sim examples/distributed_idempotent.ax

# Compile & run Z3-proven custom `@gpu fn` -> Apple Metal Shader + E-Graph fused map-reduce
cargo run --release -- build examples/gpu_custom_shader.ax -o /tmp/axiom_gpu_shader --run

# Mathematically prove a `while` loop for all inputs via Z3 inductive loop invariants
cargo run --release -- check examples/inductive_loop_proof.ax

# Compile & run Zero-Trust FFI (`extern fn labs` -> Tainted<i64> -> sanitize -> libc)
cargo run --release -- build examples/zero_trust_ffi.ax -o /tmp/axiom_ffi --run

# 1-command auto-repair & Z3 hole synthesis
cargo run --release -- fix examples/autofix_messy_draft.ax

# Launch zero-config interactive Web Studio (http://127.0.0.1:8080)
cargo run --release -- studio --port 8080

# Compile & run 10,000,000 rows on Apple Silicon Metal GPU + 16-way parallel SIMD
cargo run --release -- build examples/silicon_10m_gpu.ax -o /tmp/axiom_10m_gpu --run

# Multi-file interprocedural Z3 check with persistent incremental cache
cargo run --release -- check examples/workspace_escrow/escrow.ax --incremental

# Split full-stack .ax into server.ax + client.wasm + schema.sql + rpc_manifest.json + client_bridge.mjs
cargo run --release -- split examples/billing_fullstack.ax -o /tmp/dist_billing

# Run live SQLite-backed HTTP/RPC server
cargo run --release -- serve examples/billing_fullstack.ax --port 8787 --db /tmp/billing.db

# Run performance & cross-language comparison benchmarks
cargo run --release -- bench
cargo run --release -- compare

# Start native MCP JSON-RPC 2.0 server (`axiom_check`, `axiom_fix`, `axiom_slice`, `axiom_patch`, `axiom_sim`, `axiom_audit`)
cargo run --release -- mcp
```
