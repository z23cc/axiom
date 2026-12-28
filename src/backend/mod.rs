//! Multi-target compilation backends: Ultra-fast direct ARM64 Mach-O (`--fast`), LLVM 23 native ARM64/SoA/Metal GPU, MSL compiler, WebAssembly 1.0, and multi-tier splitter.
pub mod codegen_arm64;
pub mod codegen_llvm;
pub mod codegen_metal;
pub mod codegen_wasm;
pub mod codegen_x86_64;
pub mod tier_split;
