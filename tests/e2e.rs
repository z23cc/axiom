use axiom::acp;
use axiom::autofix::auto_fix_source;
use axiom::bench;
use axiom::bindgen::bindgen_c_header;
use axiom::cert::{embed_proof_certificate, run_verify_loop, verify_proof_binary};
use axiom::cluster_sim::{simulate_cluster, ChaosConfig};
use axiom::codegen_arm64::{compile_to_arm64_fast, compile_to_arm64_jit_words, jit_run_arm64};
use axiom::codegen_llvm::{compile_to_native, emit_llvm_ir, link_llvm_ir_with_runtime};
use axiom::codegen_wasm::emit_wasm_module;
use axiom::codegen_x86_64::{compile_to_x86_64_fast, compile_to_x86_64_jit_bytes, jit_run_native};
use axiom::compare_bench;
use axiom::csg::SemanticGraph;
#[cfg(feature = "sqlite")]
use axiom::durable_sqlite::SqliteStore;
use axiom::egraph::{optimize_expr_egraph, optimize_module, verify_gpu_fusion_z3};
use axiom::fmt;
use axiom::fuzzer::fuzz_source;
use axiom::incremental::IncrementalDb;
use axiom::lsp::{handle_lsp_message, LspState};
use axiom::migrate::{migrate_to_axiom, verify_package_manifest};
use axiom::mono::specialize_module;
use axiom::oracle::{
    build_context_pack, build_workspace_context_pack, explain_module_perf, run_patch_tournament,
    trace_module_counterexamples,
};
use axiom::parser::parse_module;
use axiom::patch::{apply_transactional_patch, PatchOp};
use axiom::runtime::{Interpreter, Value};
#[cfg(feature = "sqlite")]
use axiom::server::start_server_background;
use axiom::sha256::sha256_hex;
use axiom::ship::{analyze_workspace_impact, ship_project};
use axiom::sim::simulate_module;
use axiom::smt::VerifyStatus;
use axiom::synth::{diff_verify_modules, synth_from_spec, DiffStatus};
#[cfg(feature = "sqlite")]
use axiom::tier_split::{split_fullstack, write_split_bundle};
use axiom::workspace::load_workspace;
use axiom::z3_pool;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

#[path = "e2e/bootstrap.rs"]
mod bootstrap;
#[path = "e2e/certificates.rs"]
mod certificates;
#[path = "e2e/gpu.rs"]
mod gpu;
#[path = "e2e/language.rs"]
mod language;
#[path = "e2e/native.rs"]
mod native;
#[path = "e2e/ownership.rs"]
mod ownership;
#[path = "e2e/runtime.rs"]
mod runtime;
#[path = "e2e/ssa.rs"]
mod ssa;
mod support;
#[path = "e2e/tooling.rs"]
mod tooling;
#[path = "e2e/verification.rs"]
mod verification;

#[path = "support/temp.rs"]
mod temp;
use temp::{temp_folder, temp_path};

fn serde_esc_path(p: &Path) -> String {
    format!("\"{}\"", p.display().to_string().replace('\\', "\\\\"))
}
