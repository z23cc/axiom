//! Turns a pipeline with values that are not `u64` into a typed loop.
//!
//! The passes and engines after this one keep the values of a pipeline in a `Vec`, or count them
//! in `u64`. So `(-2..7).map(|x| x * 2).sum()` becomes a `for` over the range that adds to an
//! `i64`. A pipeline of `u64` stays as it is, unless the native engines have no code for it.

use super::*;
use crate::verify::expr_ty::{is_pipeline_method, pipeline_elem_ty, DeclaredTypes, VarTy};

type Vars<'v> = &'v dyn Fn(&str) -> VarTy;

/// `source.map(...).filter(...)`
pub(super) struct Pipeline {
    source: Source,
    /// The type of the values of `source`.
    first: TypeExpr,
    steps: Vec<Step>,
    /// Makes the names of the loop unique.
    id: usize,
    span: Span,
}

enum Source {
    Range(Expr, Expr),
    Vec(Expr),
}

struct Step {
    param: String,
    body: Expr,
    /// What `map` returns, or `None` for `filter`.
    mapped: Option<TypeExpr>,
    has_name: bool,
}

/// Whether `closure` is one in a variable, or a function.
fn has_name(closure: &CallArg) -> bool {
    matches!(closure.expr, Expr::Var(..))
}

fn method_call(e: &Expr) -> Option<(Expr, &str, &[CallArg])> {
    let (receiver, method, args) = match e {
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } if is_pipeline_method(method) => (Expr::Var(receiver.clone(), *span), method, args),
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } if is_pipeline_method(method) => ((**receiver).clone(), method, args),
        _ => return None,
    };
    Some((receiver, method, args))
}

fn let_var(name: &str, ty: &TypeExpr, value: Expr) -> Stmt {
    Stmt::Let {
        mutable: true,
        name: name.to_string(),
        ty: Some(ty.clone()),
        span: value.span(),
        value,
    }
}

fn block(stmts: Vec<Stmt>, span: Span) -> Block {
    let tail = None;
    Block { stmts, tail, span }
}

impl Pipeline {
    fn of(e: &Expr, types: &DeclaredTypes, vars: Vars) -> Option<Self> {
        let elem = || pipeline_elem_ty(types.resolve(&types.expr_ty(e, vars)?));
        if let Some((receiver, method @ ("map" | "filter"), [step])) = method_call(e) {
            let mut pipeline = Self::of(&receiver, types, vars)?;
            let ([param], body) = step.expr.as_closure()?;
            let mapped = match method {
                "map" => Some(elem()?),
                _ => None,
            };
            pipeline.steps.push(Step {
                param,
                body,
                mapped,
                has_name: has_name(step),
            });
            return Some(pipeline);
        }
        let source = match e {
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if receiver == "Range" && method == "new" => match args.as_slice() {
                [start, end] => Source::Range(start.expr.clone(), end.expr.clone()),
                _ => return None,
            },
            _ => Source::Vec(e.clone()),
        };
        Some(Pipeline {
            source,
            first: elem()?,
            steps: Vec::new(),
            id: 0,
            span: e.span(),
        })
    }

    /// The loop for `for ... in iter`, if `iter` is a range or gives a value that is not `u64`.
    pub(super) fn of_loop(
        iter: &Expr,
        types: &DeclaredTypes,
        vars: Vars,
        counter: &mut usize,
    ) -> Option<Self> {
        let mut pipeline = Self::of(iter, types, vars)?;
        let is_range = matches!(pipeline.source, Source::Range(..)) && pipeline.steps.is_empty();
        if !is_range && pipeline.has_only_u64() {
            return None;
        }
        *counter += 1;
        pipeline.id = *counter;
        Some(pipeline)
    }

    fn has_only_u64(&self) -> bool {
        let mapped = self.steps.iter().filter_map(|step| step.mapped.as_ref());
        [&self.first]
            .into_iter()
            .chain(mapped)
            .all(|ty| *ty == TypeExpr::U64)
    }

    /// Runs the block that `body` makes for a value and its type.
    pub(super) fn into_loop(self, body: impl FnOnce(Expr, &TypeExpr) -> Block) -> Stmt {
        let (id, span) = (self.id, self.span);
        let name = |nth: usize| format!("__pipeline_{id}_{nth}");
        let value = |nth: usize| Expr::Var(name(nth), span);
        let mapped = self.steps.iter().filter_map(|step| step.mapped.clone());
        let tys: Vec<TypeExpr> = [self.first].into_iter().chain(mapped).collect();

        let mut nth = tys.len() - 1;
        let mut body = body(value(nth), &tys[nth]);
        for step in self.steps.into_iter().rev() {
            let input = nth - usize::from(step.mapped.is_some());
            // A block of its own, because `param` can have the name of a variable outside.
            let result = step
                .body
                .in_block(vec![let_var(&step.param, &tys[input], value(input))]);
            if step.mapped.is_some() {
                body.stmts.insert(0, let_var(&name(nth), &tys[nth], result));
            } else {
                let kept = Stmt::If {
                    cond: result,
                    then_blk: body,
                    else_blk: None,
                    span,
                };
                body = block(vec![kept], span);
            }
            nth = input;
        }
        match self.source {
            Source::Range(start, end) => Stmt::ForRange {
                var: name(0),
                start,
                end,
                body,
                span,
            },
            Source::Vec(iter) => Stmt::ForIn {
                var: name(0),
                iter,
                body,
                span,
            },
        }
    }
}

/// `e` as a loop, if it is a pipeline in which a value is not `u64`.
pub(super) fn typed_pipeline(
    e: &Expr,
    types: &DeclaredTypes,
    vars: Vars,
    counter: &mut usize,
) -> Option<Expr> {
    let (receiver, method, args) = method_call(e)?;
    let ty = types.resolve(&types.expr_ty(e, vars)?).clone();
    let kept = method == "map" || method == "filter";
    let mut pipeline = Pipeline::of(if kept { e } else { &receiver }, types, vars)?;
    let is_known = {
        let steps = pipeline.steps.len() + usize::from(!kept);
        let on_variable = matches!(pipeline.source, Source::Vec(Expr::Var(..)));
        let mut names = pipeline.steps.iter().map(|step| step.has_name);
        match method {
            _ if on_variable && steps == 1 => true,
            "any" | "all" | "find" => false,
            _ => !names.any(|has_name| has_name) && !args.last().is_some_and(has_name),
        }
    };
    let keeps_u64 = pipeline.has_only_u64() && (method != "fold" || ty == TypeExpr::U64);
    if is_known && keeps_u64 {
        return None;
    }
    *counter += 1;
    pipeline.id = *counter;
    let span = e.span();
    let name = format!("__pipeline_{counter}");
    let result = Expr::Var(name.clone(), span);
    let assign = |op, value| Stmt::Assign {
        target: LValue::Var(name.clone(), span),
        op,
        value,
        span,
    };
    let run: Vec<Stmt> = match (method, args) {
        ("sum", _) => {
            let zero = match ty {
                TypeExpr::F64 => Expr::FloatLit(0f64.to_bits(), span),
                _ => Expr::IntLit(0, span),
            };
            let add = |value, _: &TypeExpr| block(vec![assign(AssignOp::AddAssign, value)], span);
            vec![let_var(&name, &ty, zero), pipeline.into_loop(add)]
        }
        ("count", _) => {
            let one = Expr::IntLit(1, span);
            let add = |_, _: &TypeExpr| block(vec![assign(AssignOp::AddAssign, one)], span);
            let zero = Expr::IntLit(0, span);
            vec![let_var(&name, &ty, zero), pipeline.into_loop(add)]
        }
        ("any" | "all" | "find", [step]) => {
            let ([x], body) = step.expr.as_closure()?;
            let found = format!("{name}_found");
            let start = match method {
                "find" => Expr::i64_const(-1, span),
                _ => Expr::BoolLit(method == "all", span),
            };
            let search = |value: Expr, elem: &TypeExpr| {
                let hit = body.in_block(vec![let_var(&x, elem, value.clone())]);
                let (hit, value) = match method {
                    "find" => (hit, value),
                    "any" => (hit, Expr::BoolLit(true, span)),
                    _ => {
                        let miss = Expr::Unary {
                            op: UnaryOp::Not,
                            expr: Box::new(hit),
                            span,
                        };
                        (miss, Expr::BoolLit(false, span))
                    }
                };
                let stop = vec![
                    let_var(&found, &ty, value),
                    assign(AssignOp::Assign, Expr::Var(found.clone(), span)),
                    Stmt::Break(span),
                ];
                let search = Stmt::If {
                    cond: hit,
                    then_blk: block(stop, span),
                    else_blk: None,
                    span,
                };
                block(vec![search], span)
            };
            vec![let_var(&name, &ty, start), pipeline.into_loop(search)]
        }
        ("fold", [init, step]) => {
            let ([acc, x], body) = step.expr.as_closure()?;
            let step = |value, elem: &TypeExpr| {
                let params = vec![let_var(&acc, &ty, result.clone()), let_var(&x, elem, value)];
                block(vec![assign(AssignOp::Assign, body.in_block(params))], span)
            };
            vec![
                let_var(&name, &ty, init.expr.clone()),
                pipeline.into_loop(step),
            ]
        }
        // A statement: nothing keeps the values.
        _ if pipeline_elem_ty(&ty) != Some(TypeExpr::U64) => {
            let ignore =
                |value, _: &TypeExpr| block(vec![Stmt::ExprStmt { expr: value, span }], span);
            return Some(Expr::UnitLit(span).in_block(vec![pipeline.into_loop(ignore)]));
        }
        _ => {
            let call = |receiver: &str, method: &str, arg: Option<Expr>| Expr::MethodCall {
                receiver: receiver.into(),
                method: method.into(),
                args: arg.into_iter().map(CallArg::read).collect(),
                span,
            };
            let push = |value, _: &TypeExpr| {
                let expr = call(&name, "push", Some(value));
                block(vec![Stmt::ExprStmt { expr, span }], span)
            };
            let empty = call("Vec", "new", None);
            vec![let_var(&name, &ty, empty), pipeline.into_loop(push)]
        }
    };
    Some(result.in_block(run))
}
