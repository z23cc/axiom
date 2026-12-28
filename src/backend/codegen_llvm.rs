mod bounds;
mod expressions;
mod operations;
mod ssa;
mod statements;

use crate::ast::*;
use crate::backend::codegen_metal::compile_gpu_fn_to_msl;
use crate::opt::egraph::{optimize_module, OptStats};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct NativeBuildResult {
    pub ll_path: PathBuf,
    pub bin_path: PathBuf,
    pub llvm_ir: String,
    pub elided_overflow_checks: usize,
    pub guarded_overflow_checks: usize,
    pub soa_tables: Vec<String>,
    pub opt_stats: OptStats,
    pub metal_kernels: Vec<String>,
    pub compile_ms: u128,
}

#[derive(Debug, Clone)]
struct LlvmVal {
    reg: String,
    ty: TypeExpr,
}

#[derive(Debug, Clone)]
struct LocalSlot {
    ptr_reg: String,
    ty: TypeExpr,
}

pub fn emit_llvm_ir(
    m: &Module,
    proven_fns: &BTreeSet<String>,
) -> Result<(String, usize, usize, Vec<String>), String> {
    let (ir, elided, guarded, tables, _, _) = emit_llvm_ir_full(m, proven_fns)?;
    Ok((ir, elided, guarded, tables))
}

#[allow(clippy::type_complexity)]
pub fn emit_llvm_ir_full(
    m_in: &Module,
    proven_fns: &BTreeSet<String>,
) -> Result<(String, usize, usize, Vec<String>, OptStats, Vec<String>), String> {
    // 1. Run Zero-Cost Specialization (monomorphize generic fns & statically inline effect handlers!)
    // 2. Run E-Graph Equality Saturation + SoA/Metal GPU Kernel Fusion pass!
    let mut m = m_in.clone();
    let _mono_stats = crate::mono::specialize_module(&mut m);
    let opt_stats = optimize_module(&mut m);

    let mut structs = BTreeMap::new();
    let mut tables = BTreeMap::new();
    let mut typestates = BTreeMap::new();
    let mut fns = BTreeMap::new();
    let mut extern_fns = BTreeMap::new();
    let mut soa_tables = Vec::new();

    for item in &m.items {
        match item {
            Item::Struct(s) => {
                structs.insert(s.name.clone(), s.clone());
            }
            Item::Table(t) => {
                soa_tables.push(t.name.clone());
                tables.insert(t.name.clone(), t.clone());
            }
            Item::Typestate(ts) => {
                typestates.insert(ts.name.clone(), ts.clone());
            }
            Item::Fn(f) => {
                fns.insert(f.name.clone(), f.clone());
            }
            Item::ExternFn(ef) => {
                extern_fns.insert(ef.name.clone(), ef.clone());
            }
            Item::Effect(_)
            | Item::Test(_)
            | Item::TypeAlias(_)
            | Item::Trait(_)
            | Item::Impl(_) => {}
        }
    }

    let mut cg = LlvmCodegen {
        structs,
        tables,
        typestates,
        fns,
        extern_fns: extern_fns.clone(),
        proven_fns: proven_fns.clone(),
        str_lits: Vec::new(),
        metal_kernels: Vec::new(),
        extra_fn_ir: String::new(),
        par_counter: 0,
        tmp_counter: 0,
        lbl_counter: 0,
        elided_checks: 0,
        guarded_checks: 0,
        current_fn_proven: false,
        current_fn_ret: TypeExpr::Unit,
        arena_depth: 0,
        lt_pairs: Vec::new(),
        gt_zero_vars: BTreeSet::new(),
        strictly_lt_max: BTreeSet::new(),
    };

    let mut body_ir = String::new();

    // 1. Emit Struct & Typestate type definitions
    for s in cg.structs.values() {
        let field_tys: Vec<String> = s.fields.iter().map(|f| cg.llvm_ty(&f.ty)).collect();
        body_ir.push_str(&format!(
            "%struct.{} = type {{ {} }}\n",
            s.name,
            field_tys.join(", ")
        ));
    }
    for ts in cg.typestates.values() {
        let max_fields = ts
            .variants
            .iter()
            .map(|v| v.fields.len())
            .max()
            .unwrap_or(0)
            .max(1);
        // Tagged union layout: { i64 tag, [max_fields x i64] payload }
        body_ir.push_str(&format!(
            "%ts.{} = type {{ i64, [{} x i64] }}\n",
            ts.name, max_fields
        ));
    }
    body_ir.push('\n');

    // 2. Emit TRUE SoA (Structure-of-Arrays) Columnar Globals + Insert Helpers for every `table`!
    let table_list: Vec<TableDef> = cg.tables.values().cloned().collect();
    for t in &table_list {
        body_ir.push_str(&cg.emit_soa_table(t));
    }

    // 3. Emit all Axiom functions
    let fn_list: Vec<FnDef> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some(f.clone()),
            _ => None,
        })
        .collect();

    let mut lowering = crate::ssa::SsaLowering::new(&m);
    let mut has_main = false;
    for f in &fn_list {
        if f.name == "main" {
            has_main = true;
        }
        body_ir.push_str(&cg.emit_fn(f, &mut lowering)?);
        body_ir.push('\n');
    }
    if !cg.extra_fn_ir.is_empty() {
        body_ir.push_str(&cg.extra_fn_ir);
        body_ir.push('\n');
    }

    // 4. Emit C entry point `main(argc, argv)` if Axiom module defines `fn main()`
    if has_main {
        let main_f = &cg.fns["main"];
        let ret_ty = cg.llvm_ty(&main_f.ret_ty);
        body_ir.push_str("define i32 @main(i32 %argc, ptr %argv) {\nentry:\n");
        body_ir.push_str("  call void @axiom_io_set_args(i32 %argc, ptr %argv)\n");
        if ret_ty == "i64" {
            body_ir.push_str("  %res = call i64 @axiom_fn_main()\n");
            body_ir.push_str("  call i32 (ptr, ...) @printf(ptr @.fmt_ret_u64, i64 %res)\n");
        } else if ret_ty == "double" {
            body_ir.push_str("  %res = call double @axiom_fn_main()\n");
            body_ir.push_str("  call i32 (ptr, ...) @printf(ptr @.fmt_ret_f64, double %res)\n");
        } else {
            body_ir.push_str(&format!("  %res = call {} @axiom_fn_main()\n", ret_ty));
        }
        body_ir.push_str("  ret i32 0\n}\n");
    }

    // Assemble final LLVM IR module header + string constants + runtime hooks + body
    let mut header = String::new();
    header.push_str(&format!("; Axiom Native LLVM IR — module `{}`\n", m.name));
    header.push_str(&format!(
        "; Proof-Guided Optimization: {} overflow checks ELIDED (Z3 Proven nuw), {} runtime-guarded\n",
        cg.elided_checks, cg.guarded_checks
    ));
    header.push_str(&format!(
        "; E-Graph Optimizer: {} exprs simplified, {} GPU kernels fused, {} map-reduce fusions\n",
        opt_stats.exprs_optimized, opt_stats.gpu_kernels_fused, opt_stats.map_reduce_fusions
    ));
    header.push_str(&format!(
        "; SoA Columnar Tables: [{}] | Custom Metal Kernels: [{}]\n\n",
        soa_tables.join(", "),
        cg.metal_kernels.join(", ")
    ));
    header.push_str("declare ptr @realloc(ptr, i64)\n");
    header.push_str("declare ptr @malloc(i64)\n");
    header.push_str("declare void @free(ptr)\n");
    header.push_str("declare i64 @axiom_timer_us()\n");
    header.push_str("declare ptr @axiom_realloc_aligned(ptr, i64, i64)\n");
    header.push_str("declare void @axiom_parallel_fill_seq(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_parallel_sum_u64(ptr, i64)\n");
    header.push_str("declare void @axiom_parallel_for(i64, i64, ptr, ptr)\n");
    header.push_str("declare void @axiom_parallel_tasks(i64, ptr, ptr)\n");
    header.push_str("declare void @axiom_gpu_map_u64(ptr, i64, i64, i64)\n");
    header.push_str("declare i64 @axiom_gpu_map_reduce_sum_u64(ptr, i64, i64, i64)\n");
    header.push_str("declare void @axiom_gpu_run_custom_msl(ptr, i64, i64, ptr, ptr, ptr)\n");
    header.push_str("declare void @axiom_gpu_run_custom_msl2(ptr, ptr, i64, i64, ptr, ptr, ptr)\n");
    header.push_str("declare double @axiom_gpu_matmul_f32(i64)\n");
    header.push_str("declare double @axiom_gpu_matmul_f16(i64)\n");
    header.push_str("declare double @axiom_gpu_matmul_f16_relu(i64)\n");
    header.push_str("declare double @axiom_gpu_matmul_f16_gelu(i64)\n");
    header.push_str("declare double @axiom_gpu_rmsnorm(i64)\n");
    header.push_str("declare double @axiom_gpu_mlp_f16(i64)\n");
    header.push_str("declare double @axiom_gpu_softmax(i64)\n");
    header.push_str("declare double @axiom_gpu_flash_attention_f16(i64)\n");
    header.push_str("declare double @axiom_gpu_transformer_block_f16(i64)\n");
    header.push_str("declare double @axiom_gpu_gemv_q4_f16(i64, i64)\n");
    header.push_str("declare double @axiom_vec_sum_f64(ptr)\n");
    header.push_str("declare ptr @axiom_smap_new()\n");
    header.push_str("declare void @axiom_smap_set(ptr, ptr, i64)\n");
    header.push_str("declare i64 @axiom_smap_get(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_smap_has(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_smap_len(ptr)\n");
    header.push_str("declare i64 @axiom_smap_remove(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_chan_new()\n");
    header.push_str("declare void @axiom_chan_retain(ptr)\n");
    header.push_str("declare void @axiom_chan_send(ptr, i64)\n");
    header.push_str("declare i64 @axiom_chan_recv(ptr)\n");
    header.push_str("declare i64 @axiom_chan_len(ptr)\n");
    header.push_str("declare ptr @axiom_ctx_alloc(i64)\n");
    header.push_str("declare void @axiom_ctx_set(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_ctx_get(ptr, i64)\n");
    header.push_str("declare void @axiom_ctx_free(ptr)\n");
    header.push_str("declare void @axiom_spawn_task(ptr, ptr)\n");
    header.push_str("declare void @axiom_spawn_wait_all()\n");
    header.push_str("declare i64 @axiom_net_http_serve_bg(i64, ptr)\n");
    header.push_str("declare ptr @axiom_net_http_get(ptr, i64, ptr)\n");
    header.push_str("declare ptr @axiom_net_http_post(ptr, i64, ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tensor_zeros(i64, i64)\n");
    header.push_str("declare ptr @axiom_tensor_fill(i64, i64, double)\n");
    header.push_str("declare ptr @axiom_tensor_arange(i64, i64)\n");
    header.push_str("declare i64 @axiom_tensor_rows(ptr)\n");
    header.push_str("declare i64 @axiom_tensor_cols(ptr)\n");
    header.push_str("declare double @axiom_tensor_get(ptr, i64, i64)\n");
    header.push_str("declare void @axiom_tensor_set(ptr, i64, i64, double)\n");
    header.push_str("declare double @axiom_tensor_sum(ptr)\n");
    header.push_str("declare ptr @axiom_tensor_add(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tensor_matmul(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tensor_gelu(ptr)\n");
    header.push_str("declare ptr @axiom_tensor_softmax(ptr)\n");
    header.push_str("declare ptr @axiom_tensor_rmsnorm(ptr)\n");
    header.push_str("declare double @axiom_tensor_mse_loss(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tensor_backward_mse(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tensor_linear_backward_w(ptr, ptr)\n");
    header.push_str("declare void @axiom_tensor_sgd_step(ptr, ptr, double)\n");
    header.push_str("declare i64 @axiom_tensor_save_gguf(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tensor_load_gguf(ptr)\n");
    header.push_str("declare ptr @axiom_tensor_quantize_q4(ptr)\n");
    header.push_str("declare ptr @axiom_tensor_matmul_q4(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tensor_transpose(ptr)\n");
    header.push_str("declare ptr @axiom_tensor_silu(ptr)\n");
    header.push_str("declare ptr @axiom_tensor_rope(ptr, i64)\n");
    header.push_str("declare i64 @axiom_tensor_argmax(ptr)\n");
    header.push_str("declare i64 @axiom_mem_live_allocs()\n");
    header.push_str("declare i64 @axiom_mem_freed_allocs()\n");
    header.push_str("declare void @axiom_vec_drop(ptr)\n");
    header.push_str("declare void @axiom_map_drop(ptr)\n");
    header.push_str("declare void @axiom_smap_drop(ptr)\n");
    header.push_str("declare void @axiom_chan_drop(ptr)\n");
    header.push_str("declare void @axiom_tensor_drop(ptr)\n");
    header.push_str("declare void @axiom_kv_drop(ptr)\n");
    header.push_str("declare void @axiom_gguf_drop(ptr)\n");
    header.push_str("declare void @axiom_http_router_drop(ptr)\n");
    header.push_str("declare ptr @axiom_gguf_new()\n");
    header.push_str("declare void @axiom_gguf_add_tensor(ptr, ptr, ptr)\n");
    header.push_str("declare void @axiom_gguf_add_q4_tensor(ptr, ptr, ptr)\n");
    header.push_str("declare void @axiom_gguf_set_meta_u64(ptr, ptr, i64)\n");
    header.push_str("declare i64 @axiom_gguf_get_meta_u64(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_gguf_save(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_gguf_open(ptr)\n");
    header.push_str("declare i64 @axiom_gguf_count(ptr)\n");
    header.push_str("declare ptr @axiom_gguf_get_tensor(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tokenizer_new()\n");
    header.push_str("declare void @axiom_tokenizer_drop(ptr)\n");
    header.push_str("declare i64 @axiom_tokenizer_add_token(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_tokenizer_vocab_size(ptr)\n");
    header.push_str("declare ptr @axiom_tokenizer_encode(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_tokenizer_decode(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_kv_new(i64, i64)\n");
    header.push_str("declare void @axiom_kv_append(ptr, ptr, ptr)\n");
    header.push_str("declare i64 @axiom_kv_len(ptr)\n");
    header.push_str("declare ptr @axiom_kv_attend(ptr, ptr)\n");
    header.push_str("declare void @axiom_arena_enter()\n");
    header.push_str("declare void @axiom_arena_exit()\n");
    header.push_str("declare i64 @axiom_arena_freed_bytes()\n");
    header.push_str("declare ptr @axiom_http_router_new()\n");
    header.push_str("declare void @axiom_http_router_route(ptr, ptr, ptr)\n");
    header.push_str("declare void @axiom_http_router_route_method(ptr, ptr, ptr, ptr)\n");
    header.push_str("declare void @axiom_http_router_route_fn(ptr, ptr, ptr, ptr)\n");
    header.push_str("declare i64 @axiom_http_router_serve(ptr, i64)\n");
    header.push_str("declare i64 @axiom_http_router_serve_async(ptr, i64)\n");
    header.push_str("declare ptr @axiom_u64_to_str(i64)\n");
    header.push_str("declare ptr @axiom_i64_to_str(i64)\n");
    header.push_str("declare ptr @axiom_f64_to_str(double)\n");
    header.push_str("declare ptr @axiom_bool_to_str(i64)\n");
    header.push_str("declare i64 @axiom_str_eq(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_str_contains(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_str_concat(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_str_to_u64(ptr)\n");
    header.push_str("declare ptr @axiom_str_slice(ptr, i64, i64)\n");
    header.push_str("declare ptr @axiom_str_trim(ptr)\n");
    header.push_str("declare i64 @axiom_str_starts_with(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_str_ends_with(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_str_replace(ptr, ptr, ptr)\n");
    header.push_str("declare i64 @axiom_time_now_ms()\n");
    header.push_str("declare i64 @axiom_time_now_ns()\n");
    header.push_str("declare ptr @axiom_fs_read_text(ptr)\n");
    header.push_str("declare i64 @axiom_fs_write_text(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_json_get_u64(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_json_get_str(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_json_parse(ptr)\n");
    header.push_str("declare void @axiom_json_doc_drop(ptr)\n");
    header.push_str("declare i8 @axiom_json_doc_is_valid(ptr)\n");
    header.push_str("declare i64 @axiom_json_doc_len(ptr)\n");
    header.push_str("declare i8 @axiom_json_doc_has(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_json_doc_get_u64(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_json_doc_get_str(ptr, ptr)\n");
    header.push_str("declare i8 @axiom_json_doc_get_bool(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_vec_new()\n");
    header.push_str("declare void @axiom_vec_push(ptr, i64)\n");
    header.push_str("declare i64 @axiom_vec_get(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_set(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_vec_get_unchecked(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_set_unchecked(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_vec_len(ptr)\n");
    header.push_str("declare i64 @axiom_vec_pop(ptr)\n");
    header.push_str("declare i64 @axiom_vec_sum(ptr)\n");
    header.push_str("declare ptr @axiom_map_new()\n");
    header.push_str("declare void @axiom_map_set(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_map_get(ptr, i64)\n");
    header.push_str("declare i8 @axiom_map_has(ptr, i64)\n");
    header.push_str("declare i64 @axiom_map_len(ptr)\n");
    header.push_str("declare i8 @axiom_map_remove(ptr, i64)\n");
    header.push_str("declare void @axiom_io_set_args(i32, ptr)\n");
    header.push_str("declare i64 @axiom_io_argc()\n");
    header.push_str("declare ptr @axiom_io_arg(i64)\n");
    header.push_str("declare ptr @axiom_io_read_file(ptr)\n");
    header.push_str("declare ptr @axiom_io_read_sibling(ptr, ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_io_check_z3_buf()\n");
    header.push_str("declare i64 @axiom_str_len(ptr)\n");
    header.push_str("declare i64 @axiom_str_byte_at(ptr, i64)\n");
    header.push_str("declare i8 @axiom_str_eq_slice(ptr, i64, i64, ptr)\n");
    header.push_str("declare i8 @axiom_str_slice_eq(ptr, i64, i64, i64, i64)\n");
    header.push_str("declare void @axiom_out_reset()\n");
    header.push_str("declare void @axiom_out_str(ptr)\n");
    header.push_str("declare void @axiom_out_u64(i64)\n");
    header.push_str("declare void @axiom_out_slice(ptr, i64, i64)\n");
    header.push_str("declare void @axiom_out_byte(i64)\n");
    header.push_str("declare ptr @axiom_out_snapshot()\n");
    header.push_str("declare void @axiom_out_sign_macho(i64)\n");
    header.push_str("declare void @axiom_out_append_cert(ptr, i64)\n");
    header.push_str("declare i64 @axiom_out_len()\n");
    header.push_str("declare i8 @axiom_out_write_file(ptr)\n");
    header.push_str("declare i8 @axiom_out_write_exec_file(ptr)\n");
    for ef in extern_fns.values() {
        // The runtime prelude already declares these two libc functions.
        if matches!(ef.name.as_str(), "malloc" | "free") {
            continue;
        }
        let p_tys: Vec<String> = ef.params.iter().map(|p| cg.llvm_ty(&p.ty)).collect();
        header.push_str(&format!(
            "declare {} @{}({})\n",
            if ef.ret_ty == TypeExpr::Unit {
                "void".into()
            } else {
                cg.llvm_ty(&ef.ret_ty)
            },
            ef.name,
            p_tys.join(", ")
        ));
    }
    header.push_str("declare i32 @printf(ptr, ...)\n");
    header.push_str("declare void @exit(i32)\n");
    header.push_str("declare { i64, i1 } @llvm.uadd.with.overflow.i64(i64, i64)\n");
    header.push_str("declare { i64, i1 } @llvm.usub.with.overflow.i64(i64, i64)\n");
    header.push_str("declare { i64, i1 } @llvm.umul.with.overflow.i64(i64, i64)\n\n");

    header.push_str("@__axiom_clock = internal global i64 1700000001\n");
    header.push_str("@__axiom_audit_seq = internal global i64 0\n");
    header.push_str("@__axiom_rng = internal global i64 11400714819323198485\n");
    header.push_str("@.fmt_u64 = private unnamed_addr constant [5 x i8] c\"%llu\\00\"\n");
    header.push_str("@.fmt_f64 = private unnamed_addr constant [5 x i8] c\"%.6g\\00\"\n");
    header.push_str("@.fmt_str = private unnamed_addr constant [3 x i8] c\"%s\\00\"\n");
    header.push_str("@.fmt_sp = private unnamed_addr constant [2 x i8] c\" \\00\"\n");
    header.push_str("@.fmt_nl = private unnamed_addr constant [2 x i8] c\"\\0A\\00\"\n");
    let (ret_esc, ret_len) = llvm_escape_cstr("[Axiom Native] %llu\n");
    let (ret_f64_esc, ret_f64_len) = llvm_escape_cstr("[Axiom Native] %.6g\n");
    let (panic_esc, panic_len) = llvm_escape_cstr("[Axiom Panic] arithmetic overflow!\n");
    let (oob_esc, oob_len) = llvm_escape_cstr("[Axiom Panic] Vec index out of bounds!\n");
    header.push_str(&format!(
        "@.fmt_ret_u64 = private unnamed_addr constant [{} x i8] c\"{}\"\n",
        ret_len, ret_esc
    ));
    header.push_str(&format!(
        "@.fmt_ret_f64 = private unnamed_addr constant [{} x i8] c\"{}\"\n",
        ret_f64_len, ret_f64_esc
    ));
    header.push_str(&format!(
        "@.fmt_panic = private unnamed_addr constant [{} x i8] c\"{}\"\n",
        panic_len, panic_esc
    ));
    header.push_str(&format!(
        "@.fmt_oob = private unnamed_addr constant [{} x i8] c\"{}\"\n",
        oob_len, oob_esc
    ));
    for (idx, s) in cg.str_lits.iter().enumerate() {
        let (escaped, byte_len) = llvm_escape_cstr(s);
        header.push_str(&format!(
            "@.str.{} = private unnamed_addr constant [{} x i8] c\"{}\"\n",
            idx, byte_len, escaped
        ));
    }
    header.push('\n');

    // Runtime helpers (panic, deterministic clock, deterministic xorshift64* rng, audit receipt)
    header.push_str(
        "define internal void @__axiom_panic_overflow() cold noreturn {\n\
         entry:\n\
           call i32 (ptr, ...) @printf(ptr @.fmt_panic)\n\
           call void @exit(i32 101)\n\
           unreachable\n\
         }\n\n\
         define internal void @__axiom_panic_oob() cold noreturn {\n\
         entry:\n\
           call i32 (ptr, ...) @printf(ptr @.fmt_oob)\n\
           call void @exit(i32 102)\n\
           unreachable\n\
         }\n\n\
         define internal i64 @__axiom_clock_now() {\n\
         entry:\n\
           %c = load i64, ptr @__axiom_clock\n\
           %n = add i64 %c, 1\n\
           store i64 %n, ptr @__axiom_clock\n\
           ret i64 %n\n\
         }\n\n\
         define internal i64 @__axiom_audit_next() {\n\
         entry:\n\
           %c = load i64, ptr @__axiom_audit_seq\n\
           %n = add i64 %c, 1\n\
           store i64 %n, ptr @__axiom_audit_seq\n\
           ret i64 %n\n\
         }\n\n\
         define internal i64 @__axiom_rng_next() {\n\
         entry:\n\
           %x0 = load i64, ptr @__axiom_rng\n\
           %s1 = lshr i64 %x0, 12\n\
           %x1 = xor i64 %x0, %s1\n\
           %s2 = shl i64 %x1, 25\n\
           %x2 = xor i64 %x1, %s2\n\
           %s3 = lshr i64 %x2, 27\n\
           %x3 = xor i64 %x2, %s3\n\
           store i64 %x3, ptr @__axiom_rng\n\
           %out = mul i64 %x3, 2685821657736338717\n\
           ret i64 %out\n\
         }\n\n",
    );

    header.push_str(&body_ir);
    Ok((
        header,
        cg.elided_checks,
        cg.guarded_checks,
        soa_tables,
        opt_stats,
        cg.metal_kernels,
    ))
}

pub fn link_llvm_ir_with_runtime(ll_path: &Path, out_bin: &Path) -> Result<(), String> {
    if let Some(parent) = out_bin.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {}", e))?;
        }
    }

    let clang_bin = if Path::new("/opt/homebrew/opt/llvm/bin/clang").exists() {
        "/opt/homebrew/opt/llvm/bin/clang"
    } else {
        "clang"
    };

    // Ship the exact same core and platform objects as the JIT, even outside the build tree.
    static RUNTIME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libaxiom_rt.a"));
    static LINK_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = LINK_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let archive = std::env::temp_dir().join(format!("axiom_rt_{}_{id}.a", std::process::id()));
    let mut file = fs::File::create_new(&archive)
        .map_err(|e| format!("creating runtime archive failed: {e}"))?;
    let written = std::io::Write::write_all(&mut file, RUNTIME);
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&archive);
        return Err(format!("writing runtime archive failed: {e}"));
    }
    let mut cmd = Command::new(clang_bin);
    cmd.args(["-O3"]);
    if cfg!(target_os = "macos") {
        cmd.arg("-mcpu=native");
    }
    cmd.arg("-Wno-override-module").arg(ll_path);
    cmd.arg(&archive);
    if cfg!(target_os = "macos") {
        cmd.args(["-framework", "Metal", "-framework", "Foundation"]);
    } else {
        cmd.args(["-lm", "-lpthread"]);
    }
    cmd.arg("-o").arg(out_bin);

    let output = cmd.output();
    let _ = fs::remove_file(&archive);
    let output = output.map_err(|e| format!("failed invoking clang ({}): {}", clang_bin, e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("LLVM clang compilation failed:\n{}", stderr));
    }
    Ok(())
}

pub fn compile_to_native(
    m: &Module,
    proven_fns: &BTreeSet<String>,
    out_bin: &Path,
    keep_ll: bool,
) -> Result<NativeBuildResult, String> {
    let t0 = Instant::now();
    let (llvm_ir, elided, guarded, soa_tables, opt_stats, metal_kernels) =
        emit_llvm_ir_full(m, proven_fns)?;
    let ll_path = out_bin.with_extension("ll");
    if let Some(parent) = out_bin.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {}", e))?;
        }
    }
    fs::write(&ll_path, &llvm_ir).map_err(|e| format!("failed writing LLVM IR: {}", e))?;

    link_llvm_ir_with_runtime(&ll_path, out_bin)?;

    if !keep_ll {
        let _ = fs::remove_file(&ll_path);
    }

    Ok(NativeBuildResult {
        ll_path,
        bin_path: out_bin.to_path_buf(),
        llvm_ir,
        elided_overflow_checks: elided,
        guarded_overflow_checks: guarded,
        soa_tables,
        opt_stats,
        metal_kernels,
        compile_ms: t0.elapsed().as_millis(),
    })
}

struct LlvmCodegen {
    structs: BTreeMap<String, StructDef>,
    tables: BTreeMap<String, TableDef>,
    typestates: BTreeMap<String, TypestateDef>,
    fns: BTreeMap<String, FnDef>,
    extern_fns: BTreeMap<String, ExternFnDef>,
    proven_fns: BTreeSet<String>,
    str_lits: Vec<String>,
    metal_kernels: Vec<String>,
    extra_fn_ir: String,
    par_counter: usize,
    tmp_counter: usize,
    lbl_counter: usize,
    elided_checks: usize,
    guarded_checks: usize,
    current_fn_proven: bool,
    current_fn_ret: TypeExpr,
    arena_depth: usize,
    lt_pairs: Vec<(String, String)>,
    gt_zero_vars: BTreeSet<String>,
    strictly_lt_max: BTreeSet<String>,
}

impl LlvmCodegen {
    fn tmp(&mut self) -> String {
        self.tmp_counter += 1;
        format!("%t{}", self.tmp_counter)
    }

    fn lbl(&mut self, prefix: &str) -> String {
        self.lbl_counter += 1;
        format!("{}_{}", prefix, self.lbl_counter)
    }

    fn intern_str(&mut self, s: &str) -> String {
        if let Some(pos) = self.str_lits.iter().position(|x| x == s) {
            return format!("@.str.{}", pos);
        }
        let idx = self.str_lits.len();
        self.str_lits.push(s.to_string());
        format!("@.str.{}", idx)
    }

    fn llvm_ty(&self, ty: &TypeExpr) -> String {
        match ty {
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Key(_) | TypeExpr::Unit => "i64".into(),
            TypeExpr::F64 => "double".into(),
            TypeExpr::Bool => "i1".into(),
            TypeExpr::Str => "ptr".into(),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.llvm_ty(inner),
            TypeExpr::Named(n) => {
                if n.starts_with("Channel<")
                    || n.starts_with("Map<")
                    || matches!(
                        n.as_str(),
                        "Vec"
                            | "Vec<f64>"
                            | "Vec<str>"
                            | "Map"
                            | "Map<str,u64>"
                            | "StrMap"
                            | "Channel"
                            | "Tensor"
                            | "KvCache"
                            | "HttpRouter"
                            | "Gguf"
                            | "Tokenizer"
                            | "JsonDoc"
                            | "Ptr"
                            | "Ctx"
                    )
                {
                    "ptr".into()
                } else if self.structs.contains_key(n) {
                    format!("%struct.{}", n)
                } else if self.typestates.contains_key(n) {
                    format!("%ts.{}", n)
                } else {
                    "i64".into()
                }
            }
            TypeExpr::Typestate(ts, _) => format!("%ts.{}", ts),
            TypeExpr::Union(alts) => {
                if let Some(TypeExpr::Typestate(ts, _)) = alts.first() {
                    format!("%ts.{}", ts)
                } else {
                    "i64".into()
                }
            }
        }
    }

    fn ts_max_fields(&self, ts_name: &str) -> usize {
        self.typestates
            .get(ts_name)
            .and_then(|ts| ts.variants.iter().map(|v| v.fields.len()).max())
            .unwrap_or(0)
            .max(1)
    }

    fn emit_soa_table(&mut self, t: &TableDef) -> String {
        let mut out = format!("; === True SoA Columnar Table `{}` ===\n", t.name);
        out.push_str(&format!("@tbl_{}_len = internal global i64 0\n", t.name));
        out.push_str(&format!("@tbl_{}_cap = internal global i64 0\n", t.name));
        for col in &t.fields {
            out.push_str(&format!(
                "@tbl_{}_col_{} = internal global ptr null\n",
                t.name, col.name
            ));
        }

        // Reserve helper using 16KB page-aligned Unified Memory (zero-copy CPU <-> Metal GPU!)
        out.push_str(&format!(
            "define internal void @__axiom_tbl_{t}_reserve(i64 %req) {{\n\
             entry:\n\
               %cap = load i64, ptr @tbl_{t}_cap\n\
               %enough = icmp uge i64 %cap, %req\n\
               br i1 %enough, label %done, label %grow\n\n\
             grow:\n\
               %old_bytes = mul i64 %cap, 8\n\
               %new_bytes = mul i64 %req, 8\n",
            t = t.name
        ));
        for col in &t.fields {
            out.push_str(&format!(
                "  %old_{c} = load ptr, ptr @tbl_{t}_col_{c}\n\
                   %new_{c} = call ptr @axiom_realloc_aligned(ptr %old_{c}, i64 %old_bytes, i64 %new_bytes)\n\
                   store ptr %new_{c}, ptr @tbl_{t}_col_{c}\n",
                t = t.name,
                c = col.name
            ));
        }
        out.push_str(&format!(
            "  store i64 %req, ptr @tbl_{t}_cap\n\
               br label %done\n\n\
             done:\n\
               ret void\n\
             }}\n\n",
            t = t.name
        ));

        // Parallel bulk fill helper across Apple Silicon cores
        out.push_str(&format!(
            "define internal void @__axiom_tbl_{t}_fill_seq(i64 %n, i64 %start) {{\n\
             entry:\n\
               call void @__axiom_tbl_{t}_reserve(i64 %n)\n",
            t = t.name
        ));
        for col in &t.fields {
            if self.llvm_ty(&col.ty) == "i64" {
                out.push_str(&format!(
                    "  %col_{c} = load ptr, ptr @tbl_{t}_col_{c}\n\
                       call void @axiom_parallel_fill_seq(ptr %col_{c}, i64 %n, i64 %start)\n",
                    t = t.name,
                    c = col.name
                ));
            }
        }
        out.push_str(&format!(
            "  store i64 %n, ptr @tbl_{t}_len\n\
               ret void\n\
             }}\n\n",
            t = t.name
        ));

        // Insert function taking all columns in order
        let params: Vec<String> = t
            .fields
            .iter()
            .enumerate()
            .map(|(i, col)| format!("{} %c{}", self.llvm_ty(&col.ty), i))
            .collect();
        out.push_str(&format!(
            "define internal i64 @__axiom_tbl_{}_insert({}) {{\nentry:\n",
            t.name,
            params.join(", ")
        ));
        out.push_str(&format!("  %len = load i64, ptr @tbl_{}_len\n", t.name));
        out.push_str(&format!("  %cap = load i64, ptr @tbl_{}_cap\n", t.name));
        out.push_str("  %need_grow = icmp eq i64 %len, %cap\n");
        out.push_str("  br i1 %need_grow, label %grow, label %write\n\ngrow:\n");
        out.push_str("  %is_zero = icmp eq i64 %cap, 0\n");
        out.push_str("  %doubled = mul i64 %cap, 2\n");
        out.push_str("  %new_cap = select i1 %is_zero, i64 1024, i64 %doubled\n");
        out.push_str(&format!(
            "  call void @__axiom_tbl_{}_reserve(i64 %new_cap)\n  br label %write\n\nwrite:\n",
            t.name
        ));
        for (i, col) in t.fields.iter().enumerate() {
            let lty = self.llvm_ty(&col.ty);
            let slot_val = if lty == "i1" {
                out.push_str(&format!("  %ext_{} = zext i1 %c{} to i64\n", i, i));
                format!("%ext_{}", i)
            } else {
                format!("%c{}", i)
            };
            let store_ty = if lty == "ptr" { "ptr" } else { "i64" };
            out.push_str(&format!(
                "  %arr_{i} = load ptr, ptr @tbl_{t}_col_{c}\n\
                   %gep_{i} = getelementptr inbounds {st}, ptr %arr_{i}, i64 %len\n\
                   store {st} {v}, ptr %gep_{i}\n",
                i = i,
                t = t.name,
                c = col.name,
                st = store_ty,
                v = slot_val
            ));
        }
        out.push_str(&format!(
            "  %next_len = add i64 %len, 1\n  store i64 %next_len, ptr @tbl_{}_len\n  ret i64 %len\n}}\n\n",
            t.name
        ));
        out
    }

    fn emit_fn(
        &mut self,
        f: &FnDef,
        lowering: &mut crate::ssa::SsaLowering<'_>,
    ) -> Result<String, String> {
        self.current_fn_proven = self.proven_fns.contains(&f.name);
        self.current_fn_ret = f.ret_ty.clone();
        self.lt_pairs.clear();
        self.gt_zero_vars.clear();
        self.strictly_lt_max.clear();

        let ret_ty = self.llvm_ty(&f.ret_ty);
        let mut param_sigs = Vec::new();
        for p in &f.params {
            if p.mode == ParamMode::Mut {
                // MVS statically guarantees zero mutable aliasing -> attach LLVM `noalias`!
                param_sigs.push(format!("ptr noalias %arg_{}", p.name));
            } else {
                param_sigs.push(format!("{} %arg_{}", self.llvm_ty(&p.ty), p.name));
            }
        }

        let mut ir = String::new();
        let is_memo_u64 = f.memo
            && f.params.len() == 1
            && f.params[0].mode == ParamMode::Read
            && matches!(f.params[0].ty, TypeExpr::U64 | TypeExpr::I64)
            && matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64);
        if self.current_fn_proven {
            ir.push_str(&format!(
                "; [✓ Z3 PROVEN] `{}`: overflow checks elided via `nuw`\n",
                f.name
            ));
        }
        if is_memo_u64 {
            // Zero-lock direct-mapped L1-hot memoization cache for pure `@memo` functions!
            ir.push_str(&format!(
                "@__memo_{n}_valid = internal global [4096 x i8] zeroinitializer\n\
                 @__memo_{n}_vals = internal global [4096 x i64] zeroinitializer\n\
                 define i64 @axiom_fn_{n}(i64 %k) {{\n\
                 entry:\n\
                   %in_rng = icmp ult i64 %k, 4096\n\
                   br i1 %in_rng, label %chk, label %uncached\n\
                 chk:\n\
                   %vp = getelementptr inbounds [4096 x i8], ptr @__memo_{n}_valid, i64 0, i64 %k\n\
                   %v = load i8, ptr %vp\n\
                   %hit = icmp ne i8 %v, 0\n\
                   br i1 %hit, label %ret_hit, label %miss\n\
                 ret_hit:\n\
                   %dp = getelementptr inbounds [4096 x i64], ptr @__memo_{n}_vals, i64 0, i64 %k\n\
                   %cv = load i64, ptr %dp\n\
                   ret i64 %cv\n\
                 miss:\n\
                   %res = call i64 @axiom_fn_{n}__memo_impl(i64 %k)\n\
                   %dp2 = getelementptr inbounds [4096 x i64], ptr @__memo_{n}_vals, i64 0, i64 %k\n\
                   store i64 %res, ptr %dp2\n\
                   store i8 1, ptr %vp\n\
                   ret i64 %res\n\
                 uncached:\n\
                   %res2 = call i64 @axiom_fn_{n}__memo_impl(i64 %k)\n\
                   ret i64 %res2\n\
                 }}\n",
                n = f.name
            ));
        }
        let inline_attr = if self.current_fn_proven && f.body.stmts.len() <= 8 && !is_memo_u64 {
            " alwaysinline"
        } else {
            ""
        };
        let fn_sym = if is_memo_u64 {
            format!("axiom_fn_{}__memo_impl", f.name)
        } else {
            format!("axiom_fn_{}", f.name)
        };
        ir.push_str(&format!(
            "define {} @{}({}){} {{\nentry:\n",
            ret_ty,
            fn_sym,
            param_sigs.join(", "),
            inline_attr
        ));

        // Emit transactionally. A rejected instruction must not affect
        // overflow statistics or the legacy emitter's naming state.
        if let Some(ssa) = lowering.promoted(f) {
            let saved = (
                self.tmp_counter,
                self.lbl_counter,
                self.elided_checks,
                self.guarded_checks,
            );
            if let Some(body) = self.emit_ssa_body(f, &ssa) {
                ir.push_str(&body);
                ir.push_str("}\n");
                return Ok(ir);
            }
            (
                self.tmp_counter,
                self.lbl_counter,
                self.elided_checks,
                self.guarded_checks,
            ) = saved;
        }
        let mut env: BTreeMap<String, LocalSlot> = BTreeMap::new();
        for p in &f.params {
            if p.mode == ParamMode::Mut {
                env.insert(
                    p.name.clone(),
                    LocalSlot {
                        ptr_reg: format!("%arg_{}", p.name),
                        ty: p.ty.clone(),
                    },
                );
            } else {
                let pty = self.llvm_ty(&p.ty);
                let slot = self.tmp();
                ir.push_str(&format!("  {} = alloca {}\n", slot, pty));
                ir.push_str(&format!("  store {} %arg_{}, ptr {}\n", pty, p.name, slot));
                env.insert(
                    p.name.clone(),
                    LocalSlot {
                        ptr_reg: slot,
                        ty: p.ty.clone(),
                    },
                );
            }
        }

        let (terminated, tail_val) = self.emit_block(&f.body, &mut env, &mut ir)?;
        if !terminated {
            if let Some(tv) = tail_val {
                let conv = self.coerce_val(tv, &f.ret_ty, &mut ir);
                ir.push_str(&format!("  ret {} {}\n", ret_ty, conv.reg));
            } else if ret_ty == "i64" {
                ir.push_str("  ret i64 0\n");
            } else if ret_ty == "i1" {
                ir.push_str("  ret i1 false\n");
            } else {
                ir.push_str(&format!("  ret {} zeroinitializer\n", ret_ty));
            }
        }
        ir.push_str("}\n");
        Ok(ir)
    }

    fn emit_block(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, LocalSlot>,
        ir: &mut String,
    ) -> Result<(bool, Option<LlvmVal>), String> {
        for stmt in &blk.stmts {
            if self.emit_stmt(stmt, env, ir)? {
                return Ok((true, None));
            }
        }
        if let Some(ref tail) = blk.tail {
            let v = self.emit_expr(tail, env, ir)?;
            Ok((false, Some(v)))
        } else {
            Ok((false, None))
        }
    }

    fn box_ty_to_i64(&mut self, reg: &str, ty: &TypeExpr, ir: &mut String) -> String {
        match self.llvm_ty(ty).as_str() {
            "i64" => reg.to_string(),
            "double" => {
                let t = self.tmp();
                ir.push_str(&format!("  {} = bitcast double {} to i64\n", t, reg));
                t
            }
            "i1" => {
                let t = self.tmp();
                ir.push_str(&format!("  {} = zext i1 {} to i64\n", t, reg));
                t
            }
            "ptr" => {
                let t = self.tmp();
                ir.push_str(&format!("  {} = ptrtoint ptr {} to i64\n", t, reg));
                t
            }
            _ => "0".into(),
        }
    }

    fn unbox_i64_to_ty(&mut self, reg: &str, ty: &TypeExpr, ir: &mut String) -> String {
        match self.llvm_ty(ty).as_str() {
            "i64" => reg.to_string(),
            "double" => {
                let t = self.tmp();
                ir.push_str(&format!("  {} = bitcast i64 {} to double\n", t, reg));
                t
            }
            "i1" => {
                let t = self.tmp();
                ir.push_str(&format!("  {} = trunc i64 {} to i1\n", t, reg));
                t
            }
            "ptr" => {
                let t = self.tmp();
                ir.push_str(&format!("  {} = inttoptr i64 {} to ptr\n", t, reg));
                t
            }
            _ => reg.to_string(),
        }
    }

    fn coerce_val(&mut self, val: LlvmVal, target_ty: &TypeExpr, _ir: &mut String) -> LlvmVal {
        LlvmVal {
            reg: val.reg,
            ty: target_ty.clone(),
        }
    }
}

fn llvm_escape_cstr(s: &str) -> (String, usize) {
    let mut out = String::new();
    let bytes = s.as_bytes();
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\5C"),
            b'"' => out.push_str("\\22"),
            b'\n' => out.push_str("\\0A"),
            b'\r' => out.push_str("\\0D"),
            b'\t' => out.push_str("\\09"),
            0x20..=0x7E => out.push(b as char),
            other => out.push_str(&format!("\\{:02X}", other)),
        }
    }
    out.push_str("\\00");
    (out, bytes.len() + 1)
}
