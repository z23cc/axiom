//! Turns a pipeline into a typed loop: `(-2..7).map(|x| x * 2).sum()` becomes a `for` over the
//! range that adds to an `i64`. So each value runs through all steps before the next one starts,
//! and no step keeps its values.

use super::captures::{LastChanges, keep_values, needs_function};
use super::*;
use crate::opt::drop_pass::{Known, run_before};
use crate::opt::operands::is_constant;
use crate::verify::expr_ty::{
    DeclaredTypes, VarTy, is_pipeline_method, pipeline_elem_ty, word_elem,
};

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
}

/// Makes a pipeline, and what runs before its loop.
struct Builder<'b> {
    types: &'b DeclaredTypes,
    vars: Vars<'b>,
    counter: &'b mut usize,
}

impl Builder<'_> {
    fn next(&mut self) -> usize {
        *self.counter += 1;
        *self.counter
    }

    /// The parameters and the body of the closure `step`, which stands before `later`. One whose
    /// body cannot run in the loop gets a variable in `out`, and the body is a call.
    fn step<const N: usize>(
        &mut self,
        step: &Expr,
        later: &LastChanges,
        out: &mut Vec<Stmt>,
    ) -> Option<([String; N], Expr)> {
        let mut step = step.clone();
        let Expr::Closure { params, body, span } = &mut step else {
            return step.as_closure();
        };
        let span = *span;
        let is_function = needs_function(params, body, self.types, self.vars);
        out.extend(keep_values(
            (&*params, &mut **body, span),
            (0, later),
            self.types,
            self.vars,
        ));
        if !is_function {
            return step.as_closure();
        }
        let name = format!("$pipeline_step_{}", self.next());
        let call = Expr::Var(name.clone(), span).as_closure();
        out.push(Stmt::Let {
            mutable: false,
            name,
            ty: None,
            value: step,
            span,
        });
        call
    }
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
    /// The pipeline `e`, which stands before `later`. `made` gets the variables of its steps.
    fn of(
        e: &Expr,
        later: &LastChanges,
        builder: &mut Builder<'_>,
        made: &mut Vec<Stmt>,
    ) -> Option<Self> {
        let Builder { types, vars, .. } = *builder;
        let elem = || pipeline_elem_ty(&types.without_aliases(&types.expr_ty(e, vars)?));
        if let Some((receiver, method @ ("map" | "filter"), [step])) = method_call(e) {
            let mut pipeline = Self::of(&receiver, later, builder, made)?;
            let ([param], mut body) = builder.step(&step.expr, later, made)?;
            let mapped = match method {
                "map" => Some(elem()?),
                _ => None,
            };
            let input = pipeline.elem();
            let with_param = |name: &str| match name == param {
                true => Some(Some(input.clone())),
                false => vars(name),
            };
            // A vector keeps `()` as 0.
            if mapped.is_some() && types.expr_ty(&body, &with_param) == Some(TypeExpr::Unit) {
                let span = body.span();
                body = Expr::IntLit(0, span).in_block(vec![Stmt::ExprStmt { expr: body, span }]);
            }
            pipeline.steps.push(Step {
                param,
                body,
                mapped,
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
            id: builder.next(),
            span: e.span(),
        })
    }

    /// The pipeline `e` before the start value `init` of a `fold`. `first` gets what runs before
    /// `later`: the source, and then the variables of the steps.
    fn before(
        e: &Expr,
        init: Option<&Expr>,
        later: &LastChanges,
        builder: &mut Builder<'_>,
        first: &mut Vec<Stmt>,
    ) -> Option<Self> {
        let mut made = Vec::new();
        let mut pipeline = Self::of(e, later, builder, &mut made)?;
        let init = init.filter(|init| !is_constant(init));
        let changes = LastChanges::later(init);
        let code_follows = init.is_some() || !made.is_empty();
        pipeline.bind_source(code_follows, first, |name| {
            changes.after_all(name, builder.types, builder.vars)
        });
        first.append(&mut made);
        Some(pipeline)
    }

    /// The loop for `for ... in iter { body }`, if `iter` is a range or has steps.
    pub(super) fn of_loop(
        iter: &Expr,
        body: &Block,
        types: &DeclaredTypes,
        vars: Vars,
        counter: &mut usize,
        first: &mut Vec<Stmt>,
    ) -> Option<Self> {
        let mut builder = Builder {
            types,
            vars,
            counter,
        };
        let later = LastChanges::in_loop(body);
        let pipeline = Self::before(iter, None, &later, &mut builder, first)?;
        (!pipeline.is_vector()).then_some(pipeline)
    }

    /// Gives the parts of the source variables, if other code runs between them and the loop. The
    /// loop reads a variable that this code does not change.
    fn bind_source(
        &mut self,
        code_follows: bool,
        first: &mut Vec<Stmt>,
        is_changed: impl Fn(&str) -> bool,
    ) {
        let id = self.id;
        let mut bind = |name: &str, ty: Option<&TypeExpr>, e: &mut Expr| {
            let mut root = &*e;
            while let Expr::FieldAccess { expr, .. } = root {
                root = expr;
            }
            let runs = match root {
                Expr::Var(name, _) => is_changed(name),
                _ => code_follows && !is_constant(e),
            };
            if !runs {
                return;
            }
            let name = format!("$pipeline_{id}_{name}");
            let span = e.span();
            first.push(Stmt::Let {
                mutable: false,
                name: name.clone(),
                ty: ty.cloned(),
                value: std::mem::replace(e, Expr::Var(name, span)),
                span,
            });
        };
        match &mut self.source {
            Source::Range(start, end) => {
                bind("start", Some(&self.first), start);
                bind("end", Some(&self.first), end);
            }
            Source::Vec(vector) => bind("source", None, vector),
        }
    }

    /// The type of the values that come out of the steps.
    fn elem(&self) -> &TypeExpr {
        let mapped = self
            .steps
            .iter()
            .rev()
            .find_map(|step| step.mapped.as_ref());
        mapped.unwrap_or(&self.first)
    }

    fn is_vector(&self) -> bool {
        matches!(self.source, Source::Vec(_)) && self.steps.is_empty()
    }

    /// The number of values, if every value of the source comes out of the steps.
    fn len(&self) -> Option<Expr> {
        let Source::Vec(Expr::Var(vector, _)) = &self.source else {
            return None;
        };
        let keeps_all = self.steps.iter().all(|step| step.mapped.is_some());
        keeps_all.then(|| Expr::MethodCall {
            receiver: vector.clone(),
            method: "len".into(),
            args: Vec::new(),
            span: self.span,
        })
    }

    /// Runs the block that `body` makes for a value and its type.
    pub(super) fn into_loop(self, body: impl FnOnce(Expr, &TypeExpr) -> Block) -> Stmt {
        let (id, span) = (self.id, self.span);
        let name = |nth: usize| format!("$pipeline_{id}_{nth}");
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

/// `e` as a loop, if it is a pipeline.
pub(super) fn typed_pipeline(
    e: &Expr,
    types: &DeclaredTypes,
    vars: Vars,
    counter: &mut usize,
) -> Option<Expr> {
    let (receiver, method, args) = method_call(e)?;
    let ty = types.without_aliases(&types.expr_ty(e, vars)?);
    let kept = method == "map" || method == "filter";
    let mut run = Vec::new();
    let source = if kept { e } else { &receiver };
    let init = match (method, args) {
        ("fold", [init, _]) => Some(&init.expr),
        _ => None,
    };
    let mut builder = Builder {
        types,
        vars,
        counter,
    };
    let later = LastChanges::later(init);
    let mut pipeline = Pipeline::before(source, init, &later, &mut builder, &mut run)?;
    if pipeline.is_vector() {
        match method {
            "sum" => return None,
            "count" => {
                return Some(Expr::MethodCallExpr {
                    receiver: Box::new(receiver),
                    method: "len".into(),
                    args: Vec::new(),
                    span: e.span(),
                });
            }
            _ => {}
        }
    }
    let span = e.span();
    // The source is an operand of the enclosing expression. A loop made
    // here must not turn it into a for-statement with an earlier lifetime.
    pipeline.bind_source(true, &mut run, |_| false);
    let name = format!("$pipeline_{}", pipeline.id);
    let mut result = Expr::Var(name.clone(), span);
    let assign = |op, value| Stmt::Assign {
        target: LValue::Var(name.clone(), span),
        op,
        value,
        span,
    };
    let looped = match (method, args) {
        ("sum", _) => {
            let zero = match ty {
                TypeExpr::F64 => Expr::FloatLit(0f64.to_bits(), span),
                _ => Expr::IntLit(0, span),
            };
            let add = |value, _: &TypeExpr| block(vec![assign(AssignOp::AddAssign, value)], span);
            run.push(let_var(&name, &ty, zero));
            pipeline.into_loop(add)
        }
        ("count", _) if pipeline.steps.is_empty() && pipeline.first == TypeExpr::U64 => {
            let Source::Range(start, end) = pipeline.source else {
                return None;
            };
            let (first, last) = (format!("{name}_first"), format!("{name}_last"));
            run.push(let_var(&first, &ty, start));
            run.push(let_var(&last, &ty, end));
            let binary = |op| Expr::Binary {
                op,
                lhs: Box::new(Expr::Var(last.clone(), span)),
                rhs: Box::new(Expr::Var(first.clone(), span)),
                span,
            };
            run.push(let_var(&name, &ty, Expr::IntLit(0, span)));
            Stmt::If {
                cond: binary(BinOp::Gt),
                then_blk: block(vec![assign(AssignOp::Assign, binary(BinOp::Sub))], span),
                else_blk: None,
                span,
            }
        }
        ("count", _) => {
            let one = Expr::IntLit(1, span);
            let add = |_, _: &TypeExpr| block(vec![assign(AssignOp::AddAssign, one)], span);
            let zero = Expr::IntLit(0, span);
            run.push(let_var(&name, &ty, zero));
            pipeline.into_loop(add)
        }
        ("any" | "all" | "find", [step]) => {
            let ([x], body) = builder.step(&step.expr, &LastChanges::default(), &mut run)?;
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
            run.push(let_var(&name, &ty, start));
            pipeline.into_loop(search)
        }
        ("fold", [init, step]) => {
            run.push(let_var(&name, &ty, init.expr.clone()));
            let ([acc, x], body) = builder.step(&step.expr, &LastChanges::default(), &mut run)?;
            let step = |value, elem: &TypeExpr| {
                let params = vec![let_var(&acc, &ty, result.clone()), let_var(&x, elem, value)];
                block(vec![assign(AssignOp::Assign, body.in_block(params))], span)
            };
            pipeline.into_loop(step)
        }
        // A statement: nothing keeps the values.
        _ if !pipeline_elem_ty(&ty).as_ref().is_some_and(word_elem) => {
            let ignore =
                |value, _: &TypeExpr| block(vec![Stmt::ExprStmt { expr: value, span }], span);
            run.push(pipeline.into_loop(ignore));
            let mut done = Expr::UnitLit(span);
            run_before(run, &mut done, Known { types, vars });
            return Some(done);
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
            let ctor = match pipeline.len() {
                Some(len) => call(&ty.display(), "with_capacity", Some(len)),
                None => call(&ty.display(), "new", None),
            };
            run.push(let_var(&name, &ty, ctor));
            pipeline.into_loop(push)
        }
    };
    run.push(looped);
    run_before(run, &mut result, Known { types, vars });
    Some(result)
}
