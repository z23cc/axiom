//! Scalar replacement before CFG construction. Keep the register ABI used by
//! both native emitters. LLVM extracts the same lanes from aggregate arguments.
use super::*;

#[derive(Clone)]
enum Binding {
    Struct(Vec<String>),
    Enum(String),
    Payload(String, String),
    Map,
}

type Env = BTreeMap<String, Binding>;

struct Normalize<'a> {
    module: &'a SsaLowering<'a>,
}

pub(super) fn prepare(f: &FnDef, module: &SsaLowering) -> Option<FnDef> {
    let mut f = f.clone();
    let mut env = Env::new();
    let mut ctx = Normalize { module };
    for p in std::mem::take(&mut f.params) {
        if p.mode != ParamMode::Read {
            return None;
        }
        let TypeExpr::Named(n) = &p.ty else {
            f.params.push(p);
            continue;
        };
        if let Some(fields) = ctx.fields(n) {
            for (field, ty) in &fields {
                f.params.push(Param {
                    name: format!("{}.{field}", p.name),
                    ty: ty.clone(),
                    ..p.clone()
                });
            }
            env.insert(
                p.name,
                Binding::Struct(fields.into_iter().map(|x| x.0).collect()),
            );
        } else if let Some(ts) = ctx.enumeration(n) {
            for key in ["tag", "payload"].iter().take(
                if ts.variants.iter().any(|v| !v.fields.is_empty()) {
                    2
                } else {
                    1
                },
            ) {
                f.params.push(Param {
                    name: format!("{}.{key}", p.name),
                    ty: TypeExpr::U64,
                    ..p.clone()
                });
            }
            env.insert(p.name, Binding::Enum(n.clone()));
        } else {
            if is_map(n) {
                env.insert(p.name.clone(), Binding::Map);
            }
            f.params.push(p);
        }
    }
    ctx.block(&mut f.body, env)?;
    let mut param_tys: BTreeMap<String, TypeExpr> = f
        .params
        .iter()
        .map(|p| (p.name.clone(), p.ty.clone()))
        .collect();
    desugar_if_exprs_block(&mut f.body, &module.types, &mut param_tys, &mut 0);
    alpha_rename_fn_body(&mut f);
    eligible_with_params(&f, |ty| {
        is_scalar_or_vec_ty(ty) || matches!(ty,TypeExpr::Named(n) if is_map(n))
    })
    .then_some(f)
}

pub(super) fn is_map(n: &str) -> bool {
    matches!(n, "Map" | "Map<u64,u64>")
}

/// `m[k]`, which stops if `m` does not have `k`. Like `MAP_HAS`, it is no function of the runtime.
pub(super) const MAP_READ: &str = "map_read";
pub(super) const MAP_HAS: &str = "map_has";

pub(super) fn runtime_ret_ty(symbol: &str) -> SsaType {
    match symbol {
        "axiom_map_new" => SsaType::Ptr("Map".into()),
        "axiom_map_set" | "axiom_map_drop" => SsaType::Unit,
        "axiom_map_remove" => SsaType::Bool,
        _ => SsaType::U64,
    }
}

impl Normalize<'_> {
    fn fields(&self, n: &str) -> Option<Vec<(String, TypeExpr)>> {
        let s = self.module.structs.get(n)?;
        let scalar = |ty: &TypeExpr| {
            matches!(
                ty,
                TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::F64
            )
        };
        ((1..=4).contains(&s.fields.len()) && s.fields.iter().all(|f| scalar(&f.ty))).then(|| {
            s.fields
                .iter()
                .map(|f| (f.name.clone(), f.ty.clone()))
                .collect()
        })
    }
    fn enumeration(&self, n: &str) -> Option<&TypestateDef> {
        self.module.typestates.get(n).copied().filter(|t| {
            t.variants
                .iter()
                .all(|v| v.fields.len() <= 1 && v.fields.iter().all(|f| f.ty == TypeExpr::U64))
        })
    }
    fn block(&mut self, b: &mut Block, mut env: Env) -> Option<()> {
        for mut s in std::mem::take(&mut b.stmts) {
            match &mut s {
                Stmt::Let {
                    name,
                    value,
                    ty,
                    mutable,
                    span,
                } => {
                    let mut binding = None;
                    match value {
                        Expr::StructLit {
                            name: typ, fields, ..
                        } => {
                            // A shadowing initializer can still reference every
                            // field of the previous binding until it completes.
                            if env.contains_key(name) {
                                return None;
                            }
                            let layout = self.fields(typ)?;
                            if layout.len() != fields.len() {
                                return None;
                            }
                            for (field, mut v) in std::mem::take(fields) {
                                let (_, ft) = layout.iter().find(|x| x.0 == field)?;
                                self.expr(&mut v, &env)?;
                                b.stmts.push(Stmt::Let {
                                    name: format!("{name}.{field}"),
                                    ty: Some(ft.clone()),
                                    mutable: *mutable,
                                    value: v,
                                    span: *span,
                                });
                            }
                            env.insert(
                                name.clone(),
                                Binding::Struct(layout.into_iter().map(|x| x.0).collect()),
                            );
                            continue;
                        }
                        Expr::Var(src, vsp)
                            if !env.contains_key(name)
                                && matches!(env.get(src), Some(Binding::Struct(_))) =>
                        {
                            let Some(Binding::Struct(fields)) = env.get(src).cloned() else {
                                unreachable!()
                            };
                            let field_tys = ty.as_ref().and_then(|t| match t {
                                TypeExpr::Named(sn) => self.fields(sn),
                                _ => None,
                            });
                            for field in &fields {
                                let fty = field_tys
                                    .as_ref()
                                    .and_then(|l| l.iter().find(|(k, _)| k == field))
                                    .map(|(_, t)| t.clone());
                                b.stmts.push(Stmt::Let {
                                    name: format!("{name}.{field}"),
                                    ty: fty,
                                    mutable: *mutable,
                                    value: Expr::Var(format!("{src}.{field}"), *vsp),
                                    span: *span,
                                });
                            }
                            env.insert(name.clone(), Binding::Struct(fields));
                            continue;
                        }
                        Expr::VariantLit {
                            typestate,
                            variant,
                            fields,
                            ..
                        } => {
                            let ts = self.enumeration(typestate)?;
                            let tag = ts.variants.iter().position(|v| v.name == *variant)?;
                            if fields.len() != ts.variants[tag].fields.len() {
                                return None;
                            }
                            // Use the parameter layout even for a known variant. SCCP may
                            // discard arms only after their result types have been joined.
                            if ts.variants.iter().any(|v| !v.fields.is_empty()) {
                                let mut val =
                                    fields.pop().map_or(Expr::IntLit(0, *span), |(_, v)| v);
                                self.expr(&mut val, &env)?;
                                b.stmts.push(Stmt::Let {
                                    name: format!("{name}.payload"),
                                    ty: Some(TypeExpr::U64),
                                    mutable: false,
                                    value: val,
                                    span: *span,
                                });
                            }
                            b.stmts.push(Stmt::Let {
                                name: format!("{name}.tag"),
                                ty: Some(TypeExpr::U64),
                                mutable: false,
                                value: Expr::IntLit(tag as i128, *span),
                                span: *span,
                            });
                            env.insert(name.clone(), Binding::Enum(typestate.clone()));
                            continue;
                        }
                        Expr::MethodCall {
                            receiver, method, ..
                        } if is_map(receiver) && method == "new" => {
                            if ty
                                .as_ref()
                                .is_some_and(|t| !matches!(t,TypeExpr::Named(n) if is_map(n)))
                            {
                                return None;
                            }
                            binding = Some(Binding::Map);
                            *ty = None;
                        }
                        _ => {}
                    }
                    self.expr(value, &env)?;
                    env.remove(name);
                    if let Some(v) = binding {
                        env.insert(name.clone(), v);
                    }
                }
                Stmt::Assign { target, value, .. } => {
                    match target {
                        LValue::Field { base, field, span } if matches!(env.get(base),Some(Binding::Struct(fs)) if fs.contains(field)) =>
                        {
                            *target = LValue::Var(format!("{base}.{field}"), *span);
                        }
                        LValue::Var(n, _) if env.contains_key(n) => return None,
                        _ => {}
                    }
                    self.expr(value, &env)?;
                }
                Stmt::Return { value: Some(e), .. } | Stmt::ExprStmt { expr: e, .. } => {
                    self.expr(e, &env)?
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.expr(cond, &env)?;
                    self.block(then_blk, env.clone())?;
                    if let Some(b) = else_blk {
                        self.block(b, env.clone())?
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond, &env)?;
                    self.block(body, env.clone())?
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    self.expr(start, &env)?;
                    self.expr(end, &env)?;
                    let mut local = env.clone();
                    local.remove(var);
                    self.block(body, local)?;
                }
                _ => {}
            }
            b.stmts.push(s);
        }
        if let Some(e) = &mut b.tail {
            self.expr(e, &env)?
        }
        Some(())
    }
    fn expr(&mut self, e: &mut Expr, env: &Env) -> Option<()> {
        match e {
            Expr::FieldAccess { expr, field, span } => {
                let Expr::Var(n, _) = expr.as_ref() else {
                    return None;
                };
                let lane = match env.get(n)? {
                    Binding::Struct(fs) if fs.contains(field) => format!("{n}.{field}"),
                    Binding::Payload(f, lane) if f == field => lane.clone(),
                    _ => return None,
                };
                *e = Expr::Var(lane, *span);
            }
            Expr::Var(n, sp) => match env.get(n) {
                Some(Binding::Payload(_, lane)) => *e = Expr::Var(lane.clone(), *sp),
                Some(_) => return None,
                _ => {}
            },
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => {
                let Expr::Var(n, _) = scrutinee.as_ref() else {
                    return None;
                };
                let Binding::Enum(typ) = env.get(n)? else {
                    return None;
                };
                let variants = self.enumeration(typ)?.variants.clone();
                let mut choices = Vec::new();
                let mut covered = BTreeSet::new();
                for arm in arms {
                    if arm.guard.is_some() {
                        return None;
                    }
                    let mut local = env.clone();
                    let tag = match &arm.pattern {
                        Pattern::Variant {
                            typestate,
                            variant,
                            bind,
                            ..
                        } if typestate == typ => {
                            let idx = variants.iter().position(|v| v.name == *variant)?;
                            if let Some(b) = bind {
                                local.insert(
                                    b.clone(),
                                    Binding::Payload(
                                        variants[idx].fields.first()?.name.clone(),
                                        format!("{n}.payload"),
                                    ),
                                );
                            }
                            covered.insert(idx);
                            Some(idx)
                        }
                        Pattern::Wildcard => None,
                        _ => return None,
                    };
                    self.expr(&mut arm.body, &local)?;
                    choices.push((tag, arm.body.clone()));
                    if tag.is_none() || covered.len() == variants.len() {
                        break;
                    }
                }
                let (last, mut result) = choices.pop()?;
                if last.is_some() && covered.len() != variants.len() {
                    return None;
                }
                let block = |v| Block {
                    stmts: vec![],
                    tail: Some(Box::new(v)),
                    span: *span,
                };
                while let Some((tag, v)) = choices.pop() {
                    result = Expr::IfExpr {
                        cond: Box::new(Expr::Binary {
                            op: BinOp::Eq,
                            lhs: Box::new(Expr::Var(format!("{n}.tag"), *span)),
                            rhs: Box::new(Expr::IntLit(tag? as i128, *span)),
                            span: *span,
                        }),
                        then_blk: block(v),
                        else_blk: block(result),
                        span: *span,
                    };
                }
                *e = result;
            }
            Expr::Unary { expr, .. } => self.expr(expr, env)?,
            Expr::Binary {
                op: BinOp::And | BinOp::Or,
                rhs,
                ..
            } if !can_evaluate_eagerly(rhs) => return None,
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs, env)?;
                self.expr(rhs, env)?
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, env)?;
                self.block(then_blk, env.clone())?;
                self.block(else_blk, env.clone())?
            }
            Expr::Call { args, callee, .. } => {
                // A scalar argument can require both a tag and a payload at this call.
                // Full SSA injects the member before lowering the calling convention.
                if self.module.fns.get(callee.as_str()).is_some_and(|f| {
                    f.params
                        .iter()
                        .any(|p| crate::opt::unions::is_tagged(&p.ty))
                }) {
                    return None;
                }
                for mut a in std::mem::take(args) {
                    if a.mode != ParamMode::Read {
                        return None;
                    }
                    if let Expr::Var(n, span) = &a.expr {
                        let mut add = |expr| {
                            args.push(CallArg {
                                mode: a.mode,
                                expr,
                                span: a.span,
                            })
                        };
                        match env.get(n) {
                            Some(Binding::Struct(fields)) => {
                                for field in fields {
                                    add(Expr::Var(format!("{n}.{field}"), *span));
                                }
                                continue;
                            }
                            Some(Binding::Enum(typ)) => {
                                let ts = self.enumeration(typ)?;
                                add(Expr::Var(format!("{n}.tag"), *span));
                                if ts.variants.iter().any(|v| !v.fields.is_empty()) {
                                    add(Expr::Var(format!("{n}.payload"), *span));
                                }
                                continue;
                            }
                            Some(Binding::Map) => {
                                args.push(a);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    self.expr(&mut a.expr, env)?;
                    args.push(a);
                }
                // A result returned in multiple registers cannot be treated as
                // a scalar, even if the consuming expression discards it.
                if let Some(sig) = self.module.sigs.get(callee)
                    && matches!(&sig.ret_ty,SsaType::Ptr(n) if n!="Vec" && n!="Vec<f64>")
                {
                    return None;
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                for a in args.iter_mut() {
                    self.expr(&mut a.expr, env)?
                }
                let instance = matches!(env.get(receiver), Some(Binding::Map));
                let symbol = match (receiver.as_str(), method.as_str(), args.len()) {
                    ("Clock", "monotonic_ms", 0) => "axiom_time_now_ms",
                    ("Clock", "monotonic_ns", 0) => "axiom_time_now_ns",
                    (n, "new", 0) if is_map(n) => "axiom_map_new",
                    (_, "get", 1) if instance => MAP_READ,
                    (_, "set", 2) if instance => "axiom_map_set",
                    (_, "len", 0) if instance => "axiom_map_len",
                    (_, "has", 1) if instance => MAP_HAS,
                    (_, "remove", 1) if instance => "axiom_map_remove",
                    (_, "__drop", 0) if instance => "axiom_map_drop",
                    _ if env.contains_key(receiver) => return None,
                    _ => return Some(()),
                };
                if instance {
                    args.insert(
                        0,
                        CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(receiver.clone(), *span),
                            span: *span,
                        },
                    );
                }
                *e = Expr::Call {
                    callee: format!("runtime.{symbol}"),
                    args: std::mem::take(args),
                    span: *span,
                };
            }
            _ => {}
        }
        Some(())
    }
}

// The scalar CFG lowers both sides of a binary expression. Never speculate
// a runtime call or a potentially trapping RHS of a short-circuit condition.
pub(super) fn can_evaluate_eagerly(e: &Expr) -> bool {
    match e {
        Expr::Var(..) | Expr::BoolLit(..) | Expr::IntLit(..) | Expr::FloatLit(..) => true,
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => can_evaluate_eagerly(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            !matches!(
                op,
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
            ) && can_evaluate_eagerly(lhs)
                && can_evaluate_eagerly(rhs)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{codegen_arm64, codegen_llvm, codegen_x86_64};
    #[test]
    fn aggregate_calls_and_runtime_use_all_three_ssa_emitters() {
        let mut module = crate::stdlib::parse_linked(
            r#"module ssa_abi
struct Pair { x: u64, y: u64, }
enum Maybe { None, Some { val: u64 }, }
fn score(p: Pair) -> u64 { p.x * 2 + p.y }
fn unwrap(m: Maybe) -> u64 {
    match m { Maybe.Some as v => v.val + 1, Maybe.None => 5, }
}
fn lookup(n: u64) -> u64 {
    let mut m = Map<u64, u64>.new();
    m[7] = n;
    let a = m[7];
    if m.has(7) { return a + 1; }
    0
}
fn main() -> u64 {
    let mut p = new Pair { x: 4, y: 6 };
    p.y += 8;
    let some = new Maybe.Some { val: 10 };
    score(p) + unwrap(some) + lookup(8)
}"#,
        )
        .unwrap();
        let arm = codegen_arm64::compile_to_arm64_jit_words(&module).unwrap();
        let x86 = codegen_x86_64::compile_to_x86_64_jit_bytes(&module).unwrap();
        assert_eq!((arm.ssa_direct_fns, x86.ssa_direct_fns), (4, 4));
        let (ir, _, _, _) = codegen_llvm::emit_llvm_ir(&module, &BTreeSet::new()).unwrap();
        assert_eq!(ir.matches("; SSA direct").count(), 4);
        for op in [
            "extractvalue %struct.Pair",
            "insertvalue %ts.Maybe",
            "phi i64",
            "call void @axiom_map_set",
            "call ptr @axiom_map_at",
        ] {
            assert!(ir.contains(op), "missing {op}");
        }
        crate::mono::specialize_module(&mut module);
        let lookup = module
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.name == "lookup" => Some(f),
                _ => None,
            })
            .unwrap();
        let ssa = build_verified_ssa_fn_for_codegen(lookup, &module).unwrap();
        assert!(
            ssa.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .any(|i| matches!(&i.op,SsaOp::RuntimeCall{callee,..} if callee=="axiom_map_set"))
        );
        assert!(crate::backend::codegen_ssa_arm64::emit_ssa_fn_arm64(&ssa).is_none());
        assert!(crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64(&ssa).is_none());
    }
}
