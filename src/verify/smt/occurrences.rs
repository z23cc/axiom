//! Track a filtered count as a sum of indicators over [0,len).
use super::*;

#[derive(Default)]
pub(super) struct Occurrences {
    stores: HashMap<String, (String, String, String)>,
    roots: HashMap<(String, String, String), String>,
}

impl Symbols {
    pub(super) fn vector_store(&mut self, arr: String, at: &str, word: String) -> String {
        let result = self.short(INT_ARRAY, format!("(store {arr} {at} {word})"));
        self.occurrences
            .stores
            .insert(result.clone(), (arr, at.into(), word));
        result
    }
}

impl SmtBuilder<'_> {
    pub(super) fn occurrence_count(
        &mut self,
        receiver: &Expr,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let Expr::MethodCall {
            receiver: vector,
            method,
            args,
            ..
        } = receiver
        else {
            return None;
        };
        let [arg] = args.as_slice() else { return None };
        if method != "filter" || arg.mode != ParamMode::Read || self.tables.contains_key(vector) {
            return None;
        }
        let Expr::Closure { params, body, .. } = &arg.expr else {
            return None;
        };
        let [binder] = params.as_slice() else {
            return None;
        };
        let Expr::Binary {
            op: BinOp::Eq,
            lhs,
            rhs,
            ..
        } = &**body
        else {
            return None;
        };
        let bound = |e: &Expr| matches!(e,Expr::Var(n,_) if n==binder);
        let needle = if bound(lhs) {
            rhs
        } else if bound(rhs) {
            lhs
        } else {
            return None;
        };
        let key = match &**needle {
            Expr::IntLit(n, _) => u64::try_from(*n).ok()?.to_string(),
            Expr::Var(n, _) if n != binder => {
                let SymVal::Int(key, TypeExpr::U64) = state.vars.get(n)? else {
                    return None;
                };
                key.clone()
            }
            _ => return None,
        };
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
        let mut array = arr.clone();
        let len = len.clone();
        let mut changes = vec![];
        // Replay writes in reverse at the queried length, even across push/pop.
        while let Some((prev, at, word)) = self.symbols.occurrences.stores.get(&array) {
            changes.push(format!("(ite (and (<= 0 {at}) (< {at} {len})) (- (ite (= {word} {key}) 1 0) (ite (= (select {prev} {at}) {key}) 1 0)) 0)"));
            array = prev.clone();
        }
        let base = if array == ZEROS {
            format!("(ite (= {key} 0) {len} 0)")
        } else {
            // An abstract count is enough for conservation. A SAT model for
            // this relaxation is not a concrete vector counterexample.
            let id = (array, len.clone(), key);
            if let Some(term) = self.symbols.occurrences.roots.get(&id) {
                term.clone()
            } else {
                let term = self.untracked(|s| s.symbols.fresh("occurrences", "Int"));
                self.symbols.occurrences.roots.insert(id, term.clone());
                term
            }
        };
        let count = if changes.is_empty() {
            base
        } else {
            self.symbols
                .short("Int", format!("(+ {base} {})", changes.join(" ")))
        };
        state.assume(format!("(and (<= 0 {count}) (<= {count} {len}))"));
        Some(SymVal::Int(count, TypeExpr::U64))
    }
}
