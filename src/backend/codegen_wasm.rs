//! Direct zero-dependency WebAssembly 1.0 binary compiler (`.wasm`).
//! Compiles Axiom functions (standalone or `@client` sliced modules) to valid Wasm bytecode
//! executable directly in Node.js `WebAssembly.instantiate` and browsers.
//!
//! Host imports (module `"env"`):
//!   func 0: `rpc_call(rpc_id: i32, a0: i64, a1: i64, a2: i64) -> i64`
//!   func 1: `clock_now() -> i64`
//!   func 2: `console_i64(val: i64) -> ()`

use crate::ast::*;
use std::collections::BTreeMap;

const VAL_I32: u8 = 0x7F;
const VAL_I64: u8 = 0x7E;

#[derive(Debug, Clone)]
pub struct WasmBuildResult {
    pub bytes: Vec<u8>,
    pub exported_fns: Vec<String>,
    pub rpc_imports_used: usize,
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

    // Compile each function body
    let mut code_bodies: Vec<Vec<u8>> = Vec::new();
    let mut total_rpc_calls = 0usize;
    let mut exported_fns = Vec::new();

    for f in &fns {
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

    Ok(WasmBuildResult {
        bytes: wasm,
        exported_fns,
        rpc_imports_used: total_rpc_calls,
    })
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
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Unit | TypeExpr::Key(_) => true,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_wasm_scalar_ty(inner),
        _ => false,
    }
}

fn wasm_val_ty(ty: &TypeExpr) -> u8 {
    match ty {
        TypeExpr::Bool => VAL_I32,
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
