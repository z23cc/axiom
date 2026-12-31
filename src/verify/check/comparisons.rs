//! What `==`, `!=` and `assert_eq` can compare.
use super::*;
use crate::opt::generic_types::unlabelled;

impl Checker<'_> {
    /// Checks an equality of two operands with these types. `changes` is the number of changes
    /// before the right operand.
    pub(super) fn check_equality(
        &mut self,
        (lhs, lty): (&Expr, &TypeExpr),
        (rhs, rty): (&Expr, &TypeExpr),
        changes: usize,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        let guessed = Self::is_guess(lhs, env) || Self::is_guess(rhs, env);
        if !guessed && !self.comparable(lty, rty) {
            let (left, right) = (lty.display(), rty.display());
            let message = if self.is_string(lty) != self.is_string(rty) {
                format!("string comparison requires two strings, found {left} and {right}")
            } else {
                format!(
                    "cannot compare {left} with {right}: a value equals only one of its own type"
                )
            };
            let hints = if matches!(
                (lty, rty),
                (TypeExpr::Bool, TypeExpr::U64) | (TypeExpr::U64, TypeExpr::Bool)
            ) {
                vec!["compare a bool with `true` or `false`".into()]
            } else {
                vec![]
            };
            self.error("TYPE_MISMATCH", &f.name, span, message, hints);
        }
        // The parts of the left value are read when both operands are there.
        if !self.is_owned_heap_handle_ty(lty) {
            return;
        }
        let roots = self.roots(lhs, env);
        let changed = (roots.into_iter()).find(|root| self.changed_since(changes, root.var));
        if let Some(name) = changed.map(|root| root.name) {
            self.error(
                "MVS_ALIASING_VIOLATION",
                &f.name,
                span,
                format!(
                    "the right side of this comparison changes '{name}', which the left side reads"
                ),
                vec![format!(
                    "give the right side a name with `let` before you compare '{name}' with it"
                )],
            );
        }
    }

    /// Whether `<` and the like can compare these types. A key is the number of its row, so a
    /// program can compare it with the length of the table.
    pub(super) fn has_order(&self, a: &TypeExpr, b: &TypeExpr) -> bool {
        let is_open =
            |ty: &TypeExpr| matches!(ty, TypeExpr::Named(n) if self.active_type_params.contains(n));
        let is_number = |ty: &TypeExpr| ty.is_numeric() || is_open(ty);
        matches!(
            (a, b),
            (TypeExpr::Key(_), TypeExpr::U64) | (TypeExpr::U64, TypeExpr::Key(_))
        ) || (is_number(a) && is_number(b))
    }

    /// Whether a value of type `a` can equal one of type `b`. What a label says does not matter.
    fn comparable(&self, a: &TypeExpr, b: &TypeExpr) -> bool {
        let plain = |ty| {
            let ty = unlabelled(self.resolve_alias(ty));
            self.resolve_alias(&ty).clone()
        };
        let (a, b) = (plain(a), plain(b));
        let is_open =
            |ty: &TypeExpr| matches!(ty, TypeExpr::Named(n) if self.active_type_params.contains(n));
        let is_word =
            |ty: &TypeExpr| matches!(ty, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Key(_));
        is_open(&a)
            || is_open(&b)
            || (is_word(&a) && is_word(&b))
            || (a.is_numeric() && b.is_numeric())
            || self.types_branch_compatible(&a, &b)
            || self
                .enum_of(&a)
                .is_some_and(|name| self.enum_of(&b) == Some(name))
    }

    /// The enum or typestate that a value of type `ty` belongs to, in whatever state it is.
    pub(super) fn enum_of<'t>(&self, ty: &'t TypeExpr) -> Option<&'t str> {
        match ty {
            TypeExpr::Typestate(name, _) => Some(name),
            TypeExpr::Named(name) => {
                let is_enum = self.typestates.contains_key(base_name(name));
                is_enum.then_some(name)
            }
            TypeExpr::Union(alts) => {
                let name = self.enum_of(alts.first()?)?;
                let same = alts.iter().all(|alt| self.enum_of(alt) == Some(name));
                same.then_some(name)
            }
            _ => None,
        }
    }
}
