//! Total predicates over a half-open range of word-vector indices.
//! Build the entire predicate locally: the normal evaluator can hoist
//! intermediate terms into global definitions where the binder is not in scope.
use super::*;

const INDEX: &str = "$range_index";

pub(super) fn has_range_query(expr: &Expr) -> bool {
    let mut found = false;
    index::walk(expr, &mut |node| {
        if let index::Node::Expr(Expr::MethodCallExpr {
            receiver, method, ..
        }) = node
        {
            found |= method == "count"
                && matches!(&**receiver, Expr::MethodCall {method, ..} if method == "filter");
            found |= matches!(method.as_str(), "any" | "all")
                && matches!(&**receiver, Expr::MethodCall {receiver, method, ..}
                    if receiver == "Range" && method == "new");
        }
    });
    found
}

struct Predicate<'a> {
    vector: &'a str,
    array: &'a str,
    binder: &'a str,
    start: i128,
    state: &'a SymState,
}

impl Predicate<'_> {
    fn number(&self, e: &Expr) -> Option<String> {
        let key = match e {
            Expr::IntLit(n, _) => return Some(u64::try_from(*n).ok()?.to_string()),
            Expr::Var(name, _) if name == self.binder => return Some(INDEX.into()),
            Expr::Var(name, _) => {
                let SymVal::Int(term, TypeExpr::U64) = self.state.vars.get(name)? else {
                    return None;
                };
                return Some(term.clone());
            }
            Expr::TableIndex { table, key, .. } if table == self.vector => key.as_ref(),
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if receiver == self.vector && method == "get" => {
                let [arg] = args.as_slice() else { return None };
                if arg.mode != ParamMode::Read {
                    return None;
                }
                &arg.expr
            }
            _ => return None,
        };
        let index = match key {
            Expr::Var(x, _) if x == self.binder => INDEX.to_owned(),
            Expr::Binary {
                op: BinOp::Sub,
                lhs,
                rhs,
                ..
            } if self.start == 1
                && matches!(&**lhs,Expr::Var(x,_) if x==self.binder)
                && matches!(&**rhs, Expr::IntLit(1, _)) =>
            {
                format!("(- {INDEX} 1)")
            }
            _ => return None,
        };
        Some(format!("(select {} {index})", self.array))
    }

    fn boolean(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Unary {
                op: UnaryOp::Not,
                expr,
                ..
            } => Some(format!("(not {})", self.boolean(expr)?)),
            Expr::Binary { op, lhs, rhs, .. } => {
                let symbol = match op {
                    BinOp::And | BinOp::Or => {
                        let logic = if *op == BinOp::And { "and" } else { "or" };
                        return Some(format!(
                            "({logic} {} {})",
                            self.boolean(lhs)?,
                            self.boolean(rhs)?
                        ));
                    }
                    BinOp::Eq => "=",
                    BinOp::Ne => "distinct",
                    BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => op.as_str(),
                    _ => return None,
                };
                Some(format!(
                    "({symbol} {} {})",
                    self.number(lhs)?,
                    self.number(rhs)?
                ))
            }
            _ => None,
        }
    }
}

impl SmtBuilder<'_> {
    pub(super) fn range_query(
        &mut self,
        receiver: &Expr,
        method: &str,
        args: &[CallArg],
        state: &mut SymState,
    ) -> Option<SymVal> {
        let Expr::MethodCall {
            receiver: owner,
            method: ctor,
            args: bounds,
            ..
        } = receiver
        else {
            return None;
        };
        if owner != "Range"
            || ctor != "new"
            || state.vars.contains_key(owner)
            || !matches!(method, "all" | "any")
        {
            return None;
        }
        let [lo, hi] = bounds.as_slice() else {
            return None;
        };
        let [predicate] = args else { return None };
        if [lo, hi, predicate]
            .iter()
            .any(|a| a.mode != ParamMode::Read)
        {
            return None;
        }
        let Expr::IntLit(start @ (0 | 1), _) = lo.expr else {
            return None;
        };
        let Expr::MethodCall {
            receiver: vector,
            method: size,
            args: empty,
            ..
        } = &hi.expr
        else {
            return None;
        };
        let Expr::Closure { params, body, .. } = &predicate.expr else {
            return None;
        };
        let [binder] = params.as_slice() else {
            return None;
        };
        if size != "len"
            || !empty.is_empty()
            || binder == vector
            || self.tables.contains_key(vector)
        {
            return None;
        }
        let SymVal::Vec {
            arr,
            len,
            ty_name,
            elem_ty: TypeExpr::U64,
        } = state.vars.get(vector)?
        else {
            return None;
        };
        if arr.is_empty() || !matches!(ty_name.as_str(), "Vec" | "Vec<u64>") {
            return None;
        }
        let test = Predicate {
            vector,
            array: arr,
            binder,
            start,
            state,
        }
        .boolean(body)?;
        Some(self.quantify(
            &arr.clone(),
            &len.clone(),
            start,
            method == "all",
            test,
            state,
        ))
    }

    fn quantify(
        &mut self,
        arr: &str,
        len: &str,
        start: i128,
        all: bool,
        test: String,
        state: &mut SymState,
    ) -> SymVal {
        // Like select(), constrain only fresh array sources, never a stored value.
        for id in self.symbols.array_sources(arr) {
            let Symbol { name, elems, .. } = &self.symbols.list[id];
            if let Some(range) = elems {
                let domain = in_range(&format!("(select {name} {INDEX})"), *range);
                state.assume(format!("(forall (({INDEX} Int)) {domain})"));
            }
        }
        let guard = format!("(and (<= {start} {INDEX}) (< {INDEX} {len}))");
        let (q, join) = if all {
            ("forall", "=>")
        } else {
            ("exists", "and")
        };
        SymVal::Bool(format!("({q} (({INDEX} Int)) ({join} {guard} {test}))"))
    }

    pub(super) fn membership(
        &mut self,
        arr: &str,
        len: &str,
        key: &str,
        state: &mut SymState,
    ) -> SymVal {
        self.quantify(
            arr,
            len,
            0,
            false,
            format!("(= (select {arr} {INDEX}) {key})"),
            state,
        )
    }
}
