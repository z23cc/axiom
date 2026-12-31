//! The release of values whose type can contain itself: a list, a tree or a graph of any depth.
//!
//! The drop of each other type calls the drops of its parts. Here that would need one frame for
//! each level, so all types on a cycle share one function with a work list. It takes a value off
//! the list, runs its own `drop`, and puts its parts there with the first one on top. So the
//! drops run in the same order as nested calls would run them.

use super::elements::{set_drops, template, unit_block, variant_arm, Elements};
use super::*;

/// No program can name a type like this.
const WORK: &str = "__AxRelease";

/// Whether `name` is the type of the values in a work list. It is in a vector only until its turn,
/// and the vector never drops it.
pub(crate) fn is_release_work(name: &str) -> bool {
    name.starts_with(WORK)
}

/// The bodies of a function that ends a container, for a container on a work list. `NEXT` puts
/// `was` on the list, so the elements go there from the last one to the first.
const VECTOR: &str = "
    if of.__last() {
        for i in 0..of.len() { let was = of.get(of.len() - 1 - i); NEXT }
        of.__drop();
    }";
const MAP: &str = "
    if of.__last() {
        let keys = of.keys();
        for i in 0..keys.len() { let was = of.get(keys.get(keys.len() - 1 - i)); NEXT }
        keys.__drop();
        of.__drop();
    }";
/// A channel gives its first message first, so it waits below that message on the list.
const CHANNEL: &str = "
    if of.__last() {
        if of.len() > 0 { let was = of.recv(); AGAIN NEXT } else { of.__drop(); }
    }";

/// The types of the values on one work list. The first `cycle` of them are on the cycle. The others
/// are parts that have to wait for one that is on it.
struct Work {
    name: String,
    types: Vec<TypeExpr>,
    cycle: usize,
}

impl Work {
    /// Puts the variable `part` of type `ty` on the list.
    fn push(&mut self, ty: &TypeExpr, part: &str) -> String {
        let text = ty.display();
        let known = self.types.iter().position(|ty| ty.display() == text);
        let nth = known.unwrap_or_else(|| {
            self.types.push(ty.clone());
            self.types.len() - 1
        });
        format!("work.push(new {}.T{nth} {{ part: {part} }});", self.name)
    }

    fn on_cycle(&self, ty: &TypeExpr) -> bool {
        let text = ty.display();
        self.types[..self.cycle]
            .iter()
            .any(|ty| ty.display() == text)
    }
}

fn code(source: &str) -> Vec<Stmt> {
    let f = template(&format!("fn code() {{ {source} }}"), "code");
    f.body.stmts
}

impl InterprocInfo {
    /// The types of the parts that a value of type `ty` owns.
    fn owned_parts(&self, ty: &TypeExpr) -> Vec<TypeExpr> {
        if let Some((elem, _)) = self.owned_element(ty) {
            return vec![self.resolve_ty(&elem).clone()];
        }
        let (TypeExpr::Named(name) | TypeExpr::Typestate(name, _)) = ty else {
            return Vec::new();
        };
        let types = &self.declared_types;
        let fields = self.struct_owned_fields.get(name).into_iter().flatten();
        let fields = fields.filter_map(|field| types.field(name, field));
        let variants = (self.enum_owned_fields.iter()).filter(|((owner, _), _)| owner == name);
        let payloads = variants.flat_map(|((_, variant), fields)| {
            (fields.iter()).filter_map(move |field| types.variant_field(name, variant, field))
        });
        fields
            .chain(payloads)
            .map(|ty| self.resolve_ty(ty).clone())
            .collect()
    }

    /// The types that `ty` can contain and that can contain `ty`. With `ty` itself, or empty.
    pub(super) fn cycle_of(&self, ty: &TypeExpr) -> Vec<TypeExpr> {
        let parts = |ty: &TypeExpr| {
            let (mut found, mut next) = (BTreeMap::new(), self.owned_parts(ty));
            while let Some(ty) = next.pop() {
                if let std::collections::btree_map::Entry::Vacant(at) = found.entry(ty.display()) {
                    next.extend(self.owned_parts(&ty));
                    at.insert(ty);
                }
            }
            found
        };
        let text = self.resolve_ty(ty).display();
        let inside = parts(self.resolve_ty(ty));
        if !inside.contains_key(&text) {
            return Vec::new();
        }
        inside
            .into_values()
            .filter(|ty| parts(ty).contains_key(&text))
            .collect()
    }
}

impl Elements<'_> {
    /// The statement that releases the variable `var` of type `ty` with a work list. `None` if such
    /// a value cannot contain another one of its type.
    pub(super) fn release_of(&mut self, ty: &TypeExpr, var: &str) -> Option<String> {
        // A proof does not run the drops, and it has no use for a loop over them.
        if !self.ip.copies_loop_vecs {
            return None;
        }
        let text = self.ip.resolve_ty(ty).display();
        if !self.releases.contains_key(&text) {
            let types = self.ip.cycle_of(ty);
            if types.is_empty() {
                return None;
            }
            let nth = self.work_types.len() + 1;
            let work = Work {
                name: format!("{WORK}{nth}"),
                cycle: types.len(),
                types,
            };
            let run = format!("__ax_drop_glue_{nth}_release");
            for (nth, ty) in work.types.iter().enumerate() {
                let part = format!("{}.T{nth}", work.name);
                self.releases.insert(ty.display(), (run.clone(), part));
            }
            self.write_release(run, work);
        }
        let (run, part) = &self.releases[&text];
        Some(format!("{run}(new {part} {{ part: {var} }});"))
    }

    fn write_release(&mut self, run: String, mut work: Work) {
        let name = work.name.clone();
        let mut f = template(
            &format!(
                "fn release(first: {name}) {{
                    let mut work = Vec<{name}>.new();
                    work.push(first);
                    while work.len() > 0 {{ let one = work.__pop(); }}
                    work.__drop();
                }}"
            ),
            "release",
        );
        let span = f.span;
        let mut arms = Vec::new();
        while let Some(ty) = work.types.get(arms.len()).cloned() {
            let body = unit_block(self.release_part(&ty, &mut work), span);
            arms.push(variant_arm(&name, &format!("T{}", arms.len()), body, span));
        }
        let expr = Expr::Match {
            scrutinee: Box::new(Expr::Var("one".into(), span)),
            arms,
            span,
        };
        for stmt in &mut f.body.stmts {
            if let Stmt::While { body, .. } = stmt {
                let expr = expr.clone();
                body.stmts.push(Stmt::ExprStmt { expr, span });
            }
        }
        f.name = run.clone();
        self.fns.insert((name.clone(), "release".into()), f);
        let variant = |(nth, ty)| StateVariant {
            name: format!("T{nth}"),
            fields: vec![FieldDef {
                name: "part".into(),
                ty,
                is_priv: false,
                span,
            }],
            span,
        };
        self.work_types.push(Item::Typestate(TypestateDef {
            name,
            type_params: Vec::new(),
            is_linear: false,
            variants: work.types.into_iter().enumerate().map(variant).collect(),
            span,
        }));
    }

    /// Releases `one.part`, which has the type `ty`.
    fn release_part(&mut self, ty: &TypeExpr, work: &mut Work) -> Vec<Stmt> {
        if !work.on_cycle(ty) {
            let mut body = unit_block(code("let was = one.part; DROP(was);"), Span::default());
            let dropped = self.drop_fn(ty);
            set_drops(&mut body, ty, &dropped);
            return body.stmts;
        }
        if let Some((elem, _)) = self.ip.owned_element(ty) {
            let source = match self.ip.kind_from_type(ty) {
                Some(OwnedKind::Vec) => VECTOR,
                Some(OwnedKind::Channel) => CHANNEL,
                _ => MAP,
            };
            let elem = self.ip.resolve_ty(&elem).clone();
            let source = source
                .replace("NEXT", &work.push(&elem, "was"))
                .replace("AGAIN", &work.push(ty, "of"));
            let mut body = unit_block(
                code(&format!("let of = one.part; {source}")),
                Span::default(),
            );
            set_drops(&mut body, &elem, "");
            return body.stmts;
        }
        let mut stmts = code("let of = one.part;");
        if let Some(Stmt::Let { name, .. }) = stmts.first_mut() {
            *name = "self".into();
        }
        let mut body = self.glue[&self.type_name(ty)].clone();
        self.put_off(&mut body, work);
        stmts.extend(body.stmts);
        stmts
    }

    /// `blk` is from the drop of a struct or an enum, which reads each part and then drops it. The
    /// first part that is on the cycle and all after it go to the work list.
    fn put_off(&mut self, blk: &mut Block, work: &mut Work) {
        let mut put_off = Vec::new();
        let mut part = None;
        for mut stmt in std::mem::take(&mut blk.stmts) {
            match &mut stmt {
                Stmt::Let {
                    name, ty: Some(ty), ..
                } => part = Some((name.clone(), self.ip.resolve_ty(ty).clone())),
                Stmt::ExprStmt {
                    expr: Expr::Match { arms, .. },
                    ..
                } => {
                    for arm in arms {
                        if let Expr::IfExpr { then_blk, .. } = &mut arm.body {
                            self.put_off(then_blk, work);
                        }
                    }
                }
                Stmt::ExprStmt { .. } => {
                    if let Some((name, ty)) = part.take() {
                        if !put_off.is_empty() || work.on_cycle(&ty) {
                            put_off.push(work.push(&ty, &name));
                            continue;
                        }
                        if let Some(drop) = self.function_for(&ty, "__drop") {
                            blk.stmts.extend(code(&format!("{drop}({name});")));
                            continue;
                        }
                    }
                }
                _ => {}
            }
            blk.stmts.push(stmt);
        }
        put_off.reverse();
        blk.stmts.extend(code(&put_off.concat()));
    }
}
