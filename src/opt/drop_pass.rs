//! Insert reverse-order cleanup for native handles, user-defined `Drop` implementations,
//! nested owned struct fields (via synthesized `__ax_drop_glue_<Struct>`), and
//! conditionally-moved owners (via per-owner boolean drop flags `__ax_live_<var>_<id>`).

mod collect;
mod desugar;
mod elements;
mod emit;
mod endings;
mod hoist;
mod provenance;
mod shares;
mod views;

pub(crate) use desugar::rename_free;
pub(crate) use elements::is_element_drop;

const STATEMENT: &str = "$statement";
/// The part of a statement that is the expansion of a `for`.
const FOR: &str = "$statement_for";

/// Preserve the boundary of a source statement across lowering. A binding is
/// inert until drop insertion consumes it, even after copying or alpha renaming.
/// An open group at the end of a block includes its tail.
pub(super) fn boundary(start: bool, span: Span) -> Stmt {
    marker_named(STATEMENT, start, span)
}

/// The boundary of what a `for` expands to: the variables for its container, then the loop. All
/// that these variables own is a temporary of the `for`, and ends with it.
pub(super) fn for_boundary(start: bool, span: Span) -> Stmt {
    marker_named(FOR, start, span)
}

fn marker_named(name: &str, start: bool, span: Span) -> Stmt {
    Stmt::Let {
        mutable: false,
        name: name.into(),
        ty: None,
        value: Expr::BoolLit(start, span),
        span,
    }
}

/// Makes `e` run `stmts` first, which a pass took out of it. They stay a part of the source
/// statement of `e`, so what they own ends with it. No pass writes them to the block around `e`.
pub(super) fn run_before(stmts: Vec<Stmt>, e: &mut Expr) {
    if !stmts.is_empty() {
        let span = e.span();
        let value = std::mem::replace(e, Expr::UnitLit(span));
        let stmts = [boundary(true, span)].into_iter().chain(stmts);
        *e = value.in_block(stmts.collect());
    }
}

pub(super) fn marker(stmt: &Stmt) -> Option<bool> {
    match stmt {
        Stmt::Let {
            name,
            value: Expr::BoolLit(start, _),
            ..
        } if name.contains(STATEMENT) => Some(*start),
        _ => None,
    }
}

/// Whether a marker is a `for_boundary`.
pub(super) fn is_for_marker(stmt: &Stmt) -> bool {
    matches!(stmt, Stmt::Let { name, .. } if name.contains(FOR))
}

/// The parser evaluates tuple fields into temporaries before introducing
/// the user's bindings. Only the field evaluations share a boundary. The key and the value of a
/// checked `v[key] += value` are the same.
pub(super) fn mark_statement_parts(stmts: &mut Vec<Stmt>) {
    fn group(stmt: &Stmt) -> Option<(u64, Span)> {
        let Stmt::Let { name, span, .. } = stmt else {
            return None;
        };
        if crate::opt::shorthand::is_compound_part(name) {
            return Some((0, *span));
        }
        let (id, _) = name.strip_prefix("__tup_")?.rsplit_once('_')?;
        Some((id.parse().ok()?, *span))
    }
    let Some(first) = stmts.iter().position(|s| group(s).is_some()) else {
        return;
    };
    let mut rest = stmts.split_off(first).into_iter().peekable();
    while let Some(stmt) = rest.next() {
        let Some((id, span)) = group(&stmt) else {
            stmts.push(stmt);
            continue;
        };
        stmts.push(boundary(true, span));
        stmts.push(stmt);
        while rest.peek().and_then(group) == Some((id, span)) {
            stmts.push(rest.next().unwrap());
        }
        stmts.push(boundary(false, span));
    }
}

/// Loop snapshots own their backing storage but only borrow custom Drop elements.
pub(super) const LOOP_SNAPSHOT: &str = "$forin_c_";

use collect::*;
use desugar::*;
use emit::*;
use endings::*;
use hoist::*;
use provenance::*;
use shares::*;
use views::*;

use crate::ast::*;
use crate::opt::generic_fns::Env;
use crate::opt::scoped::ScopedWalk;
use crate::verify::check::parse_channel_elem_ty;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnedKind {
    Vec,
    Map,
    StrMap,
    Channel,
    Tensor,
    StrBuf,
    Custom(usize),
}

pub(super) fn kind_from_type_name(n: &str) -> Option<OwnedKind> {
    if n.starts_with("Vec<") && n.ends_with('>') {
        return Some(OwnedKind::Vec);
    }
    if n.starts_with("Channel<") && n.ends_with('>') {
        return Some(OwnedKind::Channel);
    }
    if n.starts_with("Map<str,") && n.ends_with('>') {
        return Some(OwnedKind::StrMap);
    }
    if n.starts_with("Map<") && n.ends_with('>') {
        return Some(OwnedKind::Map);
    }
    match n {
        "Vec" | "Vec<f64>" | "Vec<str>" => Some(OwnedKind::Vec),
        "Map" => Some(OwnedKind::Map),
        "Map<str,u64>" | "Map<str, u64>" | "StrMap" => Some(OwnedKind::StrMap),
        "Channel" => Some(OwnedKind::Channel),
        "Tensor" => Some(OwnedKind::Tensor),
        "StrBuf" => Some(OwnedKind::StrBuf),
        _ => None,
    }
}

/// Whether a value of the built-in type `name` owns memory.
pub(crate) fn is_container(name: &str) -> bool {
    kind_from_type_name(name).is_some()
}

pub(super) fn peel_transparent(e: &Expr) -> &Expr {
    e.transparent()
}

/// The variable that `e` is a field of.
pub(super) fn projection_root(e: &Expr) -> Option<&String> {
    match peel_transparent(e) {
        Expr::FieldAccess { expr, .. } => projection_root(expr),
        Expr::Var(name, _) => Some(name),
        _ => None,
    }
}

pub(super) fn resolve_alias_map<'a>(
    mut ty: &'a TypeExpr,
    aliases: &'a BTreeMap<String, TypeExpr>,
) -> &'a TypeExpr {
    for _ in 0..32 {
        match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => ty = inner,
            TypeExpr::Named(n) => {
                if let Some(target) = aliases.get(n) {
                    ty = target;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    ty
}

struct MethodTakes {
    receiver: bool,
    args: Vec<bool>,
}

#[derive(Default)]
pub(super) struct InterprocInfo {
    /// Struct names that need drop (either explicit `impl Drop` or nested owned fields).
    pub(super) custom: Vec<String>,
    /// Target drop function name for each entry in `custom` (`S__drop` or `__ax_drop_glue_S`), and
    /// then the one that frees the containers in it.
    pub(super) drop_fn_names: Vec<String>,
    /// Struct name -> field names that take ownership of an owned value in `StructLit`.
    pub(super) struct_owned_fields: BTreeMap<String, BTreeSet<String>>,
    /// `(enum_name, variant_name)` -> field names that take ownership in `VariantLit`.
    pub(super) enum_owned_fields: BTreeMap<(String, String), BTreeSet<String>>,
    pub(super) type_aliases: BTreeMap<String, TypeExpr>,
    pub(super) declared_types: DeclaredTypes,
    /// User destructors cannot be duplicated when a loop copies its input.
    pub(super) user_drops: BTreeSet<String>,
    pub(super) fn_take_params: BTreeMap<String, Vec<bool>>,
    impl_method_take_params: BTreeMap<(String, String), MethodTakes>,
    pub(super) static_methods: BTreeSet<(String, String)>,
    pub(super) fn_names: BTreeSet<String>,
    pub(super) table_names: BTreeSet<String>,
    callees: Callees,
    copies_loop_vecs: bool,
    /// Whether a call can change a vector that it does not get.
    calls_change: bool,
    /// About the function that the pass is in.
    pub(super) handles: Handles,
}

impl InterprocInfo {
    pub(super) fn resolve_ty<'a>(&'a self, ty: &'a TypeExpr) -> &'a TypeExpr {
        resolve_alias_map(ty, &self.type_aliases)
    }

    pub(super) fn custom_kind(&self, name: &str) -> Option<OwnedKind> {
        self.custom
            .iter()
            .position(|n| n == name)
            .map(OwnedKind::Custom)
    }

    /// The kind of a variable that owns a share of each container in a value of the enum `name`.
    fn parts_kind(&self, name: &str) -> Option<OwnedKind> {
        let nth = self.custom.iter().position(|custom| custom == name)?;
        let is_enum = (self.enum_owned_fields.keys()).any(|(owner, _)| owner == name);
        is_enum.then_some(OwnedKind::Custom(self.custom.len() + nth))
    }

    pub(super) fn kind_from_type(&self, ty: &TypeExpr) -> Option<OwnedKind> {
        match self.resolve_ty(ty) {
            TypeExpr::Named(n) => kind_from_type_name(n).or_else(|| self.custom_kind(n)),
            TypeExpr::Typestate(n, _) => self.custom_kind(n),
            _ => None,
        }
    }

    fn method_take_params(
        &self,
        ty: Option<&TypeExpr>,
        method: &str,
        static_owner: Option<&str>,
    ) -> Option<&MethodTakes> {
        let owner = match ty.map(|ty| self.resolve_ty(ty)) {
            Some(TypeExpr::Named(name) | TypeExpr::Typestate(name, _)) => name,
            _ => static_owner?,
        };
        self.impl_method_take_params
            .get(&(owner.into(), method.into()))
    }
}

pub(super) fn infer_expr_type(
    val: &Expr,
    ty_hint: Option<&TypeExpr>,
    var_types: &BTreeMap<String, TypeExpr>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<TypeExpr> {
    let peeled = peel_transparent(val);
    match peeled {
        Expr::IfExpr { .. } | Expr::Match { .. } if ty_hint.is_some() => {
            return ty_hint.cloned();
        }
        Expr::FieldAccess { expr, .. } => {
            if let Expr::Var(base, _) = peel_transparent(expr) {
                if soa_ret_vars.contains(base) && ty_hint.is_some() {
                    return ty_hint.cloned();
                }
            }
        }
        Expr::MethodCall {
            receiver, method, ..
        } => {
            if let Some(TypeExpr::Named(n)) = ty_hint {
                if (receiver == "Map"
                    && matches!(method.as_str(), "new" | "with_capacity")
                    && (n.starts_with("Map<") || n == "StrMap"))
                    || (receiver == "Channel" && method == "new" && n.starts_with("Channel<"))
                {
                    return Some(TypeExpr::Named(n.clone()));
                }
            }
            if method == "recv" && ty_hint.is_some() {
                if let Some(rty) = var_types.get(receiver) {
                    if let TypeExpr::Named(rn) = ip.resolve_ty(rty) {
                        if parse_channel_elem_ty(rn).is_none() {
                            return ty_hint.cloned();
                        }
                    }
                }
            }
        }
        _ => {}
    }

    let inferred = ip
        .declared_types
        .expr_ty(peeled, &|name| var_types.get(name).cloned().map(Some));
    match inferred {
        Some(TypeExpr::Typestate(ts, _)) if matches!(peeled, Expr::VariantLit { .. }) => {
            Some(TypeExpr::Named(ts))
        }
        // As in `veclit_new`, where the type of the elements is not known.
        None if matches!(peeled, Expr::VecLit { .. }) => Some(TypeExpr::Named("Vec".into())),
        other => other,
    }
}

/// Insert deterministic `<var>.__drop()` / drop-glue calls across all functions in `m`,
/// tracking interprocedural `take` ownership moves, nested struct ownership, and conditional moves.
/// Returns `(auto_drops_inserted, ownership_moves_tracked)`.
pub fn insert_deterministic_drops(m: &mut Module) -> (usize, usize) {
    insert(m, false)
}

/// The same for a program that runs. A `for` that is still there gets a copy of its vector if its
/// body can change it, which a proof does not have to know.
pub(crate) fn insert_drops_to_run(m: &mut Module) -> (usize, usize) {
    insert(m, true)
}

fn insert(m: &mut Module, copies_loop_vecs: bool) -> (usize, usize) {
    let mut structs: BTreeMap<String, StructDef> = BTreeMap::new();
    let mut enums: BTreeMap<String, TypestateDef> = BTreeMap::new();
    let mut type_aliases: BTreeMap<String, TypeExpr> = BTreeMap::new();
    let mut explicit_drops = BTreeMap::new();
    let mut existing_fns: BTreeSet<String> = BTreeSet::new();
    let mut table_names: BTreeSet<String> = BTreeSet::new();

    for item in &m.items {
        match item {
            Item::Struct(sd) if sd.type_params.is_empty() && !sd.name.starts_with("__SoaVec_") => {
                structs.insert(sd.name.clone(), sd.clone());
            }
            Item::Typestate(ts) if ts.type_params.is_empty() => {
                enums.insert(ts.name.clone(), ts.clone());
            }
            Item::Table(t) => {
                table_names.insert(t.name.clone());
            }
            Item::TypeAlias(td) => {
                type_aliases.insert(td.name.clone(), td.base_ty.clone());
            }
            Item::Impl(im) if im.trait_name == "Drop" && im.type_params.is_empty() => {
                if let Some(drop) = im.methods.first() {
                    explicit_drops.insert(im.target_ty.clone(), drop);
                }
            }
            Item::Fn(f) => {
                existing_fns.insert(f.name.clone());
            }
            _ => {}
        }
    }

    // Fixed-point discovery of all structs AND enums needing drop (explicit `impl Drop` OR
    // transitively owning any heap-handle / `Drop` field).
    let mut needs_drop_set: BTreeSet<String> = explicit_drops.keys().cloned().collect();
    let max_iters = structs.len() + enums.len() + 1;
    for _ in 0..max_iters {
        let mut changed = false;
        let field_needs_drop =
            |ty: &TypeExpr, set: &BTreeSet<String>| match resolve_alias_map(ty, &type_aliases) {
                TypeExpr::Named(fnm) => set.contains(fnm) || kind_from_type_name(fnm).is_some(),
                TypeExpr::Typestate(enm, _) => set.contains(enm),
                _ => false,
            };
        for (sname, sdef) in &structs {
            if !needs_drop_set.contains(sname)
                && sdef
                    .fields
                    .iter()
                    .any(|fd| field_needs_drop(&fd.ty, &needs_drop_set))
            {
                needs_drop_set.insert(sname.clone());
                changed = true;
            }
        }
        for (ename, edef) in &enums {
            if !needs_drop_set.contains(ename)
                && edef.variants.iter().any(|v| {
                    v.fields
                        .iter()
                        .any(|fd| field_needs_drop(&fd.ty, &needs_drop_set))
                })
            {
                needs_drop_set.insert(ename.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let custom: Vec<String> = needs_drop_set.iter().cloned().collect();
    let custom_idx = |name: &str| custom.iter().position(|n| n == name);

    // Map each struct / enum in `custom` to its owned fields and drop function name.
    let mut drop_fn_names: Vec<String> = Vec::with_capacity(custom.len());
    let mut struct_owned_fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut enum_owned_fields: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut struct_drop_field_list: BTreeMap<String, Vec<(String, TypeExpr, OwnedKind)>> =
        BTreeMap::new();
    #[allow(clippy::type_complexity)]
    let mut enum_drop_variant_list: BTreeMap<
        String,
        Vec<(String, Vec<(String, TypeExpr, OwnedKind)>)>,
    > = BTreeMap::new();

    for tname in &custom {
        if let Some(sdef) = structs.get(tname) {
            let mut owned_flds = Vec::new();
            let mut owned_names = BTreeSet::new();
            for fd in &sdef.fields {
                let resolved = resolve_alias_map(&fd.ty, &type_aliases);
                let kind = match resolved {
                    TypeExpr::Named(fnm) => {
                        kind_from_type_name(fnm).or_else(|| custom_idx(fnm).map(OwnedKind::Custom))
                    }
                    TypeExpr::Typestate(enm, _) => custom_idx(enm).map(OwnedKind::Custom),
                    _ => None,
                };
                if let Some(k) = kind {
                    owned_names.insert(fd.name.clone());
                    owned_flds.push((fd.name.clone(), resolved.clone(), k));
                }
            }
            let fn_name = if owned_flds.is_empty() {
                format!("{tname}__drop")
            } else {
                format!("__ax_drop_glue_{tname}")
            };
            drop_fn_names.push(fn_name);
            if !owned_names.is_empty() {
                struct_owned_fields.insert(tname.clone(), owned_names);
                struct_drop_field_list.insert(tname.clone(), owned_flds);
            }
        } else if let Some(edef) = enums.get(tname) {
            let mut v_list = Vec::new();
            for v in &edef.variants {
                let mut owned_flds = Vec::new();
                let mut owned_names = BTreeSet::new();
                for fd in &v.fields {
                    let resolved = resolve_alias_map(&fd.ty, &type_aliases);
                    let kind = match resolved {
                        TypeExpr::Named(fnm) => kind_from_type_name(fnm)
                            .or_else(|| custom_idx(fnm).map(OwnedKind::Custom)),
                        TypeExpr::Typestate(enm, _) => custom_idx(enm).map(OwnedKind::Custom),
                        _ => None,
                    };
                    if let Some(k) = kind {
                        owned_names.insert(fd.name.clone());
                        owned_flds.push((fd.name.clone(), resolved.clone(), k));
                    }
                }
                if !owned_names.is_empty() {
                    enum_owned_fields.insert((tname.clone(), v.name.clone()), owned_names);
                }
                v_list.push((v.name.clone(), owned_flds));
            }
            drop_fn_names.push(format!("__ax_drop_glue_{tname}"));
            enum_drop_variant_list.insert(tname.clone(), v_list);
        } else {
            drop_fn_names.push(format!("{tname}__drop"));
        }
    }

    // Collect transitive effects for synthesized drop glue functions (structs & enums).
    let mut glue_uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for sname in &custom {
        let mut effs = BTreeSet::new();
        if let Some(drop) = explicit_drops.get(sname) {
            effs.extend(drop.uses.iter().cloned());
        }
        glue_uses.insert(sname.clone(), effs);
    }
    for _ in 0..=custom.len() {
        let mut changed = false;
        for (sname, flds) in &struct_drop_field_list {
            let mut additions = Vec::new();
            for (_, _, fk) in flds {
                if let OwnedKind::Custom(idx) = fk {
                    if let Some(sub) = glue_uses.get(&custom[*idx]) {
                        additions.extend(sub.iter().cloned());
                    }
                }
            }
            let entry = glue_uses.entry(sname.clone()).or_default();
            for e in additions {
                if entry.insert(e) {
                    changed = true;
                }
            }
        }
        for (ename, vlist) in &enum_drop_variant_list {
            let mut additions = Vec::new();
            for (_, flds) in vlist {
                for (_, _, fk) in flds {
                    if let OwnedKind::Custom(idx) = fk {
                        if let Some(sub) = glue_uses.get(&custom[*idx]) {
                            additions.extend(sub.iter().cloned());
                        }
                    }
                }
            }
            let entry = glue_uses.entry(ename.clone()).or_default();
            for e in additions {
                if entry.insert(e) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Synthesize `__ax_drop_glue_<S>(self: S)` functions for structs with owned fields.
    let mut synthesized_glues: Vec<Item> = Vec::new();
    for (idx, sname) in custom.iter().enumerate() {
        let Some(owned_flds) = struct_drop_field_list.get(sname) else {
            continue;
        };
        let glue_name = &drop_fn_names[idx];
        if existing_fns.contains(glue_name) {
            continue;
        }
        let sp = structs.get(sname).map(|s| s.span).unwrap_or_default();
        let mut stmts = Vec::new();
        // Run the struct's own `impl Drop` first (matches Rust drop order), then drop owned fields.
        if explicit_drops.contains_key(sname) {
            stmts.push(Stmt::ExprStmt {
                expr: Expr::Call {
                    callee: format!("{sname}__drop"),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var("self".into(), sp),
                        span: sp,
                    }],
                    span: sp,
                },
                span: sp,
            });
        }
        for (fi, (fname, fty, fkind)) in owned_flds.iter().enumerate() {
            let tmp = format!("__ax_df_{fi}_{fname}");
            stmts.push(Stmt::Let {
                mutable: false,
                name: tmp.clone(),
                ty: Some(fty.clone()),
                value: Expr::FieldAccess {
                    expr: Box::new(Expr::Var("self".into(), sp)),
                    field: fname.clone(),
                    span: sp,
                },
                span: sp,
            });
            let drop_stmt = match fkind {
                OwnedKind::Custom(cidx) => Stmt::ExprStmt {
                    expr: Expr::Call {
                        callee: drop_fn_names[*cidx].clone(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(tmp, sp),
                            span: sp,
                        }],
                        span: sp,
                    },
                    span: sp,
                },
                _ => Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: tmp,
                        method: "__drop".into(),
                        args: Vec::new(),
                        span: sp,
                    },
                    span: sp,
                },
            };
            stmts.push(drop_stmt);
        }
        let uses: Vec<String> = glue_uses
            .get(sname)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        synthesized_glues.push(Item::Fn(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            fast_math: false,
            is_drop_glue: true,
            is_priv: false,
            origin_module: None,
            name: glue_name.clone(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            params: vec![Param {
                mode: ParamMode::Read,
                name: "self".into(),
                ty: TypeExpr::Named(sname.clone()),
                span: sp,
            }],
            ret_ty: TypeExpr::Unit,
            uses,
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: Block {
                stmts,
                tail: None,
                span: sp,
            },
            span: sp,
        }));
    }

    // Synthesize `__ax_drop_glue_<E>(self: E)` for enums with owned variant fields.
    for (idx, ename) in custom.iter().enumerate() {
        let Some(vlist) = enum_drop_variant_list.get(ename) else {
            continue;
        };
        let glue_name = &drop_fn_names[idx];
        if existing_fns.contains(glue_name) {
            continue;
        }
        let sp = enums.get(ename).map(|e| e.span).unwrap_or_default();
        let mut arms = Vec::with_capacity(vlist.len());
        for (vi, (vname, owned_flds)) in vlist.iter().enumerate() {
            if owned_flds.is_empty() {
                arms.push(MatchArm {
                    pattern: Pattern::Variant {
                        typestate: ename.clone(),
                        variant: vname.clone(),
                        bind: None,
                        payload: false,
                    },
                    guard: None,
                    body: Expr::UnitLit(sp),
                    span: sp,
                });
            } else {
                let bind_name = format!("__ax_ev_{vi}");
                let mut arm_stmts = Vec::new();
                for (fi, (fname, fty, fkind)) in owned_flds.iter().enumerate() {
                    let tmp = format!("__ax_ef_{vi}_{fi}_{fname}");
                    arm_stmts.push(Stmt::Let {
                        mutable: false,
                        name: tmp.clone(),
                        ty: Some(fty.clone()),
                        value: Expr::FieldAccess {
                            expr: Box::new(Expr::Var(bind_name.clone(), sp)),
                            field: fname.clone(),
                            span: sp,
                        },
                        span: sp,
                    });
                    let drop_stmt = match fkind {
                        OwnedKind::Custom(cidx) => Stmt::ExprStmt {
                            expr: Expr::Call {
                                callee: drop_fn_names[*cidx].clone(),
                                args: vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(tmp, sp),
                                    span: sp,
                                }],
                                span: sp,
                            },
                            span: sp,
                        },
                        _ => Stmt::ExprStmt {
                            expr: Expr::MethodCall {
                                receiver: tmp,
                                method: "__drop".into(),
                                args: Vec::new(),
                                span: sp,
                            },
                            span: sp,
                        },
                    };
                    arm_stmts.push(drop_stmt);
                }
                arms.push(MatchArm {
                    pattern: Pattern::Variant {
                        typestate: ename.clone(),
                        variant: vname.clone(),
                        bind: Some(bind_name),
                        payload: false,
                    },
                    guard: None,
                    body: Expr::IfExpr {
                        cond: Box::new(Expr::BoolLit(true, sp)),
                        then_blk: Block {
                            stmts: arm_stmts,
                            tail: Some(Box::new(Expr::UnitLit(sp))),
                            span: sp,
                        },
                        else_blk: Block {
                            stmts: Vec::new(),
                            tail: Some(Box::new(Expr::UnitLit(sp))),
                            span: sp,
                        },
                        span: sp,
                    },
                    span: sp,
                });
            }
        }
        let uses: Vec<String> = glue_uses
            .get(ename)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        synthesized_glues.push(Item::Fn(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            fast_math: false,
            is_drop_glue: true,
            is_priv: false,
            origin_module: None,
            name: glue_name.clone(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            params: vec![Param {
                mode: ParamMode::Read,
                name: "self".into(),
                ty: TypeExpr::Named(ename.clone()),
                span: sp,
            }],
            ret_ty: TypeExpr::Unit,
            uses,
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: Block {
                stmts: vec![Stmt::ExprStmt {
                    expr: Expr::Match {
                        scrutinee: Box::new(Expr::Var("self".into(), sp)),
                        arms,
                        span: sp,
                    },
                    span: sp,
                }],
                tail: None,
                span: sp,
            },
            span: sp,
        }));
    }

    let mut fn_take_params = BTreeMap::new();
    let mut impl_method_take_params = BTreeMap::new();
    let mut static_methods = BTreeSet::new();

    for item in &m.items {
        if let Item::Impl(im) = item {
            if im.type_params.is_empty() {
                for mf in &im.methods {
                    let has_self = mf.params.first().is_some_and(|p| p.name == "self");
                    if !has_self {
                        static_methods.insert((im.target_ty.clone(), mf.name.clone()));
                    }
                    let arg_params = if has_self {
                        &mf.params[1..]
                    } else {
                        &mf.params[..]
                    };
                    let takes: Vec<bool> = arg_params
                        .iter()
                        .map(|p| p.mode == ParamMode::Take)
                        .collect();
                    let receiver = has_self && mf.params[0].mode == ParamMode::Take;
                    if receiver || takes.iter().any(|&t| t) {
                        let key = (im.target_ty.clone(), mf.name.clone());
                        impl_method_take_params.insert(
                            key,
                            MethodTakes {
                                receiver,
                                args: takes,
                            },
                        );
                    }
                }
            }
        }
        if let Item::Fn(f) = item {
            let takes: Vec<bool> = f.params.iter().map(|p| p.mode == ParamMode::Take).collect();
            if takes.iter().any(|&t| t) {
                fn_take_params.insert(f.name.clone(), takes);
            }
        }
    }

    // The columns of a returned vector of structs belong to the caller, which takes them out of
    // the struct. It has no drop of its own.
    for item in &m.items {
        if let Item::Struct(sd) = item {
            if sd.name.starts_with("__SoaVec_") {
                let columns = sd.fields.iter().map(|f| f.name.clone()).collect();
                struct_owned_fields.insert(sd.name.clone(), columns);
            }
        }
    }

    let declared_types = DeclaredTypes::of(m);
    let callees = Callees::of(m, &declared_types);
    let calls_change = crate::opt::mono::loop_vectors::calls_change(m, &declared_types);
    drop_fn_names.extend(custom.iter().map(|name| elements::parts_fn("free", name)));
    let mut ip = InterprocInfo {
        custom,
        drop_fn_names,
        struct_owned_fields,
        enum_owned_fields,
        type_aliases,
        declared_types,
        user_drops: explicit_drops.into_keys().collect(),
        fn_take_params,
        impl_method_take_params,
        static_methods,
        fn_names: existing_fns,
        table_names,
        callees,
        copies_loop_vecs,
        calls_change,
        handles: Handles::default(),
    };

    let mut counts = Counts::default();
    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() && !f.name.starts_with("__ax_drop_glue_") => {
                insert_drops_in_fn(&mut ip, &mut counts, f);
            }
            Item::Test(t) => insert_drops(&mut ip, &mut counts, &mut t.body, &[]),
            Item::Impl(im) if im.type_params.is_empty() => {
                im.methods
                    .iter_mut()
                    .for_each(|f| insert_drops_in_fn(&mut ip, &mut counts, f));
            }
            _ => {}
        }
    }
    m.items.extend(synthesized_glues);
    elements::drop_elements(m, &mut ip);
    (counts.inserted, counts.moves_tracked)
}

fn insert_drops_in_fn(ip: &mut InterprocInfo, counts: &mut Counts, f: &mut FnDef) {
    if let Some(OwnedKind::Custom(_)) = ip.kind_from_type(&f.ret_ty) {
        f.body.split_owner_returns(true);
    }
    insert_drops(ip, counts, &mut f.body, &f.params);
}

/// The types of the variables of a function that can own something.
struct OwnerTypes<'a> {
    ip: &'a InterprocInfo,
    found: BTreeMap<String, TypeExpr>,
    /// All variables.
    all: Env,
}

impl ScopedWalk for OwnerTypes<'_> {
    fn types(&self) -> &DeclaredTypes {
        &self.ip.declared_types
    }

    // Let move analysis and drop flags see index replacement exactly like an explicit set.
    fn stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        self.walk_stmt(stmt, env);
        if let Stmt::Assign {
            target: LValue::Index { base, index, .. },
            value,
            span,
            op: AssignOp::Assign,
            ..
        } = stmt
        {
            if env
                .get(base)
                .and_then(Option::as_ref)
                .and_then(|ty| self.ip.owned_element(ty))
                .is_some()
            {
                let expr = Expr::MethodCall {
                    receiver: base.clone(),
                    method: "set".into(),
                    args: vec![
                        CallArg::read(index.as_ref().clone()),
                        CallArg::read(value.clone()),
                    ],
                    span: *span,
                };
                *stmt = Stmt::ExprStmt { expr, span: *span };
            }
        }
    }

    fn bind(&mut self, env: &mut Env, name: &str, ty: Option<TypeExpr>) {
        if let Some(ty) = &ty {
            if self.ip.kind_from_type(ty).is_some() {
                self.found.insert(name.to_string(), ty.clone());
            }
        }
        self.all.insert(name.to_string(), ty.clone());
        env.insert(name.to_string(), ty);
    }
}

// A closed scalar expression cannot create, move, or borrow a handle.
// Keep this a whitelist: calls, indexing and new expression forms need the full pass.
fn scalar_body(body: &Block, params: &[Param]) -> bool {
    fn scalar(ty: &TypeExpr) -> bool {
        matches!(
            ty,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::F64 | TypeExpr::Unit
        )
    }
    fn value(expr: &Expr) -> bool {
        match expr {
            Expr::Var(..)
            | Expr::IntLit(..)
            | Expr::BoolLit(..)
            | Expr::FloatLit(..)
            | Expr::UnitLit(_) => true,
            Expr::Unary { expr, .. } => value(expr),
            Expr::Binary { lhs, rhs, .. } => value(lhs) && value(rhs),
            _ => false,
        }
    }
    params.iter().all(|p| scalar(&p.ty))
        && body.stmts.iter().all(|stmt| match stmt {
            Stmt::Let {
                ty, value: expr, ..
            } => ty.as_ref().is_none_or(scalar) && value(expr),
            Stmt::Assign {
                target: LValue::Var(..),
                value: expr,
                ..
            } => value(expr),
            Stmt::Return { value: expr, .. } => expr.as_ref().is_none_or(value),
            _ => false,
        })
        && body.tail.as_deref().is_none_or(value)
}

#[test]
fn scalar_body_excludes_owned_inputs_and_nested_allocations() {
    let module = crate::parser::parse_module(
        "module m
    fn leaf(x:u64) -> u64 { let mut y = x; y = y *% 9; y ^ 3 }
    fn owned(take v:Vec<u64>) -> u64 { 0 }
    fn nested() -> u64 { let v = Vec<u64>.new(); v.len() }
    fn call(x:u64) -> u64 { leaf(x) +% 2 }",
    )
    .unwrap();
    let actual: Vec<_> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => Some(scalar_body(&f.body, &f.params)),
            _ => None,
        })
        .collect();
    assert_eq!(actual, [true, false, false, false]);
}

fn insert_drops(ip: &mut InterprocInfo, counts: &mut Counts, body: &mut Block, params: &[Param]) {
    let mut used: BTreeSet<String> = params.iter().map(|p| p.name.clone()).collect();
    alpha_rename_block(body, &mut used, &BTreeMap::new(), ip, &mut counts.names);
    // Even scalar locals can shadow one another, so rename before skipping cleanup.
    if scalar_body(body, params) {
        // Scalar tuple fields can still carry boundaries normally consumed by process_body.
        body.stmts.retain(|s| marker(s).is_none());
        return;
    }
    ip.handles = Handles::of(body);

    let scope: Env = (params.iter())
        .map(|p| (p.name.clone(), Some(p.ty.clone())))
        .collect();
    let mut owners = OwnerTypes {
        ip,
        found: BTreeMap::new(),
        all: scope.clone(),
    };
    owners.block(body, &scope);
    let (types, variables) = (owners.found, owners.all);
    ip.handles.types = types;
    ip.handles.variables = variables;
    let mut finder = Finder {
        ip,
        types: &BTreeMap::new(),
        found: Endings::default(),
    };
    finder.part(crate::opt::walk::Part::Block(body));
    let can_end = !finder.found.is_empty();
    ip.handles.can_end = can_end;

    let mut vars = Vars::default();
    let pass = &mut Pass { ip, counts, params };
    let mut owned = Vec::new();
    for p in params {
        vars.types.insert(p.name.clone(), p.ty.clone());
        if let Some(kind) = pass.ip.kind_from_type(&p.ty) {
            vars.kinds.insert(p.name.clone(), kind);
            if p.mode == ParamMode::Take {
                owned.push((p.name.clone(), p.span));
            } else {
                vars.borrowed.insert(p.name.clone());
            }
        }
    }
    process_body(pass, body, vars, owned);
}
