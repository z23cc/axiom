//! Multi-target compilation backends: Ultra-fast direct ARM64 Mach-O (`--fast`) & Linux x86_64 ELF64, shared Linear-Scan register allocator (`regalloc`), in-process Zero-LLVM JIT runtime bridge (`jit_rt`), LLVM native SoA/Metal GPU, MSL compiler, WebAssembly 1.0, and multi-tier splitter.
pub mod codegen_arm64;
pub mod codegen_llvm;
pub mod codegen_metal;
pub mod codegen_ssa_arm64;
pub mod codegen_ssa_x86_64;
pub mod codegen_wasm;
pub mod codegen_x86_64;
pub mod inc_jit;
pub mod jit_rt;
pub mod regalloc;
pub mod tier_split;
