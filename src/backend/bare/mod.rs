//! Freestanding LLVM prelude. Only explicit, checked Ffi declarations may
//! introduce machine operations. No hosted runtime declarations are imported.
pub(super) mod assembly;
mod driver;
mod hooks;
mod interrupt;
mod irq;
mod memory;
mod storage;

use crate::ast::*;
use std::path::Path;

pub(crate) fn build(
    m: &Module,
    target: &str,
    output: &Path,
    script: Option<&Path>,
    object: bool,
    llvm: bool,
) -> Result<(), String> {
    let ir = super::codegen_llvm::emit_module(m, &Default::default(), None, None, Some(target))?.0;
    if llvm {
        return std::fs::write(output, ir)
            .map_err(|e| format!("writing {}: {e}", output.display()));
    }
    driver::build(&ir, target, output, script, object)
}

pub(super) fn stack(name: &str) -> Result<(u32, u32), String> {
    let bad = || {
        format!(
            "expected bare_stack_COUNT_ALIGN with a positive u64 count and power-of-two alignment 8..4096, got {name}"
        )
    };
    let (count, align) = name
        .strip_prefix("bare_stack_")
        .and_then(|s| s.split_once('_'))
        .ok_or_else(bad)?;
    let count = count.parse::<u32>().map_err(|_| bad())?;
    let align = align.parse::<u32>().map_err(|_| bad())?;
    if count == 0
        || count > i32::MAX as u32 / 8
        || !align.is_power_of_two()
        || !(8..=4096).contains(&align)
    {
        return Err(bad());
    }
    Ok((count, align))
}

pub(super) fn assembly(code: &str) -> Result<String, String> {
    if code.trim().is_empty() || code.contains('\0') {
        return Err("assembly requires a nonempty string without NUL".into());
    }
    Ok(super::codegen_llvm::llvm_escape_bytes(
        code.replace('$', "$$").as_bytes(),
    ))
}

pub(super) fn emit_naked(f: &FnDef, m: &Module, out: &mut String) -> Result<bool, String> {
    let expr = match (f.body.stmts.as_slice(), f.body.tail.as_deref()) {
        ([Stmt::ExprStmt { expr, .. }], None) => expr,
        ([], Some(expr)) => expr,
        _ => return Ok(false),
    };
    let Expr::Call { callee, args, .. } = expr else {
        return Ok(false);
    };
    if !m
        .items
        .iter()
        .any(|i| matches!(i,Item::ExternFn(e) if &e.name==callee && e.link_name=="bare_naked"))
    {
        return Ok(false);
    }
    let [
        CallArg {
            expr: Expr::StrLit(code, _),
            ..
        },
    ] = args.as_slice()
    else {
        return Err("bare_naked requires literal assembly".into());
    };
    if !f.params.is_empty()
        || f.ret_ty != TypeExpr::Unit
        || !f.fails.is_empty()
        || !f.requires.is_empty()
        || !f.ensures.is_empty()
    {
        return Err(
            "bare_naked requires a parameterless unit function without contracts or fails".into(),
        );
    }
    let code = assembly(code)?;
    let section = if f.name == "_start" {
        " section \".text.boot\""
    } else {
        ""
    };
    // A naked subroutine can return through its own assembly. Marking it
    // unreachable would let LLVM delete the caller's continuation.
    let terminator = if f.name == "_start" {
        "unreachable"
    } else {
        "ret i64 undef"
    };
    out.push_str(&format!(
        "define i64 @axiom_fn_{}() naked noinline noredzone{section} {{\n  call void asm sideeffect \"{code}\", \"~{{memory}}\"()\n  {terminator}\n}}\n",
        f.name
    ));
    Ok(true)
}

pub(super) fn prelude(m: &Module, target: &str) -> Result<String, String> {
    let mut ir = format!("target triple = \"{target}\"\n");
    let mut entry = false;
    let mut seen = std::collections::BTreeSet::new();
    for item in &m.items {
        match item {
            Item::Fn(f) => {
                if f.memo || f.fast_math || f.tier == Tier::Gpu || f.reactive {
                    return Err(format!(
                        "unsupported freestanding function modifiers on {}",
                        f.name
                    ));
                }
                if f.name == "_start" {
                    if !f.params.is_empty()
                        || f.ret_ty != TypeExpr::Unit
                        || !f.fails.is_empty()
                        || !f.requires.is_empty()
                        || !f.type_params.is_empty()
                    {
                        return Err(
                            "freestanding entry must be fn _start() without a result or preconditions"
                                .into(),
                        );
                    }
                    entry = true;
                }
            }
            Item::Table(_) => return Err("freestanding builds do not support heap tables".into()),
            Item::ExternFn(f) => {
                let name = f.link_name.as_str();
                if !matches!(f.uses.as_deref(),Some([effect]) if effect=="Ffi") {
                    return Err(format!("{name} requires uses {{ Ffi }}"));
                }
                let def = match name {
                    _ if name.starts_with("bare_interrupt_")
                        || name.starts_with("bare_exception_") =>
                    {
                        interrupt::emit(m, f, target)?
                    }
                    "bare_asm_in" | "bare_asm_out" => {
                        assembly::validate_extern(name, &f.params, &f.ret_ty)?;
                        continue;
                    }
                    "bare_naked" | "bare_asm" => {
                        if !matches!(
                            f.params.as_slice(),
                            [Param {
                                ty: TypeExpr::Str,
                                mode: ParamMode::Read,
                                ..
                            }]
                        ) || f.ret_ty != TypeExpr::Unit
                        {
                            return Err(format!("{name} expects one str and gives no result"));
                        }
                        continue;
                    }
                    "bare_ptr" | "bare_addr" => {
                        let ptr = TypeExpr::Named("Ptr".into());
                        let (arg, ret, from, to, op) = if name == "bare_ptr" {
                            (TypeExpr::U64, ptr, "i64", "ptr", "inttoptr")
                        } else {
                            (ptr, TypeExpr::U64, "ptr", "i64", "ptrtoint")
                        };
                        if f.params.len() != 1
                            || f.params[0].mode != ParamMode::Read
                            || f.params[0].ty != arg
                            || f.ret_ty != ret
                        {
                            return Err(format!(
                                "{name} expects ({}) -> {}",
                                arg.display(),
                                ret.display()
                            ));
                        }
                        format!(
                            "define {to} @{name}({from} %x) noredzone {{\n  %y = {op} {from} %x to {to}\n  ret {to} %y\n}}\n"
                        )
                    }
                    "bare_alloc" | "bare_free" => continue,
                    "bare_irq_save" | "bare_irq_restore" | "bare_halt" | "bare_barrier" => {
                        irq::emit(f, target)?
                    }
                    _ if name.starts_with("bare_stack_") => {
                        stack(name)?;
                        if !f.params.is_empty() || f.ret_ty != TypeExpr::U64 {
                            return Err(format!("{name} expects () -> u64"));
                        }
                        continue;
                    }
                    _ if name.starts_with("bare_bss_") || name.starts_with("bare_rodata_") => {
                        storage::emit(f, target)?
                    }
                    _ if name.starts_with("bare_volatile_")
                        || name.starts_with("bare_atomic_")
                        || name.starts_with("bare_fence_") =>
                    {
                        memory::emit(f, target)?
                    }
                    _ => return Err(format!("unsupported freestanding extern {name}")),
                };
                if seen.insert(name) {
                    ir.push_str(&def);
                    ir.push('\n');
                }
            }
            _ => {}
        }
    }
    if !entry {
        return Err("freestanding build requires fn _start() without a result".into());
    }
    ir.push_str("@_start = alias i64 (), ptr @axiom_fn__start\n");
    ir.push_str(&hooks::emit(m, target)?);
    for op in ["uadd", "usub", "umul", "sadd", "ssub", "smul"] {
        ir.push_str(&format!(
            "declare {{ i64, i1 }} @llvm.{op}.with.overflow.i64(i64, i64)\n"
        ));
    }
    Ok(ir)
}

pub(super) fn check_ssa(f: &FnDef, ssa: &crate::ssa::SsaFn) -> Result<(), String> {
    use crate::ssa::{SsaOp, SsaType};
    let err = |what: &str| format!("freestanding function {} cannot use {what}", f.name);
    if f.ret_ty.is_float() || f.params.iter().any(|p| p.ty.is_float()) {
        return Err(err("floating point"));
    }
    for inst in ssa.blocks.iter().flat_map(|b| &b.insts) {
        if inst.ty == SsaType::F64 {
            return Err(err("floating point"));
        }
        match &inst.op {
            SsaOp::RuntimeCall { callee, .. } => return Err(err(callee)),
            SsaOp::Print { .. }
            | SsaOp::GlobalClockNow
            | SsaOp::GlobalRandNext
            | SsaOp::GlobalAuditRecord
            | SsaOp::ParForCall { .. }
            | SsaOp::ParallelCall { .. }
            | SsaOp::MethodCall { .. }
            | SsaOp::VecGet { .. }
            | SsaOp::VecSet { .. }
            | SsaOp::VecLen { .. }
            | SsaOp::TableOp(_) => return Err(err("host runtime operations")),
            _ => {}
        }
    }
    Ok(())
}
