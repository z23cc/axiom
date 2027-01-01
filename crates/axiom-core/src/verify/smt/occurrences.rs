//! Track a filtered count as a sum of indicators over [0,len).
use super::*;

#[derive(Default)]
pub(super) struct Occurrences {
    stores: HashMap<String, (String, String, String)>,
    roots: std::collections::BTreeMap<(String, String, String), String>,
}

impl Symbols {
    // Every abstract root is guarded by prefix > 0. With all prefixes
    // empty the abstract terms are dead, so SAT is a real refutation.
    // UNSAT here says nothing about the original unrestricted obligation.
    pub(super) fn empty_prefix_witness(&self, ob: &Obligation) -> Option<Z3Outcome> {
        let roots = &self.occurrences.roots;
        if roots.is_empty()
            || self
                .list
                .iter()
                .any(|s| s.untracked && !roots.values().any(|v| v == &s.name))
        {
            return None;
        }
        let mut restricted = ob.clone();
        for (_, prefix, _) in roots.keys() {
            restricted.path_conds.push(format!("(= {prefix} 0)"));
        }
        match check_obligation_with_z3(self, &restricted) {
            sat @ Z3Outcome::Sat(_) => Some(sat),
            _ => None,
        }
    }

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
            ..
        } = state.vars.get(vector)?
        else {
            return None;
        };
        if arr.is_empty() || !matches!(ty_name.as_str(), "Vec" | "Vec<u64>") {
            return None;
        }
        let mut array = arr.clone();
        let len = len.clone();
        let mut prefix = len.clone();
        let mut changes = vec![];
        // On the last slot, count the new word and recurse on the old prefix.
        // Compare exact terms (including short aliases), not vector names:
        // pop and clear may have changed the queried length since the store.
        while let Some((prev, at, word)) = self.symbols.occurrences.stores.get(&array) {
            if prefix == "0" {
                break;
            }
            let length = self
                .symbols
                .by_name
                .get(&prefix)
                .and_then(|&i| self.symbols.list[i].term.as_deref())
                .unwrap_or(&prefix);
            if length == format!("(+ {at} 1)") {
                changes.push(format!("(ite (and (<= 0 {at}) (= {word} {key})) 1 0)"));
                prefix.clone_from(at);
            } else {
                changes.push(format!("(ite (and (<= 0 {at}) (< {at} {prefix})) (- (ite (= {word} {key}) 1 0) (ite (= (select {prev} {at}) {key}) 1 0)) 0)"));
            }
            array = prev.clone();
        }
        let base = if prefix == "0" {
            "0".into()
        } else if array == ZEROS {
            format!("(ite (and (> {prefix} 0) (= {key} 0)) {prefix} 0)")
        } else {
            // An abstract count is enough for conservation. A SAT model for
            // this relaxation is not a concrete vector counterexample.
            let id = (array, prefix.clone(), key);
            let term = if let Some(term) = self.symbols.occurrences.roots.get(&id) {
                term.clone()
            } else {
                let term = self.untracked(|s| s.symbols.fresh("occurrences", "Int"));
                self.symbols.occurrences.roots.insert(id, term.clone());
                term
            };
            // An empty prefix contributes nothing, even for a symbolic index.
            format!("(ite (> {prefix} 0) {term} 0)")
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
