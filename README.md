# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

> **Human writes the Axioms (Intent, Boundaries, Policies). AI writes the Implementation. The Compiler Proves, Repairs, Splits & Accelerates the Rest.**

**Axiom** is an experimental **AI-native, proof-carrying, multi-target programming language** (v0.4) designed to eliminate the structural bottlenecks of text-based systems and full-stack programming. Zero external Rust crate dependencies — built on pure Rust stdlib + native Z3, LLVM/Clang, Apple Metal, WebAssembly 1.0, and `libsqlite3`.

See [docs/DESIGN.md](docs/DESIGN.md) for the complete architecture manifesto.

---

## Core Capabilities

- **Zero-Lifetime Memory & Security Safety (Tier 0)**: Mutable Value Semantics (`x: T`, `mut x: T`, `take x: T`), compile-time aliasing rejection, affine/linear `typestate` state machines (preventing double-spend), explicit typed effects (`uses`/`fails`), static Information-Flow Security (`Secret<owner, T>`, `Tainted<T>`, `audit declassify`), and `@server`/`@client` tier boundary verification.
- **Modular Interprocedural Z3 Formal Proofs (Tier 1)**: Path-sensitive symbolic execution + SMT Array theory for `table` columns. Automatically proves `u64` overflow/underflow safety, call-site preconditions, and `requires`/`ensures` postconditions (`old(...)`), returning structured minimal counterexamples & repair constraints on failure.
- **1-Command Auto-Repair & SyGuS Hole Synthesis (`axiom fix`)**: Automatically infers missing `uses`/`fails`, inserts missing `mut`/`take`, synthesizes Z3 overflow guards, and synthesizes `?hole` expressions until `✓ Proven (SMT_T1)`.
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
├── verify/                    # Tier 0 static safety checker, Tier 1 Z3 SMT verifier, CSG, incremental cache
├── backend/                   # LLVM native SoA/Metal GPU backend, Wasm 1.0 emitter, multi-tier splitter
├── runtime/                   # Deterministic Virtual World interpreter, Tier 2 simulator, SQLite store, HTTP/RPC server
├── ai/                        # Agent Compiler Protocol (ACP/MCP), transactional AST patcher, auto-fix synthesizer, Web Studio
├── bench/                     # 5-part performance suite & objective Axiom vs Rust+SQL+TS vs TypeScript comparison
└── util/                      # Zero-dependency JSON encoding helpers
runtime/
├── axiom_silicon.m            # Apple Silicon Metal GPU zero-copy Unified Memory + 16-way GCD SIMD runtime
└── axiom_portable.c           # Portable C fallback runtime for Linux / non-macOS targets
examples/                      # Proven billing, overflow counterexample, security demo, multi-file escrow, 10M-row GPU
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
| **Apple M5 Max Metal GPU + SIMD (10,000,000 rows)** | Compile `143 ms`, total wall-clock **`267.8 ms`** (`26.8 ns/row`, **2,254× faster/row** vs interpreter) |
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
# Run all 19 end-to-end tests
cargo test -- --nocapture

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
