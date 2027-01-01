//! Unison-inspired α-equivalent structural AST hashing.
//!
//! Normalizes lexically scoped value bindings (parameters, `ensures |r|` binders, `let` locals,
//! `for`/`par_for` loop counters, `match` pattern bindings, closure parameters, and effect
//! handler parameters) into deterministic canonical indices (`0, 1, 2, ...`) in traversal order.
//! Free references (functions, types, tables, enums, effects) are hashed by name so dependency
//! discovery in `KeyHasher` remains sound and shadowed locals never create spurious dependencies.

use crate::ast::*;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

/// Tag bytes keeping canonical bound locals disjoint from free/module symbols.
const TAG_BOUND: u8 = 0x01;
const TAG_FREE: u8 = 0x02;

#[derive(Default)]
pub(super) struct AlphaScope<'a> {
    bindings: Vec<(&'a str, usize)>,
    next_id: usize,
}

impl<'a> AlphaScope<'a> {
    fn mark(&self) -> usize {
        self.bindings.len()
    }

    fn restore(&mut self, mark: usize) {
        self.bindings.truncate(mark);
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.bindings
            .iter()
            .rev()
            .find_map(|&(bound, id)| (bound == name).then_some(id))
    }

    fn push_binding(&mut self, name: &'a str) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        if name != "_" {
            self.bindings.push((name, id));
        }
        id
    }

    fn push_or_reuse(&mut self, name: &'a str, shared: &mut BTreeMap<&'a str, usize>) -> usize {
        if name == "_" {
            return self.push_binding(name);
        }
        let id = *shared.entry(name).or_insert_with(|| {
            let id = self.next_id;
            self.next_id += 1;
            id
        });
        self.bindings.push((name, id));
        id
    }

    fn hash_ident(&self, name: &str, h: &mut impl Hasher) {
        if let Some(id) = self.lookup(name) {
            TAG_BOUND.hash(h);
            id.hash(h);
        } else {
            TAG_FREE.hash(h);
            name.hash(h);
        }
    }
}

/// Mirror `ast::hash_literal`: literal string bytes must not trigger symbol-name discovery.
fn hash_literal(text: &str, h: &mut impl Hasher) {
    for byte in text.bytes() {
        h.write_u8(byte);
    }
    h.write_u8(0xff);
}

fn hash_uses_alpha(uses: &[String], effect_params: &[String], h: &mut impl Hasher) {
    uses.len().hash(h);
    for u in uses {
        if let Some(pos) = effect_params.iter().position(|ep| ep == u) {
            TAG_BOUND.hash(h);
            pos.hash(h);
        } else {
            TAG_FREE.hash(h);
            u.hash(h);
        }
    }
}

fn hash_type_alpha(ty: &TypeExpr, effect_params: &[String], h: &mut impl Hasher) {
    if effect_params.is_empty() {
        ty.hash(h);
        return;
    }
    match ty {
        TypeExpr::Fn { params, ret, uses } => {
            0xF1u8.hash(h);
            params.len().hash(h);
            for p in params {
                hash_type_alpha(p, effect_params, h);
            }
            hash_type_alpha(ret, effect_params, h);
            hash_uses_alpha(uses, effect_params, h);
        }
        other => other.hash(h),
    }
}

/// Hash a function's header, signature, and contracts with α-normalized parameter/binder names,
/// returning the lexical scope initialized with the function's parameters for optional body hashing.
pub(super) fn hash_fn_header_alpha<'a>(
    f: &'a FnDef,
    include_name: bool,
    h: &mut impl Hasher,
) -> AlphaScope<'a> {
    let FnDef {
        tier,
        reactive,
        memo,
        fast_math,
        is_drop_glue: _,
        is_priv,
        origin_module,
        name,
        type_params,
        type_bounds,
        effect_params,
        params,
        ret_ty,
        uses,
        fails,
        requires,
        ensures_bind,
        ensures,
        decreases,
        body: _,
        span: _,
    } = f;
    (tier, reactive, memo, fast_math, is_priv, origin_module).hash(h);
    if include_name {
        name.hash(h);
    }
    (type_params, type_bounds, effect_params.len(), ret_ty, fails).hash(h);
    hash_uses_alpha(uses, effect_params, h);

    let mut scope = AlphaScope::default();
    params.len().hash(h);
    for Param {
        mode,
        name,
        ty,
        span: _,
    } in params
    {
        mode.hash(h);
        (name == "self").hash(h);
        hash_type_alpha(ty, effect_params, h);
        scope.push_binding(name).hash(h);
    }

    requires.len().hash(h);
    for req in requires {
        hash_expr_alpha(req, &mut scope, h);
    }

    let mark = scope.mark();
    ensures_bind.is_some().hash(h);
    if let Some(bind) = ensures_bind {
        scope.push_binding(bind).hash(h);
    }
    ensures.len().hash(h);
    for ens in ensures {
        hash_expr_alpha(ens, &mut scope, h);
    }
    scope.restore(mark);

    decreases.is_some().hash(h);
    if let Some(dec) = decreases {
        hash_expr_alpha(dec, &mut scope, h);
    }

    scope
}

pub(super) fn hash_fn_alpha(f: &FnDef, include_name: bool, h: &mut impl Hasher) {
    let mut scope = hash_fn_header_alpha(f, include_name, h);
    hash_block_alpha(&f.body, &mut scope, h);
}

pub(super) fn hash_test_alpha(t: &TestDef, h: &mut impl Hasher) {
    let TestDef {
        name,
        origin_module,
        body,
        span: _,
    } = t;
    hash_literal(name, h);
    origin_module.hash(h);
    let mut scope = AlphaScope::default();
    hash_block_alpha(body, &mut scope, h);
}

pub(super) fn hash_item_alpha(item: &Item, h: &mut impl Hasher) {
    std::mem::discriminant(item).hash(h);
    match item {
        Item::Fn(f) => hash_fn_alpha(f, true, h),
        Item::Impl(im) => {
            let ImplDef {
                trait_name,
                target_ty,
                type_params,
                methods,
                span: _,
            } = im;
            (trait_name, target_ty, type_params).hash(h);
            methods.len().hash(h);
            for m in methods {
                hash_fn_alpha(m, true, h);
            }
        }
        Item::Test(t) => hash_test_alpha(t, h),
        other => other.hash(h),
    }
}

pub(super) fn hash_block_alpha<'a>(
    block: &'a Block,
    scope: &mut AlphaScope<'a>,
    h: &mut impl Hasher,
) {
    let Block {
        stmts,
        tail,
        span: _,
    } = block;
    let mark = scope.mark();
    stmts.len().hash(h);
    for stmt in stmts {
        hash_stmt_alpha(stmt, scope, h);
    }
    tail.is_some().hash(h);
    if let Some(expr) = tail {
        hash_expr_alpha(expr, scope, h);
    }
    scope.restore(mark);
}

fn hash_stmt_alpha<'a>(stmt: &'a Stmt, scope: &mut AlphaScope<'a>, h: &mut impl Hasher) {
    std::mem::discriminant(stmt).hash(h);
    match stmt {
        Stmt::Let {
            mutable,
            name,
            ty,
            value,
            span: _,
        } => {
            mutable.hash(h);
            ty.hash(h);
            hash_expr_alpha(value, scope, h);
            // Preserve synthetic tuple-destructuring arity prefix semantics.
            tuple_binding_arity(name).hash(h);
            scope.push_binding(name).hash(h);
        }
        Stmt::Assign {
            target,
            op,
            value,
            span: _,
        } => {
            hash_lvalue_alpha(target, scope, h);
            op.hash(h);
            hash_expr_alpha(value, scope, h);
        }
        Stmt::Return { value, span: _ } => {
            value.is_some().hash(h);
            if let Some(expr) = value {
                hash_expr_alpha(expr, scope, h);
            }
        }
        Stmt::Fail {
            err_name,
            message,
            span: _,
        } => {
            err_name.hash(h);
            message.is_some().hash(h);
            if let Some(expr) = message {
                hash_expr_alpha(expr, scope, h);
            }
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            span: _,
        } => {
            hash_expr_alpha(cond, scope, h);
            hash_block_alpha(then_blk, scope, h);
            else_blk.is_some().hash(h);
            if let Some(blk) = else_blk {
                hash_block_alpha(blk, scope, h);
            }
        }
        Stmt::While {
            cond,
            invariants,
            decreases,
            body,
            span: _,
        } => {
            hash_expr_alpha(cond, scope, h);
            invariants.len().hash(h);
            for inv in invariants {
                hash_expr_alpha(inv, scope, h);
            }
            decreases.is_some().hash(h);
            if let Some(dec) = decreases {
                hash_expr_alpha(dec, scope, h);
            }
            hash_block_alpha(body, scope, h);
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            span: _,
        } => {
            hash_expr_alpha(start, scope, h);
            hash_expr_alpha(end, scope, h);
            let mark = scope.mark();
            scope.push_binding(var).hash(h);
            hash_block_alpha(body, scope, h);
            scope.restore(mark);
        }
        Stmt::ForIn {
            var,
            iter,
            body,
            span: _,
        } => {
            hash_expr_alpha(iter, scope, h);
            let mark = scope.mark();
            scope.push_binding(var).hash(h);
            hash_block_alpha(body, scope, h);
            scope.restore(mark);
        }
        Stmt::ParFor {
            var,
            start,
            end,
            reduce,
            body,
            span: _,
        } => {
            hash_expr_alpha(start, scope, h);
            hash_expr_alpha(end, scope, h);
            reduce.is_some().hash(h);
            if let Some((acc, op)) = reduce {
                scope.hash_ident(acc, h);
                op.hash(h);
            }
            let mark = scope.mark();
            scope.push_binding(var).hash(h);
            hash_block_alpha(body, scope, h);
            scope.restore(mark);
        }
        Stmt::Parallel { body, span: _ }
        | Stmt::Spawn { body, span: _ }
        | Stmt::Arena { body, span: _ } => {
            hash_block_alpha(body, scope, h);
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
        Stmt::ExprStmt { expr, span: _ } => {
            hash_expr_alpha(expr, scope, h);
        }
    }
}

fn hash_lvalue_alpha<'a>(lv: &'a LValue, scope: &mut AlphaScope<'a>, h: &mut impl Hasher) {
    std::mem::discriminant(lv).hash(h);
    match lv {
        LValue::Var(name, _) => scope.hash_ident(name, h),
        LValue::Field {
            base,
            field,
            span: _,
        } => {
            scope.hash_ident(base, h);
            field.hash(h);
        }
        LValue::TableField {
            table,
            key,
            field,
            span: _,
        } => {
            table.hash(h);
            hash_expr_alpha(key, scope, h);
            field.hash(h);
        }
        LValue::Index {
            base,
            index,
            span: _,
        } => {
            scope.hash_ident(base, h);
            hash_expr_alpha(index, scope, h);
        }
    }
}

fn hash_call_args_alpha<'a>(args: &'a [CallArg], scope: &mut AlphaScope<'a>, h: &mut impl Hasher) {
    args.len().hash(h);
    for CallArg {
        mode,
        expr,
        span: _,
    } in args
    {
        mode.hash(h);
        hash_expr_alpha(expr, scope, h);
    }
}

fn hash_pattern_alpha<'a>(
    pat: &'a Pattern,
    scope: &mut AlphaScope<'a>,
    shared_or: &mut Option<BTreeMap<&'a str, usize>>,
    h: &mut impl Hasher,
) {
    std::mem::discriminant(pat).hash(h);
    match pat {
        Pattern::Variant {
            typestate,
            variant,
            bind,
            payload,
        } => {
            (typestate, variant, payload).hash(h);
            bind.is_some().hash(h);
            if let Some(name) = bind {
                let id = match shared_or {
                    Some(map) => scope.push_or_reuse(name, map),
                    None => scope.push_binding(name),
                };
                id.hash(h);
            }
        }
        Pattern::Bind(name) => {
            let id = match shared_or {
                Some(map) => scope.push_or_reuse(name, map),
                None => scope.push_binding(name),
            };
            id.hash(h);
        }
        Pattern::Wildcard => {}
        Pattern::Int(n) => n.hash(h),
        Pattern::Range {
            start,
            end,
            inclusive,
        } => (start, end, inclusive).hash(h),
        Pattern::Bool(b) => b.hash(h),
        Pattern::Str(s) => hash_literal(s, h),
        Pattern::Tuple(pats) => {
            pats.len().hash(h);
            for p in pats {
                hash_pattern_alpha(p, scope, shared_or, h);
            }
        }
        Pattern::Or(pats) => {
            pats.len().hash(h);
            let mut local_shared = shared_or.take().unwrap_or_default();
            let outer_mark = scope.mark();
            for p in pats {
                let alt_mark = scope.mark();
                let mut wrapper = Some(std::mem::take(&mut local_shared));
                hash_pattern_alpha(p, scope, &mut wrapper, h);
                local_shared = wrapper.unwrap_or_default();
                scope.restore(alt_mark);
            }
            // Expose the shared bindings of the Or-pattern to the arm guard and body.
            scope.restore(outer_mark);
            for (&name, &id) in &local_shared {
                scope.bindings.push((name, id));
            }
            *shared_or = Some(local_shared);
        }
    }
}

fn hash_expr_alpha<'a>(expr: &'a Expr, scope: &mut AlphaScope<'a>, h: &mut impl Hasher) {
    std::mem::discriminant(expr).hash(h);
    match expr {
        Expr::IntLit(n, _) => n.hash(h),
        Expr::FloatLit(bits, _) => bits.hash(h),
        Expr::BoolLit(b, _) => b.hash(h),
        Expr::StrLit(s, _) => hash_literal(s, h),
        Expr::UnitLit(_) => {}
        Expr::Var(name, _) => scope.hash_ident(name, h),
        Expr::Old(inner, _)
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. } => {
            hash_expr_alpha(inner, scope, h);
        }
        Expr::Hole { name, span: _ } => name.hash(h),
        Expr::Unary { op, expr, span: _ } => {
            op.hash(h);
            hash_expr_alpha(expr, scope, h);
        }
        Expr::Binary {
            op,
            lhs,
            rhs,
            span: _,
        } => {
            op.hash(h);
            hash_expr_alpha(lhs, scope, h);
            hash_expr_alpha(rhs, scope, h);
        }
        Expr::FieldAccess {
            expr,
            field,
            span: _,
        } => {
            hash_expr_alpha(expr, scope, h);
            field.hash(h);
        }
        Expr::TableIndex {
            table,
            key,
            span: _,
        } => {
            table.hash(h);
            hash_expr_alpha(key, scope, h);
        }
        Expr::StructLit {
            name,
            fields,
            span: _,
        } => {
            name.hash(h);
            fields.len().hash(h);
            for (fname, val) in fields {
                fname.hash(h);
                hash_expr_alpha(val, scope, h);
            }
        }
        Expr::VariantLit {
            typestate,
            variant,
            fields,
            span: _,
        } => {
            (typestate, variant).hash(h);
            fields.len().hash(h);
            for (fname, val) in fields {
                fname.hash(h);
                hash_expr_alpha(val, scope, h);
            }
        }
        Expr::Call {
            callee,
            args,
            span: _,
        } => {
            scope.hash_ident(callee, h);
            hash_call_args_alpha(args, scope, h);
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            span: _,
        } => {
            scope.hash_ident(receiver, h);
            method.hash(h);
            hash_call_args_alpha(args, scope, h);
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span: _,
        } => {
            hash_expr_alpha(receiver, scope, h);
            method.hash(h);
            hash_call_args_alpha(args, scope, h);
        }
        Expr::TierRpc {
            tier,
            body,
            span: _,
        } => {
            tier.hash(h);
            hash_block_alpha(body, scope, h);
        }
        Expr::Match {
            scrutinee,
            arms,
            span: _,
        } => {
            hash_expr_alpha(scrutinee, scope, h);
            arms.len().hash(h);
            for MatchArm {
                pattern,
                guard,
                body,
                span: _,
            } in arms
            {
                let mark = scope.mark();
                let mut shared_or = None;
                hash_pattern_alpha(pattern, scope, &mut shared_or, h);
                guard.is_some().hash(h);
                if let Some(g) = guard {
                    hash_expr_alpha(g, scope, h);
                }
                hash_expr_alpha(body, scope, h);
                scope.restore(mark);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            span: _,
        } => {
            hash_expr_alpha(cond, scope, h);
            hash_block_alpha(then_blk, scope, h);
            hash_block_alpha(else_blk, scope, h);
        }
        Expr::Handle {
            body,
            effect,
            arms,
            span: _,
        } => {
            hash_expr_alpha(body, scope, h);
            effect.hash(h);
            arms.len().hash(h);
            for HandlerArm {
                op_name,
                params,
                body,
                span: _,
            } in arms
            {
                op_name.hash(h);
                let mark = scope.mark();
                params.len().hash(h);
                for p in params {
                    scope.push_binding(p).hash(h);
                }
                hash_expr_alpha(body, scope, h);
                scope.restore(mark);
            }
        }
        Expr::Closure {
            params,
            body,
            span: _,
        } => {
            let mark = scope.mark();
            params.len().hash(h);
            for p in params {
                scope.push_binding(p).hash(h);
            }
            hash_expr_alpha(body, scope, h);
            scope.restore(mark);
        }
        Expr::FormatStr { parts, span: _ } => {
            parts.len().hash(h);
            for part in parts {
                std::mem::discriminant(part).hash(h);
                match part {
                    FormatPart::Lit(s) => hash_literal(s, h),
                    FormatPart::Expr(e) => hash_expr_alpha(e, scope, h),
                }
            }
        }
        Expr::VecLit { elems, ty, span: _ } => {
            ty.hash(h);
            elems.len().hash(h);
            for e in elems {
                hash_expr_alpha(e, scope, h);
            }
        }
    }
}
