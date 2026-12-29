//! Direct zero-dependency WebAssembly 1.0 binary compiler (`.wasm`).
//! Compiles Axiom functions (standalone or `@client` sliced modules) to valid Wasm bytecode
//! executable directly in Node.js `WebAssembly.instantiate` and browsers.
//!
//! Host imports (module `"env"`):
//!   func 0: `rpc_call(rpc_id: i32, a0: i64, a1: i64, a2: i64) -> i64`
//!   func 1: `clock_now() -> i64`
//!   func 2: `console_i64(val: i64) -> ()`

use crate::ast::*;
use crate::backend::layout::NativeTypeLayout;
use crate::opt::ssa::{SsaFn, SsaLowering, SsaOp, SsaType, Terminator, ValueId};
use std::collections::BTreeMap;

const VAL_I32: u8 = 0x7F;
const VAL_I64: u8 = 0x7E;
const VAL_F64: u8 = 0x7C;
const WASM_DATA_BASE: u32 = 1024;

/// Module-level WebAssembly linear memory pool: deduplicated static UTF-8 strings
/// (`[u32 len][utf8 bytes][0]` starting at byte offset 1024) + bump-allocator heap base.
#[derive(Default)]
struct WasmMemPool {
    str_addrs: BTreeMap<String, u32>,
    data_bytes: Vec<u8>,
    uses_heap: bool,
}

impl WasmMemPool {
    fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(&addr) = self.str_addrs.get(s) {
            return addr;
        }
        while !self.data_bytes.len().is_multiple_of(4) {
            self.data_bytes.push(0);
        }
        let addr = WASM_DATA_BASE + self.data_bytes.len() as u32;
        self.data_bytes
            .extend_from_slice(&(s.len() as u32).to_le_bytes());
        self.data_bytes.extend_from_slice(s.as_bytes());
        self.data_bytes.push(0);
        self.str_addrs.insert(s.to_string(), addr);
        addr
    }

    fn heap_base(&self) -> u32 {
        (WASM_DATA_BASE + self.data_bytes.len() as u32 + 7) & !7
    }
}

#[derive(Debug, Clone)]
pub struct WasmBuildResult {
    pub bytes: Vec<u8>,
    pub exported_fns: Vec<String>,
    pub rpc_imports_used: usize,
    pub ssa_compiled_fns: usize,
}

#[derive(Debug, Clone)]
pub struct RpcSiteBinding {
    pub rpc_id: i32,
    pub captured_vars: Vec<String>,
}

pub fn emit_wasm_module(
    m_in: &Module,
    rpc_bindings: &BTreeMap<(String, usize), RpcSiteBinding>,
) -> Result<WasmBuildResult, String> {
    let mut m_spec = m_in.clone();
    let _ = crate::mono::specialize_module(&mut m_spec);
    let m = &m_spec;
    let fns: Vec<&FnDef> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if is_wasm_compilable_fn(f) => Some(f),
            _ => None,
        })
        .collect();

    if fns.is_empty() {
        return Err("no WebAssembly-compatible functions found in module".into());
    }

    // Build deduplicated Type section:
    // Type 0: (i32, i64, i64, i64) -> (i64)  [env.rpc_call]
    // Type 1: () -> (i64)                    [env.clock_now]
    // Type 2: (i64) -> ()                    [env.console_i64]
    let mut types: Vec<(Vec<u8>, Vec<u8>)> = vec![
        (vec![VAL_I32, VAL_I64, VAL_I64, VAL_I64], vec![VAL_I64]),
        (vec![], vec![VAL_I64]),
        (vec![VAL_I64], vec![]),
    ];

    let mut fn_indices: BTreeMap<String, u32> = BTreeMap::new();
    let mut fn_type_indices: Vec<u32> = Vec::new();
    let mut fn_defs_map: BTreeMap<String, &FnDef> = BTreeMap::new();

    for (i, f) in fns.iter().enumerate() {
        let idx = (3 + i) as u32; // after 3 host imports
        fn_indices.insert(f.name.clone(), idx);
        fn_defs_map.insert(f.name.clone(), *f);

        let params: Vec<u8> = f.params.iter().map(|p| wasm_val_ty(&p.ty)).collect();
        let results = vec![wasm_val_ty(&f.ret_ty)];
        let sig = (params, results);
        let tidx = if let Some(pos) = types.iter().position(|t| t == &sig) {
            pos as u32
        } else {
            let pos = types.len() as u32;
            types.push(sig);
            pos
        };
        fn_type_indices.push(tidx);
    }

    // Compile each function body (SSA-first: promoted scalar SSA, then Full-SSA with linear-memory
    // bump allocator for structs/strings, falling back to AST only for `@client` RPC/unsupported forms)
    let lowering = SsaLowering::new(m);
    let type_layout = NativeTypeLayout::from_module(m, "wasm").ok();
    let mut mem_pool = WasmMemPool::default();
    let mut code_bodies: Vec<Vec<u8>> = Vec::new();
    let mut total_rpc_calls = 0usize;
    let mut ssa_compiled_fns = 0usize;
    let mut exported_fns = Vec::new();

    for f in &fns {
        let has_rpc = block_has_tier_rpc(&f.body);
        if !has_rpc {
            if let Some(ssa_fn) = lowering.promoted_optimized(f) {
                if let Some(body) = emit_wasm_body_from_ssa(f, &ssa_fn, &fn_indices, &fn_defs_map) {
                    code_bodies.push(body);
                    ssa_compiled_fns += 1;
                    exported_fns.push(f.name.clone());
                    continue;
                }
            }
            if let Some(ref tl) = type_layout {
                let mut par_counter = 0usize;
                if let Ok((full_ssa, extra)) = lowering.lower_full(f, false, &mut par_counter) {
                    if extra.is_empty() {
                        if let Some(body) = emit_wasm_body_from_full_ssa(
                            f,
                            &full_ssa,
                            tl,
                            &fn_indices,
                            &fn_defs_map,
                            &mut mem_pool,
                        ) {
                            code_bodies.push(body);
                            ssa_compiled_fns += 1;
                            exported_fns.push(f.name.clone());
                            continue;
                        }
                    }
                }
            }
        }
        let mut fc = FnWasmCompiler {
            fn_name: f.name.clone(),
            fn_indices: &fn_indices,
            fn_defs: &fn_defs_map,
            rpc_bindings,
            locals: BTreeMap::new(),
            extra_local_types: Vec::new(),
            next_local: 0,
            rpc_site_counter: 0,
            rpc_calls_emitted: 0,
        };
        for p in &f.params {
            let idx = fc.next_local;
            fc.next_local += 1;
            fc.locals
                .insert(p.name.clone(), (idx, wasm_val_ty(&p.ty), p.ty.clone()));
        }

        let mut expr_bytes = Vec::new();
        let terminated = fc.emit_block(&f.body, &mut expr_bytes)?;
        if !terminated && f.body.tail.is_none() {
            if wasm_val_ty(&f.ret_ty) == VAL_I32 {
                expr_bytes.push(0x41); // i32.const 0
                write_i64_sleb(&mut expr_bytes, 0);
            } else {
                expr_bytes.push(0x42); // i64.const 0
                write_i64_sleb(&mut expr_bytes, 0);
            }
        }
        expr_bytes.push(0x0B); // end function

        // Assemble function body: locals decl + expr bytes
        let mut body = Vec::new();
        write_u32_leb(&mut body, fc.extra_local_types.len() as u32);
        for lty in &fc.extra_local_types {
            write_u32_leb(&mut body, 1);
            body.push(*lty);
        }
        body.extend_from_slice(&expr_bytes);

        code_bodies.push(body);
        total_rpc_calls += fc.rpc_calls_emitted;
        exported_fns.push(f.name.clone());
    }

    // Assemble complete Wasm 1.0 binary
    let mut wasm = Vec::new();
    // Magic + Version 1
    wasm.extend_from_slice(&[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]);

    // Section 1: Type
    let mut sec1 = Vec::new();
    write_u32_leb(&mut sec1, types.len() as u32);
    for (params, results) in &types {
        sec1.push(0x60); // functype
        write_u32_leb(&mut sec1, params.len() as u32);
        sec1.extend_from_slice(params);
        write_u32_leb(&mut sec1, results.len() as u32);
        sec1.extend_from_slice(results);
    }
    write_section(&mut wasm, 1, &sec1);

    // Section 2: Import (3 host functions in "env")
    let mut sec2 = Vec::new();
    write_u32_leb(&mut sec2, 3);
    write_import_func(&mut sec2, "env", "rpc_call", 0);
    write_import_func(&mut sec2, "env", "clock_now", 1);
    write_import_func(&mut sec2, "env", "console_i64", 2);
    write_section(&mut wasm, 2, &sec2);

    // Section 3: Function
    let mut sec3 = Vec::new();
    write_u32_leb(&mut sec3, fn_type_indices.len() as u32);
    for tidx in &fn_type_indices {
        write_u32_leb(&mut sec3, *tidx);
    }
    write_section(&mut wasm, 3, &sec3);

    // Section 5: Memory (1 page = 64 KiB)
    let mut sec5 = Vec::new();
    write_u32_leb(&mut sec5, 1);
    sec5.push(0x00); // min only
    write_u32_leb(&mut sec5, 1);
    write_section(&mut wasm, 5, &sec5);

    // Section 6: Global (`$heap_ptr: mut i32` bump allocator, emitted only when needed)
    if mem_pool.uses_heap {
        let mut sec6 = Vec::new();
        write_u32_leb(&mut sec6, 1);
        sec6.push(VAL_I32);
        sec6.push(0x01); // mutable
        sec6.push(0x41); // i32.const heap_base
        write_i64_sleb(&mut sec6, mem_pool.heap_base() as i64);
        sec6.push(0x0B); // end init expr
        write_section(&mut wasm, 6, &sec6);
    }

    // Section 7: Export ("memory" + all compiled functions)
    let mut sec7 = Vec::new();
    write_u32_leb(&mut sec7, (1 + fns.len()) as u32);
    write_export(&mut sec7, "memory", 0x02, 0);
    for (i, f) in fns.iter().enumerate() {
        write_export(&mut sec7, &f.name, 0x00, (3 + i) as u32);
    }
    write_section(&mut wasm, 7, &sec7);

    // Section 10: Code
    let mut sec10 = Vec::new();
    write_u32_leb(&mut sec10, code_bodies.len() as u32);
    for body in &code_bodies {
        write_u32_leb(&mut sec10, body.len() as u32);
        sec10.extend_from_slice(body);
    }
    write_section(&mut wasm, 10, &sec10);

    // Section 11: Data (static UTF-8 string pool at offset 1024, emitted only when non-empty)
    if !mem_pool.data_bytes.is_empty() {
        let mut sec11 = Vec::new();
        write_u32_leb(&mut sec11, 1); // 1 active segment
        write_u32_leb(&mut sec11, 0); // memory 0
        sec11.push(0x41); // i32.const WASM_DATA_BASE
        write_i64_sleb(&mut sec11, WASM_DATA_BASE as i64);
        sec11.push(0x0B); // end offset expr
        write_u32_leb(&mut sec11, mem_pool.data_bytes.len() as u32);
        sec11.extend_from_slice(&mem_pool.data_bytes);
        write_section(&mut wasm, 11, &sec11);
    }

    Ok(WasmBuildResult {
        bytes: wasm,
        exported_fns,
        rpc_imports_used: total_rpc_calls,
        ssa_compiled_fns,
    })
}

fn block_has_tier_rpc(blk: &Block) -> bool {
    blk.stmts.iter().any(|st| match st {
        Stmt::Let { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::ExprStmt { expr: value, .. } => expr_has_tier_rpc(value),
        Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
            value.as_ref().is_some_and(expr_has_tier_rpc)
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_has_tier_rpc(cond)
                || block_has_tier_rpc(then_blk)
                || else_blk.as_ref().is_some_and(block_has_tier_rpc)
        }
        Stmt::While { cond, body, .. } => expr_has_tier_rpc(cond) || block_has_tier_rpc(body),
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => expr_has_tier_rpc(start) || expr_has_tier_rpc(end) || block_has_tier_rpc(body),
        Stmt::ForIn { iter, body, .. } => expr_has_tier_rpc(iter) || block_has_tier_rpc(body),
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            block_has_tier_rpc(body)
        }
    }) || blk.tail.as_deref().is_some_and(expr_has_tier_rpc)
}

fn expr_has_tier_rpc(e: &Expr) -> bool {
    match e {
        Expr::TierRpc { .. } => true,
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Old(expr, _) => expr_has_tier_rpc(expr),
        Expr::Binary { lhs, rhs, .. } => expr_has_tier_rpc(lhs) || expr_has_tier_rpc(rhs),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter().any(|a| expr_has_tier_rpc(&a.expr))
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            expr_has_tier_rpc(receiver) || args.iter().any(|a| expr_has_tier_rpc(&a.expr))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_has_tier_rpc(cond) || block_has_tier_rpc(then_blk) || block_has_tier_rpc(else_blk)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_has_tier_rpc(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(expr_has_tier_rpc) || expr_has_tier_rpc(&a.body)
                })
        }
        _ => false,
    }
}

fn full_ssa_wasm_val_ty(ty: &SsaType) -> Option<u8> {
    match ty {
        SsaType::U64
        | SsaType::I64
        | SsaType::Unit
        | SsaType::Str
        | SsaType::Ptr(_)
        | SsaType::Agg(_) => Some(VAL_I64),
        SsaType::F64 => Some(VAL_F64),
        SsaType::Bool => Some(VAL_I32),
    }
}

/// Emit bump-allocation of `nbytes` bytes from global 0 (`$heap_ptr`) leaving an `i32` base
/// pointer in `ptr_tmp_local` and on the value stack as `i64`.
fn emit_wasm_bump_alloc(nbytes: u32, ptr_tmp_local: u32, out: &mut Vec<u8>) {
    let aligned = (nbytes + 7) & !7;
    out.push(0x23); // global.get 0 ($heap_ptr)
    write_u32_leb(out, 0);
    out.push(0x22); // local.tee ptr_tmp_local
    write_u32_leb(out, ptr_tmp_local);
    out.push(0x41); // i32.const aligned
    write_i64_sleb(out, aligned as i64);
    out.push(0x6A); // i32.add
    out.push(0x24); // global.set 0
    write_u32_leb(out, 0);
    out.push(0x20); // local.get ptr_tmp_local
    write_u32_leb(out, ptr_tmp_local);
    out.push(0xAD); // i64.extend_i32_u
}

/// Compile a Full-SSA `SsaFn` using WebAssembly Linear Memory (static UTF-8 strings +
/// `$heap_ptr` bump allocator for `Alloca`, `StructInit`, `FieldGet`, `FieldAddr`, `Load`, `Store`).
fn emit_wasm_body_from_full_ssa(
    f: &FnDef,
    ssa: &SsaFn,
    layout: &NativeTypeLayout,
    fn_indices: &BTreeMap<String, u32>,
    fn_defs: &BTreeMap<String, &FnDef>,
    mem_pool: &mut WasmMemPool,
) -> Option<Vec<u8>> {
    if ssa.params.len() != f.params.len() {
        return None;
    }

    let mut val_tys: BTreeMap<ValueId, SsaType> = BTreeMap::new();
    let mut param_map: BTreeMap<ValueId, u32> = BTreeMap::new();
    let mut needs_heap = false;

    for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
        full_ssa_wasm_val_ty(pty)?;
        val_tys.insert(*pid, pty.clone());
        param_map.insert(*pid, idx as u32);
    }

    // Pass 1: Validate every instruction BEFORE mutating `mem_pool`.
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            full_ssa_wasm_val_ty(&phi.ty)?;
            val_tys.insert(phi.id, phi.ty.clone());
        }
        for inst in &bb.insts {
            full_ssa_wasm_val_ty(&inst.ty)?;
            val_tys.insert(inst.id, inst.ty.clone());
            match &inst.op {
                SsaOp::Param(..)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::ConstStr(_)
                | SsaOp::ConstUnit
                | SsaOp::Copy(_)
                | SsaOp::Coerce { .. }
                | SsaOp::IntToBool(_)
                | SsaOp::ByteToBool(_)
                | SsaOp::Select { .. }
                | SsaOp::GlobalClockNow
                | SsaOp::UnaryOp { .. } => {}
                SsaOp::Alloca(ty) => {
                    if layout.type_expr_word_width(ty) == 0 {
                        return None;
                    }
                    needs_heap = true;
                }
                SsaOp::StructInit { name, .. } => {
                    layout.struct_widths.get(name)?;
                    needs_heap = true;
                }
                SsaOp::FieldGet {
                    struct_name,
                    field_idx,
                    ..
                }
                | SsaOp::FieldAddr {
                    struct_name,
                    field_idx,
                    ..
                } => {
                    layout
                        .struct_field_layouts
                        .get(struct_name)?
                        .get(*field_idx)?;
                }
                SsaOp::Load { ty, .. } => {
                    if matches!(ty, TypeExpr::Named(n) if layout.struct_widths.contains_key(n)) {
                        needs_heap = true;
                    }
                }
                SsaOp::Store { .. } => {}
                SsaOp::RuntimeCall { callee, args } => match callee.as_str() {
                    "axiom_str_len" if args.len() == 1 => {}
                    "axiom_str_byte_at" if args.len() == 2 => {}
                    _ => return None,
                },
                SsaOp::BinOp { op, .. } => {
                    if matches!(op, BinOp::And | BinOp::Or) {
                        return None;
                    }
                }
                SsaOp::Call { callee, args, .. } => {
                    if !fn_indices.contains_key(callee) {
                        return None;
                    }
                    if args.iter().any(|(m, _)| *m == ParamMode::Mut) {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }

    if needs_heap {
        mem_pool.uses_heap = true;
    }

    let ret_wty = wasm_val_ty(&f.ret_ty);
    let mut val_locals: BTreeMap<ValueId, u32> = param_map.clone();
    let mut extra_local_types: Vec<u8> = Vec::new();
    let mut next_local = f.params.len() as u32;

    let alloc_local = |wty: u8, next: &mut u32, extras: &mut Vec<u8>| -> u32 {
        let id = *next;
        *next += 1;
        extras.push(wty);
        id
    };

    let pc_local = if ssa.blocks.len() > 1 {
        Some(alloc_local(
            VAL_I32,
            &mut next_local,
            &mut extra_local_types,
        ))
    } else {
        None
    };
    let ptr_tmp = alloc_local(VAL_I32, &mut next_local, &mut extra_local_types);
    let src_tmp = alloc_local(VAL_I32, &mut next_local, &mut extra_local_types);

    for bb in &ssa.blocks {
        for phi in &bb.phis {
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(phi.id) {
                let wty = full_ssa_wasm_val_ty(&phi.ty)?;
                e.insert(alloc_local(wty, &mut next_local, &mut extra_local_types));
            }
        }
        for inst in &bb.insts {
            if let SsaOp::Param(pi, _) = inst.op {
                val_locals.insert(inst.id, pi as u32);
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(inst.id) {
                let wty = full_ssa_wasm_val_ty(&inst.ty)?;
                e.insert(alloc_local(wty, &mut next_local, &mut extra_local_types));
            }
        }
    }

    let get = |v: &ValueId, o: &mut Vec<u8>| -> Option<()> {
        let loc = *val_locals.get(v)?;
        o.push(0x20);
        write_u32_leb(o, loc);
        Some(())
    };

    let mut code = Vec::new();
    if let Some(pc) = pc_local {
        code.push(0x41);
        write_i64_sleb(&mut code, ssa.entry as i64);
        code.push(0x21);
        write_u32_leb(&mut code, pc);
        code.push(0x03); // loop (void)
        code.push(0x40);
    }

    for bb in &ssa.blocks {
        if let Some(pc) = pc_local {
            code.push(0x20);
            write_u32_leb(&mut code, pc);
            code.push(0x41);
            write_i64_sleb(&mut code, bb.id as i64);
            code.push(0x46); // i32.eq
            code.push(0x04); // if (void)
            code.push(0x40);
        }

        for inst in &bb.insts {
            if matches!(inst.op, SsaOp::Param(..)) {
                continue;
            }
            let mut has_result = true;
            match &inst.op {
                SsaOp::ConstStr(s) => {
                    let addr = mem_pool.intern_str(s);
                    code.push(0x42);
                    write_i64_sleb(&mut code, addr as i64);
                }
                SsaOp::IntToBool(v) | SsaOp::ByteToBool(v) => {
                    get(v, &mut code)?;
                    if val_tys.get(v) != Some(&SsaType::Bool) {
                        code.push(0x42);
                        write_i64_sleb(&mut code, 0);
                        code.push(0x52); // i64.ne -> i32
                    }
                }
                SsaOp::Alloca(aty) => {
                    let w = layout.type_expr_word_width(aty).max(1) as u32;
                    emit_wasm_bump_alloc(w * 8, ptr_tmp, &mut code);
                }
                SsaOp::StructInit { name, fields } => {
                    let total_w = *layout.struct_widths.get(name)? as u32;
                    let flayout = layout.struct_field_layouts.get(name)?;
                    emit_wasm_bump_alloc(total_w.max(1) * 8, ptr_tmp, &mut code);
                    // Base i32 pointer is now in `ptr_tmp`, i64 copy on stack -> drop i64 copy after storing
                    code.push(0x1A); // drop (we reload `ptr_tmp` at end)
                    for (fi, fv) in fields.iter().enumerate() {
                        let (_, ref fty, off_w, fw) = flayout[fi];
                        let byte_off = (off_w * 8) as u32;
                        if matches!(fty, TypeExpr::Named(n) if layout.struct_widths.contains_key(n))
                        {
                            // Nested struct value: copy `fw` 64-bit words from `fv` linear ptr
                            get(fv, &mut code)?;
                            code.push(0xA7); // i32.wrap_i64
                            code.push(0x21); // local.set src_tmp
                            write_u32_leb(&mut code, src_tmp);
                            for k in 0..fw {
                                code.push(0x20);
                                write_u32_leb(&mut code, ptr_tmp);
                                code.push(0x20);
                                write_u32_leb(&mut code, src_tmp);
                                code.push(0x29); // i64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, (k * 8) as u32);
                                code.push(0x37); // i64.store
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off + (k * 8) as u32);
                            }
                        } else {
                            code.push(0x20);
                            write_u32_leb(&mut code, ptr_tmp);
                            get(fv, &mut code)?;
                            match full_ssa_wasm_val_ty(val_tys.get(fv)?)? {
                                VAL_F64 => {
                                    code.push(0x39); // f64.store
                                    code.push(0x03);
                                    write_u32_leb(&mut code, byte_off);
                                }
                                VAL_I32 => {
                                    code.push(0xAD); // i64.extend_i32_u
                                    code.push(0x37); // i64.store
                                    code.push(0x03);
                                    write_u32_leb(&mut code, byte_off);
                                }
                                _ => {
                                    code.push(0x37); // i64.store
                                    code.push(0x03);
                                    write_u32_leb(&mut code, byte_off);
                                }
                            }
                        }
                    }
                    code.push(0x20);
                    write_u32_leb(&mut code, ptr_tmp);
                    code.push(0xAD); // i64.extend_i32_u
                }
                SsaOp::FieldAddr {
                    ptr,
                    struct_name,
                    field_idx,
                    ..
                } => {
                    let (_, _, off_w, _) =
                        layout.struct_field_layouts.get(struct_name)?[*field_idx];
                    get(ptr, &mut code)?;
                    if off_w > 0 {
                        code.push(0x42);
                        write_i64_sleb(&mut code, (off_w * 8) as i64);
                        code.push(0x7C); // i64.add
                    }
                }
                SsaOp::FieldGet {
                    base,
                    struct_name,
                    field_idx,
                } => {
                    let (_, ref fty, off_w, _) =
                        layout.struct_field_layouts.get(struct_name)?[*field_idx];
                    let byte_off = (off_w * 8) as u32;
                    if matches!(fty, TypeExpr::Named(n) if layout.struct_widths.contains_key(n)) {
                        get(base, &mut code)?;
                        if byte_off > 0 {
                            code.push(0x42);
                            write_i64_sleb(&mut code, byte_off as i64);
                            code.push(0x7C);
                        }
                    } else {
                        get(base, &mut code)?;
                        code.push(0xA7); // i32.wrap_i64
                        match full_ssa_wasm_val_ty(&inst.ty)? {
                            VAL_F64 => {
                                code.push(0x2B); // f64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off);
                            }
                            VAL_I32 => {
                                code.push(0x29); // i64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off);
                                code.push(0x42);
                                write_i64_sleb(&mut code, 0);
                                code.push(0x52); // i64.ne
                            }
                            _ => {
                                code.push(0x29); // i64.load
                                code.push(0x03);
                                write_u32_leb(&mut code, byte_off);
                            }
                        }
                    }
                }
                SsaOp::Load { ptr, ty } => {
                    if matches!(ty, TypeExpr::Named(n) if layout.struct_widths.contains_key(n)) {
                        let w = layout.type_expr_word_width(ty).max(1);
                        emit_wasm_bump_alloc((w * 8) as u32, ptr_tmp, &mut code);
                        code.push(0x1A); // drop
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        code.push(0x21);
                        write_u32_leb(&mut code, src_tmp);
                        for k in 0..w {
                            let off = (k * 8) as u32;
                            code.push(0x20);
                            write_u32_leb(&mut code, ptr_tmp);
                            code.push(0x20);
                            write_u32_leb(&mut code, src_tmp);
                            code.push(0x29);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                            code.push(0x37);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                        }
                        code.push(0x20);
                        write_u32_leb(&mut code, ptr_tmp);
                        code.push(0xAD);
                    } else {
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        match full_ssa_wasm_val_ty(&inst.ty)? {
                            VAL_F64 => {
                                code.push(0x2B);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                            VAL_I32 => {
                                code.push(0x29);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                                code.push(0x42);
                                write_i64_sleb(&mut code, 0);
                                code.push(0x52);
                            }
                            _ => {
                                code.push(0x29);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                        }
                    }
                }
                SsaOp::Store { ptr, val } => {
                    has_result = false;
                    let vty = val_tys.get(val)?;
                    if let SsaType::Agg(te) = vty {
                        let w = layout.type_expr_word_width(te).max(1);
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        code.push(0x21);
                        write_u32_leb(&mut code, ptr_tmp);
                        get(val, &mut code)?;
                        code.push(0xA7);
                        code.push(0x21);
                        write_u32_leb(&mut code, src_tmp);
                        for k in 0..w {
                            let off = (k * 8) as u32;
                            code.push(0x20);
                            write_u32_leb(&mut code, ptr_tmp);
                            code.push(0x20);
                            write_u32_leb(&mut code, src_tmp);
                            code.push(0x29);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                            code.push(0x37);
                            code.push(0x03);
                            write_u32_leb(&mut code, off);
                        }
                    } else {
                        get(ptr, &mut code)?;
                        code.push(0xA7);
                        get(val, &mut code)?;
                        match full_ssa_wasm_val_ty(vty)? {
                            VAL_F64 => {
                                code.push(0x39);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                            VAL_I32 => {
                                code.push(0xAD);
                                code.push(0x37);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                            _ => {
                                code.push(0x37);
                                code.push(0x03);
                                write_u32_leb(&mut code, 0);
                            }
                        }
                    }
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_len" => {
                    get(&args[0].1, &mut code)?;
                    code.push(0xA7); // i32.wrap_i64
                    code.push(0x28); // i32.load align=2 offset=0
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0xAD); // i64.extend_i32_u
                }
                SsaOp::RuntimeCall { callee, args } if callee == "axiom_str_byte_at" => {
                    // Bounds-checked byte load: if idx >= len { 0 } else { load8_u(addr + 4 + idx) }
                    get(&args[1].1, &mut code)?; // idx (i64)
                    get(&args[0].1, &mut code)?; // addr (i64)
                    code.push(0xA7); // i32.wrap_i64
                    code.push(0x22); // local.tee ptr_tmp
                    write_u32_leb(&mut code, ptr_tmp);
                    code.push(0x28); // i32.load len
                    code.push(0x02);
                    write_u32_leb(&mut code, 0);
                    code.push(0xAD); // i64.extend_i32_u
                    code.push(0x5A); // i64.ge_u
                    code.push(0x04); // if (result i64)
                    code.push(VAL_I64);
                    code.push(0x42); // i64.const 0
                    write_i64_sleb(&mut code, 0);
                    code.push(0x05); // else
                    code.push(0x20); // local.get ptr_tmp
                    write_u32_leb(&mut code, ptr_tmp);
                    get(&args[1].1, &mut code)?;
                    code.push(0xA7); // i32.wrap_i64(idx)
                    code.push(0x6A); // i32.add
                    code.push(0x2D); // i32.load8_u align=0 offset=4
                    code.push(0x00);
                    write_u32_leb(&mut code, 4);
                    code.push(0xAD); // i64.extend_i32_u
                    code.push(0x0B); // end if
                }
                _ => {
                    emit_wasm_ssa_inst(
                        inst,
                        &val_locals,
                        &val_tys,
                        fn_indices,
                        fn_defs,
                        &mut code,
                    )?;
                }
            }
            if has_result {
                let dst = val_locals[&inst.id];
                code.push(0x21);
                write_u32_leb(&mut code, dst);
            }
        }

        match bb.term {
            Terminator::Jump(tgt) => {
                emit_wasm_phi_copies(bb.id, tgt, ssa, &val_locals, &mut code);
                if let Some(pc) = pc_local {
                    code.push(0x41);
                    write_i64_sleb(&mut code, tgt as i64);
                    code.push(0x21);
                    write_u32_leb(&mut code, pc);
                    code.push(0x0C);
                    write_u32_leb(&mut code, 1);
                }
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let pc = pc_local?;
                let cloc = *val_locals.get(&cond)?;
                code.push(0x20);
                write_u32_leb(&mut code, cloc);
                if val_tys.get(&cond) != Some(&SsaType::Bool) {
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x52);
                }
                code.push(0x04);
                code.push(0x40);
                emit_wasm_phi_copies(bb.id, then_bb, ssa, &val_locals, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, then_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C);
                write_u32_leb(&mut code, 2);
                code.push(0x05);
                emit_wasm_phi_copies(bb.id, else_bb, ssa, &val_locals, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, else_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C);
                write_u32_leb(&mut code, 2);
                code.push(0x0B);
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let rloc = *val_locals.get(&rv)?;
                    code.push(0x20);
                    write_u32_leb(&mut code, rloc);
                    let src_wty = full_ssa_wasm_val_ty(val_tys.get(&rv)?)?;
                    emit_wasm_coerce(src_wty, ret_wty, &mut code)?;
                } else {
                    emit_wasm_zero(ret_wty, &mut code);
                }
                if pc_local.is_some() {
                    code.push(0x0F);
                }
            }
            Terminator::Unreachable => {
                code.push(0x00);
            }
        }

        if pc_local.is_some() {
            code.push(0x0B); // end if (pc == bb.id)
        }
    }

    if pc_local.is_some() {
        code.push(0x0B); // end loop
        code.push(0x00); // unreachable
    }
    code.push(0x0B); // end function

    let mut body = Vec::new();
    write_u32_leb(&mut body, extra_local_types.len() as u32);
    for lty in &extra_local_types {
        write_u32_leb(&mut body, 1);
        body.push(*lty);
    }
    body.extend_from_slice(&code);
    Some(body)
}

fn ssa_wasm_val_ty(ty: &SsaType) -> Option<u8> {
    match ty {
        SsaType::U64 | SsaType::I64 | SsaType::Unit => Some(VAL_I64),
        SsaType::F64 => Some(VAL_F64),
        SsaType::Bool => Some(VAL_I32),
        _ => None,
    }
}

/// Compile an optimized Middle-End `SsaFn` (SCCP + GVN + LICM + DCE) directly to a valid
/// WebAssembly 1.0 function body (stack-direct for single-block functions; structured CFG
/// dispatch loop with stack-based parallel phi copies for arbitrary multi-block CFGs).
fn emit_wasm_body_from_ssa(
    f: &FnDef,
    ssa: &SsaFn,
    fn_indices: &BTreeMap<String, u32>,
    fn_defs: &BTreeMap<String, &FnDef>,
) -> Option<Vec<u8>> {
    if ssa.params.len() != f.params.len() {
        return None;
    }

    // Validate all ops & collect ValueId -> SsaType
    let mut val_tys: BTreeMap<ValueId, SsaType> = BTreeMap::new();
    let mut param_map: BTreeMap<ValueId, u32> = BTreeMap::new();
    for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
        ssa_wasm_val_ty(pty)?;
        val_tys.insert(*pid, pty.clone());
        param_map.insert(*pid, idx as u32);
    }
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            ssa_wasm_val_ty(&phi.ty)?;
            val_tys.insert(phi.id, phi.ty.clone());
        }
        for inst in &bb.insts {
            ssa_wasm_val_ty(&inst.ty)?;
            val_tys.insert(inst.id, inst.ty.clone());
            match &inst.op {
                SsaOp::Param(..)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::ConstUnit
                | SsaOp::Copy(_)
                | SsaOp::Coerce { .. }
                | SsaOp::Select { .. }
                | SsaOp::GlobalClockNow
                | SsaOp::UnaryOp { .. } => {}
                SsaOp::BinOp { op, .. } => {
                    if matches!(op, BinOp::And | BinOp::Or) {
                        return None;
                    }
                }
                SsaOp::Call { callee, args, .. } => {
                    if !fn_indices.contains_key(callee) {
                        return None;
                    }
                    if args.iter().any(|(m, _)| *m == ParamMode::Mut) {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }

    let ret_wty = wasm_val_ty(&f.ret_ty);

    // Fast path for single-block SSA functions: emit directly onto the WASM value stack
    // when the block has no phis and cleanly evaluates the return expression!
    if ssa.blocks.len() == 1 && ssa.blocks[0].phis.is_empty() {
        if let Terminator::Return(ret_opt) = ssa.blocks[0].term {
            let bb = &ssa.blocks[0];
            let mut use_counts: BTreeMap<ValueId, usize> = BTreeMap::new();
            for inst in &bb.insts {
                for opnd in inst.op.operands() {
                    *use_counts.entry(opnd).or_insert(0) += 1;
                }
            }
            if let Some(rv) = ret_opt {
                *use_counts.entry(rv).or_insert(0) += 1;
            }
            let pure_inlineable = bb.insts.iter().all(|inst| {
                !matches!(inst.op, SsaOp::Call { .. } | SsaOp::GlobalClockNow)
                    && use_counts.get(&inst.id).copied().unwrap_or(0) <= 1
            });
            if pure_inlineable {
                let def_map: BTreeMap<ValueId, &crate::opt::ssa::SsaInst> =
                    bb.insts.iter().map(|i| (i.id, i)).collect();
                let mut expr_bytes = Vec::new();
                if let Some(rv) = ret_opt {
                    emit_wasm_ssa_tree_val(rv, &def_map, &param_map, &val_tys, &mut expr_bytes)?;
                } else {
                    emit_wasm_zero(ret_wty, &mut expr_bytes);
                }
                expr_bytes.push(0x0B); // end
                let mut body = Vec::new();
                write_u32_leb(&mut body, 0); // 0 extra locals
                body.extend_from_slice(&expr_bytes);
                return Some(body);
            }
        }
    }

    // General multi-block (or multi-use) SSA CFG emitter:
    // Every non-param ValueId gets a typed WASM local; multi-block CFGs execute in a
    // single structured dispatch loop with stack-based parallel phi copies.
    let mut val_locals: BTreeMap<ValueId, u32> = param_map.clone();
    let mut extra_local_types: Vec<u8> = Vec::new();
    let mut next_local = f.params.len() as u32;

    let pc_local = if ssa.blocks.len() > 1 {
        let idx = next_local;
        next_local += 1;
        extra_local_types.push(VAL_I32);
        Some(idx)
    } else {
        None
    };

    for bb in &ssa.blocks {
        for phi in &bb.phis {
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(phi.id) {
                let wty = ssa_wasm_val_ty(&phi.ty)?;
                e.insert(next_local);
                next_local += 1;
                extra_local_types.push(wty);
            }
        }
        for inst in &bb.insts {
            if let SsaOp::Param(pi, _) = inst.op {
                val_locals.insert(inst.id, pi as u32);
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(e) = val_locals.entry(inst.id) {
                let wty = ssa_wasm_val_ty(&inst.ty)?;
                e.insert(next_local);
                next_local += 1;
                extra_local_types.push(wty);
            }
        }
    }

    let mut code = Vec::new();
    if let Some(pc) = pc_local {
        code.push(0x41); // i32.const entry
        write_i64_sleb(&mut code, ssa.entry as i64);
        code.push(0x21); // local.set $pc
        write_u32_leb(&mut code, pc);
        code.push(0x03); // loop (void)
        code.push(0x40);
    }

    for bb in &ssa.blocks {
        if let Some(pc) = pc_local {
            code.push(0x20); // local.get $pc
            write_u32_leb(&mut code, pc);
            code.push(0x41); // i32.const bb.id
            write_i64_sleb(&mut code, bb.id as i64);
            code.push(0x46); // i32.eq
            code.push(0x04); // if (void)
            code.push(0x40);
        }

        for inst in &bb.insts {
            if matches!(inst.op, SsaOp::Param(..)) {
                continue;
            }
            emit_wasm_ssa_inst(inst, &val_locals, &val_tys, fn_indices, fn_defs, &mut code)?;
            let dst = val_locals[&inst.id];
            code.push(0x21); // local.set dst
            write_u32_leb(&mut code, dst);
        }

        match bb.term {
            Terminator::Jump(tgt) => {
                emit_wasm_phi_copies(bb.id, tgt, ssa, &val_locals, &mut code);
                if let Some(pc) = pc_local {
                    code.push(0x41);
                    write_i64_sleb(&mut code, tgt as i64);
                    code.push(0x21);
                    write_u32_leb(&mut code, pc);
                    code.push(0x0C); // br 1 (back to loop header)
                    write_u32_leb(&mut code, 1);
                }
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let pc = pc_local?;
                let cloc = *val_locals.get(&cond)?;
                code.push(0x20); // local.get cond
                write_u32_leb(&mut code, cloc);
                if val_tys.get(&cond) != Some(&SsaType::Bool) {
                    code.push(0x42);
                    write_i64_sleb(&mut code, 0);
                    code.push(0x52); // i64.ne
                }
                code.push(0x04); // if (void)
                code.push(0x40);
                emit_wasm_phi_copies(bb.id, then_bb, ssa, &val_locals, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, then_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C); // br 2 (back to loop header)
                write_u32_leb(&mut code, 2);
                code.push(0x05); // else
                emit_wasm_phi_copies(bb.id, else_bb, ssa, &val_locals, &mut code);
                code.push(0x41);
                write_i64_sleb(&mut code, else_bb as i64);
                code.push(0x21);
                write_u32_leb(&mut code, pc);
                code.push(0x0C); // br 2 (back to loop header)
                write_u32_leb(&mut code, 2);
                code.push(0x0B); // end if
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let rloc = *val_locals.get(&rv)?;
                    code.push(0x20);
                    write_u32_leb(&mut code, rloc);
                    let src_wty = ssa_wasm_val_ty(val_tys.get(&rv)?)?;
                    emit_wasm_coerce(src_wty, ret_wty, &mut code)?;
                } else {
                    emit_wasm_zero(ret_wty, &mut code);
                }
                if pc_local.is_some() {
                    code.push(0x0F); // return
                }
            }
            Terminator::Unreachable => {
                code.push(0x00); // unreachable
            }
        }

        if pc_local.is_some() {
            code.push(0x0B); // end if (pc == bb.id)
        }
    }

    if pc_local.is_some() {
        code.push(0x0B); // end loop
        code.push(0x00); // unreachable
    }
    code.push(0x0B); // end function

    let mut body = Vec::new();
    write_u32_leb(&mut body, extra_local_types.len() as u32);
    for lty in &extra_local_types {
        write_u32_leb(&mut body, 1);
        body.push(*lty);
    }
    body.extend_from_slice(&code);
    Some(body)
}

fn emit_wasm_zero(wty: u8, out: &mut Vec<u8>) {
    match wty {
        VAL_I32 => {
            out.push(0x41);
            write_i64_sleb(out, 0);
        }
        VAL_F64 => {
            out.push(0x44);
            out.extend_from_slice(&0.0f64.to_le_bytes());
        }
        _ => {
            out.push(0x42);
            write_i64_sleb(out, 0);
        }
    }
}

fn emit_wasm_coerce(from: u8, to: u8, out: &mut Vec<u8>) -> Option<()> {
    if from == to {
        return Some(());
    }
    match (from, to) {
        (VAL_I32, VAL_I64) => out.push(0xAD), // i64.extend_i32_u
        (VAL_I64, VAL_I32) => {
            out.push(0x42);
            write_i64_sleb(out, 0);
            out.push(0x52); // i64.ne
        }
        (VAL_I64, VAL_F64) => out.push(0xB9), // f64.convert_i64_s
        (VAL_F64, VAL_I64) => out.push(0xB0), // i64.trunc_f64_s
        _ => return None,
    }
    Some(())
}

fn emit_wasm_phi_copies(
    from_bb: usize,
    to_bb: usize,
    ssa: &SsaFn,
    val_locals: &BTreeMap<ValueId, u32>,
    out: &mut Vec<u8>,
) {
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    for phi in &ssa.blocks[to_bb].phis {
        if let Some(&(_, src_v)) = phi.incoming.iter().find(|&&(p, _)| p == from_bb) {
            if let (Some(&dst_l), Some(&src_l)) = (val_locals.get(&phi.id), val_locals.get(&src_v))
            {
                if dst_l != src_l {
                    pairs.push((dst_l, src_l));
                }
            }
        }
    }
    // Push all incoming values first, then pop in reverse for true parallel-copy semantics!
    for &(_, src_l) in &pairs {
        out.push(0x20); // local.get
        write_u32_leb(out, src_l);
    }
    for &(dst_l, _) in pairs.iter().rev() {
        out.push(0x21); // local.set
        write_u32_leb(out, dst_l);
    }
}

fn emit_wasm_binop(op: BinOp, lhs_ty: &SsaType, out: &mut Vec<u8>) -> Option<()> {
    let is_f64 = *lhs_ty == SsaType::F64;
    let is_bool = *lhs_ty == SsaType::Bool;
    let signed = *lhs_ty == SsaType::I64;
    if is_f64 {
        let opc = match op {
            BinOp::Add | BinOp::WrapAdd => 0xA0, // f64.add
            BinOp::Sub | BinOp::WrapSub => 0xA1, // f64.sub
            BinOp::Mul | BinOp::WrapMul => 0xA2, // f64.mul
            BinOp::Div => 0xA3,                  // f64.div
            BinOp::Eq => 0x61,                   // f64.eq
            BinOp::Ne => 0x62,                   // f64.ne
            BinOp::Lt => 0x63,                   // f64.lt
            BinOp::Gt => 0x64,                   // f64.gt
            BinOp::Le => 0x65,                   // f64.le
            BinOp::Ge => 0x66,                   // f64.ge
            _ => return None,
        };
        out.push(opc);
        return Some(());
    }
    let opc = match op {
        BinOp::Add | BinOp::WrapAdd => 0x7C,
        BinOp::Sub | BinOp::WrapSub => 0x7D,
        BinOp::Mul | BinOp::WrapMul => 0x7E,
        BinOp::Div => {
            if signed {
                0x7F
            } else {
                0x80
            }
        }
        BinOp::Mod => {
            if signed {
                0x81
            } else {
                0x82
            }
        }
        BinOp::BitAnd => {
            if is_bool {
                0x71
            } else {
                0x83
            }
        }
        BinOp::BitOr => {
            if is_bool {
                0x72
            } else {
                0x84
            }
        }
        BinOp::BitXor => {
            if is_bool {
                0x73
            } else {
                0x85
            }
        }
        BinOp::Shl => 0x86,
        BinOp::Shr => {
            if signed {
                0x87
            } else {
                0x88
            }
        }
        BinOp::Eq => {
            if is_bool {
                0x46
            } else {
                0x51
            }
        }
        BinOp::Ne => {
            if is_bool {
                0x47
            } else {
                0x52
            }
        }
        BinOp::Lt => {
            if signed {
                0x53
            } else {
                0x54
            }
        }
        BinOp::Gt => {
            if signed {
                0x55
            } else {
                0x56
            }
        }
        BinOp::Le => {
            if signed {
                0x57
            } else {
                0x58
            }
        }
        BinOp::Ge => {
            if signed {
                0x59
            } else {
                0x5A
            }
        }
        BinOp::And | BinOp::Or => return None,
    };
    out.push(opc);
    Some(())
}

fn emit_wasm_ssa_tree_val(
    vid: ValueId,
    defs: &BTreeMap<ValueId, &crate::opt::ssa::SsaInst>,
    param_map: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    out: &mut Vec<u8>,
) -> Option<()> {
    if let Some(&pi) = param_map.get(&vid) {
        out.push(0x20); // local.get
        write_u32_leb(out, pi);
        return Some(());
    }
    let inst = defs.get(&vid)?;
    match &inst.op {
        SsaOp::Param(pi, _) => {
            out.push(0x20);
            write_u32_leb(out, *pi as u32);
        }
        SsaOp::ConstInt(n) => {
            out.push(0x42);
            write_i64_sleb(out, *n as i64);
        }
        SsaOp::ConstFloat(f) => {
            out.push(0x44);
            out.extend_from_slice(&f.to_le_bytes());
        }
        SsaOp::ConstBool(b) => {
            out.push(0x41);
            write_i64_sleb(out, i64::from(*b));
        }
        SsaOp::ConstUnit => {
            out.push(0x42);
            write_i64_sleb(out, 0);
        }
        SsaOp::Copy(v) => {
            emit_wasm_ssa_tree_val(*v, defs, param_map, val_tys, out)?;
        }
        SsaOp::Coerce { val, to_ty } => {
            emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, out)?;
            let from_w = ssa_wasm_val_ty(val_tys.get(val)?)?;
            let to_w = wasm_val_ty(to_ty);
            emit_wasm_coerce(from_w, to_w, out)?;
        }
        SsaOp::UnaryOp { op, val } => {
            let vty = val_tys.get(val)?;
            match op {
                UnaryOp::Not => {
                    emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, out)?;
                    out.push(0x45); // i32.eqz
                }
                UnaryOp::Neg if *vty == SsaType::F64 => {
                    emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, out)?;
                    out.push(0x9A); // f64.neg
                }
                UnaryOp::Neg => {
                    out.push(0x42);
                    write_i64_sleb(out, 0);
                    emit_wasm_ssa_tree_val(*val, defs, param_map, val_tys, out)?;
                    out.push(0x7D); // i64.sub
                }
            }
        }
        SsaOp::BinOp { op, lhs, rhs } => {
            emit_wasm_ssa_tree_val(*lhs, defs, param_map, val_tys, out)?;
            emit_wasm_ssa_tree_val(*rhs, defs, param_map, val_tys, out)?;
            let lty = val_tys.get(lhs)?;
            emit_wasm_binop(*op, lty, out)?;
        }
        SsaOp::Select {
            cond,
            then_val,
            else_val,
        } => {
            emit_wasm_ssa_tree_val(*then_val, defs, param_map, val_tys, out)?;
            emit_wasm_ssa_tree_val(*else_val, defs, param_map, val_tys, out)?;
            emit_wasm_ssa_tree_val(*cond, defs, param_map, val_tys, out)?;
            out.push(0x1B); // select
        }
        _ => return None,
    }
    Some(())
}

fn emit_wasm_ssa_inst(
    inst: &crate::opt::ssa::SsaInst,
    val_locals: &BTreeMap<ValueId, u32>,
    val_tys: &BTreeMap<ValueId, SsaType>,
    fn_indices: &BTreeMap<String, u32>,
    fn_defs: &BTreeMap<String, &FnDef>,
    out: &mut Vec<u8>,
) -> Option<()> {
    let get = |v: &ValueId, o: &mut Vec<u8>| -> Option<()> {
        let loc = *val_locals.get(v)?;
        o.push(0x20);
        write_u32_leb(o, loc);
        Some(())
    };
    match &inst.op {
        SsaOp::ConstInt(n) => {
            out.push(0x42);
            write_i64_sleb(out, *n as i64);
        }
        SsaOp::ConstFloat(f) => {
            out.push(0x44);
            out.extend_from_slice(&f.to_le_bytes());
        }
        SsaOp::ConstBool(b) => {
            out.push(0x41);
            write_i64_sleb(out, i64::from(*b));
        }
        SsaOp::ConstUnit => {
            out.push(0x42);
            write_i64_sleb(out, 0);
        }
        SsaOp::Copy(v) => get(v, out)?,
        SsaOp::Coerce { val, to_ty } => {
            get(val, out)?;
            let from_w = ssa_wasm_val_ty(val_tys.get(val)?)?;
            let to_w = wasm_val_ty(to_ty);
            emit_wasm_coerce(from_w, to_w, out)?;
        }
        SsaOp::UnaryOp { op, val } => {
            let vty = val_tys.get(val)?;
            match op {
                UnaryOp::Not => {
                    get(val, out)?;
                    out.push(0x45); // i32.eqz
                }
                UnaryOp::Neg if *vty == SsaType::F64 => {
                    get(val, out)?;
                    out.push(0x9A); // f64.neg
                }
                UnaryOp::Neg => {
                    out.push(0x42);
                    write_i64_sleb(out, 0);
                    get(val, out)?;
                    out.push(0x7D); // i64.sub
                }
            }
        }
        SsaOp::BinOp { op, lhs, rhs } => {
            get(lhs, out)?;
            get(rhs, out)?;
            let lty = val_tys.get(lhs)?;
            emit_wasm_binop(*op, lty, out)?;
        }
        SsaOp::Select {
            cond,
            then_val,
            else_val,
        } => {
            get(then_val, out)?;
            get(else_val, out)?;
            get(cond, out)?;
            out.push(0x1B); // select
        }
        SsaOp::GlobalClockNow => {
            out.push(0x10);
            write_u32_leb(out, 1); // env.clock_now
        }
        SsaOp::Call { callee, args, .. } => {
            let target_idx = *fn_indices.get(callee)?;
            let callee_def = fn_defs.get(callee)?;
            for (i, (_, av)) in args.iter().enumerate() {
                get(av, out)?;
                if let Some(p) = callee_def.params.get(i) {
                    let from_w = ssa_wasm_val_ty(val_tys.get(av)?)?;
                    let to_w = wasm_val_ty(&p.ty);
                    emit_wasm_coerce(from_w, to_w, out)?;
                }
            }
            out.push(0x10);
            write_u32_leb(out, target_idx);
        }
        _ => return None,
    }
    Some(())
}

fn is_wasm_compilable_fn(f: &FnDef) -> bool {
    let params_ok = f
        .params
        .iter()
        .all(|p| p.mode != ParamMode::Mut && is_wasm_scalar_ty(&p.ty));
    params_ok && is_wasm_scalar_ty(&f.ret_ty)
}

fn is_wasm_scalar_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::U64
        | TypeExpr::I64
        | TypeExpr::F64
        | TypeExpr::Bool
        | TypeExpr::Unit
        | TypeExpr::Key(_) => true,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_wasm_scalar_ty(inner),
        _ => false,
    }
}

fn wasm_val_ty(ty: &TypeExpr) -> u8 {
    match ty {
        TypeExpr::Bool => VAL_I32,
        TypeExpr::F64 => VAL_F64,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => wasm_val_ty(inner),
        _ => VAL_I64,
    }
}

struct FnWasmCompiler<'a> {
    fn_name: String,
    fn_indices: &'a BTreeMap<String, u32>,
    fn_defs: &'a BTreeMap<String, &'a FnDef>,
    rpc_bindings: &'a BTreeMap<(String, usize), RpcSiteBinding>,
    locals: BTreeMap<String, (u32, u8, TypeExpr)>,
    extra_local_types: Vec<u8>,
    next_local: u32,
    rpc_site_counter: usize,
    rpc_calls_emitted: usize,
}

impl<'a> FnWasmCompiler<'a> {
    fn alloc_local(&mut self, name: &str, ty: TypeExpr) -> u32 {
        let wty = wasm_val_ty(&ty);
        let idx = self.next_local;
        self.next_local += 1;
        self.extra_local_types.push(wty);
        self.locals.insert(name.to_string(), (idx, wty, ty));
        idx
    }

    fn emit_block(&mut self, blk: &Block, out: &mut Vec<u8>) -> Result<bool, String> {
        for stmt in &blk.stmts {
            if self.emit_stmt(stmt, out)? {
                return Ok(true);
            }
        }
        if let Some(ref tail) = blk.tail {
            let _ = self.emit_expr(tail, out)?;
            Ok(false)
        } else {
            Ok(false)
        }
    }

    fn emit_stmt(&mut self, stmt: &Stmt, out: &mut Vec<u8>) -> Result<bool, String> {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let ety = self.emit_expr(value, out)?;
                let final_ty = ty.clone().unwrap_or(ety);
                let idx = self.alloc_local(name, final_ty);
                out.push(0x21); // local.set
                write_u32_leb(out, idx);
                Ok(false)
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                if let LValue::Var(vname, _) = target {
                    let (idx, _, vty) = self
                        .locals
                        .get(vname)
                        .cloned()
                        .ok_or_else(|| format!("wasm: unknown local '{}'", vname))?;
                    match op {
                        AssignOp::Assign => {
                            let _ = self.emit_expr(value, out)?;
                        }
                        AssignOp::AddAssign => {
                            out.push(0x20); // local.get
                            write_u32_leb(out, idx);
                            let _ = self.emit_expr(value, out)?;
                            out.push(0x7C); // i64.add
                        }
                        AssignOp::SubAssign => {
                            out.push(0x20); // local.get
                            write_u32_leb(out, idx);
                            let _ = self.emit_expr(value, out)?;
                            out.push(0x7D); // i64.sub
                        }
                    }
                    let _ = vty;
                    out.push(0x21); // local.set
                    write_u32_leb(out, idx);
                    Ok(false)
                } else {
                    Err("wasm: only local variable assignment supported in @client tier".into())
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    let _ = self.emit_expr(e, out)?;
                } else {
                    out.push(0x42);
                    write_i64_sleb(out, 0);
                }
                out.push(0x0F); // return
                Ok(true)
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let _ = self.emit_expr(cond, out)?;
                out.push(0x04); // if
                out.push(0x40); // void blocktype
                let _ = self.emit_block(then_blk, out)?;
                if let Some(eb) = else_blk {
                    out.push(0x05); // else
                    let _ = self.emit_block(eb, out)?;
                }
                out.push(0x0B); // end
                Ok(false)
            }
            Stmt::While { cond, body, .. } => {
                // block $break
                //   loop $cont
                //     <cond>
                //     i32.eqz
                //     br_if 1 ($break)
                //     <body>
                //     br 0 ($cont)
                //   end
                // end
                out.push(0x02);
                out.push(0x40);
                out.push(0x03);
                out.push(0x40);
                let _ = self.emit_expr(cond, out)?;
                out.push(0x45); // i32.eqz
                out.push(0x0D); // br_if
                write_u32_leb(out, 1);
                let _ = self.emit_block(body, out)?;
                out.push(0x0C); // br
                write_u32_leb(out, 0);
                out.push(0x0B); // end loop
                out.push(0x0B); // end block
                Ok(false)
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                let _ = self.emit_expr(start, out)?;
                let idx_var = self.alloc_local(var, TypeExpr::U64);
                out.push(0x21);
                write_u32_leb(out, idx_var);
                let _ = self.emit_expr(end, out)?;
                let end_var =
                    self.alloc_local(&format!("__end_{}", self.next_local), TypeExpr::U64);
                out.push(0x21);
                write_u32_leb(out, end_var);
                out.push(0x02);
                out.push(0x40);
                out.push(0x03);
                out.push(0x40);
                out.push(0x20);
                write_u32_leb(out, idx_var);
                out.push(0x20);
                write_u32_leb(out, end_var);
                out.push(0x5A); // i64.ge_u
                out.push(0x0D);
                write_u32_leb(out, 1);
                let _ = self.emit_block(body, out)?;
                out.push(0x20);
                write_u32_leb(out, idx_var);
                out.push(0x42);
                write_i64_sleb(out, 1);
                out.push(0x7C); // i64.add
                out.push(0x21);
                write_u32_leb(out, idx_var);
                out.push(0x0C);
                write_u32_leb(out, 0);
                out.push(0x0B);
                out.push(0x0B);
                Ok(false)
            }
            Stmt::ForIn { .. } => Err("unlowered `for-in` in Wasm backend".into()),
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                let _ = self.emit_block(body, out)?;
                Ok(false)
            }
            Stmt::ExprStmt { expr, .. } => {
                let _ = self.emit_expr(expr, out)?;
                out.push(0x1A); // drop
                Ok(false)
            }
            Stmt::Fail { .. } => {
                out.push(0x00); // unreachable trap
                Ok(true)
            }
        }
    }

    fn emit_expr(&mut self, expr: &Expr, out: &mut Vec<u8>) -> Result<TypeExpr, String> {
        match expr {
            Expr::IntLit(v, _) => {
                out.push(0x42); // i64.const
                write_i64_sleb(out, *v as i64);
                Ok(if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                })
            }
            Expr::BoolLit(b, _) => {
                out.push(0x41); // i32.const
                write_i64_sleb(out, if *b { 1 } else { 0 });
                Ok(TypeExpr::Bool)
            }
            Expr::UnitLit(_) => {
                out.push(0x42);
                write_i64_sleb(out, 0);
                Ok(TypeExpr::Unit)
            }
            Expr::Var(name, _) => {
                let (idx, _, ty) = self
                    .locals
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("wasm: unknown local '{}'", name))?;
                out.push(0x20); // local.get
                write_u32_leb(out, idx);
                Ok(ty)
            }
            Expr::Unary {
                op, expr: inner, ..
            } => {
                match op {
                    UnaryOp::Not => {
                        let _ = self.emit_expr(inner, out)?;
                        out.push(0x45); // i32.eqz
                        Ok(TypeExpr::Bool)
                    }
                    UnaryOp::Neg => {
                        out.push(0x42);
                        write_i64_sleb(out, 0);
                        let _ = self.emit_expr(inner, out)?;
                        out.push(0x7D); // i64.sub
                        Ok(TypeExpr::I64)
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let lt = self.emit_expr(lhs, out)?;
                let rt = self.emit_expr(rhs, out)?;
                let signed = lt == TypeExpr::I64 || rt == TypeExpr::I64;
                let num_ty = if signed { TypeExpr::I64 } else { TypeExpr::U64 };
                match op {
                    BinOp::Add | BinOp::WrapAdd => {
                        out.push(0x7C);
                        Ok(num_ty)
                    }
                    BinOp::Sub | BinOp::WrapSub => {
                        out.push(0x7D);
                        Ok(num_ty)
                    }
                    BinOp::Mul | BinOp::WrapMul => {
                        out.push(0x7E);
                        Ok(num_ty)
                    }
                    BinOp::Div => {
                        out.push(if signed { 0x7F } else { 0x80 });
                        Ok(num_ty)
                    }
                    BinOp::Mod => {
                        out.push(if signed { 0x81 } else { 0x82 });
                        Ok(num_ty)
                    }
                    BinOp::BitAnd => {
                        out.push(0x83);
                        Ok(num_ty)
                    }
                    BinOp::BitOr => {
                        out.push(0x84);
                        Ok(num_ty)
                    }
                    BinOp::BitXor => {
                        out.push(0x85);
                        Ok(num_ty)
                    }
                    BinOp::Shl => {
                        out.push(0x86);
                        Ok(num_ty)
                    }
                    BinOp::Shr => {
                        out.push(if signed { 0x87 } else { 0x88 });
                        Ok(num_ty)
                    }
                    BinOp::Eq => {
                        out.push(if lt == TypeExpr::Bool { 0x46 } else { 0x51 });
                        Ok(TypeExpr::Bool)
                    }
                    BinOp::Ne => {
                        out.push(if lt == TypeExpr::Bool { 0x47 } else { 0x52 });
                        Ok(TypeExpr::Bool)
                    }
                    BinOp::Lt => {
                        out.push(if signed { 0x53 } else { 0x54 });
                        Ok(TypeExpr::Bool)
                    }
                    BinOp::Le => {
                        out.push(if signed { 0x57 } else { 0x58 });
                        Ok(TypeExpr::Bool)
                    }
                    BinOp::Gt => {
                        out.push(if signed { 0x55 } else { 0x56 });
                        Ok(TypeExpr::Bool)
                    }
                    BinOp::Ge => {
                        out.push(if signed { 0x59 } else { 0x5A });
                        Ok(TypeExpr::Bool)
                    }
                    BinOp::And => {
                        out.push(0x71); // i32.and
                        Ok(TypeExpr::Bool)
                    }
                    BinOp::Or => {
                        out.push(0x72); // i32.or
                        Ok(TypeExpr::Bool)
                    }
                }
            }
            Expr::Call { callee, args, .. } => {
                let target_idx = *self
                    .fn_indices
                    .get(callee)
                    .ok_or_else(|| format!("wasm: unknown callee '{}'", callee))?;
                for a in args {
                    let _ = self.emit_expr(&a.expr, out)?;
                }
                out.push(0x10); // call
                write_u32_leb(out, target_idx);
                let ret = self
                    .fn_defs
                    .get(callee)
                    .map(|f| f.ret_ty.clone())
                    .unwrap_or(TypeExpr::U64);
                Ok(ret)
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => match (receiver.as_str(), method.as_str()) {
                ("Clock", "now") => {
                    out.push(0x10);
                    write_u32_leb(out, 1); // env.clock_now
                    Ok(TypeExpr::U64)
                }
                ("Console", "print") => {
                    if let Some(a0) = args.first() {
                        let _ = self.emit_expr(&a0.expr, out)?;
                        out.push(0x10);
                        write_u32_leb(out, 2); // env.console_i64
                    }
                    out.push(0x42);
                    write_i64_sleb(out, 0);
                    Ok(TypeExpr::Unit)
                }
                _ => Err(format!(
                    "wasm: unsupported host call {}.{}",
                    receiver, method
                )),
            },
            Expr::TierRpc { .. } => {
                // Lower `@server { ... }` inside `@client` directly to `env.rpc_call(rpc_id, a0, a1, a2)`!
                let key = (self.fn_name.clone(), self.rpc_site_counter);
                self.rpc_site_counter += 1;
                let binding = self.rpc_bindings.get(&key).ok_or_else(|| {
                    format!(
                        "wasm: missing RPC binding for @server block #{} in `{}`",
                        key.1, self.fn_name
                    )
                })?;
                out.push(0x41); // i32.const rpc_id
                write_i64_sleb(out, binding.rpc_id as i64);
                for slot in 0..3 {
                    if let Some(vname) = binding.captured_vars.get(slot) {
                        let (lidx, wty, _) = self
                            .locals
                            .get(vname)
                            .cloned()
                            .ok_or_else(|| format!("wasm: missing captured var '{}'", vname))?;
                        out.push(0x20); // local.get
                        write_u32_leb(out, lidx);
                        if wty == VAL_I32 {
                            out.push(0xAD); // i64.extend_i32_u
                        }
                    } else {
                        out.push(0x42); // i64.const 0
                        write_i64_sleb(out, 0);
                    }
                }
                out.push(0x10); // call 0 (env.rpc_call)
                write_u32_leb(out, 0);
                self.rpc_calls_emitted += 1;
                Ok(TypeExpr::U64)
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.emit_expr(inner, out)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let _ = self.emit_expr(cond, out)?;
                out.push(0x04); // if -> i64
                out.push(VAL_I64);
                let _ = self.emit_block(then_blk, out)?;
                out.push(0x05); // else
                let _ = self.emit_block(else_blk, out)?;
                out.push(0x0B); // end
                Ok(TypeExpr::U64)
            }
            other => Err(format!("wasm: unsupported expr {:?}", other)),
        }
    }
}

fn write_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    write_u32_leb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    write_u32_leb(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn write_import_func(out: &mut Vec<u8>, module: &str, field: &str, type_idx: u32) {
    write_str(out, module);
    write_str(out, field);
    out.push(0x00); // func import kind
    write_u32_leb(out, type_idx);
}

fn write_export(out: &mut Vec<u8>, name: &str, kind: u8, idx: u32) {
    write_str(out, name);
    out.push(kind);
    write_u32_leb(out, idx);
}

fn write_u32_leb(out: &mut Vec<u8>, mut val: u32) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn write_i64_sleb(out: &mut Vec<u8>, mut val: i64) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

#[cfg(test)]
mod tests;
