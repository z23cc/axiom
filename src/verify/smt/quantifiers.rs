//! Bounded predicates over a half-open range of word-vector indices.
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
    bounds: Vec<String>,
    sources: BTreeSet<String>,
}

impl Predicate<'_> {
    fn vector_value(&self, name: &str) -> Option<(String, String)> {
        if name == self.binder {
            return None;
        }
        let SymVal::Vec {
            arr,
            len,
            ty_name,
            elem_ty: TypeExpr::U64,
            ..
        } = self.state.vars.get(name)?
        else {
            return None;
        };
        if arr.is_empty() || !matches!(ty_name.as_str(), "Vec" | "Vec<u64>") {
            return None;
        }
        Some((arr.clone(), len.clone()))
    }

    fn access(e: &Expr) -> Option<(&str, &Expr)> {
        match e {
            Expr::TableIndex { table, key, .. } => Some((table, key)),
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "get" => {
                let [a] = args.as_slice() else { return None };
                (a.mode == ParamMode::Read).then_some((receiver, &a.expr))
            }
            _ => None,
        }
    }

    fn number(&mut self, e: &Expr) -> Option<String> {
        match e {
            Expr::IntLit(n, _) => return Some(u64::try_from(*n).ok()?.to_string()),
            Expr::FieldAccess { expr, field, .. } => {
                let Expr::Var(name, _) = &**expr else {
                    return None;
                };
                if name == self.binder {
                    return None;
                }
                let SymVal::Struct(_, fields) = self.state.vars.get(name)? else {
                    return None;
                };
                let SymVal::Int(value, TypeExpr::U64) = fields.get(field)? else {
                    return None;
                };
                return Some(value.clone());
            }
            Expr::Var(name, _) if name == self.binder => return Some(INDEX.into()),
            Expr::Var(name, _) => {
                let SymVal::Int(term, TypeExpr::U64) = self.state.vars.get(name)? else {
                    return None;
                };
                return Some(term.clone());
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "len" && args.is_empty() => return Some(self.vector_value(receiver)?.1),
            _ => {}
        }
        let (name, key) = Self::access(e)?;
        if name == self.vector {
            return self.direct(key);
        }
        let (ids, position) = Self::access(key)?;
        if ids != self.vector {
            return None;
        }
        let index = self.direct(position)?;
        let (arr, len) = self.vector_value(name)?;
        self.sources.insert(arr.clone());
        self.bounds
            .push(format!("(and (<= 0 {index}) (< {index} {len}))"));
        Some(format!("(select {arr} {index})"))
    }

    fn direct(&self, key: &Expr) -> Option<String> {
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

    // On a finite interval the adjacent comparison extends by induction on
    // distance (examples/index_lookup/transitive.ax). Match the entire body.
    fn pair_order(&self, body: &Expr, len: &str) -> Option<String> {
        let Expr::Binary { op, lhs, rhs, .. } = body else {
            return None;
        };
        if !matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            return None;
        }
        let (left, a) = Self::access(lhs)?;
        let (right, b) = Self::access(rhs)?;
        if left != right {
            return None;
        }
        let (a, b, outer) = if left == self.vector {
            (a, b, None)
        } else {
            let (x, a) = Self::access(a)?;
            let (y, b) = Self::access(b)?;
            if x != self.vector || y != self.vector {
                return None;
            }
            (a, b, Some(self.vector_value(left)?.0))
        };
        // boolean() already validated that the only two legal indices are k-1 and k.
        if !matches!(a, Expr::Binary { op: BinOp::Sub, .. }) || !matches!(b, Expr::Var(..)) {
            return None;
        }
        let at = |x: &str| {
            let item = format!("(select {} {x})", self.array);
            match &outer {
                Some(arr) => format!("(select {arr} {item})"),
                None => item,
            }
        };
        Some(format!(
            "(forall (($first Int) ($last Int)) (=> (and (<= 0 $first) (< $first $last) (< $last {len})) ({} {} {})))",
            op.as_str(),
            at("$first"),
            at("$last")
        ))
    }

    fn boolean(&mut self, e: &Expr) -> Option<String> {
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
                        let left = self.boolean(lhs)?;
                        let first = self.bounds.len();
                        let right = self.boolean(rhs)?;
                        if self.bounds.len() > first {
                            let reached = if *op == BinOp::And {
                                left.clone()
                            } else {
                                format!("(not {left})")
                            };
                            let conditions = self.bounds.split_off(first).join(" ");
                            self.bounds
                                .push(format!("(=> {reached} (and {conditions}))"));
                        }
                        return Some(format!("({logic} {left} {right})"));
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
            ..
        } = state.vars.get(vector)?
        else {
            return None;
        };
        if arr.is_empty() || !matches!(ty_name.as_str(), "Vec" | "Vec<u64>") {
            return None;
        }
        let mut predicate = Predicate {
            vector,
            array: arr,
            binder,
            start,
            state,
            sources: BTreeSet::new(),
            bounds: vec![],
        };
        let test = predicate.boolean(body)?;
        let order = if start == 1 && method == "all" && self.mode == Mode::HasRun {
            predicate.pair_order(body, len)
        } else {
            None
        };
        let Predicate {
            bounds, sources, ..
        } = predicate;
        let (arr, len) = (arr.clone(), len.clone());
        if !bounds.is_empty() {
            if method != "all" {
                return None;
            }
            for source in sources {
                self.array_domain(&source, state);
            }
            self.array_domain(&arr, state);
            // all stops at the first false result. Its predicate is evaluated
            // at i only if every strictly earlier index passed.
            let h = "$earlier";
            let prior = test.replace(INDEX, h);
            let reached =
                format!("(forall (({h} Int)) (=> (and (<= {start} {h}) (< {h} {INDEX})) {prior}))");
            let checks = bounds.join(" ");
            let safe = format!(
                "(forall (({INDEX} Int)) (=> (and (<= {start} {INDEX}) (< {INDEX} {len}) {reached}) (and {checks})))"
            );
            // A quantified premise must be safe before its truth is assumed.
            // Capture the earlier facts, including any explicit index bounds.
            self.prove(
                format!("vec bounds safety: indirect reads via {vector}"),
                "vec_index_out_of_bounds".into(),
                safe,
                vec!["bound the selected indices by the source vector length".into()],
                state,
            );
        }
        let result = self.quantify(&arr, &len, start, method == "all", test, state);
        // Keep the consequence under the original predicate, including under negation.
        if let (Some(order), SymVal::Bool(adjacent)) = (order, &result) {
            state.assume(format!("(=> {adjacent} {order})"));
        }
        Some(result)
    }

    fn array_domain(&mut self, arr: &str, state: &mut SymState) {
        // Like select(), constrain only fresh array sources, never a stored value.
        for id in self.symbols.array_sources(arr) {
            let Symbol { name, elems, .. } = &self.symbols.list[id];
            if let Some(range) = elems {
                let domain = in_range(&format!("(select {name} {INDEX})"), *range);
                state.assume(format!("(forall (({INDEX} Int)) {domain})"));
            }
        }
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
        self.array_domain(arr, state);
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
