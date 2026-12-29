//! Standard library modules written in Axiom (`std_*.ax`), loaded on demand or via `import`.
//! Opaque resources (`JsonDoc`, `HttpRouter`, `Gguf`, `KvCache`, `Tokenizer`) live here as
//! ordinary structs with `impl Drop` + `extern fn` bindings instead of compiler kernel intrinsics.
mod dispatch;
pub(crate) use dispatch::{call_extern_runtime, Resources};

use crate::ast::*;
use std::{
    collections::BTreeSet,
    ffi::c_void,
    sync::{
        atomic::{AtomicPtr, Ordering},
        Arc,
    },
};

pub(crate) fn module_source(name: &str) -> Option<&'static str> {
    match name {
        "std_ffi" => Some(include_str!("std_ffi.ax")),
        "std_bytes" => Some(include_str!("std_bytes.ax")),
        "std_json" => Some(include_str!("std_json.ax")),
        "std_http" => Some(include_str!("std_http.ax")),
        "std_gguf" => Some(include_str!("std_gguf.ax")),
        "std_kv" => Some(include_str!("std_kv.ax")),
        "std_tokenizer" => Some(include_str!("std_tokenizer.ax")),
        _ => None,
    }
}

pub(crate) fn stamp_stdlib_origin(m: &mut Module, mod_name: &str, trusted_externs: bool) {
    let origin = Some(format!("<stdlib>/{}", mod_name));
    for item in &mut m.items {
        match item {
            Item::Struct(s) => s.origin_module = origin.clone(),
            Item::Fn(f) => f.origin_module = origin.clone(),
            Item::ExternFn(ef) => {
                ef.origin_module = origin.clone();
                if trusted_externs {
                    ef.trusted_stdlib = true;
                }
            }
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    mf.origin_module = origin.clone();
                }
            }
            _ => {}
        }
    }
}

/// Scan `m` for references to standard-library resource types (`Json`/`JsonDoc`, `HttpRouter`,
/// `Gguf`, `KvCache`, `Tokenizer`) and inject only the referenced stdlib `.ax` modules.
/// Idempotent and skips any type already defined in `m`.
pub fn link_referenced_stdlib(m: &mut Module) {
    let mut refs = BTreeSet::new();
    collect_module_refs(m, &mut refs);

    let mut defined_structs = BTreeSet::new();
    let mut defined_externs = BTreeSet::new();
    for item in &m.items {
        match item {
            Item::Struct(s) => {
                defined_structs.insert(s.name.clone());
            }
            Item::ExternFn(ef) => {
                defined_externs.insert(ef.name.clone());
            }
            _ => {}
        }
    }

    let wanted = [
        (
            "std_json",
            refs.contains("Json") || refs.contains("JsonDoc"),
            "JsonDoc",
        ),
        ("std_http", refs.contains("HttpRouter"), "HttpRouter"),
        ("std_gguf", refs.contains("Gguf"), "Gguf"),
        ("std_kv", refs.contains("KvCache"), "KvCache"),
        ("std_bytes", refs.contains("Bytes"), "Bytes"),
        ("std_tokenizer", refs.contains("Tokenizer"), "Tokenizer"),
    ];

    for (mod_name, needed, sentinel) in wanted {
        if !needed || defined_structs.contains(sentinel) {
            continue;
        }
        let Some(src) = module_source(mod_name) else {
            continue;
        };
        let mut std_mod = crate::parser::parse_module(src)
            .unwrap_or_else(|e| panic!("invalid embedded stdlib module {mod_name}: {}", e.message));
        stamp_stdlib_origin(&mut std_mod, mod_name, true);
        for item in std_mod.items {
            match &item {
                Item::Struct(s) if !defined_structs.insert(s.name.clone()) => continue,
                Item::ExternFn(ef) if !defined_externs.insert(ef.name.clone()) => continue,
                _ => {}
            }
            m.items.push(item);
        }
    }
}

fn collect_module_refs(m: &Module, out: &mut BTreeSet<String>) {
    for item in &m.items {
        match item {
            Item::Struct(s) => {
                for f in &s.fields {
                    collect_ty_refs(&f.ty, out);
                }
            }
            Item::Table(t) => {
                for f in &t.fields {
                    collect_ty_refs(&f.ty, out);
                }
            }
            Item::Typestate(ts) => {
                for v in &ts.variants {
                    for f in &v.fields {
                        collect_ty_refs(&f.ty, out);
                    }
                }
            }
            Item::Fn(f) => collect_fn_refs(f, out),
            Item::ExternFn(ef) => {
                for p in &ef.params {
                    collect_ty_refs(&p.ty, out);
                }
                collect_ty_refs(&ef.ret_ty, out);
            }
            Item::Test(t) => collect_block_refs(&t.body, out),
            Item::Impl(im) => {
                out.insert(im.target_ty.clone());
                for mf in &im.methods {
                    collect_fn_refs(mf, out);
                }
            }
            Item::Trait(tr) => {
                for ms in &tr.methods {
                    for p in &ms.params {
                        collect_ty_refs(&p.ty, out);
                    }
                    collect_ty_refs(&ms.ret_ty, out);
                }
            }
            Item::TypeAlias(ta) => collect_ty_refs(&ta.base_ty, out),
            Item::Effect(ef) => {
                for op in &ef.ops {
                    for p in &op.params {
                        collect_ty_refs(&p.ty, out);
                    }
                    collect_ty_refs(&op.ret_ty, out);
                }
            }
        }
    }
}

fn collect_fn_refs(f: &FnDef, out: &mut BTreeSet<String>) {
    for p in &f.params {
        collect_ty_refs(&p.ty, out);
    }
    collect_ty_refs(&f.ret_ty, out);
    for e in &f.requires {
        collect_expr_refs(e, out);
    }
    for e in &f.ensures {
        collect_expr_refs(e, out);
    }
    if let Some(d) = &f.decreases {
        collect_expr_refs(d, out);
    }
    collect_block_refs(&f.body, out);
}

fn collect_ty_refs(ty: &TypeExpr, out: &mut BTreeSet<String>) {
    match ty {
        TypeExpr::Named(n) => {
            out.insert(n.clone());
            if let Some(inner) = n.strip_prefix("Channel<").and_then(|s| s.strip_suffix('>')) {
                out.insert(inner.trim().to_string());
            }
            if let Some(inner) = n.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                out.insert(inner.trim().to_string());
            }
            if let Some(inner) = n.strip_prefix("Map<").and_then(|s| s.strip_suffix('>')) {
                for part in inner.split(',') {
                    out.insert(part.trim().to_string());
                }
            }
        }
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => collect_ty_refs(inner, out),
        TypeExpr::Union(alts) => {
            for a in alts {
                collect_ty_refs(a, out);
            }
        }
        _ => {}
    }
}

fn collect_block_refs(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    collect_ty_refs(t, out);
                }
                collect_expr_refs(value, out);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    collect_expr_refs(key, out);
                }
                collect_expr_refs(value, out);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                collect_expr_refs(v, out);
            }
            Stmt::ExprStmt { expr, .. } => collect_expr_refs(expr, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_expr_refs(cond, out);
                collect_block_refs(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_block_refs(eb, out);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                collect_expr_refs(cond, out);
                collect_block_refs(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_expr_refs(start, out);
                collect_expr_refs(end, out);
                collect_block_refs(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_block_refs(body, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_expr_refs(t, out);
    }
}

fn collect_expr_refs(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::MethodCall { receiver, args, .. } => {
            out.insert(receiver.clone());
            for a in args {
                collect_expr_refs(&a.expr, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_expr_refs(receiver, out);
            for a in args {
                collect_expr_refs(&a.expr, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_expr_refs(&a.expr, out);
            }
        }
        Expr::StructLit { name, fields, .. } => {
            out.insert(name.clone());
            for (_, v) in fields {
                collect_expr_refs(v, out);
            }
        }
        Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_expr_refs(v, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_refs(lhs, out);
            collect_expr_refs(rhs, out);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => collect_expr_refs(expr, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_refs(cond, out);
            collect_block_refs(then_blk, out);
            collect_block_refs(else_blk, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_refs(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_expr_refs(g, out);
                }
                collect_expr_refs(&a.body, out);
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_expr_refs(body, out);
            for a in arms {
                collect_expr_refs(&a.body, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_expr_refs(ex, out);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for ex in elems {
                collect_expr_refs(ex, out);
            }
        }
        Expr::Closure { body, .. } => collect_expr_refs(body, out),
        Expr::TierRpc { body, .. } => collect_block_refs(body, out),
        _ => {}
    }
}

// Interpreter pointers:
// Every foreign pointer stores its typed C release function so both deterministic Axiom `Drop`
// (`take_raw`) and fault-unwind / Rust `Drop` fallback release the allocation at most once.
#[derive(Debug)]
pub struct ForeignPtr {
    ptr: AtomicPtr<c_void>,
    drop_fn: unsafe extern "C" fn(*mut c_void),
}

impl PartialEq for ForeignPtr {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl ForeignPtr {
    pub(crate) fn allocate(bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            ptr: AtomicPtr::new(unsafe { crate::backend::jit_rt::malloc(bytes) }),
            drop_fn: crate::backend::jit_rt::free,
        })
    }

    pub(crate) fn from_opaque(
        raw: *mut c_void,
        drop_fn: unsafe extern "C" fn(*mut c_void),
    ) -> Arc<Self> {
        Arc::new(Self {
            ptr: AtomicPtr::new(raw),
            drop_fn,
        })
    }

    pub(crate) fn raw(&self) -> *mut c_void {
        self.ptr.load(Ordering::Acquire)
    }

    pub(crate) fn take_raw(&self) -> *mut c_void {
        self.ptr.swap(std::ptr::null_mut(), Ordering::AcqRel)
    }

    pub(crate) fn release(&self) {
        let ptr = self.ptr.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !ptr.is_null() {
            unsafe {
                (self.drop_fn)(ptr);
            }
        }
    }
}

impl Drop for ForeignPtr {
    fn drop(&mut self) {
        self.release();
    }
}
