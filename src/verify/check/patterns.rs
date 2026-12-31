//! What the patterns of a `match` can look for, and the variables that they make.
use super::*;

/// The value that a `match` looks at.
pub(super) struct Matched<'a> {
    pub(super) value: &'a Expr,
    pub(super) env: &'a BTreeMap<String, VarInfo>,
    /// Whether its type is only a guess.
    pub(super) guessed: bool,
    pub(super) tainted: bool,
}

impl Checker<'_> {
    /// Checks `pattern` against a value of type `ty`, which is `matched` or a part of it, and adds
    /// the variables that it makes to `env`.
    pub(super) fn check_pattern(
        &mut self,
        pattern: &Pattern,
        ty: &TypeExpr,
        matched: &Matched<'_>,
        f: &FnDef,
        span: Span,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        if let Some(clean) = self.types.untainted(ty).cloned() {
            let matched = Matched {
                tainted: true,
                ..*matched
            };
            return self.check_pattern(pattern, &clean, &matched, f, span, env);
        }
        // A value of the type `A | B` has one of these types.
        let types = match self.resolve_alias(ty) {
            TypeExpr::Union(types) => types.iter().map(|ty| self.resolve_alias(ty)).collect(),
            ty => vec![ty],
        };
        let is_int = |ty: &&&TypeExpr| matches!(ty, TypeExpr::U64 | TypeExpr::I64);
        let is_only = |only: TypeExpr| types.iter().all(|ty| **ty == only);
        let (kind, fits) = match pattern {
            Pattern::Wildcard => return,
            Pattern::Bind(name) => return self.bind_part(name, ty.clone(), matched, f, span, env),
            Pattern::Tuple(parts) => {
                return self.check_tuple_pattern(parts, ty, matched, f, span, env)
            }
            Pattern::Or(alternatives) => {
                for alternative in alternatives {
                    self.check_pattern(alternative, ty, matched, f, span, env);
                }
                return self.check_alternatives(alternatives, ty, f, span);
            }
            Pattern::Variant {
                typestate,
                variant,
                bind,
            } => {
                let named = TypeExpr::parse(typestate);
                let named = self.resolve_alias(&named).display();
                if !matched.guessed && types.iter().all(|ty| self.enum_of(ty) != Some(&named)) {
                    let message = format!(
                        "pattern {typestate}.{variant} cannot match a value of type {}",
                        ty.display()
                    );
                    return self.error("TYPE_MISMATCH", &f.name, span, message, vec![]);
                }
                let def = self.typestates.get(base_name(&named));
                if def.is_some_and(|def| def.variants.iter().all(|known| known.name != *variant)) {
                    let message = format!("typestate '{typestate}' has no variant '{variant}'");
                    return self.error("UNKNOWN_VARIANT", &f.name, span, message, vec![]);
                }
                if let Some(name) = bind {
                    let ty = TypeExpr::Typestate(typestate.clone(), variant.clone());
                    self.bind_part(name, ty, matched, f, span, env);
                }
                return;
            }
            // A compiled value does not tell which type of `A | B` it has.
            Pattern::Int(_) => ("integer", types.iter().all(|ty| is_int(&ty))),
            Pattern::Range { .. } => ("range", types.iter().all(|ty| is_int(&ty))),
            Pattern::Bool(_) => ("bool", matched.guessed || is_only(TypeExpr::Bool)),
            Pattern::Str(_) => ("string", is_only(TypeExpr::Str)),
        };
        if !fits {
            let message = format!(
                "{kind} pattern cannot match a value of type {}",
                ty.display()
            );
            return self.error("TYPE_MISMATCH", &f.name, span, message, vec![]);
        }
        if let Pattern::Range {
            start,
            end,
            inclusive,
        } = pattern
        {
            if start > end || (start == end && !inclusive) {
                let dots = if *inclusive { "..=" } else { ".." };
                let message = format!("empty range pattern {start}{dots}{end}");
                self.error("EMPTY_RANGE_PATTERN", &f.name, span, message, vec![]);
            }
        }
    }

    /// Adds the variable `name` for a part of the matched value.
    fn bind_part(
        &mut self,
        name: &str,
        ty: TypeExpr,
        matched: &Matched<'_>,
        f: &FnDef,
        span: Span,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        let ty = match matched.tainted {
            true => TypeExpr::Tainted(Box::new(ty)),
            false => ty,
        };
        let mut var = self.new_part(ty);
        var.guessed = matched.guessed;
        self.note_value(&var, matched.value, f, matched.env);
        self.bind(env, name, var, f, span);
    }

    fn check_tuple_pattern(
        &mut self,
        parts: &[Pattern],
        ty: &TypeExpr,
        matched: &Matched<'_>,
        f: &FnDef,
        span: Span,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        let types = self.tuple_types(ty);
        let message = match &types {
            None => format!("tuple pattern cannot match non-tuple type {}", ty.display()),
            Some(types) if types.len() != parts.len() => format!(
                "tuple pattern arity mismatch: expected {} element(s), found {}",
                types.len(),
                parts.len()
            ),
            Some(types) => {
                for (part, ty) in parts.iter().zip(types) {
                    self.check_pattern(part, ty, matched, f, span, env);
                }
                return;
            }
        };
        self.error("TYPE_MISMATCH", &f.name, span, message, vec![]);
    }

    /// The types of the parts of a tuple.
    fn tuple_types(&self, ty: &TypeExpr) -> Option<Vec<TypeExpr>> {
        let TypeExpr::Named(name) = self.resolve_alias(ty) else {
            return None;
        };
        let fields = &self.structs.get(name)?.fields;
        let part = |nth| fields.iter().find(|field| field.name == format!("_{nth}"));
        (0..fields.len())
            .map(|nth| part(nth).map(|field| field.ty.clone()))
            .collect()
    }

    /// Each alternative of `|` has to make the same variables, because the arm uses them for all
    /// alternatives.
    fn check_alternatives(
        &mut self,
        alternatives: &[Pattern],
        ty: &TypeExpr,
        f: &FnDef,
        span: Span,
    ) {
        let mut names = Vec::new();
        for alternative in alternatives {
            let mut found = BTreeMap::new();
            self.pattern_names(alternative, ty, &mut found);
            names.push(found);
        }
        let is_same = |name: &str| {
            let mut values = names.iter().map(|found| found.get(name));
            let first = values.next().flatten();
            first.is_some() && values.all(|value| value == first)
        };
        let Some(name) = names.iter().flat_map(BTreeMap::keys).find(|n| !is_same(n)) else {
            return;
        };
        let message = format!("`{name}` names a value that not every alternative of `|` has");
        let advice = "write one arm for each alternative".to_string();
        self.error("PATTERN_BINDING", &f.name, span, message, vec![advice]);
    }

    /// The names that `pattern` gives to parts of a value of type `ty`, with the types of the parts.
    /// For what is in a variant these are the names and types of its fields, so two variants with
    /// the same fields can share an arm.
    fn pattern_names<'p>(
        &self,
        pattern: &'p Pattern,
        ty: &TypeExpr,
        out: &mut BTreeMap<&'p str, Vec<(String, TypeExpr)>>,
    ) {
        match pattern {
            Pattern::Bind(name) => {
                out.insert(name, vec![(String::new(), ty.clone())]);
            }
            Pattern::Variant {
                typestate,
                variant,
                bind: Some(name),
            } => {
                let variants = self.typestates.get(typestate).map(|def| &def.variants);
                let mut variants = variants.into_iter().flatten();
                let def = variants.find(|def| def.name == *variant);
                let fields = def.iter().flat_map(|def| &def.fields);
                let fields = fields.map(|field| (field.name.clone(), field.ty.clone()));
                out.insert(name, fields.collect());
            }
            Pattern::Tuple(parts) => {
                let types = self.tuple_types(ty).unwrap_or_default();
                for (part, ty) in parts.iter().zip(&types) {
                    self.pattern_names(part, ty, out);
                }
            }
            Pattern::Or(alternatives) => {
                for alternative in alternatives {
                    self.pattern_names(alternative, ty, out);
                }
            }
            Pattern::Variant { bind: None, .. }
            | Pattern::Wildcard
            | Pattern::Int(_)
            | Pattern::Range { .. }
            | Pattern::Bool(_)
            | Pattern::Str(_) => {}
        }
    }
}

/// Binding roles are lexical. Check the source before specialization can
/// discard an unused template or make several copies of the same arm.
pub(super) fn shadowed_bindings(m: &Module) -> Vec<Diagnostic> {
    use crate::opt::generic_fns::Env;
    use crate::opt::scoped::ScopedWalk;

    #[derive(Default)]
    struct Shadows {
        types: DeclaredTypes,
        symbol: String,
        errors: Vec<Diagnostic>,
    }

    fn conflicts<'a>(pattern: &'a Pattern, env: &Env, names: &mut BTreeSet<&'a str>) {
        match pattern {
            Pattern::Bind(name) if env.contains_key(name) => {
                names.insert(name);
            }
            Pattern::Or(parts) | Pattern::Tuple(parts) => {
                for part in parts {
                    conflicts(part, env, names);
                }
            }
            _ => {}
        }
    }

    impl ScopedWalk for Shadows {
        fn types(&self) -> &DeclaredTypes {
            &self.types
        }

        fn expr(&mut self, e: &mut Expr, env: &Env) {
            if let Expr::Match { arms, .. } = e {
                for arm in arms {
                    let mut names = BTreeSet::new();
                    conflicts(&arm.pattern, env, &mut names);
                    for name in names {
                        self.errors.push(Diagnostic {
                            code: "PATTERN_SHADOW".into(),
                            severity: "ERROR".into(),
                            symbol: self.symbol.clone(),
                            line: arm.span.line,
                            col: arm.span.col,
                            message: format!("bare pattern `{name}` hides an existing binding and matches any value"),
                            suggestions: vec![
                                format!("use a fresh binding and compare it with `{name}` in an `if` guard"),
                                "to bind the value, choose a fresh name, or use `_` to ignore it".into(),
                            ],
                            auto_patches: vec![],
                        });
                    }
                }
            }
            self.walk_expr(e, env);
        }
    }

    let mut pass = Shadows::default();
    for item in &m.items {
        let functions = match item {
            Item::Fn(f) => std::slice::from_ref(f),
            Item::Impl(i) => i.methods.as_slice(),
            Item::Test(t) => {
                pass.symbol = format!("test::{}", t.name);
                pass.block(&mut t.body.clone(), &Env::new());
                continue;
            }
            Item::TypeAlias(t) => {
                pass.symbol.clone_from(&t.name);
                pass.expr(
                    &mut t.predicate.clone(),
                    &Env::from([("self".into(), None)]),
                );
                continue;
            }
            _ => continue,
        };
        for f in functions {
            pass.symbol.clone_from(&f.name);
            pass.function(&mut f.clone());
        }
    }
    pass.errors
}
