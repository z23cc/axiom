use crate::ast::*;
use crate::fmt;
use std::collections::{BTreeMap, BTreeSet};

/// Content-Addressed Semantic Graph (CSG)
/// Every symbol gets a deterministic semantic hash independent of whitespace/comments.
#[derive(Debug, Clone)]
pub struct SymbolNode {
    pub name: String,
    pub kind: String,
    pub hash: String,
    pub deps: Vec<String>,
    pub signature: String,
    pub full_canonical: String,
}

#[derive(Debug, Clone)]
pub struct SemanticGraph {
    pub module_name: String,
    pub nodes: BTreeMap<String, SymbolNode>,
}

#[derive(Debug, Clone)]
pub struct ContextSlice {
    pub target: String,
    pub target_hash: String,
    pub estimated_tokens: usize,
    pub budget_tokens: usize,
    pub included_symbols: Vec<(String, String, String)>, // (name, hash, role)
    pub slice_source: String,
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn semantic_hash(canonical: &str, dep_hashes: &[String]) -> String {
    let mut combined = String::from(canonical);
    for dh in dep_hashes {
        combined.push('|');
        combined.push_str(dh);
    }
    let h1 = fnv1a_64(combined.as_bytes());
    let h2 = fnv1a_64(
        combined
            .as_bytes()
            .iter()
            .rev()
            .copied()
            .collect::<Vec<_>>()
            .as_slice(),
    );
    format!("#{:08x}{:04x}", (h1 >> 32) as u32, (h2 & 0xffff) as u16)
}

impl SemanticGraph {
    pub fn build(m: &Module) -> Self {
        // First pass: collect raw canonical text and direct references
        let mut raw_nodes: BTreeMap<String, (String, String, String, BTreeSet<String>)> =
            BTreeMap::new();
        let all_names: BTreeSet<String> = m
            .items
            .iter()
            .map(|it| match it {
                Item::Struct(s) => s.name.clone(),
                Item::Table(t) => t.name.clone(),
                Item::Typestate(ts) => ts.name.clone(),
                Item::Effect(ef) => ef.name.clone(),
                Item::Fn(f) => f.name.clone(),
                Item::ExternFn(ef) => ef.name.clone(),
                Item::Test(t) => format!("test::{}", t.name),
                Item::TypeAlias(td) => td.name.clone(),
                Item::Trait(tr) => tr.name.clone(),
                Item::Impl(im) => format!("impl::{}", im.target_ty),
            })
            .collect();

        for item in &m.items {
            let mut deps = BTreeSet::new();
            match item {
                Item::Struct(s) => {
                    for f in &s.fields {
                        collect_type_deps(&f.ty, &all_names, &mut deps);
                    }
                    deps.remove(&s.name);
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(
                        s.name.clone(),
                        ("struct".into(), canon.clone(), canon, deps),
                    );
                }
                Item::Table(t) => {
                    for f in &t.fields {
                        collect_type_deps(&f.ty, &all_names, &mut deps);
                    }
                    deps.remove(&t.name);
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(t.name.clone(), ("table".into(), canon.clone(), canon, deps));
                }
                Item::Typestate(ts) => {
                    for v in &ts.variants {
                        for f in &v.fields {
                            collect_type_deps(&f.ty, &all_names, &mut deps);
                        }
                    }
                    deps.remove(&ts.name);
                    let canon = fmt::format_item(item);
                    let kind_str = if ts.is_linear { "typestate" } else { "enum" };
                    raw_nodes.insert(
                        ts.name.clone(),
                        (kind_str.into(), canon.clone(), canon, deps),
                    );
                }
                Item::Effect(ef) => {
                    for op in &ef.ops {
                        for p in &op.params {
                            collect_type_deps(&p.ty, &all_names, &mut deps);
                        }
                        collect_type_deps(&op.ret_ty, &all_names, &mut deps);
                    }
                    deps.remove(&ef.name);
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(
                        ef.name.clone(),
                        ("effect".into(), canon.clone(), canon, deps),
                    );
                }
                Item::Test(t) => {
                    collect_block_deps(&t.body, &all_names, &mut deps);
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(
                        format!("test::{}", t.name),
                        ("test".into(), canon.clone(), canon, deps),
                    );
                }
                Item::Fn(f) => {
                    for p in &f.params {
                        collect_type_deps(&p.ty, &all_names, &mut deps);
                    }
                    collect_type_deps(&f.ret_ty, &all_names, &mut deps);
                    for u in &f.uses {
                        if all_names.contains(u) {
                            deps.insert(u.clone());
                        }
                    }
                    for r in &f.requires {
                        collect_expr_deps(r, &all_names, &mut deps);
                    }
                    for e in &f.ensures {
                        collect_expr_deps(e, &all_names, &mut deps);
                    }
                    collect_block_deps(&f.body, &all_names, &mut deps);
                    deps.remove(&f.name);
                    let sig = fmt::format_fn_signature(f);
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(f.name.clone(), ("fn".into(), sig, canon, deps));
                }
                Item::ExternFn(ef) => {
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(
                        ef.name.clone(),
                        ("extern_fn".into(), canon.clone(), canon, deps),
                    );
                }
                Item::TypeAlias(td) => {
                    collect_type_deps(&td.base_ty, &all_names, &mut deps);
                    collect_expr_deps(&td.predicate, &all_names, &mut deps);
                    deps.remove(&td.name);
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(td.name.clone(), ("type".into(), canon.clone(), canon, deps));
                }
                Item::Trait(tr) => {
                    let canon = fmt::format_item(item);
                    raw_nodes.insert(
                        tr.name.clone(),
                        ("trait".into(), canon.clone(), canon, deps),
                    );
                }
                Item::Impl(im) => {
                    for mf in &im.methods {
                        collect_block_deps(&mf.body, &all_names, &mut deps);
                    }
                    let key = format!("impl::{}", im.target_ty);
                    let mut canon = fmt::format_item(item);
                    // The impls of a type are one symbol.
                    if let Some((_, _, others, other_deps)) = raw_nodes.remove(&key) {
                        canon = format!("{others}\n\n{canon}");
                        deps.extend(other_deps);
                    }
                    raw_nodes.insert(key, ("impl".into(), canon.clone(), canon, deps));
                }
            }
        }

        // Compute base hashes first, then incorporate dep hashes for Merkle-like content addressing
        let mut base_hashes: BTreeMap<String, String> = BTreeMap::new();
        for (name, (_, _, canon, _)) in &raw_nodes {
            base_hashes.insert(name.clone(), semantic_hash(canon, &[]));
        }

        let mut nodes = BTreeMap::new();
        for (name, (kind, sig, canon, deps)) in raw_nodes {
            let dep_vec: Vec<String> = deps.into_iter().collect();
            let dep_hashes: Vec<String> = dep_vec
                .iter()
                .filter_map(|d| base_hashes.get(d).cloned())
                .collect();
            let hash = semantic_hash(&canon, &dep_hashes);
            nodes.insert(
                name.clone(),
                SymbolNode {
                    name,
                    kind,
                    hash,
                    deps: dep_vec,
                    signature: sig,
                    full_canonical: canon,
                },
            );
        }

        SemanticGraph {
            module_name: m.name.clone(),
            nodes,
        }
    }

    /// Minimal context slice for an AI agent targeting a specific function/symbol.
    /// Includes full target + transitive type/table/typestate defs + ONLY signatures/contracts of callees!
    pub fn slice(&self, target: &str, budget_tokens: usize) -> Option<ContextSlice> {
        let root = self.nodes.get(target)?;
        let mut visited = BTreeSet::new();
        let mut stack = root.deps.clone();
        let mut included = Vec::new();
        let mut buf = format!("module {}\n\n", self.module_name);

        // Always include dependencies first (types in full, callee functions as signature+contract only!)
        while let Some(dep_name) = stack.pop() {
            if !visited.insert(dep_name.clone()) || dep_name == target {
                continue;
            }
            if let Some(node) = self.nodes.get(&dep_name) {
                let snippet = if node.kind == "fn" {
                    format!("// {} {}\n{};\n\n", node.name, node.hash, node.signature)
                } else {
                    format!(
                        "// {} {}\n{}\n\n",
                        node.name, node.hash, node.full_canonical
                    )
                };
                let est = estimate_tokens(&buf)
                    + estimate_tokens(&snippet)
                    + estimate_tokens(&root.full_canonical);
                if est <= budget_tokens {
                    buf.push_str(&snippet);
                    let role = if node.kind == "fn" {
                        "callee_contract"
                    } else {
                        "type_definition"
                    };
                    included.push((node.name.clone(), node.hash.clone(), role.into()));
                    if node.kind != "fn" {
                        for sub in &node.deps {
                            stack.push(sub.clone());
                        }
                    }
                }
            }
        }

        buf.push_str(&format!(
            "// TARGET {} {}\n{}\n",
            root.name, root.hash, root.full_canonical
        ));
        included.push((root.name.clone(), root.hash.clone(), "target".into()));

        Some(ContextSlice {
            target: root.name.clone(),
            target_hash: root.hash.clone(),
            estimated_tokens: estimate_tokens(&buf),
            budget_tokens,
            included_symbols: included,
            slice_source: buf,
        })
    }
}

fn estimate_tokens(s: &str) -> usize {
    // Practical approximation: ~1 token per 3.5 chars
    (s.len() * 10).div_ceil(35)
}

fn collect_type_deps(ty: &TypeExpr, all: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match ty {
        TypeExpr::Named(n) | TypeExpr::Key(n) => {
            if all.contains(n) {
                out.insert(n.clone());
            }
        }
        TypeExpr::Typestate(ts, _) => {
            if all.contains(ts) {
                out.insert(ts.clone());
            }
        }
        TypeExpr::Union(items) => {
            for t in items {
                collect_type_deps(t, all, out);
            }
        }
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            collect_type_deps(inner, all, out);
        }
        _ => {}
    }
}

fn collect_block_deps(b: &Block, all: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    for stmt in &b.stmts {
        match stmt {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    collect_type_deps(t, all, out);
                }
                collect_expr_deps(value, all, out);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { table, key, .. } = target {
                    if all.contains(table) {
                        out.insert(table.clone());
                    }
                    collect_expr_deps(key, all, out);
                }
                collect_expr_deps(value, all, out);
            }
            Stmt::Return { value: Some(v), .. } => collect_expr_deps(v, all, out),
            Stmt::Return { value: None, .. } => {}
            Stmt::Fail {
                message: Some(m), ..
            } => collect_expr_deps(m, all, out),
            Stmt::Fail { message: None, .. } => {}
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_expr_deps(cond, all, out);
                collect_block_deps(then_blk, all, out);
                if let Some(eb) = else_blk {
                    collect_block_deps(eb, all, out);
                }
            }
            Stmt::While {
                cond,
                invariants,
                body,
                ..
            } => {
                collect_expr_deps(cond, all, out);
                for inv in invariants {
                    collect_expr_deps(inv, all, out);
                }
                collect_block_deps(body, all, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_expr_deps(start, all, out);
                collect_expr_deps(end, all, out);
                collect_block_deps(body, all, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_expr_deps(iter, all, out);
                collect_block_deps(body, all, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_block_deps(body, all, out)
            }
            Stmt::ExprStmt { expr, .. } => collect_expr_deps(expr, all, out),
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    if let Some(tail) = &b.tail {
        collect_expr_deps(tail, all, out);
    }
}

fn collect_expr_deps(e: &Expr, all: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match e {
        Expr::Old(x, _)
        | Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_expr_deps(x, all, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_deps(lhs, all, out);
            collect_expr_deps(rhs, all, out);
        }
        Expr::TableIndex { table, key, .. } => {
            if all.contains(table) {
                out.insert(table.clone());
            }
            collect_expr_deps(key, all, out);
        }
        Expr::StructLit { name, fields, .. } => {
            if all.contains(name) {
                out.insert(name.clone());
            }
            for (_, v) in fields {
                collect_expr_deps(v, all, out);
            }
        }
        Expr::VariantLit {
            typestate, fields, ..
        } => {
            if all.contains(typestate) {
                out.insert(typestate.clone());
            }
            for (_, v) in fields {
                collect_expr_deps(v, all, out);
            }
        }
        Expr::Call { callee, args, .. } => {
            if all.contains(callee) {
                out.insert(callee.clone());
            }
            for a in args {
                collect_expr_deps(&a.expr, all, out);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            if all.contains(receiver) {
                out.insert(receiver.clone());
            }
            for a in args {
                collect_expr_deps(&a.expr, all, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_expr_deps(receiver, all, out);
            for a in args {
                collect_expr_deps(&a.expr, all, out);
            }
        }
        Expr::TierRpc { body, .. } => collect_block_deps(body, all, out),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_deps(scrutinee, all, out);
            for arm in arms {
                if let Pattern::Variant { typestate, .. } = &arm.pattern {
                    if all.contains(typestate) {
                        out.insert(typestate.clone());
                    }
                }
                collect_expr_deps(&arm.body, all, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_deps(cond, all, out);
            collect_block_deps(then_blk, all, out);
            collect_block_deps(else_blk, all, out);
        }
        _ => {}
    }
}
