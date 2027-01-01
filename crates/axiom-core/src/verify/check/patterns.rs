//! What the patterns of a `match` can look for, and the variables that they make.
use super::*;

/// The value that a `match` looks at.
pub(super) struct Matched<'a> {
    pub(super) value: &'a Expr,
    pub(super) env: &'a BTreeMap<String, VarInfo>,
    /// Whether its type is only a guess.
    pub(super) guessed: bool,
    /// Whether nobody wrote what the containers in it have.
    pub(super) unwritten_elems: bool,
    pub(super) tainted: bool,
    pub(super) guarded: bool,
}

struct PatternBinding {
    fields: Vec<(String, TypeExpr)>,
    path: Vec<usize>,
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
                return self.check_tuple_pattern(parts, ty, matched, f, span, env);
            }
            Pattern::Or(alternatives) => {
                for alternative in alternatives {
                    self.check_pattern(alternative, ty, matched, f, span, env);
                }
                return self.check_alternatives(alternatives, ty, matched.guarded, f, span);
            }
            Pattern::Variant {
                typestate,
                variant,
                bind,
                ..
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
            && (start > end || (start == end && !inclusive))
        {
            let dots = if *inclusive { "..=" } else { ".." };
            let message = format!("empty range pattern {start}{dots}{end}");
            self.error("EMPTY_RANGE_PATTERN", &f.name, span, message, vec![]);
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
        var.unwritten_elems = matched.unwritten_elems;
        self.note_value(&var, matched.value, Gets::Part, f, matched.env);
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
    pub(super) fn tuple_types(&self, ty: &TypeExpr) -> Option<Vec<TypeExpr>> {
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
        guarded: bool,
        f: &FnDef,
        span: Span,
    ) {
        let mut bindings = alternatives.iter().map(|pattern| {
            let mut found = BTreeMap::new();
            self.pattern_names(pattern, ty, &mut Vec::new(), &mut found);
            found
        });
        let Some(first) = bindings.next() else { return };
        for other in bindings {
            for name in first.keys().chain(other.keys()) {
                let message = match (first.get(name), other.get(name)) {
                    (Some(a), Some(b)) if a.fields == b.fields => {
                        // A false guard skips the whole arm, including any later match.
                        if !guarded || a.path == b.path {
                            continue;
                        }
                        format!(
                            "`{name}` comes from different tuple positions in guarded alternatives of `|`"
                        )
                    }
                    _ => format!("`{name}` names a value that not every alternative of `|` has"),
                };
                let advice = "write one arm for each alternative".to_string();
                return self.error("PATTERN_BINDING", &f.name, span, message, vec![advice]);
            }
        }
    }

    /// The names that `pattern` gives to parts of a value of type `ty`, with the types of the parts.
    /// For what is in a variant these are the names and types of its fields, so two variants with
    /// the same fields can share an arm.
    fn pattern_names<'p>(
        &self,
        pattern: &'p Pattern,
        ty: &TypeExpr,
        path: &mut Vec<usize>,
        out: &mut BTreeMap<&'p str, PatternBinding>,
    ) {
        match pattern {
            Pattern::Bind(name) => {
                out.insert(
                    name,
                    PatternBinding {
                        fields: vec![(String::new(), ty.clone())],
                        path: path.clone(),
                    },
                );
            }
            Pattern::Variant {
                typestate,
                variant,
                bind: Some(name),
                ..
            } => {
                let variants = self.typestates.get(typestate).map(|def| &def.variants);
                let mut variants = variants.into_iter().flatten();
                let def = variants.find(|def| def.name == *variant);
                let fields = def.iter().flat_map(|def| &def.fields);
                let fields = fields.map(|field| (field.name.clone(), field.ty.clone()));
                out.insert(
                    name,
                    PatternBinding {
                        fields: fields.collect(),
                        path: path.clone(),
                    },
                );
            }
            Pattern::Tuple(parts) => {
                let types = self.tuple_types(ty).unwrap_or_default();
                for (index, (part, ty)) in parts.iter().zip(&types).enumerate() {
                    path.push(index);
                    self.pattern_names(part, ty, path, out);
                    path.pop();
                }
            }
            Pattern::Or(alternatives) => {
                if let Some(alternative) = alternatives.first() {
                    self.pattern_names(alternative, ty, path, out);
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
    use crate::opt::walk::{Part, expr_parts, stmt_parts};

    #[derive(Default)]
    struct Shadows {
        symbol: String,
        locals: Vec<String>,
        reported: BTreeSet<(usize, usize, String)>,
        errors: Vec<Diagnostic>,
    }

    impl Shadows {
        fn part(&mut self, part: Part<'_>) {
            match part {
                Part::Expr(e) => self.expr(e),
                Part::Block(b) => self.block(b),
            }
        }

        fn block(&mut self, block: &mut Block) {
            let start = self.locals.len();
            for stmt in &mut block.stmts {
                let var = match stmt {
                    Stmt::ForIn { var, .. }
                    | Stmt::ForRange { var, .. }
                    | Stmt::ParFor { var, .. } => Some(var.clone()),
                    _ => None,
                };
                stmt_parts(stmt, &mut |part| match (&var, part) {
                    (Some(name), Part::Block(body)) => {
                        self.locals.push(name.clone());
                        self.block(body);
                        self.locals.pop();
                    }
                    (_, part) => self.part(part),
                });
                if let Stmt::Let { name, .. } = stmt {
                    self.locals.push(name.clone());
                }
            }
            if let Some(e) = &mut block.tail {
                self.expr(e);
            }
            self.locals.truncate(start);
        }

        fn expr(&mut self, e: &mut Expr) {
            let start = self.locals.len();
            match e {
                Expr::Match {
                    scrutinee, arms, ..
                } => {
                    self.expr(scrutinee);
                    for arm in arms {
                        self.pattern(&arm.pattern, start, arm.span);
                        if let Some(guard) = &mut arm.guard {
                            self.expr(guard);
                        }
                        self.expr(&mut arm.body);
                        self.locals.truncate(start);
                    }
                }
                Expr::Handle { body, arms, .. } => {
                    self.expr(body);
                    for arm in arms {
                        self.locals.extend_from_slice(&arm.params);
                        self.expr(&mut arm.body);
                        self.locals.truncate(start);
                    }
                }
                Expr::Closure { params, body, .. } => {
                    self.locals.extend_from_slice(params);
                    self.expr(body);
                    self.locals.truncate(start);
                }
                _ => expr_parts(e, &mut |part| self.part(part)),
            }
        }

        fn pattern(&mut self, p: &Pattern, outer: usize, span: Span) {
            match p {
                Pattern::Bind(name)
                | Pattern::Variant {
                    bind: Some(name), ..
                } => {
                    // Alternatives share a scope. Compound assignments can also
                    // duplicate an index expression at the same source location.
                    if self.locals[..outer].contains(name)
                        && self.reported.insert((span.line, span.col, name.clone()))
                    {
                        self.errors.push(Diagnostic {
                            code: "PATTERN_SHADOW".into(),
                            severity: "ERROR".into(),
                            symbol: self.symbol.clone(),
                            line: span.line,
                            col: span.col,
                            message: if matches!(p, Pattern::Bind(_)) {
                                format!("pattern `let {name}` hides an existing binding and matches any value")
                            } else {
                                format!("variant pattern binding `{name}` hides an existing binding")
                            },
                            suggestions: vec![
                                format!("use a fresh binding and compare it with `{name}` in an `if` guard"),
                                "to bind the value, choose a fresh name, or use `_` to ignore it".into(),
                            ],
                            quick_fix: None,
                            auto_patches: vec![],
                        });
                    }
                    self.locals.push(name.clone());
                }
                Pattern::Or(parts) | Pattern::Tuple(parts) => {
                    for part in parts {
                        self.pattern(part, outer, span);
                    }
                }
                _ => {}
            }
        }

        fn function(&mut self, f: &FnDef) {
            self.symbol.clone_from(&f.name);
            self.locals.extend(f.params.iter().map(|p| p.name.clone()));
            for e in f.requires.iter().chain(&f.decreases) {
                self.expr(&mut e.clone());
            }
            self.block(&mut f.body.clone());
            self.locals.extend(f.ensures_bind.iter().cloned());
            for e in &f.ensures {
                self.expr(&mut e.clone());
            }
        }
    }

    let mut errors = Vec::new();
    for item in &m.items {
        let mut pass = Shadows::default();
        match item {
            Item::Fn(f) => pass.function(f),
            Item::Impl(i) => {
                for f in &i.methods {
                    let mut method = Shadows::default();
                    method.function(f);
                    errors.extend(method.errors);
                }
            }
            Item::Test(t) => {
                pass.symbol = format!("test::{}", t.name);
                pass.block(&mut t.body.clone());
            }
            Item::TypeAlias(t) => {
                pass.symbol.clone_from(&t.name);
                pass.locals.push("self".into());
                pass.expr(&mut t.predicate.clone());
            }
            _ => {}
        }
        errors.extend(pass.errors);
    }
    errors
}
