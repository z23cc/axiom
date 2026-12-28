//! Multi-target compilation backends: LLVM 23 native ARM64/SoA/Metal GPU, MSL compiler, WebAssembly 1.0, and multi-tier splitter.
pub mod codegen_llvm;
pub mod codegen_metal;
pub mod codegen_wasm;
pub mod tier_split;
