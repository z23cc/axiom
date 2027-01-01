//! An enum has one active constructor. Fields from different constructors have
//! independent storage even when their source names and types happen to match.
use super::*;

type Cases = Vec<(String, SymVal)>;

fn cases_of(value: SymVal) -> Option<(String, Cases)> {
    match value {
        SymVal::Variant(ref name, ..) => Some((name.clone(), vec![("true".into(), value)])),
        SymVal::Variants(name, cases) => Some((name, cases)),
        _ => None,
    }
}

impl SmtBuilder<'_> {
    pub(super) fn enum_input(
        &mut self,
        def: &TypestateDef,
        prefix: &str,
        human: &str,
        assumptions: &mut Vec<String>,
        inspect: &mut Vec<(String, String)>,
    ) -> SymVal {
        let count = def.variants.len();
        if !(1..=MAX_PATHS).contains(&count) || !self.expanding_enums.insert(def.name.clone()) {
            self.unsupported_reason = Some(format!(
                "cannot expand enum `{}` into finite cases",
                def.name
            ));
            return SymVal::Opaque(TypeExpr::Named(def.name.clone()));
        }
        let tag = self.symbols.fresh(&format!("{prefix}.tag"), "Int");
        assumptions.push(format!("(and (<= 0 {tag}) (< {tag} {count}))"));
        inspect.push((format!("{human}.tag"), tag.clone()));
        let mut cases = Vec::with_capacity(count);
        for (i, variant) in def.variants.iter().enumerate() {
            let ty = TypeExpr::Typestate(def.name.clone(), variant.name.clone());
            let mut facts = Vec::new();
            let earlier = self.refined_fields;
            let value = self.make_param_val(
                &format!("{prefix}.{}", variant.name),
                &format!("{human}.{}", variant.name),
                &ty,
                &mut facts,
                inspect,
            );
            let guard = format!("(= {tag} {i})");
            if self.refined_fields > earlier {
                // Only a value of this variant meets the conditions of its fields.
                for fact in &mut facts {
                    *fact = format!("(=> {guard} {fact})");
                }
            }
            assumptions.extend(facts);
            cases.push((guard, value));
        }
        self.expanding_enums.remove(&def.name);
        SymVal::Variants(def.name.clone(), cases)
    }

    pub(super) fn join_variants(&mut self, cond: &str, a: SymVal, b: SymVal) -> Option<SymVal> {
        let (name, yes) = cases_of(a)?;
        let (other, no) = cases_of(b)?;
        if name != other {
            return None;
        }
        // Coalesce repeated constructors so another join cannot multiply the
        // number of paths. A payload is meaningful only under its own guard.
        let mut cases = BTreeMap::new();
        for (side, values) in [(cond.to_owned(), yes), (format!("(not {cond})"), no)] {
            for (guard, value) in values {
                let SymVal::Variant(_, ref variant, _) = value else {
                    return None;
                };
                let key = variant.clone();
                let active = if guard == "true" {
                    side.clone()
                } else {
                    format!("(and {side} {guard})")
                };
                let (active, value) = match cases.remove(&key) {
                    Some((previous, left)) => (
                        format!("(or {previous} {active})"),
                        self.either(cond, left, value)?,
                    ),
                    None => (active, value),
                };
                cases.insert(key, (self.symbols.short("Bool", active), value));
            }
        }
        Some(SymVal::Variants(name, cases.into_values().collect()))
    }

    pub(super) fn match_variants(
        &mut self,
        cases: &[(String, SymVal)],
        arms: &[MatchArm],
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let ((guard, value), rest) = cases.split_first()?;
        // The remaining constructor is forced by exclusion. Reuse the ordinary
        // matcher so pattern bindings, guards and faults keep their normal order.
        if rest.is_empty() {
            return self.eval_arms(value, arms, state, initial);
        }
        let (yes, no) = self.fork(
            guard,
            state,
            |this, state| this.eval_arms(value, arms, state, initial),
            |this, state| this.match_variants(rest, arms, state, initial),
        )?;
        self.either(guard, yes, no)
    }
}
