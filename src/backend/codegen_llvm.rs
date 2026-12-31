mod c_abi;
mod debug;
mod exports;
mod operations;
mod repr;
mod ssa;

use crate::ast::*;
use crate::backend::codegen_metal::{compile_gpu_fn, GpuKernelBody};
use crate::opt::egraph::{optimize_module_for_codegen, OptStats};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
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
    emit_llvm_ir_with_debug(m_in, proven_fns, None)
}

#[allow(clippy::type_complexity)]
pub fn emit_llvm_ir_with_debug(
    m_in: &Module,
    proven_fns: &BTreeSet<String>,
    debug_source: Option<&Path>,
) -> Result<(String, usize, usize, Vec<String>, OptStats, Vec<String>), String> {
    match debug_source {
        Some(path) => emit_llvm_ir_with_sources(m_in, proven_fns, path, &BTreeMap::new()),
        None => emit_module(m_in, proven_fns, None, None, None),
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn emit_llvm_ir_with_sources(
    m_in: &Module,
    proven_fns: &BTreeSet<String>,
    debug_source: &Path,
    sources: &BTreeMap<String, PathBuf>,
) -> Result<(String, usize, usize, Vec<String>, OptStats, Vec<String>), String> {
    emit_module(
        m_in,
        proven_fns,
        Some(debug::DebugInfo::new(debug_source, sources)),
        None,
        None,
    )
}

#[allow(clippy::type_complexity)]
pub(super) fn emit_module(
    m_in: &Module,
    proven_fns: &BTreeSet<String>,
    mut debug: Option<debug::DebugInfo>,
    library_wrappers: Option<(&[String], &mut String)>,
    bare_target: Option<&str>,
) -> Result<(String, usize, usize, Vec<String>, OptStats, Vec<String>), String> {
    // 1. Run Zero-Cost Specialization (monomorphize generic fns & statically inline effect handlers!)
    // 2. Run E-Graph Equality Saturation + SoA/Metal GPU Kernel Fusion pass!
    // Specialization lowers preconditions to assertions. Reject them on
    // implicit entry points before a fault can recursively invoke its handler.
    let bare_prelude = bare_target
        .map(|target| super::bare::prelude(m_in, target))
        .transpose()?;
    let mut m = m_in.clone();
    let _mono_stats = crate::mono::specialize_native(&mut m);
    // Inlining and copy propagation would discard source frames and local slots.
    let mut opt_stats = if debug.is_some() || bare_target.is_some() {
        OptStats::default()
    } else {
        optimize_module_for_codegen(&mut m)
    };

    // The specialized module stays immutable through emission. Index its
    // definitions by reference, including at call sites in full SSA.
    let mut structs = BTreeMap::new();
    let mut tables = BTreeMap::new();
    let mut typestates = BTreeMap::new();
    let mut fns = BTreeMap::new();
    let mut extern_fns = BTreeMap::new();
    let mut soa_tables = Vec::new();

    for item in &m.items {
        match item {
            Item::Struct(s) => {
                structs.insert(s.name.as_str(), s);
            }
            Item::Table(t) => {
                soa_tables.push(t.name.clone());
                tables.insert(t.name.as_str(), t);
            }
            Item::Typestate(ts) => {
                typestates.insert(ts.name.as_str(), ts);
            }
            Item::Fn(f) => {
                fns.insert(f.name.as_str(), f);
            }
            Item::ExternFn(ef) => {
                extern_fns.insert(ef.link_name.as_str(), ef);
            }
            Item::Effect(_)
            | Item::Test(_)
            | Item::TypeAlias(_)
            | Item::Trait(_)
            | Item::Impl(_) => {}
        }
    }

    let layout = crate::backend::layout::NativeTypeLayout::from_module(&m)?;
    crate::backend::table::check_columns(&m, Some(&layout))?;
    let mut cg = LlvmCodegen {
        has_packed: structs.values().any(|s| s.repr == StructRepr::Packed),
        records: BTreeMap::new(),
        structs,
        tables,
        typestates,
        layout,
        fns,
        extern_fns,
        proven_fns,
        str_lits: Vec::new(),
        str_indices: HashMap::new(),
        metal_kernels: Vec::new(),
        gpu_symbols: BTreeSet::new(),
        extra_fn_ir: String::new(),
        par_counter: 0,
        tmp_counter: 0,
        lbl_counter: 0,
        elided_checks: 0,
        guarded_checks: 0,
        current_fn_fast_math: false,
        ssa_opt_stats: OptStats::default(),
        bare_target,
        fn_attrs: if bare_target.is_some() {
            " noredzone \"disable-tail-calls\"=\"true\""
        } else if debug.is_some() {
            debug::FRAME_ATTRS
        } else {
            ""
        },
    };

    let mut body_ir = String::new();

    // 1. Emit Struct & Typestate type definitions
    for s in cg.structs.values().copied().collect::<Vec<_>>() {
        cg.record_layout(s)?;
        body_ir.push_str(&format!(
            "%struct.{} = type {}\n",
            s.name,
            cg.records[s.name.as_str()].body
        ));
    }
    for ts in cg.typestates.values() {
        let max_words = cg.layout.typestate_payload_words(&ts.name).max(1);
        // Tagged union layout: { i64 tag, [max_words x i64] payload }
        body_ir.push_str(&format!(
            "%ts.{} = type {{ i64, [{} x i64] }}\n",
            ts.name, max_words
        ));
    }
    body_ir.push('\n');

    // 2. Emit TRUE SoA (Structure-of-Arrays) Columnar Globals + Insert Helpers for every `table`!
    let table_defs: Vec<_> = cg.tables.values().copied().collect();
    for t in table_defs {
        body_ir.push_str(&cg.emit_soa_table(t));
    }

    // 3. Emit functions in source order.
    let linkage = if library_wrappers.is_some() {
        "internal "
    } else {
        ""
    };
    let lowering = crate::ssa::SsaLowering::new(&m);
    for item in &m.items {
        if let Item::Fn(f) = item {
            if bare_target.is_some() && super::bare::emit_naked(f, &m, &mut body_ir)? {
                continue;
            }
            cg.emit_fn(f, &lowering, linkage, debug.as_mut(), &mut body_ir)?;
            body_ir.push('\n');
        }
    }
    if !cg.extra_fn_ir.is_empty() {
        body_ir.push_str(&cg.extra_fn_ir);
        body_ir.push('\n');
    }

    if let Some(mut ir) = bare_prelude {
        for (idx, s) in cg.str_lits.iter().enumerate() {
            let (escaped, len) = llvm_escape_cstr(s);
            ir.push_str(&format!(
                "@.str.{idx} = private unnamed_addr constant [{len} x i8] c\"{escaped}\"\n"
            ));
        }
        ir.push_str(&body_ir);
        return Ok((
            ir,
            cg.elided_checks,
            cg.guarded_checks,
            soa_tables,
            opt_stats,
            cg.metal_kernels,
        ));
    }

    // 4. Emit C entry point `main(argc, argv)` if Axiom module defines `fn main()`
    if let Some((exports, header)) = library_wrappers {
        cg.emit_exports(exports, header, &mut body_ir, &lowering)?;
    } else if let Some(main_f) = cg.fns.get("main") {
        let shown = crate::backend::shown_result(main_f)?;
        let ret_ty = cg.llvm_ty(&main_f.ret_ty);
        body_ir.push_str(&format!(
            "define i32 @main(i32 %argc, ptr %argv){} {{\nentry:\n",
            cg.fn_attrs
        ));
        body_ir.push_str("  call void @axiom_io_set_args(i32 %argc, ptr %argv)\n");
        body_ir.push_str(&format!("  %res = call {ret_ty} @axiom_fn_main()\n"));
        body_ir.push_str("  call void @axiom_program_end()\n");
        body_ir.push_str(match shown {
            TypeExpr::I64 => "  call i32 (ptr, ...) @printf(ptr @.fmt_ret_i64, i64 %res)\n",
            TypeExpr::F64 => "  call void @axiom_print_ret_f64(double %res)\n",
            TypeExpr::Bool => {
                "  %word = zext i1 %res to i64\n  call void @axiom_print_ret_bool(i64 %word)\n"
            }
            _ => "  call i32 (ptr, ...) @printf(ptr @.fmt_ret_u64, i64 %res)\n",
        });
        body_ir.push_str("  ret i32 0\n}\n");
    }

    // Assemble final LLVM IR module header + string constants + runtime hooks + body
    let mut header = String::new();
    header.push_str(&format!("; Axiom Native LLVM IR — module `{}`\n", m.name));
    header.push_str(&format!(
        "; Range analysis: {} overflow checks elided, {} runtime-guarded\n",
        cg.elided_checks, cg.guarded_checks
    ));
    header.push_str(&format!(
        "; E-Graph Optimizer: {} exprs simplified, {} GPU kernels fused, {} map-reduce fusions\n",
        opt_stats.exprs_optimized, opt_stats.gpu_kernels_fused, opt_stats.map_reduce_fusions
    ));
    header.push_str(&format!(
        "; SoA Columnar Tables: [{}] | Custom Metal Kernels: [{}]\n",
        soa_tables.join(", "),
        cg.metal_kernels.join(", ")
    ));
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    header.push_str("target datalayout = \"e-m:o-i64:64-i128:128-n32:64-S128\"\n\n");
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    header.push_str(
        "target datalayout = \"e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-f80:128-n8:16:32:64-S128\"\n\n",
    );
    #[cfg(all(not(target_os = "macos"), target_arch = "x86_64"))]
    header.push_str(
        "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-f80:128-n8:16:32:64-S128\"\n\n",
    );
    #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
    header.push_str(
        "target datalayout = \"e-m:e-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128\"\n\n",
    );
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    header.push('\n');
    header.push_str("declare i64 @llvm.fptoui.sat.i64.f64(double)\n");
    header.push_str("declare i64 @llvm.fptosi.sat.i64.f64(double)\n");
    header.push_str("declare ptr @realloc(ptr, i64)\n");
    header.push_str("declare ptr @malloc(i64)\n");
    header.push_str("declare void @free(ptr)\n");
    header.push_str("declare i64 @axiom_timer_us()\n");
    header.push_str("declare ptr @axiom_realloc_aligned(ptr, i64, i64)\n");
    header.push_str("declare ptr @axiom_table_realloc_col(ptr, i64, i64, i64)\n");
    header.push_str("declare void @axiom_table_fill_const(ptr, i64, i64)\n");
    header.push_str("declare void @llvm.memset.p0.i64(ptr writeonly, i8, i64, i1 immarg)\n");
    header.push_str("declare void @axiom_parallel_fill_seq(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_parallel_sum_u64(ptr, i64)\n");
    header.push_str("declare void @axiom_parallel_for(i64, i64, ptr, ptr)\n");
    header.push_str("declare void @axiom_parallel_tasks(i64, ptr, ptr)\n");
    header.push_str("declare void @axiom_gpu_map_u64(ptr, i64, i64, i64)\n");
    header.push_str("declare i64 @axiom_gpu_map_reduce_sum_u64(ptr, i64, i64, i64)\n");
    header.push_str("declare void @axiom_gpu_run_custom_msl(ptr, i64, i64, ptr, ptr)\n");
    header.push_str("declare void @axiom_gpu_run_custom_msl2(ptr, ptr, i64, i64, ptr, ptr)\n");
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
    header.push_str("declare double @axiom_vec_sum_f64(ptr) readonly nounwind willreturn\n");
    header.push_str("declare noalias ptr @axiom_smap_new()\n");
    header.push_str("declare noalias ptr @axiom_smap_with_capacity(i64)\n");
    header.push_str("declare void @axiom_smap_reserve(ptr, i64)\n");
    header.push_str("declare void @axiom_smap_set(ptr, ptr, i64)\n");
    header.push_str("declare ptr @axiom_smap_packet(ptr, ptr, i64)\n");
    header.push_str("declare i64 @axiom_smap_get(ptr, ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_smap_has(ptr, ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_smap_len(ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_smap_remove(ptr, ptr)\n");
    header.push_str("declare noalias ptr @axiom_smap_keys(ptr)\n");
    header.push_str("declare noalias ptr @axiom_smap_values(ptr)\n");
    header.push_str("declare noalias ptr @axiom_map_keys(ptr)\n");
    header.push_str("declare noalias ptr @axiom_map_values(ptr)\n");
    header.push_str("declare ptr @axiom_chan_new()\n");
    header.push_str("declare void @axiom_chan_send(ptr, i64)\n");
    header.push_str("declare i64 @axiom_chan_recv(ptr)\n");
    header.push_str("declare i64 @axiom_chan_len(ptr)\n");
    header.push_str("declare ptr @axiom_ctx_alloc(i64)\n");
    header.push_str("declare void @axiom_ctx_set(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_ctx_get(ptr, i64)\n");
    header.push_str("declare void @axiom_ctx_free(ptr)\n");
    header.push_str("declare void @axiom_spawn_task(ptr, ptr)\n");
    header.push_str("declare void @axiom_spawn_task_inline(ptr, i64, i64, i64, i64)\n");
    header.push_str("declare void @axiom_ws_parallel_for(i64, i64, ptr, ptr)\n");
    header.push_str("declare void @axiom_ws_parallel_tasks(i64, ptr, ptr)\n");
    header.push_str("declare void @axiom_atomic_add_u64(ptr, i64)\n");
    header.push_str("declare void @axiom_atomic_xor_u64(ptr, i64)\n");
    header.push_str("declare void @axiom_atomic_add_f64(ptr, double)\n");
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
    for kind in [
        "vec", "vec_u8", "vec_f32", "map", "smap", "strbuf", "tensor", "chan",
    ] {
        header.push_str(&format!("declare void @axiom_{kind}_drop(ptr)\n"));
        header.push_str(&format!("declare void @axiom_{kind}_retain(ptr)\n"));
    }
    for kind in ["vec", "map", "smap", "chan"] {
        header.push_str(&format!("declare i64 @axiom_{kind}_last(ptr)\n"));
    }
    header.push_str("declare noalias ptr @axiom_strbuf_new()\n");
    header.push_str("declare noalias ptr @axiom_strbuf_with_capacity(i64)\n");
    header.push_str("declare void @axiom_strbuf_push_str(ptr, ptr)\n");
    header.push_str("declare void @axiom_strbuf_push_bytes(ptr, ptr, i64)\n");
    header.push_str("declare void @axiom_strbuf_push_slice(ptr, ptr, i64, i64)\n");
    header.push_str("declare void @axiom_strbuf_push_byte(ptr, i64)\n");
    header.push_str("declare void @axiom_strbuf_push_u64(ptr, i64)\n");
    header.push_str("declare void @llvm.memcpy.p0.p0.i64(ptr noalias writeonly, ptr noalias readonly, i64, i1 immarg)\n");
    header.push_str("declare i64 @axiom_strbuf_len(ptr) readonly nounwind willreturn\n");
    header.push_str("declare void @axiom_strbuf_clear(ptr)\n");
    header.push_str("declare ptr @axiom_strbuf_as_str(ptr)\n");
    header.push_str("declare ptr @axiom_strbuf_borrow_str(ptr) nounwind willreturn\n");
    header
        .push_str("declare i64 @axiom_str_find_byte(ptr, i64, i64) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_str_count_byte(ptr, i64) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_str_parse_u64_at(ptr, i64) readonly nounwind willreturn\n");
    header.push_str("declare void @axiom_arena_enter()\n");
    header.push_str("declare void @axiom_arena_exit()\n");
    header.push_str("declare i64 @axiom_arena_freed_bytes()\n");
    header.push_str("declare ptr @axiom_u64_to_str(i64)\n");
    header.push_str("declare ptr @axiom_i64_to_str(i64)\n");
    header.push_str("declare ptr @axiom_f64_to_str(double)\n");
    header.push_str("declare double @axiom_f64_rem(double, double)\n");
    header.push_str("declare void @axiom_print_ret_f64(double)\n");
    header.push_str("declare void @axiom_print_ret_bool(i64)\n");
    header.push_str("declare void @axiom_console_str(ptr)\n");
    header.push_str("declare void @axiom_console_u64(i64)\n");
    header.push_str("declare void @axiom_console_i64(i64)\n");
    header.push_str("declare void @axiom_console_bool(i64)\n");
    header.push_str("declare void @axiom_console_f64(double)\n");
    header.push_str("declare void @axiom_console_end_stdio()\n");
    header.push_str("declare ptr @axiom_bool_to_str(i64)\n");
    header.push_str("declare i64 @axiom_str_eq(ptr, ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_str_contains(ptr, ptr) readonly nounwind willreturn\n");
    header.push_str("declare ptr @axiom_str_concat(ptr, ptr)\n");
    header.push_str("declare i64 @axiom_str_to_u64(ptr) readonly nounwind willreturn\n");
    header.push_str("declare ptr @axiom_str_slice(ptr, i64, i64)\n");
    header.push_str("declare ptr @axiom_str_trim(ptr)\n");
    header.push_str("declare i64 @axiom_str_starts_with(ptr, ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_str_ends_with(ptr, ptr) readonly nounwind willreturn\n");
    header.push_str("declare ptr @axiom_str_replace(ptr, ptr, ptr)\n");
    header.push_str("declare noalias ptr @axiom_str_split(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_str_join(ptr, ptr)\n");
    header.push_str("declare ptr @axiom_str_to_lower(ptr)\n");
    header.push_str("declare ptr @axiom_str_to_upper(ptr)\n");
    header.push_str("declare i64 @axiom_time_now_ms()\n");
    header.push_str("declare i64 @axiom_time_now_ns()\n");
    header.push_str("declare i64 @axiom_clock_now()\n");
    header.push_str("declare i64 @axiom_rand_next_u64()\n");
    header.push_str("declare i64 @axiom_rand_range(i64, i64)\n");
    header.push_str("declare ptr @axiom_fs_read_text(ptr)\n");
    header.push_str("declare i64 @axiom_fs_write_text(ptr, ptr)\n");
    header.push_str("declare noalias ptr @axiom_vec_new()\n");
    header.push_str("declare noalias ptr @axiom_vec_zeroed(i64)\n");
    header.push_str("declare noalias ptr @axiom_vec_with_capacity(i64)\n");
    header.push_str("declare void @axiom_vec_reserve(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_push(ptr, i64) cold\n");
    header.push_str("declare i64 @axiom_vec_get(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_set(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_vec_get_unchecked(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_set_unchecked(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_vec_len(ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_vec_pop(ptr)\n");
    header.push_str("declare ptr @axiom_vec_get_wide(ptr, i64, i64)\n");
    header.push_str("declare ptr @axiom_vec_set_wide(ptr, i64, i64)\n");
    header.push_str("declare ptr @axiom_vec_push_wide(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_reserve_wide(ptr, i64, i64)\n");
    header.push_str("declare void @axiom_vec_sort(ptr)\n");
    header.push_str("declare void @axiom_vec_sort_i64(ptr)\n");
    header.push_str("declare void @axiom_vec_sort_f64(ptr)\n");
    header.push_str("declare void @axiom_vec_sort_str(ptr)\n");
    header.push_str("declare void @axiom_vec_reverse(ptr)\n");
    header.push_str("declare void @axiom_vec_clear(ptr)\n");
    header.push_str("declare ptr @axiom_vec_slice(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_vec_contains(ptr, i64) readonly nounwind willreturn\n");
    header.push_str(
        "declare i64 @axiom_vec_contains_f64(ptr, double) readonly nounwind willreturn\n",
    );
    header.push_str("declare i64 @axiom_vec_contains_str(ptr, ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_vec_sum(ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_vec_bytes(ptr) readonly nounwind willreturn\n");
    header.push_str("declare noalias ptr @axiom_vec_u8_new()\n");
    header.push_str("declare noalias ptr @axiom_vec_u8_zeroed(i64)\n");
    header.push_str("declare noalias ptr @axiom_vec_u8_with_capacity(i64)\n");
    header.push_str("declare void @axiom_vec_u8_reserve(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_u8_push(ptr, i64) cold\n");
    header.push_str("declare i64 @axiom_vec_u8_get(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_u8_set(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_vec_u8_get_unchecked(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_u8_set_unchecked(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_vec_u8_len(ptr)\n");
    header.push_str("declare i64 @axiom_vec_u8_pop(ptr)\n");
    header.push_str("declare i64 @axiom_vec_u8_sum(ptr)\n");
    header.push_str("declare i64 @axiom_vec_u8_bytes(ptr)\n");
    header.push_str("declare ptr @axiom_vec_u8_freeze_utf8(ptr)\n");
    header.push_str("declare ptr @axiom_vec_u8_copy_utf8(ptr)\n");
    header.push_str("declare i64 @axiom_vec_u8_crc32(ptr)\n");
    header.push_str("declare i64 @axiom_vec_u8_crc32c(ptr)\n");
    header.push_str("declare ptr @axiom_vec_u8_to_base64(ptr)\n");
    header.push_str("declare ptr @axiom_vec_u8_from_base64(ptr)\n");
    header.push_str("declare ptr @axiom_vec_u8_sha256(ptr)\n");
    header.push_str("declare i64 @axiom_vec_u8_utf8_prefix(ptr, i64)\n");
    header.push_str("declare noalias ptr @axiom_vec_f32_new()\n");
    header.push_str("declare noalias ptr @axiom_vec_f32_with_capacity(i64)\n");
    header.push_str("declare void @axiom_vec_f32_reserve(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_f32_push(ptr, double) cold\n");
    header.push_str("declare double @axiom_vec_f32_get(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_f32_set(ptr, i64, double)\n");
    header.push_str("declare double @axiom_vec_f32_get_unchecked(ptr, i64)\n");
    header.push_str("declare void @axiom_vec_f32_set_unchecked(ptr, i64, double)\n");
    header.push_str("declare i64 @axiom_vec_f32_len(ptr)\n");
    header.push_str("declare double @axiom_vec_f32_pop(ptr)\n");
    header.push_str("declare double @axiom_vec_f32_sum(ptr)\n");
    header.push_str("declare i64 @axiom_vec_f32_bytes(ptr)\n");
    header.push_str("declare noalias ptr @axiom_map_new()\n");
    header.push_str("declare noalias ptr @axiom_map_with_capacity(i64)\n");
    header.push_str("declare void @axiom_map_reserve(ptr, i64)\n");
    header.push_str("declare void @axiom_map_set(ptr, i64, i64)\n");
    header.push_str("declare ptr @axiom_map_packet(ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_map_get(ptr, i64) readonly nounwind willreturn\n");
    header.push_str("declare i8 @axiom_map_has(ptr, i64) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_map_len(ptr) readonly nounwind willreturn\n");
    header.push_str("declare i8 @axiom_map_remove(ptr, i64)\n");
    header.push_str("declare void @axiom_map_clear(ptr)\n");
    header.push_str("declare void @axiom_smap_clear(ptr)\n");
    header.push_str("declare void @axiom_io_set_args(i32, ptr)\n");
    header.push_str("declare void @axiom_program_end()\n");
    header.push_str("declare i64 @axiom_io_argc()\n");
    header.push_str("declare ptr @axiom_io_arg(i64)\n");
    header.push_str("declare ptr @axiom_io_env(ptr)\n");
    header.push_str("declare void @axiom_io_exit(i64)\n");
    header.push_str("declare ptr @axiom_io_read_file(ptr)\n");
    header.push_str("declare ptr @axiom_io_read_sibling(ptr, ptr, i64, i64)\n");
    header.push_str("declare i64 @axiom_io_check_z3_buf()\n");
    header.push_str("declare i64 @axiom_str_len(ptr) readonly nounwind willreturn\n");
    header.push_str("declare i64 @axiom_str_byte_at(ptr, i64) readonly nounwind willreturn\n");
    header.push_str(
        "declare i8 @axiom_str_eq_slice(ptr, i64, i64, ptr) readonly nounwind willreturn\n",
    );
    header.push_str(
        "declare i8 @axiom_str_slice_eq(ptr, i64, i64, i64, i64) readonly nounwind willreturn\n",
    );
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
    for (symbol, ef) in &cg.extern_fns {
        // The runtime prelude already declares these two libc functions.
        if !matches!(*symbol, "malloc" | "free") {
            header.push_str(&cg.c_declaration(ef));
        }
    }
    header.push_str("declare i32 @printf(ptr, ...)\n");
    header.push_str("declare void @axiom_fault(i32) cold noreturn\n");
    for op in ["uadd", "usub", "umul", "sadd", "ssub", "smul"] {
        header.push_str(&format!(
            "declare {{ i64, i1 }} @llvm.{op}.with.overflow.i64(i64, i64)\n"
        ));
    }
    header.push('\n');

    header.push_str("@__axiom_audit_seq = internal global i64 0\n");
    let (ret_esc, ret_len) = llvm_escape_cstr("[Axiom Native] %llu\n");
    let (ret_i64_esc, ret_i64_len) = llvm_escape_cstr("[Axiom Native] %lld\n");
    header.push_str(&format!(
        "@.fmt_ret_u64 = private unnamed_addr constant [{} x i8] c\"{}\"\n",
        ret_len, ret_esc
    ));
    header.push_str(&format!(
        "@.fmt_ret_i64 = private unnamed_addr constant [{} x i8] c\"{}\"\n",
        ret_i64_len, ret_i64_esc
    ));
    for (idx, s) in cg.str_lits.iter().enumerate() {
        let (escaped, byte_len) = llvm_escape_cstr(s);
        header.push_str(&format!(
            "@.str.{} = private unnamed_addr constant [{} x i8] c\"{}\"\n",
            idx, byte_len, escaped
        ));
    }
    header.push('\n');

    // Runtime helpers (deterministic clock, deterministic xorshift64* rng, audit receipt)
    header.push_str(
        "define internal i64 @__axiom_audit_next() {\n\
         entry:\n\
           %c = load i64, ptr @__axiom_audit_seq\n\
           %n = add i64 %c, 1\n\
           store i64 %n, ptr @__axiom_audit_seq\n\
           ret i64 %n\n\
         }\n\n",
    );

    // `volatile` keeps the load of `cap` apart. Merged with that of `len`, it is a load of 16 bytes
    // that has to wait for the store of 8 bytes to `len` by the push before.
    header.push_str(
        "@__ax_digits200 = private unnamed_addr constant [200 x i8] c\"\
0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899\"\n\n\
define internal void @__ax_strbuf_push_bytes_inline(ptr %sb, ptr %src, i64 %n) {\n\
entry:\n\
  %is_z = icmp eq i64 %n, 0\n\
  br i1 %is_z, label %done, label %chk\n\
chk:\n\
  %lp = getelementptr inbounds i8, ptr %sb, i64 8\n\
  %len = load i64, ptr %lp, align 8, !tbaa !9\n\
  %cp = getelementptr inbounds i8, ptr %sb, i64 16\n\
  %cap = load volatile i64, ptr %cp, align 8, !tbaa !9\n\
  %avail = sub i64 %cap, %len\n\
  %ok = icmp ugt i64 %avail, %n\n\
  br i1 %ok, label %fast, label %slow\n\
fast:\n\
  %data = load ptr, ptr %sb, align 8, !tbaa !9\n\
  %dst = getelementptr inbounds i8, ptr %data, i64 %len\n\
  call void @llvm.memcpy.p0.p0.i64(ptr %dst, ptr %src, i64 %n, i1 false)\n\
  %nlen = add nuw i64 %len, %n\n\
  %nul = getelementptr inbounds i8, ptr %data, i64 %nlen\n\
  store i8 0, ptr %nul, align 1, !tbaa !10\n\
  store i64 %nlen, ptr %lp, align 8, !tbaa !9\n\
  ret void\n\
slow:\n\
  call void @axiom_strbuf_push_bytes(ptr %sb, ptr %src, i64 %n)\n\
  ret void\n\
done:\n\
  ret void\n\
}\n\n\
define internal void @__ax_strbuf_push_byte_inline(ptr %sb, i64 %b) {\n\
entry:\n\
  %lp = getelementptr inbounds i8, ptr %sb, i64 8\n\
  %len = load i64, ptr %lp, align 8, !tbaa !9\n\
  %cp = getelementptr inbounds i8, ptr %sb, i64 16\n\
  %cap = load volatile i64, ptr %cp, align 8, !tbaa !9\n\
  %avail = sub i64 %cap, %len\n\
  %ok = icmp ugt i64 %avail, 1\n\
  br i1 %ok, label %fast, label %slow\n\
fast:\n\
  %data = load ptr, ptr %sb, align 8, !tbaa !9\n\
  %dst = getelementptr inbounds i8, ptr %data, i64 %len\n\
  %b8 = trunc i64 %b to i8\n\
  store i8 %b8, ptr %dst, align 1, !tbaa !10\n\
  %nlen = add nuw i64 %len, 1\n\
  %nul = getelementptr inbounds i8, ptr %data, i64 %nlen\n\
  store i8 0, ptr %nul, align 1, !tbaa !10\n\
  store i64 %nlen, ptr %lp, align 8, !tbaa !9\n\
  ret void\n\
slow:\n\
  call void @axiom_strbuf_push_byte(ptr %sb, i64 %b)\n\
  ret void\n\
}\n\n\
define internal void @__ax_strbuf_push_u64_inline(ptr %sb, i64 %v) {\n\
entry:\n\
  %lp = getelementptr inbounds i8, ptr %sb, i64 8\n\
  %len = load i64, ptr %lp, align 8, !tbaa !9\n\
  %cp = getelementptr inbounds i8, ptr %sb, i64 16\n\
  %cap = load volatile i64, ptr %cp, align 8, !tbaa !9\n\
  %avail = sub i64 %cap, %len\n\
  %ok = icmp uge i64 %avail, 21\n\
  br i1 %ok, label %fast, label %slow\n\
fast:\n\
  %buf = alloca [24 x i8], align 8\n\
  br label %loop\n\
loop:\n\
  %cur = phi i64 [ %v, %fast ], [ %q, %loop2 ]\n\
  %idx = phi i64 [ 24, %fast ], [ %idx2, %loop2 ]\n\
  %ge100 = icmp uge i64 %cur, 100\n\
  br i1 %ge100, label %loop2, label %tail\n\
loop2:\n\
  %q = udiv i64 %cur, 100\n\
  %r = urem i64 %cur, 100\n\
  %r2 = shl nuw i64 %r, 1\n\
  %idx2 = sub nuw i64 %idx, 2\n\
  %tp = getelementptr inbounds [200 x i8], ptr @__ax_digits200, i64 0, i64 %r2\n\
  %d16 = load i16, ptr %tp, align 1\n\
  %bp = getelementptr inbounds [24 x i8], ptr %buf, i64 0, i64 %idx2\n\
  store i16 %d16, ptr %bp, align 1\n\
  br label %loop\n\
tail:\n\
  %ge10 = icmp uge i64 %cur, 10\n\
  br i1 %ge10, label %two, label %one\n\
two:\n\
  %t2 = shl nuw i64 %cur, 1\n\
  %idx_t2 = sub nuw i64 %idx, 2\n\
  %tp2 = getelementptr inbounds [200 x i8], ptr @__ax_digits200, i64 0, i64 %t2\n\
  %d16_2 = load i16, ptr %tp2, align 1\n\
  %bp2 = getelementptr inbounds [24 x i8], ptr %buf, i64 0, i64 %idx_t2\n\
  store i16 %d16_2, ptr %bp2, align 1\n\
  br label %copy\n\
one:\n\
  %idx_t1 = sub nuw i64 %idx, 1\n\
  %ch = add nuw i64 %cur, 48\n\
  %ch8 = trunc i64 %ch to i8\n\
  %bp1 = getelementptr inbounds [24 x i8], ptr %buf, i64 0, i64 %idx_t1\n\
  store i8 %ch8, ptr %bp1, align 1\n\
  br label %copy\n\
copy:\n\
  %start = phi i64 [ %idx_t2, %two ], [ %idx_t1, %one ]\n\
  %cnt = sub nuw i64 24, %start\n\
  %data = load ptr, ptr %sb, align 8, !tbaa !9\n\
  %dst = getelementptr inbounds i8, ptr %data, i64 %len\n\
  %src = getelementptr inbounds [24 x i8], ptr %buf, i64 0, i64 %start\n\
  call void @llvm.memcpy.p0.p0.i64(ptr %dst, ptr %src, i64 %cnt, i1 false)\n\
  %nlen = add nuw i64 %len, %cnt\n\
  %nul = getelementptr inbounds i8, ptr %data, i64 %nlen\n\
  store i8 0, ptr %nul, align 1, !tbaa !10\n\
  store i64 %nlen, ptr %lp, align 8, !tbaa !9\n\
  ret void\n\
slow:\n\
  call void @axiom_strbuf_push_u64(ptr %sb, i64 %v)\n\
  ret void\n\
}\n\n\
define internal i64 @__ax_str_parse_u64_at_inline(ptr %s, i64 %pos) readonly nounwind willreturn {\n\
entry:\n\
  %len = call i64 @axiom_str_len(ptr %s)\n\
  %valid = icmp ult i64 %pos, %len\n\
  br i1 %valid, label %pre, label %ret0\n\
ret0:\n\
  ret i64 0\n\
pre:\n\
  %p0 = getelementptr inbounds i8, ptr %s, i64 %pos\n\
  %end = getelementptr inbounds i8, ptr %s, i64 %len\n\
  br label %loop\n\
loop:\n\
  %p = phi ptr [ %p0, %pre ], [ %pn, %body ]\n\
  %acc = phi i64 [ 0, %pre ], [ %acc2, %body ]\n\
  %in = icmp ult ptr %p, %end\n\
  br i1 %in, label %load, label %done\n\
load:\n\
  %c = load i8, ptr %p, align 1, !tbaa !10\n\
  %d = sub i8 %c, 48\n\
  %isd = icmp ult i8 %d, 10\n\
  br i1 %isd, label %body, label %done\n\
body:\n\
  %d64 = zext i8 %d to i64\n\
  %mul10 = mul i64 %acc, 10\n\
  %acc2 = add i64 %mul10, %d64\n\
  %pn = getelementptr inbounds i8, ptr %p, i64 1\n\
  br label %loop\n\
done:\n\
  ret i64 %acc\n\
}\n\n\
define internal i64 @__ax_str_find_byte_inline(ptr %s, i64 %byte, i64 %from) readonly nounwind willreturn {\n\
entry:\n\
  %len = call i64 @axiom_str_len(ptr %s)\n\
  %valid = icmp ult i64 %from, %len\n\
  br i1 %valid, label %pre, label %notfound\n\
pre:\n\
  %remaining = sub nuw i64 %len, %from\n\
  %full = icmp uge i64 %remaining, 16\n\
  br i1 %full, label %prefix, label %fallback\n\
prefix:\n\
  %ch = trunc i64 %byte to i8\n\
  %limit = add nuw i64 %from, 16\n\
  br label %loop\n\
loop:\n\
  %i = phi i64 [ %from, %prefix ], [ %inext, %step ]\n\
  %p = getelementptr inbounds i8, ptr %s, i64 %i\n\
  %c = load i8, ptr %p, align 1, !tbaa !10\n\
  %eq = icmp eq i8 %c, %ch\n\
  br i1 %eq, label %found, label %step\n\
step:\n\
  %inext = add nuw i64 %i, 1\n\
  %cont = icmp ult i64 %inext, %limit\n\
  br i1 %cont, label %loop, label %fallback\n\
found:\n\
  ret i64 %i\n\
notfound:\n\
  ret i64 -1\n\
fallback:\n\
  %start = phi i64 [ %from, %pre ], [ %limit, %step ]\n\
  %res = tail call i64 @axiom_str_find_byte(ptr %s, i64 %byte, i64 %start)\n\
  ret i64 %res\n\
}\n\n",
    );

    opt_stats.merge_ssa_stats(&cg.ssa_opt_stats);
    header.push_str(&body_ir);
    if let Some(debug) = debug {
        header.push_str(&debug.metadata);
    }
    // TBAA metadata separating internal `AxVec` header ({data, len, cap}) from element storage (`data[i]`)
    // so LLVM hoists `data` pointers out of loops and vectorizes `Vec` fills/reductions.
    header.push_str("\n!6 = !{!\"Axiom TBAA\"}\n");
    header.push_str("!7 = !{!\"AxVecHeader\", !6, i64 0}\n");
    header.push_str("!8 = !{!\"AxVecElem\", !6, i64 0}\n");
    header.push_str("!9 = !{!7, !7, i64 0}\n");
    header.push_str("!10 = !{!8, !8, i64 0}\n");
    // Branchless vector-reduction loop hint (2-lane 128-bit SIMD x 4 interleave = 8 elements/iter)
    header.push_str("!11 = distinct !{!11, !12, !13}\n");
    header.push_str("!12 = !{!\"llvm.loop.vectorize.width\", i32 2}\n");
    header.push_str("!13 = !{!\"llvm.loop.interleave.count\", i32 4}\n");
    Ok((
        header,
        cg.elided_checks,
        cg.guarded_checks,
        soa_tables,
        opt_stats,
        cg.metal_kernels,
    ))
}

/// Return a persistent content-addressed on-disk path to the embedded `libaxiom_rt.a` archive,
/// avoiding redundant archive writes on every native/fast build.
pub fn cached_runtime_archive_path() -> Result<PathBuf, String> {
    runtime_archive(false)
}

fn runtime_archive(debug: bool) -> Result<PathBuf, String> {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    static DEBUG_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let (runtime, cache): (&[u8], _) = if debug {
        (
            include_bytes!(concat!(env!("OUT_DIR"), "/dwarf/libaxiom_rt.a")),
            &DEBUG_NAME,
        )
    } else {
        (
            include_bytes!(concat!(env!("OUT_DIR"), "/libaxiom_rt.a")),
            &NAME,
        )
    };
    let name = cache.get_or_init(|| {
        let hash = crate::util::sha256::sha256_hex(runtime);
        format!("axiom_rt_cache_{}.a", &hash[..16])
    });
    let folder = crate::util::own_folder::own_folder()?;
    let target = folder.join(name);
    if !target.exists() {
        static WRITE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = WRITE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = folder.join(format!("axiom_rt_tmp_{}_{id}.a", std::process::id()));
        fs::write(&tmp, runtime).map_err(|e| format!("writing runtime archive failed: {e}"))?;
        if fs::rename(&tmp, &target).is_err() {
            let _ = fs::remove_file(&tmp);
            if !target.exists() {
                fs::write(&target, runtime)
                    .map_err(|e| format!("writing runtime archive failed: {e}"))?;
            }
        }
    }
    Ok(target)
}

pub fn link_llvm_ir_with_runtime(ll_path: &Path, out_bin: &Path) -> Result<(), String> {
    link_llvm_ir_with_runtime_opts(ll_path, out_bin, false)
}

pub fn link_llvm_ir_with_runtime_opts(
    ll_path: &Path,
    out_bin: &Path,
    debug_info: bool,
) -> Result<(), String> {
    let opt_level = if debug_info { "-O0" } else { "-O3" };
    link_llvm_ir_with_runtime_level(ll_path, out_bin, opt_level, debug_info)
}

pub fn link_llvm_ir_with_runtime_level(
    ll_path: &Path,
    out_bin: &Path,
    opt_level: &str,
    debug_info: bool,
) -> Result<(), String> {
    ensure_output_dir(out_bin)?;
    link_llvm_file(ll_path, out_bin, opt_level, debug_info, None, &[])
}

pub(super) fn ensure_output_dir(out_bin: &Path) -> Result<(), String> {
    if let Some(parent) = out_bin.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {}", e))?;
        }
    }
    Ok(())
}

fn needs_metal(ir: &str) -> bool {
    ir.lines().any(|line| {
        line.contains("@axiom_")
            && !line.trim_start().starts_with("declare ")
            && (line.contains("@axiom_gpu_")
                || line.contains("@axiom_tensor_")
                || line.contains("@axiom_gguf_")
                || line.contains("@axiom_kv_"))
    })
}

fn link_llvm_file(
    ll_path: &Path,
    out_bin: &Path,
    opt_level: &str,
    debug_info: bool,
    emitted_ir: Option<&str>,
    inputs: &[std::ffi::OsString],
) -> Result<(), String> {
    let mut cmd = clang();
    cmd.arg(opt_level);
    if debug_info {
        cmd.args([
            "-gdwarf-5",
            "-fno-omit-frame-pointer",
            "-fno-optimize-sibling-calls",
        ]);
        if cfg!(target_os = "linux") {
            cmd.arg("-Wl,--build-id");
        }
    }
    if cfg!(target_os = "macos") && opt_level != "-O0" {
        cmd.arg("-mcpu=native");
    }
    // Standalone IR and external objects may rely on symbols outside our call graph.
    if emitted_ir.is_some() && inputs.is_empty() && !debug_info && opt_level != "-O0" {
        if cfg!(target_os = "macos") {
            cmd.arg("-Wl,-dead_strip");
        } else if cfg!(target_os = "linux") {
            cmd.arg("-Wl,--gc-sections");
        }
    }
    cmd.arg("-Wno-override-module").arg(ll_path);
    cmd.args(inputs);
    link_runtime(&mut cmd, ll_path, emitted_ir, debug_info)?;
    cmd.arg("-o").arg(out_bin);
    run_clang_checked(cmd, debug_info)?;
    // Darwin's clang driver runs dsymutil while its temporary object is still available.
    #[cfg(target_os = "macos")]
    if debug_info {
        let mut bundle = out_bin.as_os_str().to_owned();
        bundle.push(".dSYM");
        let dwarf = Path::new(&bundle)
            .join("Contents/Resources/DWARF")
            .join(out_bin.file_name().unwrap());
        if !dwarf.is_file() {
            return Err(format!(
                "clang did not produce {}. Check dsymutil in the active toolchain",
                dwarf.display()
            ));
        }
    }
    Ok(())
}

pub(super) fn link_runtime(
    cmd: &mut Command,
    ll_path: &Path,
    emitted_ir: Option<&str>,
    debug: bool,
) -> Result<(), String> {
    let metal = if cfg!(target_os = "macos") {
        // Native builds still own the IR. Only standalone links read it back.
        match emitted_ir {
            Some(ir) => needs_metal(ir),
            None => fs::read_to_string(ll_path)
                .map(|ir| needs_metal(&ir))
                .unwrap_or(true),
        }
    } else {
        false
    };
    link_archive(cmd, metal, debug)
}

pub(super) fn link_archive(cmd: &mut Command, metal: bool, debug: bool) -> Result<(), String> {
    cmd.arg(runtime_archive(debug)?);
    if cfg!(target_os = "macos") {
        if metal {
            cmd.args(["-framework", "Metal", "-framework", "Foundation"]);
        }
    } else {
        cmd.args(["-lm", "-lpthread"]);
    }
    Ok(())
}

pub(super) fn clang() -> Command {
    let brew = "/opt/homebrew/opt/llvm/bin/clang";
    Command::new(if Path::new(brew).exists() {
        brew
    } else {
        "clang"
    })
}

pub(super) fn run_clang(cmd: Command) -> Result<(), String> {
    run_clang_checked(cmd, false)
}

fn run_clang_checked(mut cmd: Command, debug: bool) -> Result<(), String> {
    // LLVM 22 and later replace a CRC loop with a table lookup per byte, and the loop's other
    // counters then end with the number of bytes. Older versions refuse the option.
    const NO_CRC_PASS: &str = "-disable-loop-idiom-hashrecognize";
    let mut without_crc_pass = Command::new(cmd.get_program());
    without_crc_pass
        .args(cmd.get_args())
        .args(["-mllvm", NO_CRC_PASS]);
    let run = |cmd: &mut Command| {
        cmd.output().map_err(|e| {
            format!(
                "failed invoking clang ({}): {}",
                cmd.get_program().to_string_lossy(),
                e
            )
        })
    };
    let mut output = run(&mut without_crc_pass)?;
    if !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(NO_CRC_PASS) {
        output = run(&mut cmd)?;
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() || (debug && stderr.contains("ignoring invalid debug info")) {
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
    compile_to_native_with_debug(m, proven_fns, out_bin, keep_ll, None)
}

pub fn compile_to_native_with_opt_level(
    m: &Module,
    proven_fns: &BTreeSet<String>,
    out_bin: &Path,
    keep_ll: bool,
    opt_level: &str,
) -> Result<NativeBuildResult, String> {
    compile_native(m, proven_fns, out_bin, keep_ll, opt_level, None, &[])
}

pub fn compile_to_native_with_debug(
    m: &Module,
    proven_fns: &BTreeSet<String>,
    out_bin: &Path,
    keep_ll: bool,
    debug_source: Option<&Path>,
) -> Result<NativeBuildResult, String> {
    let debug = debug_source.map(|entry| DebugSources {
        entry: entry.to_owned(),
        modules: BTreeMap::new(),
    });
    compile_with_inputs(m, proven_fns, out_bin, keep_ll, debug.as_ref(), &[])
}

pub(crate) struct DebugSources {
    pub entry: PathBuf,
    pub modules: BTreeMap<String, PathBuf>,
}

pub(crate) fn compile_with_inputs(
    m: &Module,
    proven_fns: &BTreeSet<String>,
    out_bin: &Path,
    keep_ll: bool,
    debug_source: Option<&DebugSources>,
    inputs: &[std::ffi::OsString],
) -> Result<NativeBuildResult, String> {
    let opt_level = if debug_source.is_some() { "-O0" } else { "-O3" };
    compile_native(
        m,
        proven_fns,
        out_bin,
        keep_ll,
        opt_level,
        debug_source,
        inputs,
    )
}

fn compile_native(
    m: &Module,
    proven_fns: &BTreeSet<String>,
    out_bin: &Path,
    keep_ll: bool,
    opt_level: &str,
    debug_source: Option<&DebugSources>,
    inputs: &[std::ffi::OsString],
) -> Result<NativeBuildResult, String> {
    let t0 = Instant::now();
    let (llvm_ir, elided, guarded, soa_tables, opt_stats, metal_kernels) = match debug_source {
        Some(src) => emit_llvm_ir_with_sources(m, proven_fns, &src.entry, &src.modules)?,
        None => emit_llvm_ir_full(m, proven_fns)?,
    };
    let ll_path = out_bin.with_extension("ll");
    ensure_output_dir(out_bin)?;
    fs::write(&ll_path, &llvm_ir).map_err(|e| format!("failed writing LLVM IR: {}", e))?;

    link_llvm_file(
        &ll_path,
        out_bin,
        opt_level,
        debug_source.is_some(),
        Some(&llvm_ir),
        inputs,
    )?;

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

struct LlvmCodegen<'a> {
    records: BTreeMap<&'a str, repr::Record>,
    has_packed: bool,
    structs: BTreeMap<&'a str, &'a StructDef>,
    tables: BTreeMap<&'a str, &'a TableDef>,
    typestates: BTreeMap<&'a str, &'a TypestateDef>,
    layout: crate::backend::layout::NativeTypeLayout,
    fns: BTreeMap<&'a str, &'a FnDef>,
    extern_fns: BTreeMap<&'a str, &'a ExternFnDef>,
    proven_fns: &'a BTreeSet<String>,
    // The vector preserves first-use order for deterministic IR. Share each
    // literal with its lookup key so large strings are allocated only once.
    str_lits: Vec<Rc<str>>,
    str_indices: HashMap<Rc<str>, usize>,
    metal_kernels: Vec<String>,
    // Emitted kernel descriptors and CPU row functions.
    gpu_symbols: BTreeSet<String>,
    extra_fn_ir: String,
    par_counter: usize,
    tmp_counter: usize,
    lbl_counter: usize,
    elided_checks: usize,
    guarded_checks: usize,
    current_fn_fast_math: bool,
    ssa_opt_stats: OptStats,
    bare_target: Option<&'a str>,
    fn_attrs: &'static str,
}

/// The bytes of one `stored` in an array, as a constant that LLVM computes.
fn row_bytes(stored: &str) -> String {
    format!("ptrtoint (ptr getelementptr ({stored}, ptr null, i64 1) to i64)")
}

impl LlvmCodegen<'_> {
    fn record_ssa_stats(&mut self, ssa: &crate::ssa::SsaFn) {
        self.ssa_opt_stats.record_ssa_fn_stats(ssa);
        self.elided_checks += ssa.stats.overflow_checks_elided;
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
        if let Some(pos) = self.str_indices.get(s) {
            return format!("@.str.{}", pos);
        }
        let idx = self.str_lits.len();
        let literal = Rc::<str>::from(s);
        self.str_indices.insert(Rc::clone(&literal), idx);
        self.str_lits.push(literal);
        format!("@.str.{}", idx)
    }

    fn llvm_ty(&self, ty: &TypeExpr) -> String {
        match ty {
            TypeExpr::Fn { .. } => "i64".into(),
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Key(_) | TypeExpr::Unit => "i64".into(),
            TypeExpr::F64 => "double".into(),
            TypeExpr::Bool => "i1".into(),
            TypeExpr::Str => "ptr".into(),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.llvm_ty(inner),
            TypeExpr::Named(n) => {
                if n.starts_with("Channel<")
                    || n.starts_with("Map<")
                    || n.starts_with("Vec<")
                    || matches!(
                        n.as_str(),
                        "Vec"
                            | "Map"
                            | "Map<str,u64>"
                            | "StrMap"
                            | "Channel"
                            | "Tensor"
                            | "StrBuf"
                            | "HttpHandler"
                            | "Ptr"
                            | crate::opt::concurrent::CTX
                            | "__slot"
                    )
                {
                    "ptr".into()
                } else if self.structs.contains_key(n.as_str()) {
                    format!("%struct.{}", n)
                } else if self.typestates.contains_key(n.as_str()) {
                    format!("%ts.{}", n)
                } else {
                    "i64".into()
                }
            }
            TypeExpr::Typestate(ts, _) => format!("%ts.{}", ts),
            TypeExpr::Union(_) => "i64".into(),
        }
    }

    /// `llvm_ty` maps both integer types to `i64`; printing needs the signedness.
    fn is_i64(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.is_i64(inner),
            ty => *ty == TypeExpr::I64,
        }
    }

    /// The type of one row in a table column of type `ty`. A `bool` has a word, which `sum`, the GPU
    /// kernels and SQLite read.
    fn column_storage(&self, ty: &TypeExpr) -> String {
        match self.llvm_ty(ty).as_str() {
            "i1" => "i64".into(),
            stored => stored.into(),
        }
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
               br i1 %enough, label %done, label %check\n\n\
             check:\n\
               %too_big = icmp ugt i64 %req, 1152921504606846975\n\
               br i1 %too_big, label %oom, label %grow\n\n\
             oom:\n\
               call void @axiom_fault(i32 5)\n\
               unreachable\n\n\
             grow:\n",
            t = t.name
        ));
        for col in &t.fields {
            out.push_str(&format!(
                "  %old_{c} = load ptr, ptr @tbl_{t}_col_{c}\n\
                   %new_{c} = call ptr @axiom_table_realloc_col(ptr %old_{c}, i64 %cap, i64 %req, i64 {row_bytes})\n\
                   store ptr %new_{c}, ptr @tbl_{t}_col_{c}\n",
                t = t.name,
                c = col.name,
                row_bytes = row_bytes(&self.column_storage(&col.ty))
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

        // Append `n` rows: integer columns get `start..start+n`, other columns get their zero default.
        let empty_str = t
            .fields
            .iter()
            .any(|col| col.ty == TypeExpr::Str)
            .then(|| self.intern_str(""));
        out.push_str(&format!(
            "define internal void @__axiom_tbl_{t}_fill_seq(i64 %n, i64 %start) {{\n\
             entry:\n\
               %is_z = icmp eq i64 %n, 0\n\
               br i1 %is_z, label %done, label %run\n\n\
             run:\n\
               %old_len = load i64, ptr @tbl_{t}_len\n\
               %sum = call {{ i64, i1 }} @llvm.uadd.with.overflow.i64(i64 %old_len, i64 %n)\n\
               %new_len = extractvalue {{ i64, i1 }} %sum, 0\n\
               %ov = extractvalue {{ i64, i1 }} %sum, 1\n\
               br i1 %ov, label %oom, label %fill\n\n\
             oom:\n\
               call void @axiom_fault(i32 5)\n\
               unreachable\n\n\
             fill:\n\
               call void @__axiom_tbl_{t}_reserve(i64 %new_len)\n",
            t = t.name
        ));
        for col in &t.fields {
            let stored = self.column_storage(&col.ty);
            out.push_str(&format!(
                "  %col_{c} = load ptr, ptr @tbl_{t}_col_{c}\n\
                   %dst_{c} = getelementptr inbounds {stored}, ptr %col_{c}, i64 %old_len\n",
                t = t.name,
                c = col.name
            ));
            if self.llvm_ty(&col.ty) == "i64" {
                out.push_str(&format!(
                    "  call void @axiom_parallel_fill_seq(ptr %dst_{c}, i64 %n, i64 %start)\n",
                    c = col.name
                ));
            } else if col.ty == TypeExpr::Str {
                let empty = empty_str.as_deref().unwrap();
                out.push_str(&format!(
                    "  %empty_{c} = ptrtoint ptr {empty} to i64\n\
                       call void @axiom_table_fill_const(ptr %dst_{c}, i64 %n, i64 %empty_{c})\n",
                    c = col.name
                ));
            } else {
                out.push_str(&format!(
                    "  %bytes_{c} = mul i64 %n, {row_bytes}\n\
                       call void @llvm.memset.p0.i64(ptr %dst_{c}, i8 0, i64 %bytes_{c}, i1 false)\n",
                    c = col.name,
                    row_bytes = row_bytes(&stored)
                ));
            }
        }
        out.push_str(&format!(
            "  store i64 %new_len, ptr @tbl_{t}_len\n\
               br label %done\n\n\
             done:\n\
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
        out.push_str(
            "  %dbl = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %cap, i64 %cap)\n",
        );
        out.push_str("  %doubled = extractvalue { i64, i1 } %dbl, 0\n");
        out.push_str("  %dbl_ov = extractvalue { i64, i1 } %dbl, 1\n");
        out.push_str("  br i1 %dbl_ov, label %grow_oom, label %grow_ok\n\ngrow_oom:\n");
        out.push_str("  call void @axiom_fault(i32 5)\n  unreachable\n\ngrow_ok:\n");
        out.push_str("  %new_cap = select i1 %is_zero, i64 1024, i64 %doubled\n");
        out.push_str(&format!(
            "  call void @__axiom_tbl_{}_reserve(i64 %new_cap)\n  br label %write\n\nwrite:\n",
            t.name
        ));
        for (i, col) in t.fields.iter().enumerate() {
            let slot_val = if self.llvm_ty(&col.ty) == "i1" {
                out.push_str(&format!("  %ext_{} = zext i1 %c{} to i64\n", i, i));
                format!("%ext_{}", i)
            } else {
                format!("%c{}", i)
            };
            out.push_str(&format!(
                "  %arr_{i} = load ptr, ptr @tbl_{t}_col_{c}\n\
                   %gep_{i} = getelementptr inbounds {st}, ptr %arr_{i}, i64 %len\n\
                   store {st} {v}, ptr %gep_{i}\n",
                i = i,
                t = t.name,
                c = col.name,
                st = self.column_storage(&col.ty),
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
        lowering: &crate::ssa::SsaLowering<'_>,
        linkage: &str,
        debug: Option<&mut debug::DebugInfo>,
        ir: &mut String,
    ) -> Result<(), String> {
        self.current_fn_fast_math = f.fast_math;

        let ret_ty = self.llvm_ty(&f.ret_ty);
        let mut param_sigs = Vec::new();
        for p in &f.params {
            if p.mode == ParamMode::Mut {
                // A mutable borrow can point into a packed parent.
                let align = if self.has_packed {
                    1
                } else {
                    self.storage_align(&p.ty)
                };
                param_sigs.push(format!("ptr noalias nonnull align {align} %arg_{}", p.name));
            } else {
                let lty = self.llvm_ty(&p.ty);
                if p.mode == ParamMode::Take && lty == "ptr" {
                    // MVS `take` transfers exclusive ownership of a heap handle -> `noalias`!
                    param_sigs.push(format!("ptr noalias %arg_{}", p.name));
                } else {
                    param_sigs.push(format!("{} %arg_{}", lty, p.name));
                }
            }
        }

        let is_memo_u64 = f.memo
            && f.params.len() == 1
            && f.params[0].mode == ParamMode::Read
            && matches!(f.params[0].ty, TypeExpr::U64 | TypeExpr::I64)
            && matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64);
        // A proof covers the obligations of the verified source, not every checked operation
        // that lowering, inlining and guards put into the function. So it must not decide
        // which checks are emitted.
        if self.proven_fns.contains(&f.name) {
            ir.push_str(&format!("; [✓ Z3 PROVEN] `{}`\n", f.name));
        }
        if is_memo_u64 {
            // Threads share the cache without a lock: each key has its own slot, every thread writes
            // the same value into it, and `valid` is published after the value.
            ir.push_str(&format!(
                "@__memo_{n}_valid = internal global [4096 x i8] zeroinitializer\n\
                 @__memo_{n}_vals = internal global [4096 x i64] zeroinitializer\n\
                 define {linkage}i64 @axiom_fn_{n}(i64 %k){attrs} {{\n\
                 entry:\n\
                   %in_rng = icmp ult i64 %k, 4096\n\
                   br i1 %in_rng, label %chk, label %uncached\n\
                 chk:\n\
                   %vp = getelementptr inbounds [4096 x i8], ptr @__memo_{n}_valid, i64 0, i64 %k\n\
                   %v = load atomic i8, ptr %vp acquire, align 1\n\
                   %hit = icmp ne i8 %v, 0\n\
                   br i1 %hit, label %ret_hit, label %miss\n\
                 ret_hit:\n\
                   %dp = getelementptr inbounds [4096 x i64], ptr @__memo_{n}_vals, i64 0, i64 %k\n\
                   %cv = load atomic i64, ptr %dp monotonic, align 8\n\
                   ret i64 %cv\n\
                 miss:\n\
                   %res = call i64 @axiom_fn_{n}__memo_impl(i64 %k)\n\
                   %dp2 = getelementptr inbounds [4096 x i64], ptr @__memo_{n}_vals, i64 0, i64 %k\n\
                   store atomic i64 %res, ptr %dp2 monotonic, align 8\n\
                   store atomic i8 1, ptr %vp release, align 1\n\
                   ret i64 %res\n\
                 uncached:\n\
                   %res2 = call i64 @axiom_fn_{n}__memo_impl(i64 %k)\n\
                   ret i64 %res2\n\
                 }}\n",
                n = f.name, attrs = self.fn_attrs
            ));
        }
        let fn_sym = if is_memo_u64 {
            format!("axiom_fn_{}__memo_impl", f.name)
        } else {
            format!("axiom_fn_{}", f.name)
        };

        // Emit 100% of functions directly from Middle-End SSA IR (ZERO AST fallback!):
        // 1. Promoted scalar/vector fast path (`; SSA direct`).
        // 2. Complete full-SSA lowering (`; SSA full`) covering all aggregates, tables, mut params, etc.
        let signature = format!(
            "define {linkage}{ret_ty} @{fn_sym}({}){}",
            param_sigs.join(", "),
            self.fn_attrs
        );
        if self.bare_target.is_some() {
            let (ssa, _) = lowering.lower_full_native(f, &mut self.par_counter)?;
            super::bare::check_ssa(f, &ssa)?;
            let section = if f.name == "_start" {
                " section \".text.boot\""
            } else {
                ""
            };
            ir.push_str(&format!("{signature}{section} {{\nentry:\n"));
            ir.push_str(&self.emit_full_ssa_body(f, &ssa, None)?);
            ir.push_str("}\n");
            return Ok(());
        }
        if let Some(debug) = debug {
            let mut bindings = crate::ssa::SsaDebug::default();
            let (ssa, workers) =
                lowering.lower_full_debug(f, &mut self.par_counter, &mut bindings)?;
            self.record_ssa_stats(&ssa);
            for w in &workers {
                let wir = self.emit_worker_ssa_fn(w)?;
                self.extra_fn_ir.push_str(&wir);
            }
            let mut info = debug.function(self, f, &fn_sym, bindings);
            ir.push_str(&format!(
                "{signature} !dbg !{} {{\nentry:\n",
                info.subprogram
            ));
            ir.push_str(&self.emit_full_ssa_body(f, &ssa, Some(&mut info))?);
            ir.push_str("}\n");
            return Ok(());
        }
        let direct_body = lowering.promoted_optimized(f).and_then(|mut ssa| {
            let branches = ssa.stats.branches_pruned;
            ssa.if_convert_diamonds_strict();
            if ssa.stats.branches_pruned != branches {
                // A split reduction leaves its old update dead.
                ssa.run_copy_prop_and_dce();
            }
            ssa.merge_linear_blocks();
            ssa.hoist_affine_maps();
            crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(&mut ssa);
            let saved = (self.tmp_counter, self.lbl_counter, self.guarded_checks);
            let body = self.emit_ssa_body(f, &ssa);
            if body.is_some() {
                self.record_ssa_stats(&ssa);
            } else {
                (self.tmp_counter, self.lbl_counter, self.guarded_checks) = saved;
            }
            body
        });
        let fn_body = match direct_body {
            Some(body) => body,
            None => {
                let (mut full_ssa, mut workers) =
                    lowering.lower_full_native(f, &mut self.par_counter)?;
                full_ssa.hoist_affine_maps();
                crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(&mut full_ssa);
                workers.iter_mut().for_each(|w| {
                    w.hoist_affine_maps();
                    crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(w);
                });
                self.record_ssa_stats(&full_ssa);
                for w in &workers {
                    self.elided_checks += w.stats.overflow_checks_elided;
                    let wir = self.emit_worker_ssa_fn(w)?;
                    self.extra_fn_ir.push_str(&wir);
                }
                self.emit_full_ssa_body(f, &full_ssa, None)?
            }
        };

        ir.push_str(&format!("{signature} {{\nentry:\n"));
        ir.push_str(&fn_body);
        ir.push_str("}\n");
        Ok(())
    }

    fn box_ty_to_i64(&mut self, reg: &str, ty: &TypeExpr, ir: &mut String) -> String {
        if let TypeExpr::Named(sn) = ty {
            if let Some(sd) = self.structs.get(sn.as_str()) {
                if sd.fields.len() == 1
                    && matches!(&sd.fields[0].ty, TypeExpr::Named(p) if p == "Ptr")
                {
                    let p = self.tmp();
                    let t = self.tmp();
                    ir.push_str(&format!(
                        "  {p} = extractvalue %struct.{sn} {reg}, 0\n  {t} = ptrtoint ptr {p} to i64\n"
                    ));
                    return t;
                }
            }
        }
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
        if let TypeExpr::Named(sn) = ty {
            if let Some(sd) = self.structs.get(sn.as_str()) {
                if sd.fields.len() == 1
                    && matches!(&sd.fields[0].ty, TypeExpr::Named(p) if p == "Ptr")
                {
                    let p = self.tmp();
                    let t = self.tmp();
                    ir.push_str(&format!(
                        "  {p} = inttoptr i64 {reg} to ptr\n  {t} = insertvalue %struct.{sn} undef, ptr {p}, 0\n"
                    ));
                    return t;
                }
            }
        }
        if *ty == TypeExpr::Str {
            let empty = self.intern_str("");
            let is_null = self.tmp();
            let p = self.tmp();
            let res = self.tmp();
            ir.push_str(&format!(
                "  {is_null} = icmp eq i64 {reg}, 0\n  {p} = inttoptr i64 {reg} to ptr\n  {res} = select i1 {is_null}, ptr {empty}, ptr {p}\n"
            ));
            return res;
        }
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
}

fn llvm_escape_cstr(s: &str) -> (String, usize) {
    let mut out = llvm_escape_bytes(s.as_bytes());
    out.push_str("\\00");
    (out, s.len() + 1)
}

pub(super) fn llvm_escape_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 3);
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\5C"),
            b'"' => out.push_str("\\22"),
            b'\n' => out.push_str("\\0A"),
            b'\r' => out.push_str("\\0D"),
            b'\t' => out.push_str("\\09"),
            0x20..=0x7E => out.push(b as char),
            other => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('\\');
                out.push(HEX[(other >> 4) as usize] as char);
                out.push(HEX[(other & 15) as usize] as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_module;

    #[test]
    fn a_proof_never_removes_a_runtime_check() {
        let module = parse_module(
            "module guards
         fn signed(x: i64, y: i64) -> i64 { x + y }
         fn unsigned(x: u64, y: u64) -> u64 { x - y }
         fn wrapping(x: i64, y: i64) -> i64 { x *% y }
         fn quotient(x: i64, d: i64) -> i64 requires { d != 0 } { x / d }
         fn item(v: Vec<u64>, i: u64) -> u64 requires { i < v.len() } { v[i] }",
        )
        .unwrap();
        let (ir, elided, guarded, _) = emit_llvm_ir(&module, &BTreeSet::new()).unwrap();
        assert_eq!((elided, guarded), (0, 2));
        for op in ["sadd", "usub"] {
            assert!(ir.contains(&format!("call {{ i64, i1 }} @llvm.{op}.with.overflow.i64")));
        }
        for fault in 1..=3 {
            assert!(ir.contains(&format!("call void @axiom_fault(i32 {fault})")));
        }
        assert!(ir.contains("mul i64 %arg_x, %arg_y"));

        let proven = ["signed", "unsigned", "wrapping", "quotient", "item"];
        let proven = proven.iter().map(|f| f.to_string()).collect();
        let (with_proofs, ..) = emit_llvm_ir(&module, &proven).unwrap();
        assert_ne!(ir, with_proofs, "the proof is still noted in a comment");
        let code = |ir: &str| -> Vec<String> {
            let lines = ir.lines().filter(|l| !l.starts_with(';'));
            lines.map(String::from).collect()
        };
        assert_eq!(code(&ir), code(&with_proofs));
    }

    #[test]
    fn signed_division_replaces_the_divisor_of_the_minimum() {
        let module = parse_module(
            "module quotients
         fn quotient(x: i64, d: i64) -> i64 { x / d }
         fn remainder(x: i64, d: i64) -> i64 { x % d }",
        )
        .unwrap();
        let (ir, ..) = emit_llvm_ir(&module, &BTreeSet::new()).unwrap();
        let guards = ir.matches("call void @axiom_fault(i32 3)").count();
        assert_eq!(guards, 2);
        for op in ["sdiv", "srem"] {
            let line = ir
                .lines()
                .find(|l| l.contains(&format!(" = {op} i64 ")))
                .unwrap();
            let divisor = line.split_once(", ").unwrap().1;
            assert!(ir.contains(&format!("{divisor} = select i1 ")));
        }
    }

    #[test]
    fn the_map_of_an_affine_sum_is_after_its_loop() {
        // A string parameter needs full SSA.
        for (path, param) in [("; SSA direct", "k: u64"), ("; SSA full", "k: str")] {
            let source = format!(
                "module sums
                 fn sum(v: Vec<u64>, {param}) -> u64 {{
                     v.filter(|x| x < 20).map(|x| x * 3 + 5).fold(7, |a, y| a +% y)
                 }}"
            );
            let (ir, ..) = emit_llvm_ir(&parse_module(&source).unwrap(), &BTreeSet::new()).unwrap();
            let start = ir.find("@axiom_fn_sum(").unwrap();
            let body = &ir[start..start + ir[start..].find("\n}").unwrap()];
            assert!(body.contains(path), "{body}");
            let block = |needle: &str| {
                let mut blocks = body.split("\nbb").filter(|b| b.contains(needle));
                let found = blocks.next().unwrap_or_else(|| panic!("{needle}: {body}"));
                assert!(blocks.next().is_none(), "{needle}: {body}");
                found
            };

            let each = block(" = select i1 ");
            assert!(!each.contains(" = mul "), "{path}: {each}");
            assert_eq!(each.matches(" = select i1 ").count(), 2, "{path}: {each}");
            // LLVM uses lanes for the direct loop because of this.
            let hint = each.contains("!llvm.loop !11");
            assert_eq!(hint, path == "; SSA direct", "{path}: {each}");
            // The totals wrap, whatever is known about each element.
            let after = block(" = mul i64 ");
            assert!(
                after.contains(", 3\n") && after.contains(", 5\n"),
                "{after}"
            );
            assert!(!after.contains("nuw"), "{path}: {after}");
        }
    }

    #[test]
    fn literal_pool_is_deduplicated_in_first_use_order() {
        let module = crate::parser::parse_module(
            r#"module literals
fn main() -> u64 uses { Console } {
    Console.print("z", "alpha", "z");
    0
}"#,
        )
        .unwrap();
        let (ir, ..) = emit_llvm_ir(&module, &BTreeSet::new()).unwrap();
        let globals: Vec<_> = ir
            .lines()
            .filter(|line| line.starts_with("@.str."))
            .collect();
        assert_eq!(
            globals,
            [
                r#"@.str.0 = private unnamed_addr constant [2 x i8] c"z\00""#,
                r#"@.str.1 = private unnamed_addr constant [6 x i8] c"alpha\00""#,
            ]
        );
        assert_eq!(llvm_escape_cstr("中").0, r"\E4\B8\AD\00");
    }

    #[test]
    fn only_metal_uses_require_frameworks() {
        let cpu = "  declare void @axiom_gpu_map_u64(i64)\n  call void @axiom_vec_drop(ptr %v)";
        assert!(!needs_metal(cpu));
        for prefix in ["gpu", "tensor", "gguf", "kv"] {
            assert!(needs_metal(&format!(
                "{cpu}\n  call void @axiom_{prefix}_op()"
            )));
        }
    }
}
