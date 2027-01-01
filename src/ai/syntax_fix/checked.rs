//! What a new spelling with another syntax tree has to keep.

use crate::ast::*;
use crate::opt::walk::{each_enum, each_expr};
use crate::verify::check::check_and_link;

/// What the checker finds in a program, without the places.
#[derive(Debug, PartialEq)]
pub(super) struct Facts {
    diagnostics: Vec<[String; 4]>,
    /// The type of each `Option` and `Result` that the program makes or matches, in order. Without
    /// an error, `Some(0)` could be another one than `new Option<i64>.Some { value: 0 }`.
    enums: Vec<String>,
}

impl Facts {
    pub fn of(m: &Module) -> Self {
        let (found, linked) = check_and_link(m);
        let diagnostics = found.diagnostics.into_iter();
        let mut diagnostics: Vec<_> = diagnostics
            .map(|d| [d.code, d.severity, d.symbol, d.message])
            .collect();
        diagnostics.sort();
        let mut enums = Vec::new();
        // The library is behind the items of the program.
        for item in linked.items.iter().take(m.items.len()) {
            match item.clone() {
                Item::Fn(mut f) => in_function(&mut f, &mut enums),
                Item::Impl(im) => {
                    for mut f in im.methods {
                        in_function(&mut f, &mut enums);
                    }
                }
                Item::Test(mut t) => in_block(&mut t.body, &mut enums),
                _ => {}
            }
        }
        Self { diagnostics, enums }
    }
}

fn in_function(f: &mut FnDef, out: &mut Vec<String>) {
    for e in f.requires.iter().chain(&f.ensures) {
        let mut block = Block {
            stmts: Vec::new(),
            tail: Some(Box::new(e.clone())),
            span: e.span(),
        };
        in_block(&mut block, out);
    }
    in_block(&mut f.body, out);
}

fn in_block(b: &mut Block, out: &mut Vec<String>) {
    let mut add = |name: &str| {
        if name.starts_with("Option") || name.starts_with("Result") {
            out.push(name.replace(' ', ""));
        }
    };
    each_expr(b, &mut |e| {
        match e {
            Expr::VariantLit { typestate, .. } => add(typestate),
            Expr::Match { arms, .. } => {
                for arm in arms {
                    each_enum(&mut arm.pattern, &mut |name| add(name));
                }
            }
            _ => {}
        }
        true
    });
}
