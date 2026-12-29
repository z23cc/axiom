//! Finds the generic types that have no finite set of copies, such as
//! `struct Box<T> { w: Vec<Box<Box<T>>> }`: every copy needs a larger one.
//!
//! The type parameters are the nodes of a graph. A definition of `P<T>` that names `Q<Vec<T>>`
//! has an edge from its `T` to the parameter of `Q`. The edge grows, because the argument is more
//! than `T` itself. The copies never end exactly if a growing edge is on a cycle.

use crate::ast::*;
use crate::opt::generic_types::{
    copied_impls, map_fn_types, parse_generic_inst_str, parse_type_from_str, subst_type_expr,
    Brackets,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

/// A place in a generic type that makes its copies grow without end.
pub(crate) struct EndlessGrowth<'m> {
    pub(crate) type_name: &'m str,
    /// For example ``field `w` ``.
    pub(crate) place: String,
    pub(crate) span: Span,
    /// For example `Box<T> -> Box<Box<T>>`.
    pub(crate) path: String,
}

/// A type parameter: the name of its type, and its position.
type Node<'m> = (&'m str, usize);

/// A generic type that a definition of another one, or of itself, names.
struct Mention<'m> {
    /// The type of the definition, and what that definition calls its type parameters.
    from: &'m str,
    params: Vec<String>,
    place: String,
    span: Span,
    to: &'m str,
    args: Vec<TypeExpr>,
}

#[derive(Clone, Copy)]
struct Edge<'g, 'm> {
    from: Node<'m>,
    to: Node<'m>,
    grows: bool,
    mention: &'g Mention<'m>,
}

/// The endless growth in `m`, once for each place. Without the types that it names, the generic
/// types of `m` have a finite set of copies.
pub(crate) fn endless_growth(m: &Module) -> Vec<EndlessGrowth<'_>> {
    let mentions = Mentions::of(m);
    let mut edges: BTreeMap<Node, Vec<Edge>> = BTreeMap::new();
    for mention in &mentions.found {
        for (from, param) in mention.params.iter().enumerate() {
            // In `impl<T> Duo<T, T>` a copy takes `T` from the last position.
            if mention.params[from + 1..].contains(param) {
                continue;
            }
            for (to, arg) in mention.args.iter().enumerate() {
                if mentions_param(arg, param, &mention.params) {
                    let from = (mention.from, from);
                    edges.entry(from).or_default().push(Edge {
                        from,
                        to: (mention.to, to),
                        grows: !matches!(arg, TypeExpr::Named(n) if n == param),
                        mention,
                    });
                }
            }
        }
    }
    let mut endless: Vec<EndlessGrowth> = Vec::new();
    for edge in edges.values().flatten().filter(|e| e.grows) {
        let Mention {
            from, place, span, ..
        } = edge.mention;
        let reported = |g: &EndlessGrowth| g.type_name == *from && g.span == *span;
        if endless.iter().any(|g| reported(g) && g.place == *place) {
            continue;
        }
        if let Some(cycle) = cycle_through(edge, &edges) {
            endless.push(EndlessGrowth {
                type_name: from,
                place: place.clone(),
                span: *span,
                path: display_cycle(&cycle),
            });
        }
    }
    endless.sort_by_key(|g| (g.span.line, g.span.col));
    endless
}

/// The shortest cycle that starts with `first`.
fn cycle_through<'g, 'm>(
    first: &Edge<'g, 'm>,
    edges: &BTreeMap<Node<'m>, Vec<Edge<'g, 'm>>>,
) -> Option<Vec<Edge<'g, 'm>>> {
    let mut reached_by: BTreeMap<Node, Edge> = BTreeMap::from([(first.to, *first)]);
    let mut queue = VecDeque::from([first.to]);
    while let Some(node) = queue.pop_front() {
        if node == first.from {
            let mut cycle = vec![reached_by[&node]];
            while cycle[cycle.len() - 1].to != first.to {
                cycle.push(reached_by[&cycle[cycle.len() - 1].from]);
            }
            cycle.reverse();
            return Some(cycle);
        }
        for edge in edges.get(&node).into_iter().flatten() {
            reached_by.entry(edge.to).or_insert_with(|| {
                queue.push_back(edge.to);
                *edge
            });
        }
    }
    None
}

/// The types on `cycle`. Each one can be twice as long as the one before, so a long path is cut.
fn display_cycle(cycle: &[Edge]) -> String {
    let named = |p: &String| TypeExpr::Named(p.clone());
    let instance = |name: &str, args: &[TypeExpr]| {
        let args: Vec<_> = args.iter().map(TypeExpr::display).collect();
        format!("{name}<{}>", args.join(","))
    };
    let start = cycle[0].mention;
    let mut args: Vec<_> = start.params.iter().map(named).collect();
    let mut path = instance(start.from, &args);
    for Edge { mention, .. } in cycle {
        if path.len() > 200 {
            break;
        }
        let subst = mention.params.iter().cloned().zip(args).collect();
        args = mention
            .args
            .iter()
            .map(|a| subst_type_expr(a, &subst))
            .collect();
        path = format!("{path} -> {}", instance(mention.to, &args));
    }
    path
}

/// Whether `subst_type_expr` replaces `param` in `ty`. It replaces all of `params`, and does not
/// look into one: in `impl<R> Duo<R, Vec<R>>` they are `R` and `Vec<R>`.
fn mentions_param(ty: &TypeExpr, param: &str, params: &[String]) -> bool {
    let mentions = |ty: &TypeExpr| mentions_param(ty, param, params);
    match ty {
        TypeExpr::Named(n) if params.contains(n) => n == param,
        TypeExpr::Named(n) => {
            parse_generic_inst_str(n).is_some_and(|(_, args)| args.iter().any(mentions))
        }
        TypeExpr::Typestate(_, arg) => arg == param,
        TypeExpr::Union(alts) => alts.iter().any(mentions),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => mentions(inner),
        _ => false,
    }
}

struct Mentions<'m> {
    /// The generic types, with the number of their type parameters.
    generics: BTreeMap<&'m str, usize>,
    brackets: Brackets,
    found: Vec<Mention<'m>>,
}

impl<'m> Mentions<'m> {
    fn of(m: &'m Module) -> Self {
        let mut mentions = Mentions {
            generics: BTreeMap::new(),
            brackets: Brackets::of(m),
            found: Vec::new(),
        };
        for item in &m.items {
            let (name, params) = match item {
                Item::Struct(s) => (&s.name, &s.type_params),
                Item::Typestate(ts) => (&ts.name, &ts.type_params),
                _ => continue,
            };
            if !params.is_empty() {
                mentions.generics.insert(name, params.len());
            }
        }
        for item in &m.items {
            match item {
                Item::Struct(s) => mentions.record_fields(&s.name, &s.type_params, &s.fields),
                Item::Typestate(ts) => {
                    for v in &ts.variants {
                        mentions.record_fields(&ts.name, &ts.type_params, &v.fields);
                    }
                }
                _ => {}
            }
        }
        for im in copied_impls(m) {
            mentions.record_impl(im);
        }
        mentions
    }

    fn record_fields(&mut self, name: &str, params: &[String], fields: &[FieldDef]) {
        for f in fields {
            let place = format!("field `{}`", f.name);
            self.record(&f.ty, name, params, &place, f.span);
        }
    }

    /// A copy of a type gets a copy of each of its methods, whether it is called or not.
    fn record_impl(&mut self, im: &ImplDef) {
        let Some((name, args)) = parse_generic_inst_str(&im.target_ty) else {
            return;
        };
        let params: Vec<_> = args.iter().map(TypeExpr::display).collect();
        for method in im.methods.iter().filter(|f| f.type_params.is_empty()) {
            let types = RefCell::new(Vec::new());
            map_fn_types(&mut method.clone(), &|ty| {
                types.borrow_mut().push(ty.clone());
                ty.clone()
            });
            let place = format!("method `{}`", method.name);
            for ty in types.into_inner() {
                self.record(&ty, &name, &params, &place, method.span);
            }
        }
    }

    fn record(&mut self, ty: &TypeExpr, from: &str, params: &[String], place: &str, span: Span) {
        let (to, args) = match ty {
            TypeExpr::Named(n) if params.contains(n) => return,
            TypeExpr::Named(n) => match parse_generic_inst_str(n) {
                Some(instance) => instance,
                None => return,
            },
            TypeExpr::Typestate(to, arg) => (to.clone(), vec![parse_type_from_str(arg)]),
            TypeExpr::Union(alts) => {
                for alt in alts {
                    self.record(alt, from, params, place, span);
                }
                return;
            }
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                return self.record(inner, from, params, place, span);
            }
            _ => return,
        };
        for (i, arg) in args.iter().enumerate() {
            if self.brackets.holds_type(&to, i) {
                self.record(arg, from, params, place, span);
            }
        }
        let known = |name: &str, args: usize| match self.generics.get_key_value(name) {
            Some((&name, &params)) if params == args => Some(name),
            _ => None,
        };
        if let (Some(from), Some(to)) = (known(from, params.len()), known(&to, args.len())) {
            self.found.push(Mention {
                from,
                params: params.to_vec(),
                place: place.to_string(),
                span,
                to,
                args,
            });
        }
    }
}
