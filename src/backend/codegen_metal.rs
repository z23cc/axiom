//! Axiom `@gpu fn` -> Apple Metal Shading Language (MSL) Compiler.
//!
//! Compiles ordinary, memory-safe, Z3-verifiable `@gpu fn` functions directly into
//! native Metal GPU compute shaders that execute zero-copy over 16KB page-aligned
//! Unified Memory SoA table columns on Apple Silicon.

use crate::ast::*;

pub struct CompiledMetalKernel {
    pub fn_name: String,
    pub kernel_name: String,
    pub msl_source: String,
}

/// Compile a `@gpu fn(elem: u64, arg: u64) -> u64` (1 or 2 scalar params) into
/// a complete Apple Metal Shading Language compute shader.
pub fn compile_gpu_fn_to_msl(f: &FnDef) -> Result<CompiledMetalKernel, String> {
    if f.params.is_empty() || f.params.len() > 2 {
        return Err(format!(
            "@gpu fn `{}` must take 1 or 2 scalar u64/i64 parameters (elem[, arg])",
            f.name
        ));
    }

    let mut msl = String::new();
    msl.push_str("#include <metal_stdlib>\nusing namespace metal;\n\n");

    let dev_params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{} {}", msl_ty(&p.ty), p.name))
        .collect();
    let ret_ty = msl_ty(&f.ret_ty);
    msl.push_str(&format!(
        "inline {} axiom_dev_{}({}) {{\n",
        ret_ty,
        f.name,
        dev_params.join(", ")
    ));
    emit_msl_block(&f.body, &mut msl, 1, true)?;
    msl.push_str("}\n\n");

    let kernel_name = format!("axiom_kernel_{}", f.name);
    let call_args = if f.params.len() == 1 {
        "col[gid]".to_string()
    } else {
        "col[gid], arg1".to_string()
    };

    msl.push_str(&format!(
        "kernel void {kname}(\n\
         \x20   device ulong* col [[buffer(0)]],\n\
         \x20   constant ulong& arg1 [[buffer(1)]],\n\
         \x20   constant ulong& count [[buffer(2)]],\n\
         \x20   uint gid [[thread_position_in_grid]])\n\
         {{\n\
         \x20   if (gid < count) {{\n\
         \x20       col[gid] = (ulong)axiom_dev_{fname}({cargs});\n\
         \x20   }}\n\
         }}\n",
        kname = kernel_name,
        fname = f.name,
        cargs = call_args
    ));

    Ok(CompiledMetalKernel {
        fn_name: f.name.clone(),
        kernel_name,
        msl_source: msl,
    })
}

/// Compile a dual-column `@gpu fn(a: u64, b: u64, arg: u64) -> u64` (2 or 3 params) into
/// a Metal Shading Language compute shader operating zero-copy across TWO SoA columns (`col_a`, `col_b`).
pub fn compile_gpu_fn2_to_msl(f: &FnDef) -> Result<CompiledMetalKernel, String> {
    if f.params.len() < 2 || f.params.len() > 3 {
        return Err(format!(
            "dual-column @gpu fn `{}` must take 2 or 3 scalar parameters (col_a, col_b[, arg])",
            f.name
        ));
    }

    let mut msl = String::new();
    msl.push_str("#include <metal_stdlib>\nusing namespace metal;\n\n");

    let dev_params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{} {}", msl_ty(&p.ty), p.name))
        .collect();
    let ret_ty = msl_ty(&f.ret_ty);
    msl.push_str(&format!(
        "inline {} axiom_dev_{}({}) {{\n",
        ret_ty,
        f.name,
        dev_params.join(", ")
    ));
    emit_msl_block(&f.body, &mut msl, 1, true)?;
    msl.push_str("}\n\n");

    let kernel_name = format!("axiom_kernel2_{}", f.name);
    let call_args = if f.params.len() == 2 {
        "col_a[gid], col_b[gid]".to_string()
    } else {
        "col_a[gid], col_b[gid], arg1".to_string()
    };

    msl.push_str(&format!(
        "kernel void {kname}(\n\
         \x20   device ulong* col_a [[buffer(0)]],\n\
         \x20   device const ulong* col_b [[buffer(1)]],\n\
         \x20   constant ulong& arg1 [[buffer(2)]],\n\
         \x20   constant ulong& count [[buffer(3)]],\n\
         \x20   uint gid [[thread_position_in_grid]])\n\
         {{\n\
         \x20   if (gid < count) {{\n\
         \x20       col_a[gid] = (ulong)axiom_dev_{fname}({cargs});\n\
         \x20   }}\n\
         }}\n",
        kname = kernel_name,
        fname = f.name,
        cargs = call_args
    ));

    Ok(CompiledMetalKernel {
        fn_name: f.name.clone(),
        kernel_name,
        msl_source: msl,
    })
}

fn msl_ty(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::I64 => "long",
        TypeExpr::F64 => "float",
        TypeExpr::Bool => "bool",
        _ => "ulong",
    }
}

fn emit_msl_block(
    blk: &Block,
    out: &mut String,
    indent: usize,
    is_fn_root: bool,
) -> Result<(), String> {
    let pad = "    ".repeat(indent);
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let t = ty.as_ref().map(msl_ty).unwrap_or("ulong");
                out.push_str(&format!(
                    "{}{} {} = {};\n",
                    pad,
                    t,
                    name,
                    emit_msl_expr(value)?
                ));
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let lhs = match target {
                    LValue::Var(n, _) => n.clone(),
                    _ => return Err("@gpu fn only supports scalar local assignments".into()),
                };
                out.push_str(&format!(
                    "{}{} {} {};\n",
                    pad,
                    lhs,
                    op.as_str(),
                    emit_msl_expr(value)?
                ));
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    out.push_str(&format!("{}return {};\n", pad, emit_msl_expr(v)?));
                } else {
                    out.push_str(&format!("{}return 0ULL;\n", pad));
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                out.push_str(&format!("{}if ({}) {{\n", pad, emit_msl_expr(cond)?));
                emit_msl_block(then_blk, out, indent + 1, false)?;
                out.push_str(&format!("{}}}", pad));
                if let Some(eb) = else_blk {
                    out.push_str(" else {\n");
                    emit_msl_block(eb, out, indent + 1, false)?;
                    out.push_str(&format!("{}}}", pad));
                }
                out.push('\n');
            }
            Stmt::While { cond, body, .. } => {
                out.push_str(&format!("{}while ({}) {{\n", pad, emit_msl_expr(cond)?));
                emit_msl_block(body, out, indent + 1, false)?;
                out.push_str(&format!("{}}}\n", pad));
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
                out.push_str(&format!(
                    "{}for (ulong {v} = {s}; {v} < {e}; {v}++) {{\n",
                    pad,
                    v = var,
                    s = emit_msl_expr(start)?,
                    e = emit_msl_expr(end)?
                ));
                emit_msl_block(body, out, indent + 1, false)?;
                out.push_str(&format!("{}}}\n", pad));
            }
            Stmt::ForIn { .. } => {
                return Err("@gpu fn does not support `for-in`".into());
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                emit_msl_block(body, out, indent, false)?;
            }
            Stmt::Break(_) => {
                out.push_str(&format!("{pad}break;\n"));
            }
            Stmt::Continue(_) => {
                out.push_str(&format!("{pad}continue;\n"));
            }
            Stmt::ExprStmt { expr, .. } => {
                out.push_str(&format!("{}{};\n", pad, emit_msl_expr(expr)?));
            }
            Stmt::Fail { .. } => {
                return Err("@gpu fn cannot fail dynamically".into());
            }
        }
    }
    if let Some(ref tail) = blk.tail {
        if is_fn_root {
            out.push_str(&format!("{}return {};\n", pad, emit_msl_expr(tail)?));
        } else {
            out.push_str(&format!("{}{};\n", pad, emit_msl_expr(tail)?));
        }
    }
    Ok(())
}

fn emit_msl_expr(e: &Expr) -> Result<String, String> {
    match e {
        Expr::IntLit(v, _) => {
            if *v < 0 {
                Ok(format!("({}LL)", v))
            } else {
                Ok(format!("{}ULL", v))
            }
        }
        Expr::FloatLit(bits, _) => Ok(format!("({:.8}f)", f64::from_bits(*bits) as f32)),
        Expr::BoolLit(b, _) => Ok(if *b { "true" } else { "false" }.into()),
        Expr::Var(n, _) => Ok(n.clone()),
        Expr::Unary { op, expr, .. } => {
            let p = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Not => "!",
            };
            Ok(format!("({}{})", p, emit_msl_expr(expr)?))
        }
        Expr::Binary { op, lhs, rhs, .. } => Ok(format!(
            "({} {} {})",
            emit_msl_expr(lhs)?,
            op.as_str(),
            emit_msl_expr(rhs)?
        )),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            let t = then_blk.tail.as_ref().ok_or("@gpu if-expr requires tail")?;
            let el = else_blk
                .tail
                .as_ref()
                .ok_or("@gpu else-expr requires tail")?;
            Ok(format!(
                "({} ? {} : {})",
                emit_msl_expr(cond)?,
                emit_msl_expr(t)?,
                emit_msl_expr(el)?
            ))
        }
        other => Err(format!("@gpu MSL unsupported expr: {:?}", other)),
    }
}
