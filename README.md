# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

> **Human writes the Axioms (Intent, Boundaries, Policies). AI writes the Implementation. The Compiler Proves, Repairs, Splits & Accelerates the Rest.**

**Axiom** is an **AI-native, proof-carrying, zero-cost effect, fixed-point self-hosting, multi-target programming language** (v1.0) designed to eliminate the structural bottlenecks of text-based systems and full-stack programming. Zero external Rust crate dependencies — built on pure Rust stdlib + native Z3, LLVM/Clang, Apple Metal 3 (`simdgroup_float8x8`), WebAssembly 1.0, direct optimizing ARM64 Mach-O emission, native LSP/MCP, and `libsqlite3`.

See [docs/DESIGN.md](docs/DESIGN.md) for the complete architecture manifesto.

---

## Core Capabilities

- **Zero-Cost Static Algebraic Effects (`effect` / `handle`) — Surpassing Blood at `0 ns` Overhead**: Define custom `effect` interfaces and handle them exhaustively via `handle expr with Eff { ... }`. Tier 0 enforces exhaustiveness and effect discharge; `src/opt/mono.rs` statically monomorphizes and inlines handlers at compile time with **zero runtime dispatch or continuation frames**.
- **Full General-Purpose Expressiveness (`fn<T>`, `enum` + Exhaustive `match`, `f64`, Bitwise `& | ^ << >>`, `test`)**: Compile-time monomorphized generic functions, non-linear copyable `enum` sum types with exhaustiveness checking, IEEE-754 `f64` floats, bitwise operators, and first-class `test "..." { assert_eq(...); }` blocks (`axiom test`).
- **Apple Silicon Metal 3 Hardware Matrix Engine (`simdgroup_float8x8` GEMM) + Custom `@gpu fn`**: `Gpu.matmul_f32(1024)` dispatches tiled `simdgroup_multiply_accumulate` tensor instructions on Apple Silicon GPU (**`1.78 ms`** for `1024×1024` = **1.21 TFLOPS** end-to-end incl. 16-thread readback), alongside custom `@gpu fn` MSL shaders (10M rows in `1.55 ms`, >103 GB/s).
- **True Fixed-Point Self-Hosting Compiler with Built-in Z3, Multi-File Modules & Optimizing Direct Wasm/ARM64 Codegen (`bootstrap/axiomc_self.ax`, `axiom bootstrap`)**: A complete self-hosting Axiom compiler (3,900+ LOC, 85 functions, 19 zero-lifetime SoA columnar tables) written **100% in Axiom itself**!
  - **Built-in Interprocedural Z3 Formal Verifier**: `axiomc_stage2` parses `requires`/`ensures` contracts into SMT-LIB2, calls Z3 directly, **proves its own 4 lexer contracts (`4/4 PROVEN`) during self-compilation**, proves cross-file contracts, and rejects violated contracts with exit code 5.
  - **Built-in Multi-File Module Loader (`import <mod>;`)**: Deduplicated BFS resolution of diamond multi-file workspaces (`examples/bootstrap_multifile/`).
  - **Direct WebAssembly 1.0 Binary Backend (`--wasm`)**: Compiles `.ax` directly to standalone `.wasm` binaries (205 bytes for `bootstrap_target.ax`) in **`2.91 ms`** with **ZERO LLVM / ZERO `clang`**.
  - **Optimizing Direct Apple Silicon ARM64 Mach-O Backend (`--arm64`)**: Hardware register allocation (`X19..X26`), zero-stack immediate/register fast paths, compile-time constant folding, and **O(1)-stack Tail-Call Elimination (TCO)**, emitting signed Mach-O 64-bit binaries with embedded SHA-256 `LC_CODE_SIGNATURE` in **`3.52 ms`** (**10× faster runtime** than stack-machine baseline, `fib(35) + 10M loop` in **`38.26 ms`**, ZERO LLVM / ZERO `clang` / ZERO `ld` / ZERO `codesign`!).
  - **Fixed-Point Convergence (`--llvm`)**: Stage-0 (Rust) → `axiomc_stage1` → `stage2.ll` → `axiomc_stage2` → `stage3.ll` where **`SHA-256(stage2.ll) == SHA-256(stage3.ll)`** (552,992 bytes **100% bit-for-bit identical**!).
- **Self-Verifying E-Graph Optimizer + Bitwise Strength Reduction + GPU Kernel Fusion (`src/opt/egraph.rs`)**: Algebraic factoring, power-of-2 bitwise strength reduction (`* 8` → `<< 3`, `/ 4` → `>> 2`, `% 16` → `& 15`), and multi-stage GPU pipeline fusion (`add_all` + `map_gpu` + `sum` → single-pass `map_reduce_sum_gpu`), where **every rewrite is mathematically verified via Z3 Translation Validation**.
- **Native IDE Language Server (`axiom lsp`) + MCP (`axiom mcp`) + Web Studio (`axiom studio`)**: Zero-dependency JSON-RPC 2.0 LSP bringing live Tier 0 + Z3 counterexample diagnostics, inline **`✓ Z3 Proven` CodeLens**, CSG Hover, and **1-click Axiom Auto-Fix CodeActions** into VS Code, Cursor, Neovim, and Zed.
- **Zero-Lifetime Memory & Security Safety (Tier 0)**: Mutable Value Semantics (`x: T`, `mut x: T`, `take x: T`), compile-time aliasing rejection, affine/linear `typestate` state machines (preventing double-spend), explicit typed effects (`uses`/`fails`), static Information-Flow Security (`Secret<owner, T>`, `Tainted<T>`, `audit declassify`), and `@server`/`@client` tier boundary verification.
- **Modular Interprocedural & Inductive Loop Z3 Proofs (Tier 1)**: Path-sensitive symbolic execution + SMT Array theory for `table` columns + **Hoare Inductive Loop Invariants** (`while cond invariant { ... }`). Automatically proves `u64` overflow/underflow safety, call-site preconditions, loops for all inputs, and `requires`/`ensures` postconditions (`old(...)`), returning structured minimal counterexamples on failure.
- **Self-Verifying E-Graph Optimizer + GPU Kernel Fusion (`src/opt/egraph.rs`)**: Globally optimal algebraic simplification and multi-stage GPU pipeline fusion (`add_all` + `map_gpu` + `sum` → single-pass zero-copy `map_reduce_sum_gpu`), where **every rewrite is mathematically verified via Z3 Translation Validation** to eliminate compiler miscompilations.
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
├── verify/                    # Tier 0 static safety checker, Tier 1 Z3 SMT verifier (incl. inductive loops), CSG, incremental cache
├── opt/                       # E-Graph equality saturation optimizer & SoA/Metal GPU kernel fusion pass
├── backend/                   # LLVM native SoA backend, `@gpu fn` -> Metal MSL compiler, Wasm 1.0 emitter, multi-tier splitter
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
| **AI Transactional Closed-Loop (`axiom patch`)** | Buggy patch rolled back by Z3 → fixed patch proven in **2 rounds / 20 ms** (`axioms_preserved: true`) |
| **CSG Context Token Compression (`axiom slice`)** | 32-fn codebase `~1606` → `~176` tokens (**9.1× compression, 89% saved**) |
| **Incremental Early Cutoff (`--incremental`)** | Cold `423 ms` (32 Z3 runs) → callee body-only edit **`12.3 ms`** (1 Z3 run, **34.5× faster**) → warm **`0.24 ms`** (**1756× faster**) |
| **Native LLVM `-O3` SoA (1,000,000 rows)** | Compile `123 ms`, exec `223.8 ms` (**270× faster/row** vs interpreter, proof-elided `nuw`) |
| **Apple M5 Max Metal GPU + SIMD (10M rows, cold start)** | Compile `150 ms`, cold total **`311.6 ms`** (incl. process spawn + 80MB alloc + online MSL compile) |
| **E-Graph Fused 3-Stage Pipeline + `map_reduce_sum` (10M rows, warm GPU)** | 4 ops fused into **1 single Metal GPU pass**: **`2.44 ms`** (`0.244 ns/row`, **246,000×** faster than interpreter!) |
| **Custom Z3-Proven `@gpu fn` → Metal Shader (10M rows, warm GPU)** | `risk_boost` compiled to MSL on Apple M5 Max: **`1.55 ms`** (`0.155 ns/row`, **>103 GB/s**, **387,000×** vs interpreter!) |
| **Apple M5 Max Metal 3 `simdgroup_float8x8` GEMM (`1024×1024`)** | `2.15 GFLOP` hardware tensor matmul + 16-thread readback in **`1.78 ms`** (**1.21 TFLOPS** end-to-end!) |
| **Fixed-Point Self-Hosting Compiler (`axiom bootstrap`)** | `stage2.ll == stage3.ll` **100% bit-for-bit identical** (553 KB IR, self-proves 4/4 Z3 contracts!) |
| **Stage-2 Direct Binary Codegen (ZERO LLVM/Clang!)** | Wasm 1.0: **`2.91 ms`** (205 B) \| RegAlloc+TCO ARM64 Mach-O: **`3.52 ms`** compile, **`38.26 ms`** exec (`fib(35)+10M loop`, **10×** speedup!) |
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
# Run all 32 end-to-end tests + unit tests (zero-cost effects, generics, enum, Metal GEMM, LSP, fixed-point bootstrap!)
cargo test -- --nocapture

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
