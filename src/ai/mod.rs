//! AI-native toolchain: Agent Compiler Protocol (ACP/MCP), native IDE LSP, performance oracle & parallel tournament, transactional AST patching, auto-fix synthesizer, and Web Studio.
pub mod acp;
pub mod autofix;
pub mod bindgen;
pub mod cert;
pub mod debug_map;
pub mod diff_fuzz;
pub mod fuzzer;
pub mod infer_specs;
pub mod lsp;
pub mod mem_profile;
pub mod migrate;
pub mod oracle;
pub mod patch;
pub mod ship;
pub mod studio;
pub mod superopt;
pub mod synth;
