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
    /// The vector whose length ends the range, if that is the end.
    vector: Option<&'a str>,
    binder: &'a str,
    /// The first index, if the source has it as a literal.
    start: Option<i128>,
    state: &'a SymState,
    is_table: &'a dyn Fn(&str) -> bool,
    /// What must hold at an index for the predicate to run there without a fault.
    bounds: Vec<String>,
    sources: BTreeSet<String>,
    arithmetic: bool,
}

impl Predicate<'_> {
    fn vector_value(&self, name: &str) -> Option<(String, String)> {
        if name == self.binder || (self.is_table)(name) {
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

    fn is_binder(&self, e: &Expr) -> bool {
        matches!(e, Expr::Var(x, _) if x == self.binder)
    }

    fn is_before_binder(&self, e: &Expr) -> bool {
        matches!(e, Expr::Binary { op: BinOp::Sub, lhs, rhs, .. }
            if self.is_binder(lhs) && matches!(&**rhs, Expr::IntLit(1, _)))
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
            Expr::Binary { op, lhs, rhs, .. } => return self.calculation(*op, lhs, rhs),
            _ => {}
        }
        let (name, key) = Self::access(e)?;
        let (arr, len) = self.vector_value(name)?;
        self.sources.insert(arr.clone());
        if self.vector == Some(name) {
            if self.is_binder(key) {
                return Some(format!("(select {arr} {INDEX})"));
            }
            if self.start == Some(1) && self.is_before_binder(key) {
                return Some(format!("(select {arr} (- {INDEX} 1))"));
            }
        }
        let index = self.number(key)?;
        self.bounds
            .push(format!("(and (<= 0 {index}) (< {index} {len}))"));
        Some(format!("(select {arr} {index})"))
    }

    fn calculation(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Option<String> {
        let (l, r) = (self.number(lhs)?, self.number(rhs)?);
        let (term, fits) = match op {
            BinOp::Add | BinOp::Mul => {
                let term = format!("({} {l} {r})", op.as_str());
                let fits = format!("(<= {term} {})", u64::MAX);
                (term, fits)
            }
            BinOp::Sub => (format!("(- {l} {r})"), format!("(>= {l} {r})")),
            BinOp::Div => (format!("(div {l} {r})"), format!("(distinct {r} 0)")),
            BinOp::Mod => (format!("(mod {l} {r})"), format!("(distinct {r} 0)")),
            _ => return None,
        };
        self.arithmetic = true;
        self.bounds.push(fits);
        Some(term)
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
        let array = self.vector_value(left)?.0;
        let (a, b, array, outer) = match (Self::access(a), Self::access(b)) {
            (Some((x, a)), Some((y, b))) if x == y => (a, b, self.vector_value(x)?.0, Some(array)),
            (None, None) => (a, b, array, None),
            _ => return None,
        };
        if !self.is_before_binder(a) || !self.is_binder(b) {
            return None;
        }
        let at = |x: &str| {
            let item = format!("(select {array} {x})");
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
    /// An end of a range that is a `u64`.
    fn range_end(
        &mut self,
        end: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<String> {
        if let Expr::IntLit(n, _) = end {
            return Some(u64::try_from(*n).ok()?.to_string());
        }
        match self.eval_expr(end, state, initial)? {
            SymVal::Int(term, TypeExpr::U64) => Some(term),
            _ => None,
        }
    }

    pub(super) fn range_query(
        &mut self,
        receiver: &Expr,
        method: &str,
        args: &[CallArg],
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let Expr::MethodCall {
            receiver: owner,
            method: ctor,
            args: ends,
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
        let [lo, hi] = ends.as_slice() else {
            return None;
        };
        let [predicate] = args else { return None };
        if [lo, hi, predicate]
            .iter()
            .any(|a| a.mode != ParamMode::Read)
        {
            return None;
        }
        let Expr::Closure { params, body, .. } = &predicate.expr else {
            return None;
        };
        let [binder] = params.as_slice() else {
            return None;
        };
        let first = self.range_end(&lo.expr, state, initial)?;
        let end = self.range_end(&hi.expr, state, initial)?;
        let vector = match &hi.expr {
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "len" && args.is_empty() => Some(receiver.as_str()),
            _ => None,
        };
        let start = match lo.expr {
            Expr::IntLit(n, _) => Some(n),
            _ => None,
        };
        let tables = self.tables;
        let mut predicate = Predicate {
            vector,
            binder,
            start,
            state,
            is_table: &|name| tables.contains_key(name),
            bounds: vec![],
            sources: BTreeSet::new(),
            arithmetic: false,
        };
        let test = predicate.boolean(body)?;
        let order = if start == Some(1) && method == "all" && self.mode == Mode::HasRun {
            predicate.pair_order(body, &end)
        } else {
            None
        };
        let Predicate {
            bounds,
            sources,
            arithmetic,
            ..
        } = predicate;
        for source in &sources {
            self.array_domain(source, state);
        }
        let all = method == "all";
        if !bounds.is_empty() {
            // `all` stops at the first false result and `any` at the first true one. The predicate
            // runs at an index only if no earlier index stopped it.
            let h = "$earlier";
            let prior = test.replace(INDEX, h);
            let prior = if all { prior } else { format!("(not {prior})") };
            let reached =
                format!("(forall (({h} Int)) (=> (and (<= {first} {h}) (< {h} {INDEX})) {prior}))");
            let checks = bounds.join(" ");
            let safe = format!(
                "(forall (({INDEX} Int)) (=> (and (<= {first} {INDEX}) (< {INDEX} {end}) {reached}) (and {checks})))"
            );
            // A quantified premise must be safe before its truth is assumed.
            // Capture the earlier facts, including any explicit index bounds.
            let (fault, suggestion) = if arithmetic {
                (
                    "range_condition_fault",
                    "bound the indices and the calculations in the condition",
                )
            } else {
                (
                    "vec_index_out_of_bounds",
                    "bound the selected indices by the source vector length",
                )
            };
            self.prove(
                format!("range safety: `{}` at each index", fmt::format_expr(body)),
                fault.into(),
                safe,
                vec![suggestion.into()],
                state,
            );
        }
        let result = self.quantify(&first, &end, all, test);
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

    fn quantify(&self, first: &str, end: &str, all: bool, test: String) -> SymVal {
        let guard = format!("(and (<= {first} {INDEX}) (< {INDEX} {end}))");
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
        self.array_domain(arr, state);
        self.quantify("0", len, false, format!("(= (select {arr} {INDEX}) {key})"))
    }
}
