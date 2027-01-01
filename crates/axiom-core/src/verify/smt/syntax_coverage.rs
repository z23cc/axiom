//! Classify actual parser output. No token or source substring counts.
use super::index::{Node, walk, walk_block};
use crate::ast::*;
use crate::{fmt, parser::parse_module};
use std::collections::BTreeSet;

type Set = BTreeSet<&'static str>;

trait Syntax {
    fn label(&self) -> &'static str;
}

// Exhaustive matches make new variants a deliberate corpus decision.
macro_rules! inventory {
    ($($kind:ident: $($case:ident),+;)+) => {
        $(impl Syntax for $kind {
            fn label(&self) -> &'static str {
                match self {
                    $(Self::$case {..} => concat!(stringify!($kind), "::", stringify!($case)),)+
                }
            }
        })+
        fn inventory() -> Set {
            [$($(concat!(stringify!($kind), "::", stringify!($case)),)+)+].into()
        }
    }
}

inventory! {
    Item: Struct, Table, Typestate, Effect, Fn, ExternFn, Test, TypeAlias, Trait, Impl;
    TypeExpr: Fn, I64, U64, F64, Bool, Str, Unit, Named, Key, Typestate, Union, Secret, Tainted;
    ParamMode: Read, Mut, Take;
    AssignOp: Assign, AddAssign, SubAssign;
    LValue: Var, Field, TableField, Index;
    Stmt: Let, Assign, Return, Fail, If, While, ForRange, ForIn, ParFor, Parallel,
        Spawn, Arena, Break, Continue, ExprStmt;
    UnaryOp: Neg, Not;
    BinOp: Add, Sub, Mul, WrapAdd, WrapSub, WrapMul, Div, Mod, BitAnd, BitOr, BitXor,
        Shl, Shr, Eq, Ne, Lt, Le, Gt, Ge, And, Or;
    Pattern: Variant, Bind, Wildcard, Int, Range, Bool, Str, Tuple, Or;
    Expr: IntLit, FloatLit, BoolLit, StrLit, UnitLit, Var, Old, Hole, Unary, Binary,
        FieldAccess, TableIndex, StructLit, VariantLit, Call, MethodCall, MethodCallExpr,
        Declassify, Sanitize, TierRpc, Match, IfExpr, Handle, Closure, Comptime, Try,
        FormatStr, VecLit;
}

fn pattern(p: &Pattern, seen: &mut Set) {
    seen.insert(p.label());
    if let Pattern::Tuple(parts) | Pattern::Or(parts) = p {
        for part in parts {
            pattern(part, seen);
        }
    }
}

fn record(node: Node<'_>, seen: &mut Set) {
    match node {
        Node::Stmt(s) => {
            seen.insert(s.label());
            if let Stmt::Assign { target, op, .. } = s {
                seen.insert(target.label());
                seen.insert(op.label());
            }
            if let Stmt::Let { ty: Some(t), .. } = s {
                seen.insert(t.label());
            }
        }
        Node::Expr(e) => {
            seen.insert(e.label());
            match e {
                Expr::Binary { op, .. } => {
                    seen.insert(op.label());
                }
                Expr::Unary { op, .. } => {
                    seen.insert(op.label());
                }
                Expr::Match { arms, .. } => {
                    for arm in arms {
                        pattern(&arm.pattern, seen);
                    }
                }
                _ => {}
            }
        }
    }
}

fn observe(module: &Module, seen: &mut Set) {
    for item in &module.items {
        seen.insert(item.label());
        match item {
            Item::Fn(f) => {
                seen.insert(f.ret_ty.label());
                for p in &f.params {
                    seen.insert(p.mode.label());
                    seen.insert(p.ty.label());
                }
                for e in f.requires.iter().chain(&f.ensures).chain(&f.decreases) {
                    walk(e, &mut |node| record(node, seen));
                }
                walk_block(&f.body, &mut |node| record(node, seen));
            }
            Item::Test(t) => walk_block(&t.body, &mut |node| record(node, seen)),
            _ => {}
        }
    }
}

#[test]
fn syntax_inventory() {
    let mut seen = Set::new();
    let mut repeated = Set::new();
    let mut sources = BTreeSet::new();
    for data in [
        include_str!("../../../../../bench/syntax/frontend.json"),
        include_str!("../../../../../bench/syntax/contracts.json"),
        include_str!("../../../../../bench/syntax/execution.json"),
    ] {
        let rows: Vec<serde_json::Value> = serde_json::from_str(data).unwrap();
        for row in rows {
            if row.get("reject").is_some() {
                continue;
            }
            let src = row["source"].as_str().unwrap();
            let module = parse_module(src).unwrap();
            let mut labels = Set::new();
            observe(&module, &mut labels);
            if std::env::var_os("AXIOM_SYNTAX_REPORT").is_some() {
                println!(
                    "{}",
                    serde_json::json!({"case":row["name"], "nodes":labels})
                );
            }
            assert!(
                sources.insert(src.to_owned()),
                "duplicate source {}",
                row["name"]
            );
            repeated.extend(seen.intersection(&labels).copied());
            seen.extend(labels);
            let text = fmt::format_source(src).unwrap();
            assert!(
                fmt::same_program(&module, &parse_module(&text).unwrap()),
                "{}",
                row["name"]
            );
            assert_eq!(fmt::format_source(&text).unwrap(), text, "{}", row["name"]);
        }
    }
    let n = sources.len();
    let all = inventory();
    println!(
        "programs {n}, observed {}/{}, missing {:?}",
        seen.len(),
        all.len(),
        all.difference(&seen).collect::<Vec<_>>()
    );
    assert_eq!(n, 197);
    assert_eq!(seen, all, "add a parsed fixture for each missing variant");
    let singletons: Vec<_> = all.difference(&repeated).collect();
    assert!(
        singletons.is_empty(),
        "add another input for {singletons:?}"
    );
}
