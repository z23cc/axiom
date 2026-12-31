//! Fixed arrays are value types. Expand them before checking so field permissions,
//! generic specialization and all targets use ordinary aggregate operations.
use super::*;
use crate::opt::generic_types::parse_generic_inst_str;
use crate::opt::walk::{self, Part};
use crate::verify::expr_ty::{pipeline_elem_ty, vec_elem_ty, DeclaredTypes};

// Expansion creates one field per element and one leaf per dynamic access.
const MAX_LEN: usize = 4096;
const PREFIX: &str = "AxiomFixedArray";
pub(super) fn array_type(elem: &TypeExpr, n: usize) -> TypeExpr {
    TypeExpr::Named(format!("{PREFIX}{n}<{}>", elem.display()))
}
pub(super) fn generated_length(name: &str) -> Option<usize> {
    let n = name.strip_prefix(PREFIX)?.parse().ok()?;
    (1..=MAX_LEN).contains(&n).then_some(n)
}

fn shape(ty: &TypeExpr) -> Option<(usize, TypeExpr)> {
    let TypeExpr::Named(name) = ty else {
        return None;
    };
    let (base, mut args) = parse_generic_inst_str(name)?;
    let n = generated_length(&base)?;
    if args.len() != 1 {
        return None;
    }
    Some((n, args.pop()?))
}

impl Parser {
    pub(super) fn array_len(&mut self) -> Result<usize, ParseError> {
        let token = self.bump();
        let n = match token.kind {
            TokenKind::Int(value) => usize::try_from(value).ok(),
            _ => None,
        };
        let Some(n @ 1..=MAX_LEN) = n else {
            return Err(ParseError {
                message: format!("fixed array length must be an integer from 1 to {MAX_LEN}"),
                span: token.span,
            });
        };
        self.expect(&TokenKind::RBracket, "']'")?;
        self.arrays.insert(n, token.span);
        Ok(n)
    }
    pub(super) fn parse_arrays(
        &mut self,
        mut ranges: Option<&mut Vec<std::ops::Range<usize>>>,
    ) -> Result<Module, ParseError> {
        let mut m = self.parse_module(ranges.as_deref_mut())?;
        if self.arrays.is_empty() {
            return Ok(m);
        }
        for (&n, &span) in &self.arrays {
            m.items.push(Item::Struct(StructDef {
                repr: Default::default(),
                name: format!("{PREFIX}{n}"),
                type_params: vec!["T".into()],
                fields: (0..n)
                    .map(|i| FieldDef {
                        name: slot(i),
                        ty: TypeExpr::Named("T".into()),
                        is_priv: false,
                        span,
                    })
                    .collect(),
                origin_module: Some(m.name.clone()),
                span,
            }));
            if let Some(r) = &mut ranges {
                r.push(span.start..span.end)
            }
        }
        let types = DeclaredTypes::of(&m);
        lower(
            &mut m.items,
            &types,
            self.next_made_up,
            !m.imports.is_empty(),
        )?;
        Ok(m)
    }
}

pub(crate) fn generated(item: &Item) -> bool {
    matches!(item, Item::Struct(s) if s.name.starts_with(PREFIX)
        && s.fields.first().is_some_and(|field| field.span == s.span))
}

pub(crate) fn lower(
    items: &mut [Item],
    types: &DeclaredTypes,
    next: u64,
    pending_imports: bool,
) -> Result<(), ParseError> {
    let mut pass = Lower {
        types,
        vars: BTreeMap::new(),
        ret: None,
        next,
        pending_imports,
    };
    for item in items {
        match item {
            Item::Fn(f) => pass.function(f)?,
            Item::Impl(d) => {
                for f in &mut d.methods {
                    pass.function(f)?
                }
            }
            Item::Test(t) => {
                pass.vars.clear();
                pass.ret = None;
                pass.block(&mut t.body, None)?
            }
            _ => {}
        }
    }
    Ok(())
}

fn slot(i: usize) -> String {
    format!("element{i}")
}
type ExpectedArray = (usize, Option<TypeExpr>);

struct Lower<'a> {
    types: &'a DeclaredTypes,
    vars: BTreeMap<String, Option<TypeExpr>>,
    ret: Option<TypeExpr>,
    next: u64,
    pending_imports: bool,
}
impl Lower<'_> {
    fn temp(&mut self) -> String {
        self.next += 1;
        format!("__array_{}", self.next)
    }
    fn ty(&self, e: &Expr) -> Option<TypeExpr> {
        self.types.expr_ty(e, &|v| self.vars.get(v).cloned())
    }
    fn function(&mut self, f: &mut FnDef) -> Result<(), ParseError> {
        self.vars = f
            .params
            .iter()
            .map(|p| (p.name.clone(), Some(p.ty.clone())))
            .collect();
        self.ret = Some(f.ret_ty.clone());
        for e in f
            .requires
            .iter_mut()
            .chain(&mut f.ensures)
            .chain(&mut f.decreases)
        {
            self.expr(e, None)?
        }
        let expected = self.expected_array(Some(&f.ret_ty), None);
        self.block(&mut f.body, expected)
    }
    fn part(&mut self, p: Part) -> Result<(), ParseError> {
        match p {
            Part::Expr(e) => self.expr(e, None),
            Part::Block(b) => self.block(b, None),
        }
    }
    fn loop_body(
        &mut self,
        var: &str,
        ty: Option<TypeExpr>,
        body: &mut Block,
    ) -> Result<(), ParseError> {
        let saved = self.vars.clone();
        self.vars.insert(var.to_owned(), ty);
        self.block(body, None)?;
        self.vars = saved;
        Ok(())
    }
    fn block(&mut self, b: &mut Block, expected: Option<ExpectedArray>) -> Result<(), ParseError> {
        let saved = self.vars.clone();
        let mut out = Vec::new();
        for mut s in std::mem::take(&mut b.stmts) {
            match &mut s {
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
                    self.expr(start, None)?;
                    self.expr(end, None)?;
                    let ty = self
                        .types
                        .range_ty(start, end, &|v| self.vars.get(v).cloned());
                    self.loop_body(var, Some(ty), body)?;
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    self.expr(iter, None)?;
                    let elem = self.ty(iter).and_then(|ty| {
                        let owner = self.types.without_aliases(&ty);
                        vec_elem_ty(&owner.display()).or_else(|| pipeline_elem_ty(&owner))
                    });
                    self.loop_body(var, elem, body)?;
                }
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    self.expr(value, ty.as_ref())?;
                    self.vars
                        .insert(name.clone(), ty.clone().or_else(|| self.ty(value)));
                }
                Stmt::Return { value: Some(e), .. } => self.expr(e, self.ret.clone().as_ref())?,
                Stmt::Assign {
                    target,
                    op,
                    value,
                    span,
                } => {
                    let span = *span;
                    let place = match target {
                        LValue::Index { base, index, .. } => {
                            Some((Expr::Var(base.clone(), span), index))
                        }
                        LValue::TableField {
                            table, key, field, ..
                        } if field.starts_with("$index") => Some((
                            Expr::FieldAccess {
                                expr: Box::new(Expr::Var(table.clone(), span)),
                                field: field[6..].into(),
                                span,
                            },
                            key,
                        )),
                        _ => None,
                    };
                    if let Some((place, key)) = place {
                        self.expr(key, None)?;
                        if let Some((n, elem)) = self
                            .ty(&place)
                            .as_ref()
                            .and_then(|t| shape(&self.types.without_aliases(t)))
                        {
                            self.expr(value, Some(&elem))?;
                            let index = self.index(key, n, &mut out)?;
                            // The RHS may mutate the same record. Snapshot its field only afterwards.
                            let rhs = self.temp();
                            out.push(Stmt::Let {
                                mutable: false,
                                name: rhs.clone(),
                                value: std::mem::replace(value, Expr::UnitLit(span)),
                                ty: Some(elem),
                                span,
                            });
                            let (base, writeback) = match place {
                                Expr::Var(v, _) => (v, None),
                                Expr::FieldAccess {
                                    ref expr,
                                    ref field,
                                    ..
                                } => {
                                    let Expr::Var(v, _) = &**expr else {
                                        unreachable!()
                                    };
                                    let tmp = self.temp();
                                    let target = LValue::Field {
                                        base: v.clone(),
                                        field: field.clone(),
                                        span,
                                    };
                                    out.push(Stmt::Let {
                                        mutable: true,
                                        name: tmp.clone(),
                                        value: place,
                                        ty: None,
                                        span,
                                    });
                                    (tmp, Some(target))
                                }
                                _ => unreachable!(),
                            };
                            out.push(index.write(&base, *op, &rhs, span));
                            if let Some(target) = writeback {
                                out.push(Stmt::Assign {
                                    target,
                                    op: AssignOp::Assign,
                                    value: Expr::Var(base, span),
                                    span,
                                })
                            }
                            continue;
                        }
                    } else if let LValue::TableField { key, .. } = target {
                        self.expr(key, None)?
                    }
                    let ty = self.types.target_ty(target, &|v| self.vars.get(v).cloned());
                    self.expr(value, ty.as_ref())?;
                }
                _ => {
                    let mut result = Ok(());
                    walk::stmt_parts(&mut s, &mut |p| {
                        if result.is_ok() {
                            result = self.part(p)
                        }
                    });
                    result?
                }
            }
            out.push(s)
        }
        b.stmts = out;
        if let Some(e) = &mut b.tail {
            self.expr_expected(e, expected)?
        }
        self.vars = saved;
        Ok(())
    }
    fn expr(&mut self, e: &mut Expr, want: Option<&TypeExpr>) -> Result<(), ParseError> {
        self.expr_expected(e, self.expected_array(want, None))
    }

    fn literal_elem(
        &mut self,
        elems: &mut [Expr],
        expected: Option<TypeExpr>,
        span: Span,
    ) -> Result<Option<TypeExpr>, ParseError> {
        for x in elems.iter_mut() {
            self.expr(x, expected.as_ref())?;
        }
        let elem = expected.or_else(|| elems.iter().find_map(|x| self.ty(x)));
        // Keep the literal intact until imported element types are available.
        if elem.is_none() && !self.pending_imports {
            return Err(ParseError {
                message: "annotate the fixed array element type".into(),
                span,
            });
        }
        Ok(elem)
    }

    fn expected_array(
        &self,
        want: Option<&TypeExpr>,
        callee: Option<&str>,
    ) -> Option<ExpectedArray> {
        // Resolve at the call site before branch locals can shadow the callee.
        // A callee's T isn't in scope here. Keep the declared length and
        // infer the element type after lowering any array reads.
        want.and_then(|t| shape(&self.types.without_aliases(t)))
            .map(|(n, t)| {
                let infer = callee.is_some_and(|f| {
                    !self.vars.contains_key(f) && self.types.is_fn_type_param(f, &t)
                });
                (n, (!infer).then_some(t))
            })
    }

    fn closure(
        &mut self,
        params: &[String],
        body: &mut Expr,
        types: &[Option<TypeExpr>],
    ) -> Result<(), ParseError> {
        let saved = self.vars.clone();
        for (i, name) in params.iter().enumerate() {
            self.vars
                .insert(name.clone(), types.get(i).cloned().flatten());
        }
        self.expr(body, None)?;
        self.vars = saved;
        Ok(())
    }

    fn expr_expected(
        &mut self,
        e: &mut Expr,
        expected: Option<ExpectedArray>,
    ) -> Result<(), ParseError> {
        let span = e.span();
        // Resolve callback parameters in the caller's scope before entering any closure.
        let callbacks = match &*e {
            Expr::Call { args, .. } | Expr::MethodCall { args, .. }
                if args.iter().any(|a| matches!(a.expr, Expr::Closure { .. })) =>
            {
                self.types.callbacks(e, &|v| self.vars.get(v).cloned())
            }
            _ => Vec::new(),
        };
        let callback_params = |i: usize| {
            callbacks
                .get(i)
                .and_then(Option::as_deref)
                .unwrap_or_default()
        };
        match e {
            Expr::Call { callee, args, .. } if callee == "$repeat" => {
                let Expr::IntLit(count, _) = args[1].expr else {
                    unreachable!()
                };
                let n = count as usize;
                if expected.as_ref().is_some_and(|(len, _)| *len != n) {
                    return Err(mismatch(span));
                }
                let Some(elem) = self.literal_elem(
                    std::slice::from_mut(&mut args[0].expr),
                    expected.and_then(|(_, t)| t),
                    span,
                )?
                else {
                    return Ok(());
                };
                let value = args.remove(0).expr;
                let name = self.temp();
                *e = literal(
                    &elem,
                    (0..n).map(|_| Expr::Var(name.clone(), span)),
                    n,
                    span,
                )
                .in_block(vec![Stmt::Let {
                    mutable: false,
                    name,
                    ty: Some(elem),
                    value,
                    span,
                }]);
            }
            Expr::VecLit { elems, .. } if expected.is_some() => {
                let (n, t) = expected.unwrap();
                if elems.len() != n {
                    return Err(mismatch(span));
                }
                let Some(t) = self.literal_elem(elems, t, span)? else {
                    return Ok(());
                };
                *e = literal(&t, std::mem::take(elems).into_iter(), n, span)
            }
            Expr::StructLit { name, fields, .. } => {
                let owner = TypeExpr::Named(name.clone());
                for (f, v) in fields {
                    self.expr(v, self.types.member(&owner, f).as_ref())?
                }
            }
            Expr::Call { callee, args, .. } => {
                for (i, a) in args.iter_mut().enumerate() {
                    if let Expr::Closure { params, body, .. } = &mut a.expr {
                        self.closure(params, body, callback_params(i))?;
                        continue;
                    }
                    let ty = self
                        .types
                        .param_ty(callee, i, &|v| self.vars.get(v).cloned());
                    let expected = self.expected_array(ty.as_ref(), Some(callee));
                    self.expr_expected(&mut a.expr, expected)?
                }
            }
            Expr::TableIndex { table, key, .. } => {
                self.expr(key, None)?;
                if let Some((n, _)) = self
                    .vars
                    .get(table)
                    .and_then(Option::as_ref)
                    .and_then(|t| shape(&self.types.without_aliases(t)))
                {
                    *e = self.read(Expr::Var(table.clone(), span), key, n, span)?;
                }
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } if method == "$index" => {
                self.expr(receiver, None)?;
                let ty = self.ty(receiver);
                // An imported call may have no signature until workspace linking.
                if ty.is_none() && self.pending_imports {
                    return Ok(());
                }
                let Some((n, _)) = ty
                    .as_ref()
                    .and_then(|t| shape(&self.types.without_aliases(t)))
                else {
                    return Err(ParseError {
                        message: "expected a fixed array".into(),
                        span,
                    });
                };
                self.expr(&mut args[0].expr, None)?;
                *e = self.read(
                    std::mem::replace(&mut **receiver, Expr::UnitLit(span)),
                    &args[0].expr,
                    n,
                    span,
                )?;
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "len" && args.is_empty() => {
                if let Some((n, _)) = self
                    .vars
                    .get(receiver)
                    .and_then(Option::as_ref)
                    .and_then(|t| shape(&self.types.without_aliases(t)))
                {
                    *e = length(self.temp(), Expr::Var(receiver.clone(), span), n, span);
                }
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } if method == "len" && args.is_empty() => {
                self.expr(receiver, None)?;
                if let Some((n, _)) = self
                    .ty(receiver)
                    .as_ref()
                    .and_then(|t| shape(&self.types.without_aliases(t)))
                {
                    *e = length(
                        self.temp(),
                        std::mem::replace(&mut **receiver, Expr::UnitLit(span)),
                        n,
                        span,
                    );
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let owner = self.vars.get(receiver).cloned().flatten();
                for (i, arg) in args.iter_mut().enumerate() {
                    if let Expr::Closure { params, body, .. } = &mut arg.expr {
                        self.closure(params, body, callback_params(i))?;
                        continue;
                    }
                    let ty = owner
                        .as_ref()
                        .and_then(|t| self.types.method_param(t, method, i));
                    self.expr(&mut arg.expr, ty.as_ref())?;
                }
            }
            Expr::Closure { params, body, .. } => self.closure(params, body, &[])?,
            Expr::Handle { body, arms, .. } => {
                self.expr_expected(body, expected.clone())?;
                for arm in arms {
                    let saved = self.vars.clone();
                    self.vars
                        .extend(arm.params.iter().map(|v| (v.clone(), None)));
                    self.expr_expected(&mut arm.body, expected.clone())?;
                    self.vars = saved;
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, None)?;
                for arm in arms {
                    let saved = self.vars.clone();
                    let bindings = self
                        .types
                        .pattern_vars(&arm.pattern, scrutinee, &|v| self.vars.get(v).cloned());
                    self.vars
                        .extend(bindings.into_iter().map(|(v, t)| (v.to_owned(), t)));
                    if let Some(g) = &mut arm.guard {
                        self.expr(g, None)?;
                    }
                    self.expr_expected(&mut arm.body, expected.clone())?;
                    self.vars = saved;
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, None)?;
                self.block(then_blk, expected.clone())?;
                self.block(else_blk, expected)?
            }
            _ => {
                let mut result = Ok(());
                walk::expr_parts(e, &mut |p| {
                    if result.is_ok() {
                        result = self.part(p)
                    }
                });
                result?
            }
        }
        Ok(())
    }
    fn read(&mut self, base: Expr, key: &Expr, n: usize, span: Span) -> Result<Expr, ParseError> {
        let mut stmts = vec![];
        let base = if matches!(base, Expr::Var(..)) || matches!(key, Expr::IntLit(..)) {
            base
        } else {
            let name = self.temp();
            stmts.push(Stmt::Let {
                mutable: false,
                name: name.clone(),
                ty: None,
                value: base,
                span,
            });
            Expr::Var(name, span)
        };
        let index = self.index(key, n, &mut stmts)?;
        let read = index.read(&base, span);
        Ok(if stmts.is_empty() {
            read
        } else {
            read.in_block(stmts)
        })
    }
    fn index(&mut self, key: &Expr, n: usize, out: &mut Vec<Stmt>) -> Result<Index, ParseError> {
        let span = key.span();
        if let Expr::IntLit(i, _) = key {
            if !(0..n as i128).contains(i) {
                return Err(ParseError {
                    message: format!("array index {i} out of bounds for length {n}"),
                    span,
                });
            }
            return Ok(Index {
                lo: *i as usize,
                hi: *i as usize + 1,
                key: String::new(),
            });
        }
        let name = self.temp();
        out.push(Stmt::Let {
            mutable: false,
            name: name.clone(),
            value: key.clone(),
            ty: Some(TypeExpr::U64),
            span,
        });
        let idx = Index {
            lo: 0,
            hi: n,
            key: name,
        };
        out.push(Stmt::ExprStmt {
            expr: Expr::Call {
                callee: "assert".into(),
                args: vec![CallArg::read(idx.lt(n, span))],
                span,
            },
            span,
        });
        Ok(idx)
    }
}
fn mismatch(span: Span) -> ParseError {
    ParseError {
        message: "fixed array length mismatch".into(),
        span,
    }
}
fn literal(t: &TypeExpr, xs: impl Iterator<Item = Expr>, n: usize, span: Span) -> Expr {
    Expr::StructLit {
        name: array_type(t, n).display(),
        fields: xs.enumerate().map(|(i, x)| (slot(i), x)).collect(),
        span,
    }
}
fn length(name: String, base: Expr, n: usize, span: Span) -> Expr {
    Expr::IntLit(n as i128, span).in_block(vec![Stmt::Let {
        mutable: false,
        name,
        ty: None,
        value: base,
        span,
    }])
}

// Split at the midpoint to keep generated nesting logarithmic in the array size.
#[derive(Clone)]
struct Index {
    lo: usize,
    hi: usize,
    key: String,
}
impl Index {
    fn lt(&self, n: usize, span: Span) -> Expr {
        Expr::Binary {
            op: BinOp::Lt,
            lhs: Box::new(Expr::Var(self.key.clone(), span)),
            rhs: Box::new(Expr::IntLit(n as i128, span)),
            span,
        }
    }
    fn split(&self, span: Span) -> (Expr, Self, Self) {
        let mid = (self.lo + self.hi) / 2;
        (
            self.lt(mid, span),
            Self {
                hi: mid,
                ..self.clone()
            },
            Self {
                lo: mid,
                ..self.clone()
            },
        )
    }
    fn read(&self, base: &Expr, span: Span) -> Expr {
        if self.lo + 1 == self.hi {
            return Expr::FieldAccess {
                expr: Box::new(base.clone()),
                field: slot(self.lo),
                span,
            };
        }
        let (cond, l, r) = self.split(span);
        let branch = |i: Self| Block {
            stmts: vec![],
            tail: Some(Box::new(i.read(base, span))),
            span,
        };
        Expr::IfExpr {
            cond: Box::new(cond),
            then_blk: branch(l),
            else_blk: branch(r),
            span,
        }
    }
    fn write(&self, base: &str, op: AssignOp, rhs: &str, span: Span) -> Stmt {
        if self.lo + 1 == self.hi {
            return Stmt::Assign {
                target: LValue::Field {
                    base: base.into(),
                    field: slot(self.lo),
                    span,
                },
                op,
                value: Expr::Var(rhs.into(), span),
                span,
            };
        }
        let (cond, l, r) = self.split(span);
        let branch = |i: Self| Block {
            stmts: vec![i.write(base, op, rhs, span)],
            tail: None,
            span,
        };
        Stmt::If {
            cond,
            then_blk: branch(l),
            else_blk: Some(branch(r)),
            span,
        }
    }
}
