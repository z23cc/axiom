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

    let mut has_main = false;
    for f in &fn_list {
        if f.name == "main" {
            has_main = true;
        }
        body_ir.push_str(&cg.emit_fn(f)?);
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
        let p_tys: Vec<String> = ef.params.iter().map(|p| cg.llvm_ty(&p.ty)).collect();
        header.push_str(&format!(
            "declare {} @{}({})\n",
            cg.llvm_ty(&ef.ret_ty),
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

    // Compile & cache native SoA / Apple Silicon Metal GPU runtime object
    let silicon_obj = ensure_silicon_runtime_obj()?;
    let mut cmd = Command::new(clang_bin);
    cmd.args(["-O3"]);
    if cfg!(target_os = "macos") {
        cmd.arg("-mcpu=native");
    }
    cmd.args(["-Wno-override-module", ll_path.to_str().unwrap()]);
    if let Some(ref obj) = silicon_obj {
        cmd.arg(obj.to_str().unwrap());
        if cfg!(target_os = "macos") {
            cmd.args(["-framework", "Metal", "-framework", "Foundation"]);
        } else {
            cmd.args(["-lm", "-lpthread"]);
        }
    }
    cmd.args(["-o", out_bin.to_str().unwrap()]);

    let output = cmd
        .output()
        .map_err(|e| format!("failed invoking clang ({}): {}", clang_bin, e))?;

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
    fn push_cond_guards(&mut self, cond: &Expr, env: &BTreeMap<String, LocalSlot>) {
        match cond {
            Expr::Binary {
                op: BinOp::And,
                lhs,
                rhs,
                ..
            } => {
                self.push_cond_guards(lhs, env);
                self.push_cond_guards(rhs, env);
            }
            Expr::Binary {
                op: BinOp::Lt,
                lhs,
                rhs,
                ..
            } => {
                if let Expr::Var(a, _) = lhs.as_ref() {
                    if env.get(a).is_some_and(|s| s.ty == TypeExpr::U64) {
                        self.strictly_lt_max.insert(a.clone());
                        if let Expr::Var(b, _) = rhs.as_ref() {
                            if env.get(b).is_some_and(|s| s.ty == TypeExpr::U64) {
                                self.lt_pairs.push((a.clone(), b.clone()));
                                self.gt_zero_vars.insert(b.clone());
                            }
                        }
                    }
                }
            }
            Expr::Binary {
                op: BinOp::Gt,
                lhs,
                rhs,
                ..
            } => {
                if let Expr::Var(a, _) = lhs.as_ref() {
                    if env.get(a).is_some_and(|s| s.ty == TypeExpr::U64) {
                        if let Expr::IntLit(0, _) = rhs.as_ref() {
                            self.gt_zero_vars.insert(a.clone());
                        } else if let Expr::Var(b, _) = rhs.as_ref() {
                            if env.get(b).is_some_and(|s| s.ty == TypeExpr::U64) {
                                self.lt_pairs.push((b.clone(), a.clone()));
                                self.strictly_lt_max.insert(b.clone());
                                self.gt_zero_vars.insert(a.clone());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn invalidate_var_guards(&mut self, name: &str) {
        self.lt_pairs.retain(|(a, b)| a != name && b != name);
        self.gt_zero_vars.remove(name);
        self.strictly_lt_max.remove(name);
    }

    fn invalidate_block_mutations(&mut self, blk: &Block) {
        for s in &blk.stmts {
            match s {
                Stmt::Assign {
                    target: LValue::Var(v, _),
                    ..
                } => self.invalidate_var_guards(v),
                Stmt::If {
                    then_blk, else_blk, ..
                } => {
                    self.invalidate_block_mutations(then_blk);
                    if let Some(eb) = else_blk {
                        self.invalidate_block_mutations(eb);
                    }
                }
                Stmt::While { body, .. }
                | Stmt::ForRange { body, .. }
                | Stmt::ParFor { body, .. } => {
                    self.invalidate_block_mutations(body);
                }
                _ => {}
            }
        }
    }

    fn expr_upper_bound_u64(&self, e: &Expr) -> Option<u64> {
        match e {
            Expr::IntLit(v, _) if *v >= 0 && *v <= u64::MAX as i128 => Some(*v as u64),
            Expr::Binary {
                op: BinOp::BitAnd,
                lhs,
                rhs,
                ..
            } => {
                let lb = self.expr_upper_bound_u64(lhs);
                let rb = self.expr_upper_bound_u64(rhs);
                match (lb, rb) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    _ => None,
                }
            }
            Expr::Binary {
                op: BinOp::Shr,
                rhs,
                ..
            } => {
                if let Expr::IntLit(k, _) = rhs.as_ref() {
                    if (1..64).contains(k) {
                        return Some(u64::MAX >> (*k as u32));
                    }
                }
                None
            }
            Expr::Binary {
                op: BinOp::Mod,
                rhs,
                ..
            } => {
                if let Expr::IntLit(m, _) = rhs.as_ref() {
                    if *m > 0 && *m <= u64::MAX as i128 {
                        return Some((*m as u64) - 1);
                    }
                }
                None
            }
            Expr::Binary {
                op: BinOp::Div,
                rhs,
                ..
            } => {
                if let Expr::IntLit(d, _) = rhs.as_ref() {
                    if *d >= 2 && *d <= u64::MAX as i128 {
                        return Some(u64::MAX / (*d as u64));
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn expr_is_strictly_lt_u64_max(&self, e: &Expr) -> bool {
        if let Some(ub) = self.expr_upper_bound_u64(e) {
            if ub < u64::MAX {
                return true;
            }
        }
        // `lo + ((hi - lo) >> 1)` when `lo < hi` is strictly < hi <= u64::MAX!
        if let Expr::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
            ..
        } = e
        {
            if self.is_midpoint_under_lt_guard(lhs, rhs) {
                return true;
            }
        }
        false
    }

    fn is_midpoint_under_lt_guard(&self, lhs: &Expr, rhs: &Expr) -> bool {
        if let (
            Expr::Var(lo, _),
            Expr::Binary {
                op: BinOp::Shr,
                lhs: diff,
                rhs: shift,
                ..
            },
        ) = (lhs, rhs)
        {
            if matches!(shift.as_ref(), Expr::IntLit(1, _)) {
                if let Expr::Binary {
                    op: BinOp::Sub,
                    lhs: hi_e,
                    rhs: lo_e,
                    ..
                } = diff.as_ref()
                {
                    if let (Expr::Var(hi, _), Expr::Var(lo2, _)) = (hi_e.as_ref(), lo_e.as_ref()) {
                        if lo == lo2 && self.lt_pairs.iter().any(|(a, b)| a == lo && b == hi) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn binop_provably_no_overflow(&self, op: BinOp, lhs: &Expr, rhs: &Expr) -> bool {
        match op {
            BinOp::Add => {
                if self.is_midpoint_under_lt_guard(lhs, rhs) {
                    return true;
                }
                if matches!(rhs, Expr::IntLit(1, _)) {
                    if let Expr::Var(v, _) = lhs {
                        if self.strictly_lt_max.contains(v)
                            || self.lt_pairs.iter().any(|(a, _)| a == v)
                        {
                            return true;
                        }
                    }
                }
                if let (Some(a), Some(b)) = (
                    self.expr_upper_bound_u64(lhs),
                    self.expr_upper_bound_u64(rhs),
                ) {
                    return a.checked_add(b).is_some();
                }
                false
            }
            BinOp::Sub => {
                if let (Expr::Var(hi, _), Expr::Var(lo, _)) = (lhs, rhs) {
                    if self.lt_pairs.iter().any(|(a, b)| a == lo && b == hi) {
                        return true;
                    }
                }
                if matches!(rhs, Expr::IntLit(1, _)) {
                    if let Expr::Var(v, _) = lhs {
                        if self.gt_zero_vars.contains(v) {
                            return true;
                        }
                    }
                }
                if let (Expr::IntLit(a, _), Expr::IntLit(b, _)) = (lhs, rhs) {
                    return *a >= *b && *b >= 0;
                }
                false
            }
            BinOp::Mul => {
                if let (Some(a), Some(b)) = (
                    self.expr_upper_bound_u64(lhs),
                    self.expr_upper_bound_u64(rhs),
                ) {
                    return a.checked_mul(b).is_some();
                }
                false
            }
            _ => false,
        }
    }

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

    fn emit_fn(&mut self, f: &FnDef) -> Result<String, String> {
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

    fn emit_stmt(
        &mut self,
        stmt: &Stmt,
        env: &mut BTreeMap<String, LocalSlot>,
        ir: &mut String,
    ) -> Result<bool, String> {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let mut v = self.emit_expr(value, env, ir)?;
                if let Some(ann) = ty {
                    v = self.coerce_val(v, ann, ir);
                }
                let lty = self.llvm_ty(&v.ty);
                let slot = self.tmp();
                ir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                ir.push_str(&format!("  store {} {}, ptr {}\n", lty, v.reg, slot));
                if v.ty == TypeExpr::U64 && self.expr_is_strictly_lt_u64_max(value) {
                    self.strictly_lt_max.insert(name.clone());
                } else {
                    self.strictly_lt_max.remove(name);
                }
                env.insert(
                    name.clone(),
                    LocalSlot {
                        ptr_reg: slot,
                        ty: v.ty,
                    },
                );
                Ok(false)
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let rhs = self.emit_expr(value, env, ir)?;
                match target {
                    LValue::Var(vname, _) => {
                        let slot = env
                            .get(vname)
                            .cloned()
                            .ok_or_else(|| format!("codegen: unknown var '{}'", vname))?;
                        let lty = self.llvm_ty(&slot.ty);
                        let new_reg = if *op == AssignOp::Assign {
                            self.coerce_val(rhs, &slot.ty, ir).reg
                        } else {
                            let cur = self.tmp();
                            ir.push_str(&format!(
                                "  {} = load {}, ptr {}\n",
                                cur, lty, slot.ptr_reg
                            ));
                            self.emit_checked_or_proven_arith(*op, &cur, &rhs.reg, &slot.ty, ir)
                        };
                        ir.push_str(&format!(
                            "  store {} {}, ptr {}\n",
                            lty, new_reg, slot.ptr_reg
                        ));
                        self.invalidate_var_guards(vname);
                        if *op == AssignOp::Assign
                            && slot.ty == TypeExpr::U64
                            && self.expr_is_strictly_lt_u64_max(value)
                        {
                            self.strictly_lt_max.insert(vname.clone());
                        }
                    }
                    LValue::Field { base, field, .. } => {
                        let slot = env
                            .get(base)
                            .cloned()
                            .ok_or_else(|| format!("codegen: unknown struct var '{}'", base))?;
                        let sname = match &slot.ty {
                            TypeExpr::Named(n) => n.clone(),
                            _ => return Err(format!("codegen: '{}' is not a struct", base)),
                        };
                        let sdef = self.structs[&sname].clone();
                        let fidx = sdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| format!("missing field {}.{}", sname, field))?;
                        let fty = sdef.fields[fidx].ty.clone();
                        let flty = self.llvm_ty(&fty);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr inbounds %struct.{}, ptr {}, i32 0, i32 {}\n",
                            gep, sname, slot.ptr_reg, fidx
                        ));
                        let new_reg = if *op == AssignOp::Assign {
                            self.coerce_val(rhs, &fty, ir).reg
                        } else {
                            let cur = self.tmp();
                            ir.push_str(&format!("  {} = load {}, ptr {}\n", cur, flty, gep));
                            self.emit_checked_or_proven_arith(*op, &cur, &rhs.reg, &fty, ir)
                        };
                        ir.push_str(&format!("  store {} {}, ptr {}\n", flty, new_reg, gep));
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        let kval = self.emit_expr(key, env, ir)?;
                        let fty = self.tables[table]
                            .fields
                            .iter()
                            .find(|f| &f.name == field)
                            .map(|f| f.ty.clone())
                            .unwrap_or(TypeExpr::U64);
                        let store_ty = if self.llvm_ty(&fty) == "ptr" {
                            "ptr"
                        } else {
                            "i64"
                        };
                        let arr = self.tmp();
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = load ptr, ptr @tbl_{}_col_{}\n",
                            arr, table, field
                        ));
                        ir.push_str(&format!(
                            "  {} = getelementptr inbounds {}, ptr {}, i64 {}\n",
                            gep, store_ty, arr, kval.reg
                        ));
                        let new_reg = if *op == AssignOp::Assign {
                            self.coerce_val(rhs, &fty, ir).reg
                        } else {
                            let cur = self.tmp();
                            ir.push_str(&format!("  {} = load {}, ptr {}\n", cur, store_ty, gep));
                            self.emit_checked_or_proven_arith(*op, &cur, &rhs.reg, &fty, ir)
                        };
                        ir.push_str(&format!("  store {} {}, ptr {}\n", store_ty, new_reg, gep));
                    }
                    LValue::Index { .. } => {
                        return Err("unlowered index assignment in LLVM backend".into());
                    }
                }
                Ok(false)
            }
            Stmt::Return { value, .. } => {
                let rty = self.current_fn_ret.clone();
                let rlty = self.llvm_ty(&rty);
                if let Some(vexpr) = value {
                    let v = self.emit_expr(vexpr, env, ir)?;
                    let c = self.coerce_val(v, &rty, ir);
                    for _ in 0..self.arena_depth {
                        ir.push_str("  call void @axiom_arena_exit()\n");
                    }
                    ir.push_str(&format!("  ret {} {}\n", rlty, c.reg));
                } else {
                    for _ in 0..self.arena_depth {
                        ir.push_str("  call void @axiom_arena_exit()\n");
                    }
                    ir.push_str("  ret i64 0\n");
                }
                Ok(true)
            }
            Stmt::Fail { .. } => {
                ir.push_str("  call void @__axiom_panic_overflow()\n  unreachable\n");
                Ok(true)
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.emit_expr(cond, env, ir)?;
                let l_then = self.lbl("if_then");
                let l_else = self.lbl("if_else");
                let l_end = self.lbl("if_end");

                if else_blk.is_some() {
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                        c.reg, l_then, l_else, l_then
                    ));
                    let saved_guards = (
                        self.lt_pairs.clone(),
                        self.gt_zero_vars.clone(),
                        self.strictly_lt_max.clone(),
                    );
                    self.push_cond_guards(cond, env);
                    let mut then_env = env.clone();
                    let (t_term, _) = self.emit_block(then_blk, &mut then_env, ir)?;
                    if !t_term {
                        ir.push_str(&format!("  br label %{}\n", l_end));
                    }
                    self.lt_pairs = saved_guards.0.clone();
                    self.gt_zero_vars = saved_guards.1.clone();
                    self.strictly_lt_max = saved_guards.2.clone();
                    ir.push_str(&format!("\n{}:\n", l_else));
                    let mut else_env = env.clone();
                    let (e_term, _) =
                        self.emit_block(else_blk.as_ref().unwrap(), &mut else_env, ir)?;
                    if !e_term {
                        ir.push_str(&format!("  br label %{}\n", l_end));
                    }
                    self.lt_pairs = saved_guards.0;
                    self.gt_zero_vars = saved_guards.1;
                    self.strictly_lt_max = saved_guards.2;
                    self.invalidate_block_mutations(then_blk);
                    self.invalidate_block_mutations(else_blk.as_ref().unwrap());
                    if t_term && e_term {
                        return Ok(true);
                    }
                    ir.push_str(&format!("\n{}:\n", l_end));
                } else {
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                        c.reg, l_then, l_end, l_then
                    ));
                    let saved_guards = (
                        self.lt_pairs.clone(),
                        self.gt_zero_vars.clone(),
                        self.strictly_lt_max.clone(),
                    );
                    self.push_cond_guards(cond, env);
                    let mut then_env = env.clone();
                    let (t_term, _) = self.emit_block(then_blk, &mut then_env, ir)?;
                    if !t_term {
                        ir.push_str(&format!("  br label %{}\n", l_end));
                    }
                    self.lt_pairs = saved_guards.0;
                    self.gt_zero_vars = saved_guards.1;
                    self.strictly_lt_max = saved_guards.2;
                    self.invalidate_block_mutations(then_blk);
                    ir.push_str(&format!("\n{}:\n", l_end));
                }
                Ok(false)
            }
            Stmt::While { cond, body, .. } => {
                // Any var mutated inside the loop cannot keep pre-loop guards across iterations.
                self.invalidate_block_mutations(body);
                let l_cond = self.lbl("while_cond");
                let l_body = self.lbl("while_body");
                let l_end = self.lbl("while_end");
                ir.push_str(&format!("  br label %{}\n\n{}:\n", l_cond, l_cond));
                let c = self.emit_expr(cond, env, ir)?;
                ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    c.reg, l_body, l_end, l_body
                ));
                let saved_guards = (
                    self.lt_pairs.clone(),
                    self.gt_zero_vars.clone(),
                    self.strictly_lt_max.clone(),
                );
                self.push_cond_guards(cond, env);
                let mut body_env = env.clone();
                let (b_term, _) = self.emit_block(body, &mut body_env, ir)?;
                if !b_term {
                    ir.push_str(&format!("  br label %{}\n", l_cond));
                }
                self.lt_pairs = saved_guards.0;
                self.gt_zero_vars = saved_guards.1;
                self.strictly_lt_max = saved_guards.2;
                ir.push_str(&format!("\n{}:\n", l_end));
                Ok(false)
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let sv = self.emit_expr(start, env, ir)?;
                let ev = self.emit_expr(end, env, ir)?;
                let slot = self.tmp();
                ir.push_str(&format!("  {} = alloca i64\n", slot));
                ir.push_str(&format!("  store i64 {}, ptr {}\n", sv.reg, slot));
                let l_cond = self.lbl("for_cond");
                let l_body = self.lbl("for_body");
                let l_end = self.lbl("for_end");
                ir.push_str(&format!("  br label %{}\n\n{}:\n", l_cond, l_cond));
                let cur = self.tmp();
                let cmp = self.tmp();
                ir.push_str(&format!("  {} = load i64, ptr {}\n", cur, slot));
                ir.push_str(&format!("  {} = icmp ult i64 {}, {}\n", cmp, cur, ev.reg));
                ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    cmp, l_body, l_end, l_body
                ));
                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    LocalSlot {
                        ptr_reg: slot.clone(),
                        ty: TypeExpr::U64,
                    },
                );
                let (b_term, _) = self.emit_block(body, &mut body_env, ir)?;
                if !b_term {
                    let cur2 = self.tmp();
                    let next = self.tmp();
                    ir.push_str(&format!("  {} = load i64, ptr {}\n", cur2, slot));
                    // Induction variable guaranteed < end <= u64::MAX -> `add nuw` enables NEON SIMD!
                    ir.push_str(&format!("  {} = add nuw i64 {}, 1\n", next, cur2));
                    ir.push_str(&format!("  store i64 {}, ptr {}\n", next, slot));
                    ir.push_str(&format!("  br label %{}\n", l_cond));
                }
                ir.push_str(&format!("\n{}:\n", l_end));
                Ok(false)
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                // Outline `par_for` body into `@__axiom_parfor_K(i64 %lo, i64 %hi, ptr %ctx)` and
                // dispatch across Apple Silicon GCD / Linux POSIX pthreads via `@axiom_parallel_for`!
                let sv = self.emit_expr(start, env, ir)?;
                let ev = self.emit_expr(end, env, ir)?;

                let mut captured: Vec<(String, TypeExpr, String)> = Vec::new();
                for (name, slot) in env.iter() {
                    let lty = self.llvm_ty(&slot.ty);
                    if name != var && matches!(lty.as_str(), "i64" | "double" | "i1" | "ptr") {
                        captured.push((name.clone(), slot.ty.clone(), slot.ptr_reg.clone()));
                    }
                }

                let ctx_ptr = if captured.is_empty() {
                    "null".to_string()
                } else {
                    let arr = self.tmp();
                    ir.push_str(&format!("  {} = alloca [{} x i64]\n", arr, captured.len()));
                    for (idx, (_, ty, ptr_reg)) in captured.iter().enumerate() {
                        let lty = self.llvm_ty(ty);
                        let raw = self.tmp();
                        ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, lty, ptr_reg));
                        let boxed = self.box_ty_to_i64(&raw, ty, ir);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr [{} x i64], ptr {}, i64 0, i64 {}\n",
                            gep,
                            captured.len(),
                            arr,
                            idx
                        ));
                        ir.push_str(&format!("  store i64 {}, ptr {}\n", boxed, gep));
                    }
                    arr
                };

                self.par_counter += 1;
                let wname = format!("@__axiom_parfor_{}", self.par_counter);
                let mut wir = String::new();
                wir.push_str(&format!(
                    "define internal void {}(i64 %lo, i64 %hi, ptr %ctx) {{\nentry:\n",
                    wname
                ));
                let mut wenv: BTreeMap<String, LocalSlot> = BTreeMap::new();
                for (idx, (name, ty, _)) in captured.iter().enumerate() {
                    let gep = self.tmp();
                    let raw = self.tmp();
                    let slot = self.tmp();
                    let lty = self.llvm_ty(ty);
                    wir.push_str(&format!(
                        "  {} = getelementptr i64, ptr %ctx, i64 {}\n",
                        gep, idx
                    ));
                    wir.push_str(&format!("  {} = load i64, ptr {}\n", raw, gep));
                    let unboxed = self.unbox_i64_to_ty(&raw, ty, &mut wir);
                    wir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                    wir.push_str(&format!("  store {} {}, ptr {}\n", lty, unboxed, slot));
                    wenv.insert(
                        name.clone(),
                        LocalSlot {
                            ptr_reg: slot,
                            ty: ty.clone(),
                        },
                    );
                }

                let islot = self.tmp();
                wir.push_str(&format!("  {} = alloca i64\n", islot));
                wir.push_str(&format!("  store i64 %lo, ptr {}\n", islot));
                let l_cond = self.lbl("pf_cond");
                let l_body = self.lbl("pf_body");
                let l_end = self.lbl("pf_end");
                wir.push_str(&format!("  br label %{}\n\n{}:\n", l_cond, l_cond));
                let cur = self.tmp();
                let cmp = self.tmp();
                wir.push_str(&format!("  {} = load i64, ptr {}\n", cur, islot));
                wir.push_str(&format!("  {} = icmp ult i64 {}, %hi\n", cmp, cur));
                wir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    cmp, l_body, l_end, l_body
                ));
                wenv.insert(
                    var.clone(),
                    LocalSlot {
                        ptr_reg: islot.clone(),
                        ty: TypeExpr::U64,
                    },
                );
                let (b_term, _) = self.emit_block(body, &mut wenv, &mut wir)?;
                if !b_term {
                    let cur2 = self.tmp();
                    let next = self.tmp();
                    wir.push_str(&format!("  {} = load i64, ptr {}\n", cur2, islot));
                    wir.push_str(&format!("  {} = add nuw i64 {}, 1\n", next, cur2));
                    wir.push_str(&format!("  store i64 {}, ptr {}\n", next, islot));
                    wir.push_str(&format!("  br label %{}\n", l_cond));
                }
                wir.push_str(&format!("\n{}:\n  ret void\n}}\n\n", l_end));
                self.extra_fn_ir.push_str(&wir);

                ir.push_str(&format!(
                    "  call void @axiom_parallel_for(i64 {}, i64 {}, ptr {}, ptr {})\n",
                    sv.reg, ev.reg, wname, ctx_ptr
                ));
                Ok(false)
            }
            Stmt::Parallel { body, .. } => {
                // Outline disjoint statement branches into concurrent GCD / pthread tasks!
                let can_outline = body.stmts.len() >= 2
                    && body.stmts.len() <= 16
                    && body.stmts.iter().all(|s| {
                        !matches!(
                            s,
                            Stmt::Let { .. }
                                | Stmt::Return { .. }
                                | Stmt::Fail { .. }
                                | Stmt::Assign {
                                    target: LValue::Var(_, _) | LValue::Field { .. },
                                    ..
                                }
                        )
                    });
                if !can_outline {
                    let (term, _) = self.emit_block(body, env, ir)?;
                    return Ok(term);
                }

                let mut captured: Vec<(String, TypeExpr, String)> = Vec::new();
                for (name, slot) in env.iter() {
                    let lty = self.llvm_ty(&slot.ty);
                    if matches!(lty.as_str(), "i64" | "double" | "i1" | "ptr") {
                        captured.push((name.clone(), slot.ty.clone(), slot.ptr_reg.clone()));
                    }
                }
                let ctx_ptr = if captured.is_empty() {
                    "null".to_string()
                } else {
                    let arr = self.tmp();
                    ir.push_str(&format!("  {} = alloca [{} x i64]\n", arr, captured.len()));
                    for (idx, (_, ty, ptr_reg)) in captured.iter().enumerate() {
                        let lty = self.llvm_ty(ty);
                        let raw = self.tmp();
                        ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, lty, ptr_reg));
                        let boxed = self.box_ty_to_i64(&raw, ty, ir);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr [{} x i64], ptr {}, i64 0, i64 {}\n",
                            gep,
                            captured.len(),
                            arr,
                            idx
                        ));
                        ir.push_str(&format!("  store i64 {}, ptr {}\n", boxed, gep));
                    }
                    arr
                };

                let n = body.stmts.len();
                let fn_arr = self.tmp();
                let ctx_arr = self.tmp();
                ir.push_str(&format!("  {} = alloca [{} x ptr]\n", fn_arr, n));
                ir.push_str(&format!("  {} = alloca [{} x ptr]\n", ctx_arr, n));

                for (bi, stmt) in body.stmts.iter().enumerate() {
                    self.par_counter += 1;
                    let tname = format!("@__axiom_partask_{}", self.par_counter);
                    let mut tir = String::new();
                    tir.push_str(&format!(
                        "define internal void {}(ptr %ctx) {{\nentry:\n",
                        tname
                    ));
                    let mut tenv: BTreeMap<String, LocalSlot> = BTreeMap::new();
                    for (idx, (name, ty, _)) in captured.iter().enumerate() {
                        let gep = self.tmp();
                        let raw = self.tmp();
                        let slot = self.tmp();
                        let lty = self.llvm_ty(ty);
                        tir.push_str(&format!(
                            "  {} = getelementptr i64, ptr %ctx, i64 {}\n",
                            gep, idx
                        ));
                        tir.push_str(&format!("  {} = load i64, ptr {}\n", raw, gep));
                        let unboxed = self.unbox_i64_to_ty(&raw, ty, &mut tir);
                        tir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                        tir.push_str(&format!("  store {} {}, ptr {}\n", lty, unboxed, slot));
                        tenv.insert(
                            name.clone(),
                            LocalSlot {
                                ptr_reg: slot,
                                ty: ty.clone(),
                            },
                        );
                    }
                    let single = Block {
                        stmts: vec![stmt.clone()],
                        tail: None,
                        span: body.span,
                    };
                    let _ = self.emit_block(&single, &mut tenv, &mut tir)?;
                    tir.push_str("  ret void\n}\n\n");
                    self.extra_fn_ir.push_str(&tir);

                    let fgep = self.tmp();
                    let cgep = self.tmp();
                    ir.push_str(&format!(
                        "  {} = getelementptr [{} x ptr], ptr {}, i64 0, i64 {}\n",
                        fgep, n, fn_arr, bi
                    ));
                    ir.push_str(&format!("  store ptr {}, ptr {}\n", tname, fgep));
                    ir.push_str(&format!(
                        "  {} = getelementptr [{} x ptr], ptr {}, i64 0, i64 {}\n",
                        cgep, n, ctx_arr, bi
                    ));
                    ir.push_str(&format!("  store ptr {}, ptr {}\n", ctx_ptr, cgep));
                }

                ir.push_str(&format!(
                    "  call void @axiom_parallel_tasks(i64 {}, ptr {}, ptr {})\n",
                    n, fn_arr, ctx_arr
                ));
                Ok(false)
            }
            Stmt::Spawn { body, .. } => {
                // Outline `spawn { ... }` into heap-captured detached worker `@__axiom_spawn_K(ptr %ctx)`
                let mut captured: Vec<(String, TypeExpr, String)> = Vec::new();
                for (name, slot) in env.iter() {
                    let lty = self.llvm_ty(&slot.ty);
                    if matches!(lty.as_str(), "i64" | "double" | "i1" | "ptr") {
                        captured.push((name.clone(), slot.ty.clone(), slot.ptr_reg.clone()));
                    }
                }
                let ctx_ptr = if captured.is_empty() {
                    "null".to_string()
                } else {
                    let bytes = (captured.len() * 8) as u64;
                    let heap = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @malloc(i64 {})\n", heap, bytes));
                    for (idx, (_, ty, ptr_reg)) in captured.iter().enumerate() {
                        let lty = self.llvm_ty(ty);
                        let raw = self.tmp();
                        ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, lty, ptr_reg));
                        let boxed = self.box_ty_to_i64(&raw, ty, ir);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr i64, ptr {}, i64 {}\n",
                            gep, heap, idx
                        ));
                        ir.push_str(&format!("  store i64 {}, ptr {}\n", boxed, gep));
                    }
                    heap
                };
                self.par_counter += 1;
                let wname = format!("@__axiom_spawn_{}", self.par_counter);
                let mut wir = String::new();
                wir.push_str(&format!(
                    "define internal void {}(ptr %ctx) {{\nentry:\n",
                    wname
                ));
                let mut wenv: BTreeMap<String, LocalSlot> = BTreeMap::new();
                for (idx, (name, ty, _)) in captured.iter().enumerate() {
                    let gep = self.tmp();
                    let raw = self.tmp();
                    let slot = self.tmp();
                    let lty = self.llvm_ty(ty);
                    wir.push_str(&format!(
                        "  {} = getelementptr i64, ptr %ctx, i64 {}\n",
                        gep, idx
                    ));
                    wir.push_str(&format!("  {} = load i64, ptr {}\n", raw, gep));
                    let unboxed = self.unbox_i64_to_ty(&raw, ty, &mut wir);
                    wir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                    wir.push_str(&format!("  store {} {}, ptr {}\n", lty, unboxed, slot));
                    wenv.insert(
                        name.clone(),
                        LocalSlot {
                            ptr_reg: slot,
                            ty: ty.clone(),
                        },
                    );
                }
                if !captured.is_empty() {
                    wir.push_str("  call void @free(ptr %ctx)\n");
                }
                let _ = self.emit_block(body, &mut wenv, &mut wir)?;
                wir.push_str("  ret void\n}\n\n");
                self.extra_fn_ir.push_str(&wir);
                ir.push_str(&format!(
                    "  call void @axiom_spawn_task(ptr {}, ptr {})\n",
                    wname, ctx_ptr
                ));
                Ok(false)
            }
            Stmt::ForIn { .. } => Err("unlowered `for-in` in LLVM backend".into()),
            Stmt::Arena { body, .. } => {
                ir.push_str("  call void @axiom_arena_enter()\n");
                self.arena_depth += 1;
                let mut aenv = env.clone();
                let (term, _) = self.emit_block(body, &mut aenv, ir)?;
                self.arena_depth -= 1;
                if !term {
                    ir.push_str("  call void @axiom_arena_exit()\n");
                }
                Ok(term)
            }
            Stmt::ExprStmt { expr, .. } => {
                let _ = self.emit_expr(expr, env, ir)?;
                Ok(false)
            }
        }
    }

    fn emit_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, LocalSlot>,
        ir: &mut String,
    ) -> Result<LlvmVal, String> {
        match expr {
            Expr::IntLit(v, _) => Ok(LlvmVal {
                reg: v.to_string(),
                ty: if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                },
            }),
            Expr::FloatLit(bits, _) => Ok(LlvmVal {
                reg: format!("0x{:016X}", bits),
                ty: TypeExpr::F64,
            }),
            Expr::BoolLit(b, _) => Ok(LlvmVal {
                reg: if *b { "true" } else { "false" }.into(),
                ty: TypeExpr::Bool,
            }),
            Expr::StrLit(s, _) => {
                let sym = self.intern_str(s);
                Ok(LlvmVal {
                    reg: sym,
                    ty: TypeExpr::Str,
                })
            }
            Expr::UnitLit(_) => Ok(LlvmVal {
                reg: "0".into(),
                ty: TypeExpr::Unit,
            }),
            Expr::Var(name, _) => {
                let slot = env
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("codegen: unknown var '{}'", name))?;
                let lty = self.llvm_ty(&slot.ty);
                let out = self.tmp();
                ir.push_str(&format!("  {} = load {}, ptr {}\n", out, lty, slot.ptr_reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: slot.ty,
                })
            }
            Expr::Unary {
                op, expr: inner, ..
            } => {
                let v = self.emit_expr(inner, env, ir)?;
                let out = self.tmp();
                match op {
                    UnaryOp::Not => {
                        ir.push_str(&format!("  {} = xor i1 {}, true\n", out, v.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: TypeExpr::Bool,
                        })
                    }
                    UnaryOp::Neg => {
                        if v.ty == TypeExpr::F64 {
                            ir.push_str(&format!("  {} = fneg double {}\n", out, v.reg));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        } else {
                            ir.push_str(&format!("  {} = sub i64 0, {}\n", out, v.reg));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::I64,
                            })
                        }
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                if *op == BinOp::And || *op == BinOp::Or {
                    let l = self.emit_expr(lhs, env, ir)?;
                    let slot = self.tmp();
                    let l_rhs = self.lbl("sc_rhs");
                    let l_end = self.lbl("sc_end");
                    ir.push_str(&format!("  {} = alloca i1\n", slot));
                    ir.push_str(&format!("  store i1 {}, ptr {}\n", l.reg, slot));
                    if *op == BinOp::And {
                        ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                            l.reg, l_rhs, l_end, l_rhs
                        ));
                    } else {
                        ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                            l.reg, l_end, l_rhs, l_rhs
                        ));
                    }
                    let r = self.emit_expr(rhs, env, ir)?;
                    ir.push_str(&format!(
                        "  store i1 {}, ptr {}\n  br label %{}\n\n{}:\n",
                        r.reg, slot, l_end, l_end
                    ));
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = load i1, ptr {}\n", out, slot));
                    return Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    });
                }
                let l = self.emit_expr(lhs, env, ir)?;
                let r = self.emit_expr(rhs, env, ir)?;
                if l.ty == TypeExpr::F64 || r.ty == TypeExpr::F64 {
                    let out = self.tmp();
                    return match op {
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                            let instr = match op {
                                BinOp::Add => "fadd",
                                BinOp::Sub => "fsub",
                                BinOp::Mul => "fmul",
                                BinOp::Div => "fdiv",
                                _ => "frem",
                            };
                            ir.push_str(&format!(
                                "  {} = {} double {}, {}\n",
                                out, instr, l.reg, r.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            let pred = match op {
                                BinOp::Eq => "oeq",
                                BinOp::Ne => "one",
                                BinOp::Lt => "olt",
                                BinOp::Le => "ole",
                                BinOp::Gt => "ogt",
                                _ => "oge",
                            };
                            ir.push_str(&format!(
                                "  {} = fcmp {} double {}, {}\n",
                                out, pred, l.reg, r.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        _ => Err(format!("unsupported float op {:?}", op)),
                    };
                }
                let is_signed = l.ty == TypeExpr::I64 || r.ty == TypeExpr::I64;
                let res_ty = if is_signed {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                };
                match op {
                    BinOp::WrapAdd => {
                        let out = self.tmp();
                        ir.push_str(&format!("  {} = add i64 {}, {}\n", out, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: res_ty,
                        })
                    }
                    BinOp::WrapSub => {
                        let out = self.tmp();
                        ir.push_str(&format!("  {} = sub i64 {}, {}\n", out, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: res_ty,
                        })
                    }
                    BinOp::WrapMul => {
                        let out = self.tmp();
                        ir.push_str(&format!("  {} = mul i64 {}, {}\n", out, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: res_ty,
                        })
                    }
                    BinOp::Add => {
                        if !is_signed && self.binop_provably_no_overflow(BinOp::Add, lhs, rhs) {
                            self.elided_checks += 1;
                            let out = self.tmp();
                            ir.push_str(&format!("  {} = add nuw i64 {}, {}\n", out, l.reg, r.reg));
                            return Ok(LlvmVal {
                                reg: out,
                                ty: res_ty,
                            });
                        }
                        let reg = self.emit_checked_or_proven_arith(
                            AssignOp::AddAssign,
                            &l.reg,
                            &r.reg,
                            &res_ty,
                            ir,
                        );
                        Ok(LlvmVal { reg, ty: res_ty })
                    }
                    BinOp::Sub => {
                        if !is_signed && self.binop_provably_no_overflow(BinOp::Sub, lhs, rhs) {
                            self.elided_checks += 1;
                            let out = self.tmp();
                            ir.push_str(&format!("  {} = sub nuw i64 {}, {}\n", out, l.reg, r.reg));
                            return Ok(LlvmVal {
                                reg: out,
                                ty: res_ty,
                            });
                        }
                        let reg = self.emit_checked_or_proven_arith(
                            AssignOp::SubAssign,
                            &l.reg,
                            &r.reg,
                            &res_ty,
                            ir,
                        );
                        Ok(LlvmVal { reg, ty: res_ty })
                    }
                    BinOp::Mul => {
                        if !is_signed && self.binop_provably_no_overflow(BinOp::Mul, lhs, rhs) {
                            self.elided_checks += 1;
                            let out = self.tmp();
                            ir.push_str(&format!("  {} = mul nuw i64 {}, {}\n", out, l.reg, r.reg));
                            return Ok(LlvmVal {
                                reg: out,
                                ty: res_ty,
                            });
                        }
                        let reg = self.emit_checked_or_proven_mul(&l.reg, &r.reg, &res_ty, ir);
                        Ok(LlvmVal { reg, ty: res_ty })
                    }
                    BinOp::Div => {
                        let out = self.tmp();
                        let instr = if is_signed { "sdiv" } else { "udiv" };
                        ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: res_ty,
                        })
                    }
                    BinOp::Mod => {
                        let out = self.tmp();
                        let instr = if is_signed { "srem" } else { "urem" };
                        ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: res_ty,
                        })
                    }
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                        let out = self.tmp();
                        let instr = match op {
                            BinOp::BitAnd => "and",
                            BinOp::BitOr => "or",
                            BinOp::BitXor => "xor",
                            BinOp::Shl => "shl",
                            _ => {
                                if is_signed {
                                    "ashr"
                                } else {
                                    "lshr"
                                }
                            }
                        };
                        ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: res_ty,
                        })
                    }
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        let pred = match (op, is_signed) {
                            (BinOp::Eq, _) => "eq",
                            (BinOp::Ne, _) => "ne",
                            (BinOp::Lt, true) => "slt",
                            (BinOp::Lt, false) => "ult",
                            (BinOp::Le, true) => "sle",
                            (BinOp::Le, false) => "ule",
                            (BinOp::Gt, true) => "sgt",
                            (BinOp::Gt, false) => "ugt",
                            (BinOp::Ge, true) => "sge",
                            (BinOp::Ge, false) => "uge",
                            _ => unreachable!(),
                        };
                        let cmp_ty = if l.ty == TypeExpr::Bool { "i1" } else { "i64" };
                        let out = self.tmp();
                        ir.push_str(&format!(
                            "  {} = icmp {} {} {}, {}\n",
                            out, pred, cmp_ty, l.reg, r.reg
                        ));
                        Ok(LlvmVal {
                            reg: out,
                            ty: TypeExpr::Bool,
                        })
                    }
                    BinOp::And => {
                        let out = self.tmp();
                        ir.push_str(&format!("  {} = and i1 {}, {}\n", out, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: TypeExpr::Bool,
                        })
                    }
                    BinOp::Or => {
                        let out = self.tmp();
                        ir.push_str(&format!("  {} = or i1 {}, {}\n", out, l.reg, r.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: TypeExpr::Bool,
                        })
                    }
                }
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                // Direct SoA columnar load for `Table[key].field`!
                if let Expr::TableIndex { table, key, .. } = inner.as_ref() {
                    let kv = self.emit_expr(key, env, ir)?;
                    let fty = self.tables[table]
                        .fields
                        .iter()
                        .find(|f| &f.name == field)
                        .map(|f| f.ty.clone())
                        .unwrap_or(TypeExpr::U64);
                    let lty = self.llvm_ty(&fty);
                    let load_ty = if lty == "ptr" { "ptr" } else { "i64" };
                    let arr = self.tmp();
                    let gep = self.tmp();
                    let raw = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n",
                        arr, table, field
                    ));
                    ir.push_str(&format!(
                        "  {} = getelementptr inbounds {}, ptr {}, i64 {}\n",
                        gep, load_ty, arr, kv.reg
                    ));
                    ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, load_ty, gep));
                    if lty == "i1" {
                        let b = self.tmp();
                        ir.push_str(&format!("  {} = trunc i64 {} to i1\n", b, raw));
                        return Ok(LlvmVal { reg: b, ty: fty });
                    }
                    return Ok(LlvmVal { reg: raw, ty: fty });
                }

                let base = self.emit_expr(inner, env, ir)?;
                match &base.ty {
                    TypeExpr::Named(sname) => {
                        let sdef = self.structs[sname].clone();
                        let fidx = sdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| format!("missing field {}.{}", sname, field))?;
                        let fty = sdef.fields[fidx].ty.clone();
                        let out = self.tmp();
                        ir.push_str(&format!(
                            "  {} = extractvalue %struct.{} {}, {}\n",
                            out, sname, base.reg, fidx
                        ));
                        Ok(LlvmVal { reg: out, ty: fty })
                    }
                    TypeExpr::Typestate(ts_name, var_name) => {
                        let ts = self.typestates[ts_name].clone();
                        let vdef = ts
                            .variants
                            .iter()
                            .find(|v| &v.name == var_name)
                            .ok_or_else(|| format!("missing variant {}<{}>", ts_name, var_name))?;
                        let fidx = vdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| {
                                format!("missing field {}<{}>.{}", ts_name, var_name, field)
                            })?;
                        let fty = vdef.fields[fidx].ty.clone();
                        let raw = self.tmp();
                        ir.push_str(&format!(
                            "  {} = extractvalue %ts.{} {}, 1, {}\n",
                            raw, ts_name, base.reg, fidx
                        ));
                        let out = self.unbox_i64_to_ty(&raw, &fty, ir);
                        Ok(LlvmVal { reg: out, ty: fty })
                    }
                    other => Err(format!("codegen: field access on {:?}", other)),
                }
            }
            Expr::StructLit { name, fields, .. } => {
                let sdef = self.structs[name].clone();
                let mut agg = "undef".to_string();
                for (idx, fdef) in sdef.fields.iter().enumerate() {
                    let fexpr = fields
                        .iter()
                        .find(|(k, _)| k == &fdef.name)
                        .map(|(_, e)| e)
                        .ok_or_else(|| format!("missing field {} in {}", fdef.name, name))?;
                    let fv = self.emit_expr(fexpr, env, ir)?;
                    let cv = self.coerce_val(fv, &fdef.ty, ir);
                    let next = self.tmp();
                    ir.push_str(&format!(
                        "  {} = insertvalue %struct.{} {}, {} {}, {}\n",
                        next,
                        name,
                        agg,
                        self.llvm_ty(&fdef.ty),
                        cv.reg,
                        idx
                    ));
                    agg = next;
                }
                Ok(LlvmVal {
                    reg: agg,
                    ty: TypeExpr::Named(name.clone()),
                })
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let ts = self.typestates[typestate].clone();
                let vidx = ts
                    .variants
                    .iter()
                    .position(|v| &v.name == variant)
                    .ok_or_else(|| format!("missing variant {}.{}", typestate, variant))?;
                let vdef = ts.variants[vidx].clone();
                let _max_f = self.ts_max_fields(typestate);
                let init = self.tmp();
                ir.push_str(&format!(
                    "  {} = insertvalue %ts.{} zeroinitializer, i64 {}, 0\n",
                    init, typestate, vidx
                ));
                let mut agg = init;
                for (fidx, fdef) in vdef.fields.iter().enumerate() {
                    if let Some((_, fexpr)) = fields.iter().find(|(k, _)| k == &fdef.name) {
                        let fv = self.emit_expr(fexpr, env, ir)?;
                        let boxed = self.box_ty_to_i64(&fv.reg, &fdef.ty, ir);
                        let next = self.tmp();
                        ir.push_str(&format!(
                            "  {} = insertvalue %ts.{} {}, i64 {}, 1, {}\n",
                            next, typestate, agg, boxed, fidx
                        ));
                        agg = next;
                    }
                }
                Ok(LlvmVal {
                    reg: agg,
                    ty: TypeExpr::Typestate(typestate.clone(), variant.clone()),
                })
            }
            Expr::Call { callee, args, .. } => {
                if (callee == "secret" || callee == "taint") && args.len() == 1 {
                    return self.emit_expr(&args[0].expr, env, ir);
                }
                if callee == "assert" && args.len() == 1 {
                    let c = self.emit_expr(&args[0].expr, env, ir)?;
                    let l_ok = self.lbl("assert_ok");
                    let l_fail = self.lbl("assert_fail");
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n  call void @exit(i32 102)\n  unreachable\n\n{}:\n",
                        c.reg, l_ok, l_fail, l_fail, l_ok
                    ));
                    return Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    });
                }
                if callee == "assert_eq" && args.len() == 2 {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let cmp = self.tmp();
                    let l_ok = self.lbl("assert_ok");
                    let l_fail = self.lbl("assert_fail");
                    if a.ty == TypeExpr::F64 {
                        ir.push_str(&format!(
                            "  {} = fcmp oeq double {}, {}\n",
                            cmp, a.reg, b.reg
                        ));
                    } else {
                        ir.push_str(&format!("  {} = icmp eq i64 {}, {}\n", cmp, a.reg, b.reg));
                    }
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n  call void @exit(i32 102)\n  unreachable\n\n{}:\n",
                        cmp, l_ok, l_fail, l_fail, l_ok
                    ));
                    return Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    });
                }
                if let Some(ef) = self.extern_fns.get(callee).cloned() {
                    let mut arg_strs = Vec::new();
                    for (arg, param) in args.iter().zip(ef.params.iter()) {
                        let v = self.emit_expr(&arg.expr, env, ir)?;
                        let cv = self.coerce_val(v, &param.ty, ir);
                        arg_strs.push(format!("{} {}", self.llvm_ty(&param.ty), cv.reg));
                    }
                    let rty = self.llvm_ty(&ef.ret_ty);
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call {} @{}({})\n",
                        out,
                        rty,
                        ef.name,
                        arg_strs.join(", ")
                    ));
                    return Ok(LlvmVal {
                        reg: out,
                        ty: ef.ret_ty,
                    });
                }
                let target = self
                    .fns
                    .get(callee)
                    .cloned()
                    .ok_or_else(|| format!("codegen: unknown fn '{}'", callee))?;
                let mut arg_strs = Vec::new();
                for (arg, param) in args.iter().zip(target.params.iter()) {
                    if param.mode == ParamMode::Mut {
                        if let Expr::Var(vname, _) = &arg.expr {
                            let slot = env
                                .get(vname)
                                .ok_or_else(|| format!("codegen: unknown mut var '{}'", vname))?;
                            arg_strs.push(format!("ptr {}", slot.ptr_reg));
                        } else {
                            return Err("codegen: mut arg must be a variable".into());
                        }
                    } else {
                        let v = self.emit_expr(&arg.expr, env, ir)?;
                        let cv = self.coerce_val(v, &param.ty, ir);
                        arg_strs.push(format!("{} {}", self.llvm_ty(&param.ty), cv.reg));
                    }
                }
                let rty = self.llvm_ty(&target.ret_ty);
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {} = call {} @axiom_fn_{}({})\n",
                    out,
                    rty,
                    callee,
                    arg_strs.join(", ")
                ));
                Ok(LlvmVal {
                    reg: out,
                    ty: target.ret_ty,
                })
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => match (receiver.as_str(), method.as_str()) {
                ("Clock", "now") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @__axiom_clock_now()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Clock", "elapsed_us") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_timer_us()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "len") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_len(ptr {})\n",
                        out, s.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "eq") => {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_eq(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, a.reg, b.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "contains") => {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_contains(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, a.reg, b.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "concat") => {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_concat(ptr {}, ptr {})\n",
                        out, a.reg, b.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Str", "to_u64") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_to_u64(ptr {})\n",
                        out, s.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "slice") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let st = self.emit_expr(&args[1].expr, env, ir)?;
                    let en = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_slice(ptr {}, i64 {}, i64 {})\n",
                        out, s.reg, st.reg, en.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Str", "trim") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_trim(ptr {})\n",
                        out, s.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Str", "starts_with") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let p = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_starts_with(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, s.reg, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "ends_with") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let p = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_ends_with(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, s.reg, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "replace") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let f = self.emit_expr(&args[1].expr, env, ir)?;
                    let t = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_replace(ptr {}, ptr {}, ptr {})\n",
                        out, s.reg, f.reg, t.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Time", "now_ms") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_time_now_ms()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Time", "now_ns") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_time_now_ns()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Fs", "read_text") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_fs_read_text(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Fs", "write_text") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_fs_write_text(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, p.reg, c.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Json", "parse") => {
                    let j = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_json_parse(ptr {})\n",
                        out, j.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("JsonDoc".into()),
                    })
                }
                ("Json", "get_u64") => {
                    let j = self.emit_expr(&args[0].expr, env, ir)?;
                    let k = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_json_get_u64(ptr {}, ptr {})\n",
                        out, j.reg, k.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                    })
                }
                ("Json", "get_str") => {
                    let j = self.emit_expr(&args[0].expr, env, ir)?;
                    let k = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_json_get_str(ptr {}, ptr {})\n",
                        out, j.reg, k.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Str", "byte_at") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let i = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_byte_at(ptr {}, i64 {})\n",
                        out, s.reg, i.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "eq_slice") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let st = self.emit_expr(&args[1].expr, env, ir)?;
                    let ln = self.emit_expr(&args[2].expr, env, ir)?;
                    let lit = self.emit_expr(&args[3].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_str_eq_slice(ptr {}, i64 {}, i64 {}, ptr {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, s.reg, st.reg, ln.reg, lit.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "slice_eq") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let s1 = self.emit_expr(&args[1].expr, env, ir)?;
                    let l1 = self.emit_expr(&args[2].expr, env, ir)?;
                    let s2 = self.emit_expr(&args[3].expr, env, ir)?;
                    let l2 = self.emit_expr(&args[4].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_str_slice_eq(ptr {}, i64 {}, i64 {}, i64 {}, i64 {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, s.reg, s1.reg, l1.reg, s2.reg, l2.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Io", "argc") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_io_argc()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Io", "arg") => {
                    let idx = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_io_arg(i64 {})\n",
                        out, idx.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Io", "read_file") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_io_read_file(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Io", "read_sibling") => {
                    let bp = self.emit_expr(&args[0].expr, env, ir)?;
                    let s = self.emit_expr(&args[1].expr, env, ir)?;
                    let st = self.emit_expr(&args[2].expr, env, ir)?;
                    let ln = self.emit_expr(&args[3].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_io_read_sibling(ptr {}, ptr {}, i64 {}, i64 {})\n",
                        out, bp.reg, s.reg, st.reg, ln.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Io", "check_z3_buf") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_io_check_z3_buf()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Out", "reset") => {
                    ir.push_str("  call void @axiom_out_reset()\n");
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "str") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_out_str(ptr {})\n", s.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "u64") => {
                    let v = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_out_u64(i64 {})\n", v.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "byte") => {
                    let v = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_out_byte(i64 {})\n", v.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "snapshot") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_out_snapshot()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Out", "sign_macho") => {
                    let lim = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_out_sign_macho(i64 {})\n",
                        lim.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "append_cert") => {
                    let tgt = self.emit_expr(&args[0].expr, env, ir)?;
                    let cnt = self.emit_expr(&args[1].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_out_append_cert(ptr {}, i64 {})\n",
                        tgt.reg, cnt.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "slice") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let st = self.emit_expr(&args[1].expr, env, ir)?;
                    let ln = self.emit_expr(&args[2].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_out_slice(ptr {}, i64 {}, i64 {})\n",
                        s.reg, st.reg, ln.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "len") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_out_len()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Out", "write_file") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_out_write_file(ptr {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Out", "write_exec_file") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_out_write_exec_file(ptr {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                (tbl, "clear") if self.tables.contains_key(tbl) => {
                    ir.push_str(&format!("  store i64 0, ptr @tbl_{}_len\n", tbl));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Rand", "next_u64") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @__axiom_rng_next()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("AuditLog", "record") => {
                    for a in args {
                        let _ = self.emit_expr(&a.expr, env, ir)?;
                    }
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @__axiom_audit_next()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Gpu", "matmul_f32") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f32(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "matmul_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "matmul_f16_relu") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f16_relu(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "matmul_f16_gelu") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f16_gelu(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "rmsnorm") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_rmsnorm(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "mlp_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_mlp_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "softmax") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_softmax(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "flash_attention_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_flash_attention_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "transformer_block_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_transformer_block_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "gemv_q4_f16") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_gemv_q4_f16(i64 {}, i64 {})\n",
                        out, r.reg, c.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Net", "http_serve") => {
                    let port = self.emit_expr(&args[0].expr, env, ir)?;
                    let body = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_net_http_serve_bg(i64 {}, ptr {})\n",
                        out, port.reg, body.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Net", "http_get") => {
                    let host = self.emit_expr(&args[0].expr, env, ir)?;
                    let port = self.emit_expr(&args[1].expr, env, ir)?;
                    let path = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_net_http_get(ptr {}, i64 {}, ptr {})\n",
                        out, host.reg, port.reg, path.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Net", "http_post") => {
                    let host = self.emit_expr(&args[0].expr, env, ir)?;
                    let port = self.emit_expr(&args[1].expr, env, ir)?;
                    let path = self.emit_expr(&args[2].expr, env, ir)?;
                    let body = self.emit_expr(&args[3].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_net_http_post(ptr {}, i64 {}, ptr {}, ptr {})\n",
                        out, host.reg, port.reg, path.reg, body.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Vec", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_vec_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Vec".into()),
                    })
                }
                ("Vec", "new_f64") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_vec_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Vec<f64>".into()),
                    })
                }
                ("Vec", "new_str") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_vec_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Vec<str>".into()),
                    })
                }
                ("Map", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_map_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Map".into()),
                    })
                }
                ("Map", "new_str") | ("StrMap", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_smap_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Map<str,u64>".into()),
                    })
                }
                ("Channel", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_chan_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Channel".into()),
                    })
                }
                (recv, "new") if recv.starts_with("Channel<") && recv.ends_with('>') => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_chan_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named(recv.to_string()),
                    })
                }
                (recv, "new") if recv.starts_with("Map<") && recv.ends_with('>') => {
                    let out = self.tmp();
                    let sym = if recv.starts_with("Map<str,") {
                        "axiom_smap_new"
                    } else {
                        "axiom_map_new"
                    };
                    ir.push_str(&format!("  {} = call ptr @{}()\n", out, sym));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named(recv.to_string()),
                    })
                }
                ("Ctx", "alloc") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_ctx_alloc(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Ctx".into()),
                    })
                }
                ("Ctx", "set") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let idx = self.emit_expr(&args[1].expr, env, ir)?;
                    let val = self.emit_expr(&args[2].expr, env, ir)?;
                    let boxed = self.box_ty_to_i64(&val.reg, &val.ty, ir);
                    ir.push_str(&format!(
                        "  call void @axiom_ctx_set(ptr {}, i64 {}, i64 {})\n",
                        p.reg, idx.reg, boxed
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Ctx", m)
                    if matches!(m, "get_u64" | "get_i64" | "get_f64" | "get_bool" | "get_ptr") =>
                {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let idx = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_ctx_get(ptr {}, i64 {})\n",
                        raw, p.reg, idx.reg
                    ));
                    let target_ty = match m {
                        "get_f64" => TypeExpr::F64,
                        "get_i64" => TypeExpr::I64,
                        "get_bool" => TypeExpr::Bool,
                        "get_ptr" => TypeExpr::Named("Ctx".into()),
                        _ => TypeExpr::U64,
                    };
                    let unboxed = self.unbox_i64_to_ty(&raw, &target_ty, ir);
                    Ok(LlvmVal {
                        reg: unboxed,
                        ty: target_ty,
                    })
                }
                ("Ctx", "free") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_ctx_free(ptr {})\n", p.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Task", "spawn") => {
                    let wname = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: Task.spawn expects worker fn name".into()),
                    };
                    let ctx = self.emit_expr(&args[1].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_spawn_task(ptr @axiom_fn_{}, ptr {})\n",
                        wname, ctx.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Task", "join_all") => {
                    ir.push_str("  call void @axiom_spawn_wait_all()\n");
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Tensor", "zeros") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_zeros(i64 {}, i64 {})\n",
                        out, r.reg, c.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("Tensor", "fill") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let v = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_fill(i64 {}, i64 {}, double {})\n",
                        out, r.reg, c.reg, v.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("Tensor", "arange") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_arange(i64 {}, i64 {})\n",
                        out, r.reg, c.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("Tensor", "load_gguf") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_load_gguf(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("KvCache", "new") => {
                    let ms = self.emit_expr(&args[0].expr, env, ir)?;
                    let hd = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_kv_new(i64 {}, i64 {})\n",
                        out, ms.reg, hd.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("KvCache".into()),
                    })
                }
                ("HttpRouter", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_http_router_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("HttpRouter".into()),
                    })
                }
                ("Gguf", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_gguf_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Gguf".into()),
                    })
                }
                ("Gguf", "open") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_gguf_open(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Gguf".into()),
                    })
                }
                ("Arena", "freed_bytes") => {
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_arena_freed_bytes()\n",
                        out
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Mem", "live_allocs") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_mem_live_allocs()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Mem", "freed_allocs") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_mem_freed_allocs()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Tokenizer", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_tokenizer_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tokenizer".into()),
                    })
                }
                ("Console", "print") => {
                    for (idx, a) in args.iter().enumerate() {
                        if idx > 0 {
                            ir.push_str("  call i32 (ptr, ...) @printf(ptr @.fmt_sp)\n");
                        }
                        let v = self.emit_expr(&a.expr, env, ir)?;
                        let lty = self.llvm_ty(&v.ty);
                        if lty == "ptr" {
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_str, ptr {})\n",
                                v.reg
                            ));
                        } else if lty == "double" {
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_f64, double {})\n",
                                v.reg
                            ));
                        } else if lty == "i64" {
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_u64, i64 {})\n",
                                v.reg
                            ));
                        } else if lty == "i1" {
                            let ext = self.tmp();
                            ir.push_str(&format!("  {} = zext i1 {} to i64\n", ext, v.reg));
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_u64, i64 {})\n",
                                ext
                            ));
                        } else {
                            // Typestate tag summary
                            let tag = self.tmp();
                            ir.push_str(&format!(
                                "  {} = extractvalue {} {}, 0\n",
                                tag, lty, v.reg
                            ));
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_u64, i64 {})\n",
                                tag
                            ));
                        }
                    }
                    ir.push_str("  call i32 (ptr, ...) @printf(ptr @.fmt_nl)\n");
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "insert") if self.tables.contains_key(tbl) => {
                    let tdef = self.tables[tbl].clone();
                    let mut arg_strs = Vec::new();
                    for (arg, col) in args.iter().zip(tdef.fields.iter()) {
                        let v = self.emit_expr(&arg.expr, env, ir)?;
                        let cv = self.coerce_val(v, &col.ty, ir);
                        arg_strs.push(format!("{} {}", self.llvm_ty(&col.ty), cv.reg));
                    }
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @__axiom_tbl_{}_insert({})\n",
                        out,
                        tbl,
                        arg_strs.join(", ")
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Key(tbl.into()),
                    })
                }
                (tbl, "len") if self.tables.contains_key(tbl) => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = load i64, ptr @tbl_{}_len\n", out, tbl));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                (tbl, "reserve") if self.tables.contains_key(tbl) => {
                    let cap = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @__axiom_tbl_{}_reserve(i64 {})\n",
                        tbl, cap.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "fill_seq") if self.tables.contains_key(tbl) => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let start = self.emit_expr(&args[1].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @__axiom_tbl_{}_fill_seq(i64 {}, i64 {})\n",
                        tbl, n.reg, start.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "sum") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: sum expects column ident".into()),
                    };
                    let ptr = self.tmp();
                    let len = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           {} = call i64 @axiom_parallel_sum_u64(ptr {}, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, out, ptr, len
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                (tbl, "add_all") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: add_all expects column ident".into()),
                    };
                    let delta = self.emit_expr(&args[1].expr, env, ir)?;
                    let ptr = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_map_u64(ptr {}, i64 {}, i64 1, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, ptr, len, delta.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "map_gpu") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: map_gpu expects column ident".into()),
                    };
                    let mul = self.emit_expr(&args[1].expr, env, ir)?;
                    let add = self.emit_expr(&args[2].expr, env, ir)?;
                    let ptr = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_map_u64(ptr {}, i64 {}, i64 {}, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, ptr, len, mul.reg, add.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "map_reduce_sum_gpu") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: map_reduce_sum_gpu expects column ident".into()),
                    };
                    let mul = self.emit_expr(&args[1].expr, env, ir)?;
                    let add = self.emit_expr(&args[2].expr, env, ir)?;
                    let ptr = self.tmp();
                    let len = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           {} = call i64 @axiom_gpu_map_reduce_sum_u64(ptr {}, i64 {}, i64 {}, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, out, ptr, len, mul.reg, add.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                (tbl, "gpu_apply") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply expects column ident".into()),
                    };
                    let gpu_fn_name = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply expects @gpu fn name".into()),
                    };
                    let gfn = self
                        .fns
                        .get(&gpu_fn_name)
                        .cloned()
                        .ok_or_else(|| format!("codegen: unknown @gpu fn '{}'", gpu_fn_name))?;
                    let compiled = compile_gpu_fn_to_msl(&gfn)?;
                    if !self.metal_kernels.contains(&compiled.kernel_name) {
                        self.metal_kernels.push(compiled.kernel_name.clone());
                    }
                    let msl_sym = self.intern_str(&compiled.msl_source);
                    let kname_sym = self.intern_str(&compiled.kernel_name);
                    let arg1_reg = if let Some(a2) = args.get(2) {
                        self.emit_expr(&a2.expr, env, ir)?.reg
                    } else {
                        "0".to_string()
                    };
                    let ptr = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_run_custom_msl(ptr {}, i64 {}, i64 {}, ptr {}, ptr {}, ptr @axiom_fn_{})\n",
                        ptr, tbl, col_name, len, tbl, ptr, len, arg1_reg, msl_sym, kname_sym, gpu_fn_name
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "gpu_apply2") if self.tables.contains_key(tbl) => {
                    let col_a = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply2 expects first column ident".into()),
                    };
                    let col_b = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply2 expects second column ident".into()),
                    };
                    let gpu_fn_name = match args.get(2).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply2 expects @gpu fn name".into()),
                    };
                    let gfn = self
                        .fns
                        .get(&gpu_fn_name)
                        .cloned()
                        .ok_or_else(|| format!("codegen: unknown @gpu fn '{}'", gpu_fn_name))?;
                    let compiled = crate::backend::codegen_metal::compile_gpu_fn2_to_msl(&gfn)?;
                    if !self.metal_kernels.contains(&compiled.kernel_name) {
                        self.metal_kernels.push(compiled.kernel_name.clone());
                    }
                    let msl_sym = self.intern_str(&compiled.msl_source);
                    let kname_sym = self.intern_str(&compiled.kernel_name);
                    let arg1_reg = if let Some(a3) = args.get(3) {
                        self.emit_expr(&a3.expr, env, ir)?.reg
                    } else {
                        "0".to_string()
                    };
                    let ptr_a = self.tmp();
                    let ptr_b = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_run_custom_msl2(ptr {}, ptr {}, i64 {}, i64 {}, ptr {}, ptr {}, ptr @axiom_fn_{})\n",
                        ptr_a, tbl, col_a, ptr_b, tbl, col_b, len, tbl, ptr_a, ptr_b, len, arg1_reg, msl_sym, kname_sym, gpu_fn_name
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                _ if method == "__drop" && env.contains_key(receiver) => {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let sym = match &env[receiver].ty {
                        TypeExpr::Named(n) if n.starts_with("Channel<") => Some("axiom_chan_drop"),
                        TypeExpr::Named(n) if n.starts_with("Map<str,") => Some("axiom_smap_drop"),
                        TypeExpr::Named(n) if n.starts_with("Map<") => Some("axiom_map_drop"),
                        TypeExpr::Named(n) => match n.as_str() {
                            "Vec" | "Vec<f64>" | "Vec<str>" => Some("axiom_vec_drop"),
                            "Map" => Some("axiom_map_drop"),
                            "Map<str,u64>" | "Map<str, u64>" | "StrMap" => Some("axiom_smap_drop"),
                            "Channel" => Some("axiom_chan_drop"),
                            "Tensor" => Some("axiom_tensor_drop"),
                            "KvCache" => Some("axiom_kv_drop"),
                            "Gguf" => Some("axiom_gguf_drop"),
                            "HttpRouter" => Some("axiom_http_router_drop"),
                            "Tokenizer" => Some("axiom_tokenizer_drop"),
                            "JsonDoc" => Some("axiom_json_doc_drop"),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(dsym) = sym {
                        let h = self.tmp();
                        ir.push_str(&format!(
                            "  {} = load ptr, ptr {}\n  call void @{}(ptr {})\n",
                            h, slot_ptr, dsym, h
                        ));
                    }
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Vec".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "push" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            self.emit_inline_vec_push(&h, &v.reg, ir);
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.emit_inline_vec_get(
                                &h,
                                &idx.reg,
                                method == "get_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let val = self.emit_expr(&args[1].expr, env, ir)?;
                            self.emit_inline_vec_set(
                                &h,
                                &idx.reg,
                                &val.reg,
                                method == "set_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.emit_inline_vec_len(&h, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "pop" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_vec_pop(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "sum" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_vec_sum(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Vec method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Map".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "set" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_map_set(ptr {}, i64 {}, i64 {})\n",
                                h, k.reg, v.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_map_get(ptr {}, i64 {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "has" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_map_has(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_map_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "remove" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_map_remove(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        _ => Err(format!("codegen: unknown Map method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Vec<f64>".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "push" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::F64, ir);
                            self.emit_inline_vec_push(&h, &bits, ir);
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.emit_inline_vec_get(
                                &h,
                                &idx.reg,
                                method == "get_unchecked",
                                ir,
                            );
                            let out = self.tmp();
                            ir.push_str(&format!("  {} = bitcast i64 {} to double\n", out, raw));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::F64, ir);
                            self.emit_inline_vec_set(
                                &h,
                                &idx.reg,
                                &bits,
                                method == "set_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.emit_inline_vec_len(&h, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "sum" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_vec_sum_f64(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Vec<f64> method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Vec<str>".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "push" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::Str, ir);
                            self.emit_inline_vec_push(&h, &bits, ir);
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.emit_inline_vec_get(
                                &h,
                                &idx.reg,
                                method == "get_unchecked",
                                ir,
                            );
                            let out = self.tmp();
                            ir.push_str(&format!("  {} = inttoptr i64 {} to ptr\n", out, raw));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Str,
                            })
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::Str, ir);
                            self.emit_inline_vec_set(
                                &h,
                                &idx.reg,
                                &bits,
                                method == "set_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.emit_inline_vec_len(&h, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Vec<str> method '{}'", method)),
                    }
                }
                _ if env.get(receiver).is_some_and(|s| {
                    matches!(&s.ty, TypeExpr::Named(n) if crate::verify::check::parse_map_kv_tys(n).is_some())
                }) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let (kty, vty) = match &env[receiver].ty {
                        TypeExpr::Named(n) => {
                            crate::verify::check::parse_map_kv_tys(n).unwrap()
                        }
                        _ => unreachable!(),
                    };
                    let is_str_key = kty == TypeExpr::Str;
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "set" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            let vboxed = self.box_ty_to_i64(&v.reg, &vty, ir);
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  call void @axiom_smap_set(ptr {}, ptr {}, i64 {})\n",
                                    h, k.reg, vboxed
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  call void @axiom_map_set(ptr {}, i64 {}, i64 {})\n",
                                    h, k.reg, vboxed
                                ));
                            }
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_smap_get(ptr {}, ptr {})\n",
                                    raw, h, k.reg
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_map_get(ptr {}, i64 {})\n",
                                    raw, h, k.reg
                                ));
                            }
                            let out = self.unbox_i64_to_ty(&raw, &vty, ir);
                            Ok(LlvmVal { reg: out, ty: vty })
                        }
                        "has" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_smap_has(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  {} = call i8 @axiom_map_has(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            }
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "remove" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_smap_remove(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  {} = call i8 @axiom_map_remove(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            }
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            let sym = if is_str_key {
                                "axiom_smap_len"
                            } else {
                                "axiom_map_len"
                            };
                            ir.push_str(&format!("  {} = call i64 @{}(ptr {})\n", out, sym, h));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Map method '{}'", method)),
                    }
                }
                _ if env.get(receiver).is_some_and(|s| {
                    matches!(&s.ty, TypeExpr::Named(n) if crate::verify::check::parse_channel_elem_ty(n).is_some())
                }) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let elem_ty = match &env[receiver].ty {
                        TypeExpr::Named(n) => {
                            crate::verify::check::parse_channel_elem_ty(n).unwrap()
                        }
                        _ => unreachable!(),
                    };
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "__retain" => {
                            ir.push_str(&format!("  call void @axiom_chan_retain(ptr {})\n", h));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "send" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            let boxed = self.box_ty_to_i64(&v.reg, &elem_ty, ir);
                            ir.push_str(&format!(
                                "  call void @axiom_chan_send(ptr {}, i64 {})\n",
                                h, boxed
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "recv" => {
                            let raw = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_chan_recv(ptr {})\n",
                                raw, h
                            ));
                            let out = self.unbox_i64_to_ty(&raw, &elem_ty, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: elem_ty,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_chan_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Channel method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Tensor".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "rows" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_rows(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "cols" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_cols(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "get" => {
                            let r = self.emit_expr(&args[0].expr, env, ir)?;
                            let c = self.emit_expr(&args[1].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_tensor_get(ptr {}, i64 {}, i64 {})\n",
                                out, h, r.reg, c.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "set" => {
                            let r = self.emit_expr(&args[0].expr, env, ir)?;
                            let c = self.emit_expr(&args[1].expr, env, ir)?;
                            let v = self.emit_expr(&args[2].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_tensor_set(ptr {}, i64 {}, i64 {}, double {})\n",
                                h, r.reg, c.reg, v.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "sum" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_tensor_sum(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "add" => {
                            let b = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_add(ptr {}, ptr {})\n",
                                out, h, b.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "matmul" => {
                            let b = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_matmul(ptr {}, ptr {})\n",
                                out, h, b.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "gelu" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_gelu(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "softmax" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_softmax(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "rmsnorm" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_rmsnorm(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "mse_loss" => {
                            let tgt = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_tensor_mse_loss(ptr {}, ptr {})\n",
                                out, h, tgt.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "backward_mse" => {
                            let tgt = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_backward_mse(ptr {}, ptr {})\n",
                                out, h, tgt.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "linear_backward_w" => {
                            let dy = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_linear_backward_w(ptr {}, ptr {})\n",
                                out, h, dy.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "sgd_step" => {
                            let g = self.emit_expr(&args[0].expr, env, ir)?;
                            let lr = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_tensor_sgd_step(ptr {}, ptr {}, double {})\n",
                                h, g.reg, lr.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "save_gguf" => {
                            let p = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_save_gguf(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                raw, h, p.reg, out, raw
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "quantize_q4" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_quantize_q4(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "matmul_q4" => {
                            let x = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_matmul_q4(ptr {}, ptr {})\n",
                                out, h, x.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "transpose" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_transpose(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "silu" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_silu(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "rope" => {
                            let pos = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_rope(ptr {}, i64 {})\n",
                                out, h, pos.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "argmax" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_argmax(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Tensor method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("KvCache".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "append" => {
                            let kt = self.emit_expr(&args[0].expr, env, ir)?;
                            let vt = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_kv_append(ptr {}, ptr {}, ptr {})\n",
                                h, kt.reg, vt.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_kv_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "attend" => {
                            let qt = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_kv_attend(ptr {}, ptr {})\n",
                                out, h, qt.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        _ => Err(format!("codegen: unknown KvCache method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("HttpRouter".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "route" => {
                            let path = self.emit_expr(&args[0].expr, env, ir)?;
                            let body = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_http_router_route(ptr {}, ptr {}, ptr {})\n",
                                h, path.reg, body.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "route_method" => {
                            let m = self.emit_expr(&args[0].expr, env, ir)?;
                            let path = self.emit_expr(&args[1].expr, env, ir)?;
                            let body = self.emit_expr(&args[2].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_http_router_route_method(ptr {}, ptr {}, ptr {}, ptr {})\n",
                                h, m.reg, path.reg, body.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "route_fn" => {
                            let m = self.emit_expr(&args[0].expr, env, ir)?;
                            let path = self.emit_expr(&args[1].expr, env, ir)?;
                            let fn_name = match &args[2].expr {
                                Expr::Var(n, _) => n.clone(),
                                _ => {
                                    return Err(
                                        "codegen: HttpRouter.route_fn expects a function name"
                                            .into(),
                                    )
                                }
                            };
                            ir.push_str(&format!(
                                "  call void @axiom_http_router_route_fn(ptr {}, ptr {}, ptr {}, ptr @axiom_fn_{})\n",
                                h, m.reg, path.reg, fn_name
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "serve" => {
                            let port = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_http_router_serve(ptr {}, i64 {})\n",
                                out, h, port.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "serve_async" => {
                            let port = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_http_router_serve_async(ptr {}, i64 {})\n",
                                out, h, port.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown HttpRouter method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Gguf".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "add_tensor" => {
                            let nm = self.emit_expr(&args[0].expr, env, ir)?;
                            let tp = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_gguf_add_tensor(ptr {}, ptr {}, ptr {})\n",
                                h, nm.reg, tp.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "add_q4_tensor" => {
                            let nm = self.emit_expr(&args[0].expr, env, ir)?;
                            let tp = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_gguf_add_q4_tensor(ptr {}, ptr {}, ptr {})\n",
                                h, nm.reg, tp.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "set_meta_u64" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_gguf_set_meta_u64(ptr {}, ptr {}, i64 {})\n",
                                h, k.reg, v.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get_meta_u64" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_gguf_get_meta_u64(ptr {}, ptr {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "save" => {
                            let p = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_gguf_save(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                raw, h, p.reg, out, raw
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "count" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_gguf_count(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "get_tensor" => {
                            let nm = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_gguf_get_tensor(ptr {}, ptr {})\n",
                                out, h, nm.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        _ => Err(format!("codegen: unknown Gguf method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("JsonDoc".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "is_valid" => {
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_json_doc_is_valid(ptr {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_json_doc_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "has" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_json_doc_has(ptr {}, ptr {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "get_u64" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_json_doc_get_u64(ptr {}, ptr {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                            })
                        }
                        "get_str" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_json_doc_get_str(ptr {}, ptr {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            })
                        }
                        "get_bool" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_json_doc_get_bool(ptr {}, ptr {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        _ => Err(format!("codegen: unknown JsonDoc method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Tokenizer".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "add_token" => {
                            let piece = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tokenizer_add_token(ptr {}, ptr {})\n",
                                out, h, piece.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "vocab_size" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tokenizer_vocab_size(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "encode" => {
                            let text = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tokenizer_encode(ptr {}, ptr {})\n",
                                out, h, text.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Vec".into()),
                            })
                        }
                        "decode" => {
                            let ids = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tokenizer_decode(ptr {}, ptr {})\n",
                                out, h, ids.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Str,
                            })
                        }
                        _ => Err(format!("codegen: unknown Tokenizer method '{}'", method)),
                    }
                }
                _ => Err(format!(
                    "codegen: unsupported method {}.{}",
                    receiver, method
                )),
            },
            Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. } => self.emit_expr(inner, env, ir),
            Expr::TierRpc { body, .. } => {
                let (_, tail) = self.emit_block(body, env, ir)?;
                Ok(tail.unwrap_or(LlvmVal {
                    reg: "0".into(),
                    ty: TypeExpr::Unit,
                }))
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let sv = self.emit_expr(scrutinee, env, ir)?;
                let sv_lty = self.llvm_ty(&sv.ty);
                let discr = if sv_lty.starts_with("%ts.") {
                    let t = self.tmp();
                    ir.push_str(&format!(
                        "  {} = extractvalue {} {}, 0\n",
                        t, sv_lty, sv.reg
                    ));
                    t
                } else if sv_lty == "i1" {
                    let t = self.tmp();
                    ir.push_str(&format!("  {} = zext i1 {} to i64\n", t, sv.reg));
                    t
                } else {
                    sv.reg.clone()
                };

                let res_slot = self.tmp();
                let l_end = self.lbl("match_end");
                ir.push_str(&format!(
                    "  {} = alloca i64\n  store i64 0, ptr {}\n",
                    res_slot, res_slot
                ));

                let mut res_ty = TypeExpr::U64;
                for arm in arms {
                    let l_body = self.lbl("match_arm");
                    let l_next = self.lbl("match_next");
                    let mut arm_env = env.clone();
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            ir.push_str(&format!("  br label %{}\n\n{}:\n", l_body, l_body));
                        }
                        Pattern::Bind(bname) => {
                            ir.push_str(&format!("  br label %{}\n\n{}:\n", l_body, l_body));
                            let bslot = self.tmp();
                            ir.push_str(&format!(
                                "  {} = alloca {}\n  store {} {}, ptr {}\n",
                                bslot, sv_lty, sv_lty, sv.reg, bslot
                            ));
                            arm_env.insert(
                                bname.clone(),
                                LocalSlot {
                                    ptr_reg: bslot,
                                    ty: sv.ty.clone(),
                                },
                            );
                        }
                        Pattern::Int(n) => {
                            let cmp = self.tmp();
                            ir.push_str(&format!(
                                "  {} = icmp eq i64 {}, {}\n  br i1 {}, label %{}, label %{}\n\n{}:\n",
                                cmp, discr, n, cmp, l_body, l_next, l_body
                            ));
                        }
                        Pattern::Bool(b) => {
                            let cmp = self.tmp();
                            let bv = if *b { 1 } else { 0 };
                            ir.push_str(&format!(
                                "  {} = icmp eq i64 {}, {}\n  br i1 {}, label %{}, label %{}\n\n{}:\n",
                                cmp, discr, bv, cmp, l_body, l_next, l_body
                            ));
                        }
                        Pattern::Variant {
                            typestate,
                            variant,
                            bind,
                        } => {
                            let ts = self.typestates.get(typestate).ok_or_else(|| {
                                format!("codegen: unknown enum/typestate {}", typestate)
                            })?;
                            let vidx = ts
                                .variants
                                .iter()
                                .position(|v| &v.name == variant)
                                .ok_or_else(|| {
                                    format!("codegen: unknown variant {}.{}", typestate, variant)
                                })?;
                            let cmp = self.tmp();
                            ir.push_str(&format!(
                                "  {} = icmp eq i64 {}, {}\n  br i1 {}, label %{}, label %{}\n\n{}:\n",
                                cmp, discr, vidx, cmp, l_body, l_next, l_body
                            ));
                            if let Some(bname) = bind {
                                let bslot = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = alloca {}\n  store {} {}, ptr {}\n",
                                    bslot, sv_lty, sv_lty, sv.reg, bslot
                                ));
                                arm_env.insert(
                                    bname.clone(),
                                    LocalSlot {
                                        ptr_reg: bslot,
                                        ty: TypeExpr::Typestate(typestate.clone(), variant.clone()),
                                    },
                                );
                            }
                        }
                    }
                    if let Some(ref g) = arm.guard {
                        let gv = self.emit_expr(g, &mut arm_env, ir)?;
                        let l_guarded = self.lbl("match_guard_ok");
                        ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                            gv.reg, l_guarded, l_next, l_guarded
                        ));
                    }
                    let aval = self.emit_expr(&arm.body, &mut arm_env, ir)?;
                    res_ty = aval.ty.clone();
                    let boxed = self.box_ty_to_i64(&aval.reg, &aval.ty, ir);
                    ir.push_str(&format!(
                        "  store i64 {}, ptr {}\n  br label %{}\n\n{}:\n",
                        boxed, res_slot, l_end, l_next
                    ));
                }
                ir.push_str(&format!("  br label %{}\n\n{}:\n", l_end, l_end));
                let raw = self.tmp();
                ir.push_str(&format!("  {} = load i64, ptr {}\n", raw, res_slot));
                let unboxed = self.unbox_i64_to_ty(&raw, &res_ty, ir);
                Ok(LlvmVal {
                    reg: unboxed,
                    ty: res_ty,
                })
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.emit_expr(cond, env, ir)?;
                let l_then = self.lbl("ife_t");
                let l_else = self.lbl("ife_e");
                let l_end = self.lbl("ife_end");
                let res_slot = self.tmp();
                ir.push_str(&format!("  {} = alloca i64\n", res_slot));
                ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    c.reg, l_then, l_else, l_then
                ));
                let mut t_env = env.clone();
                let (_, tv) = self.emit_block(then_blk, &mut t_env, ir)?;
                let tv_val = tv.unwrap_or(LlvmVal {
                    reg: "0".into(),
                    ty: TypeExpr::U64,
                });
                let tb = self.box_ty_to_i64(&tv_val.reg, &tv_val.ty, ir);
                ir.push_str(&format!(
                    "  store i64 {}, ptr {}\n  br label %{}\n\n{}:\n",
                    tb, res_slot, l_end, l_else
                ));
                let mut e_env = env.clone();
                let (_, ev) = self.emit_block(else_blk, &mut e_env, ir)?;
                let ev_val = ev.unwrap_or(LlvmVal {
                    reg: "0".into(),
                    ty: TypeExpr::U64,
                });
                let eb = self.box_ty_to_i64(&ev_val.reg, &ev_val.ty, ir);
                ir.push_str(&format!(
                    "  store i64 {}, ptr {}\n  br label %{}\n\n{}:\n",
                    eb, res_slot, l_end, l_end
                ));
                let raw = self.tmp();
                ir.push_str(&format!("  {} = load i64, ptr {}\n", raw, res_slot));
                let out = self.unbox_i64_to_ty(&raw, &tv_val.ty, ir);
                Ok(LlvmVal {
                    reg: out,
                    ty: tv_val.ty,
                })
            }
            Expr::FormatStr { parts, .. } => {
                let mut acc_reg: Option<String> = None;
                for p in parts {
                    let chunk = match p {
                        FormatPart::Lit(s) => self.intern_str(s),
                        FormatPart::Expr(pe) => {
                            let v = self.emit_expr(pe, env, ir)?;
                            let lty = self.llvm_ty(&v.ty);
                            if lty == "ptr" {
                                v.reg
                            } else if lty == "double" {
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = call ptr @axiom_f64_to_str(double {})\n",
                                    out, v.reg
                                ));
                                out
                            } else if lty == "i1" {
                                let ext = self.tmp();
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = zext i1 {} to i64\n  {} = call ptr @axiom_bool_to_str(i64 {})\n",
                                    ext, v.reg, out, ext
                                ));
                                out
                            } else if v.ty == TypeExpr::I64 {
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = call ptr @axiom_i64_to_str(i64 {})\n",
                                    out, v.reg
                                ));
                                out
                            } else {
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = call ptr @axiom_u64_to_str(i64 {})\n",
                                    out, v.reg
                                ));
                                out
                            }
                        }
                    };
                    acc_reg = Some(match acc_reg {
                        None => chunk,
                        Some(prev) => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_str_concat(ptr {}, ptr {})\n",
                                out, prev, chunk
                            ));
                            out
                        }
                    });
                }
                let final_reg = acc_reg.unwrap_or_else(|| self.intern_str(""));
                Ok(LlvmVal {
                    reg: final_reg,
                    ty: TypeExpr::Str,
                })
            }
            other => Err(format!("codegen: unsupported expr {:?}", other)),
        }
    }

    fn emit_checked_or_proven_arith(
        &mut self,
        op: AssignOp,
        lhs: &str,
        rhs: &str,
        ty: &TypeExpr,
        ir: &mut String,
    ) -> String {
        let is_u64 = matches!(ty, TypeExpr::U64 | TypeExpr::Key(_));
        let out = self.tmp();
        if matches!(ty, TypeExpr::F64) {
            let instr = if op == AssignOp::AddAssign {
                "fadd"
            } else {
                "fsub"
            };
            ir.push_str(&format!("  {} = {} double {}, {}\n", out, instr, lhs, rhs));
            return out;
        }
        if !is_u64 {
            let instr = if op == AssignOp::AddAssign {
                "add"
            } else {
                "sub"
            };
            ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, lhs, rhs));
            return out;
        }
        if self.current_fn_proven {
            // PROOF-GUIDED OPTIMIZATION: Z3 proved overflow impossible -> zero runtime check!
            self.elided_checks += 1;
            let instr = if op == AssignOp::AddAssign {
                "add nuw"
            } else {
                "sub nuw"
            };
            ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, lhs, rhs));
            out
        } else {
            self.guarded_checks += 1;
            let intr = if op == AssignOp::AddAssign {
                "@llvm.uadd.with.overflow.i64"
            } else {
                "@llvm.usub.with.overflow.i64"
            };
            let pair = self.tmp();
            let ovf = self.tmp();
            let l_trap = self.lbl("ovf_trap");
            let l_ok = self.lbl("ovf_ok");
            ir.push_str(&format!(
                "  {} = call {{ i64, i1 }} {}(i64 {}, i64 {})\n\
                   {} = extractvalue {{ i64, i1 }} {}, 0\n\
                   {} = extractvalue {{ i64, i1 }} {}, 1\n\
                   br i1 {}, label %{}, label %{}\n\n\
                 {}:\n\
                   call void @__axiom_panic_overflow()\n\
                   unreachable\n\n\
                 {}:\n",
                pair, intr, lhs, rhs, out, pair, ovf, pair, ovf, l_trap, l_ok, l_trap, l_ok
            ));
            out
        }
    }

    fn emit_checked_or_proven_mul(
        &mut self,
        lhs: &str,
        rhs: &str,
        ty: &TypeExpr,
        ir: &mut String,
    ) -> String {
        let is_u64 = matches!(ty, TypeExpr::U64 | TypeExpr::Key(_));
        let out = self.tmp();
        if !is_u64 || self.current_fn_proven {
            if is_u64 {
                self.elided_checks += 1;
                ir.push_str(&format!("  {} = mul nuw i64 {}, {}\n", out, lhs, rhs));
            } else {
                ir.push_str(&format!("  {} = mul i64 {}, {}\n", out, lhs, rhs));
            }
            return out;
        }
        self.guarded_checks += 1;
        let pair = self.tmp();
        let ovf = self.tmp();
        let l_trap = self.lbl("mul_trap");
        let l_ok = self.lbl("mul_ok");
        ir.push_str(&format!(
            "  {} = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 {}, i64 {})\n\
               {} = extractvalue {{ i64, i1 }} {}, 0\n\
               {} = extractvalue {{ i64, i1 }} {}, 1\n\
               br i1 {}, label %{}, label %{}\n\n\
             {}:\n\
               call void @__axiom_panic_overflow()\n\
               unreachable\n\n\
             {}:\n",
            pair, lhs, rhs, out, pair, ovf, pair, ovf, l_trap, l_ok, l_trap, l_ok
        ));
        out
    }

    /// Inline `AxVec { uint64_t* data; uint64_t len; uint64_t cap; uint8_t is_arena; }`
    /// memory operations directly into LLVM IR so LLVM hoists `data`/`len` out of loops,
    /// vectorizes `Vec` reductions into NEON/SSE2, and lowers binary search into `CSEL`!
    fn emit_inline_vec_len(&mut self, h: &str, ir: &mut String) -> String {
        let len_p = self.tmp();
        let out = self.tmp();
        ir.push_str(&format!(
            "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
               {} = load i64, ptr {}\n",
            len_p, h, out, len_p
        ));
        out
    }

    fn emit_inline_vec_get(
        &mut self,
        h: &str,
        idx: &str,
        unchecked: bool,
        ir: &mut String,
    ) -> String {
        if !unchecked {
            let len_p = self.tmp();
            let len = self.tmp();
            let ok = self.tmp();
            let l_ok = self.lbl("vget_ok");
            let l_oob = self.lbl("vget_oob");
            ir.push_str(&format!(
                "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
                   {} = load i64, ptr {}\n\
                   {} = icmp ult i64 {}, {}\n\
                   br i1 {}, label %{}, label %{}\n\n\
                 {}:\n\
                   call void @__axiom_panic_oob()\n\
                   unreachable\n\n\
                 {}:\n",
                len_p, h, len, len_p, ok, idx, len, ok, l_ok, l_oob, l_oob, l_ok
            ));
        }
        let data = self.tmp();
        let ep = self.tmp();
        let out = self.tmp();
        ir.push_str(&format!(
            "  {} = load ptr, ptr {}\n\
               {} = getelementptr inbounds i64, ptr {}, i64 {}\n\
               {} = load i64, ptr {}\n",
            data, h, ep, data, idx, out, ep
        ));
        out
    }

    fn emit_inline_vec_set(
        &mut self,
        h: &str,
        idx: &str,
        val: &str,
        unchecked: bool,
        ir: &mut String,
    ) {
        if !unchecked {
            let len_p = self.tmp();
            let len = self.tmp();
            let ok = self.tmp();
            let l_ok = self.lbl("vset_ok");
            let l_oob = self.lbl("vset_oob");
            ir.push_str(&format!(
                "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
                   {} = load i64, ptr {}\n\
                   {} = icmp ult i64 {}, {}\n\
                   br i1 {}, label %{}, label %{}\n\n\
                 {}:\n\
                   call void @__axiom_panic_oob()\n\
                   unreachable\n\n\
                 {}:\n",
                len_p, h, len, len_p, ok, idx, len, ok, l_ok, l_oob, l_oob, l_ok
            ));
        }
        let data = self.tmp();
        let ep = self.tmp();
        ir.push_str(&format!(
            "  {} = load ptr, ptr {}\n\
               {} = getelementptr inbounds i64, ptr {}, i64 {}\n\
               store i64 {}, ptr {}\n",
            data, h, ep, data, idx, val, ep
        ));
    }

    fn emit_inline_vec_push(&mut self, h: &str, val: &str, ir: &mut String) {
        let len_p = self.tmp();
        let len = self.tmp();
        let cap_p = self.tmp();
        let cap = self.tmp();
        let ok = self.tmp();
        let l_fast = self.lbl("vpush_fast");
        let l_grow = self.lbl("vpush_grow");
        let l_done = self.lbl("vpush_done");
        let data = self.tmp();
        let ep = self.tmp();
        let nlen = self.tmp();
        ir.push_str(&format!(
            "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
               {} = load i64, ptr {}\n\
               {} = getelementptr inbounds i8, ptr {}, i64 16\n\
               {} = load i64, ptr {}\n\
               {} = icmp ult i64 {}, {}\n\
               br i1 {}, label %{}, label %{}\n\n\
             {}:\n\
               {} = load ptr, ptr {}\n\
               {} = getelementptr inbounds i64, ptr {}, i64 {}\n\
               store i64 {}, ptr {}\n\
               {} = add nuw i64 {}, 1\n\
               store i64 {}, ptr {}\n\
               br label %{}\n\n\
             {}:\n\
               call void @axiom_vec_push(ptr {}, i64 {})\n\
               br label %{}\n\n\
             {}:\n",
            len_p,
            h,
            len,
            len_p,
            cap_p,
            h,
            cap,
            cap_p,
            ok,
            len,
            cap,
            ok,
            l_fast,
            l_grow,
            l_fast,
            data,
            h,
            ep,
            data,
            len,
            val,
            ep,
            nlen,
            len,
            nlen,
            len_p,
            l_done,
            l_grow,
            h,
            val,
            l_done,
            l_done
        ));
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

fn ensure_silicon_runtime_obj() -> Result<Option<PathBuf>, String> {
    static BUILD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = BUILD_LOCK.lock().unwrap();
    let tmp = std::env::temp_dir();

    if cfg!(target_os = "macos") {
        let m_path = tmp.join("axiom_silicon_rt_v04.m");
        let o_path = tmp.join("axiom_silicon_rt_v04.o");
        let src = include_str!("../../runtime/axiom_silicon.m");
        let needs_build = !o_path.exists()
            || fs::read_to_string(&m_path)
                .map(|s| s != src)
                .unwrap_or(true);
        if needs_build {
            fs::write(&m_path, src).map_err(|e| format!("failed writing silicon rt: {}", e))?;
            let out = Command::new("/usr/bin/clang")
                .args([
                    "-O3",
                    "-mcpu=native",
                    "-fobjc-arc",
                    "-c",
                    m_path.to_str().unwrap(),
                    "-o",
                    o_path.to_str().unwrap(),
                ])
                .output()
                .map_err(|e| format!("failed compiling silicon Metal runtime: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "silicon Metal runtime compile error:\n{}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
        }
        return Ok(Some(o_path));
    }

    // Portable C runtime fallback for Linux / non-macOS targets
    let c_path = tmp.join("axiom_portable_rt_v04.c");
    let o_path = tmp.join("axiom_portable_rt_v04.o");
    let src = include_str!("../../runtime/axiom_portable.c");
    let needs_build = !o_path.exists()
        || fs::read_to_string(&c_path)
            .map(|s| s != src)
            .unwrap_or(true);
    if needs_build {
        fs::write(&c_path, src).map_err(|e| format!("failed writing portable rt: {}", e))?;
        let out = Command::new("clang")
            .args([
                "-O3",
                "-c",
                c_path.to_str().unwrap(),
                "-o",
                o_path.to_str().unwrap(),
            ])
            .output()
            .map_err(|e| format!("failed compiling portable runtime: {}", e))?;
        if !out.status.success() {
            return Err(format!(
                "portable runtime compile error:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    Ok(Some(o_path))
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
