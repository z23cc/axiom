//! Inventory source sites before lowering to include untaken branches and unused functions.
use crate::ast::{Expr, Item, Span, Stmt};
use crate::smt::index::{Node, walk_block};
use crate::workspace::LoadedWorkspace;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::mem::{Discriminant, discriminant};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone)]
pub struct Coverage(Arc<Inventory>);

struct Inventory {
    modules: BTreeMap<String, usize>,
    files: Vec<File>,
}

#[derive(Default)]
struct File {
    path: PathBuf,
    sites: HashMap<Site, usize>,
    counts: Vec<(usize, AtomicU64)>,
}

// A statement, call and operand can all start at the same token.
#[derive(Hash, Eq, PartialEq)]
struct Site {
    line: usize,
    col: usize,
    expr: Option<Discriminant<Expr>>,
}

pub(super) fn statement_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Fail { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::ForRange { span, .. }
        | Stmt::ForIn { span, .. }
        | Stmt::ParFor { span, .. }
        | Stmt::Parallel { span, .. }
        | Stmt::Spawn { span, .. }
        | Stmt::Arena { span, .. }
        | Stmt::Break(span)
        | Stmt::Continue(span)
        | Stmt::ExprStmt { span, .. } => *span,
    }
}

impl Site {
    fn of(node: Node<'_>) -> Self {
        let (span, expr) = match node {
            Node::Stmt(stmt) => (statement_span(stmt), None),
            Node::Expr(e) => (e.span(), Some(discriminant(e))),
        };
        Self {
            line: span.line,
            col: span.col,
            expr,
        }
    }
}

impl Coverage {
    pub fn new(ws: &LoadedWorkspace) -> Self {
        let mut files = Vec::new();
        let mut modules = BTreeMap::new();
        for (name, (path, _, module)) in &ws.files {
            if path.starts_with("<stdlib>") {
                continue;
            }
            let mut file = File {
                path: path.clone(),
                ..File::default()
            };
            let mut register = |node: Node<'_>| {
                let site = Site::of(node);
                if site.line != 0 {
                    let line = site.line;
                    file.sites.entry(site).or_insert_with(|| {
                        file.counts.push((line, AtomicU64::new(0)));
                        file.counts.len() - 1
                    });
                }
            };
            for item in &module.items {
                match item {
                    Item::Fn(f) => walk_block(&f.body, &mut register),
                    Item::Test(t) => walk_block(&t.body, &mut register),
                    Item::Impl(im) => {
                        for method in &im.methods {
                            walk_block(&method.body, &mut register);
                        }
                    }
                    _ => {}
                }
            }
            modules.insert(name.clone(), files.len());
            files.push(file);
        }
        Self(Arc::new(Inventory { modules, files }))
    }

    pub(super) fn module(&self, name: &str) -> Option<usize> {
        self.0.modules.get(name).copied()
    }

    pub(super) fn hit(&self, module: usize, node: Node<'_>) {
        let file = &self.0.files[module];
        if let Some(&index) = file.sites.get(&Site::of(node)) {
            file.counts[index].1.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn lcov(&self) -> String {
        let mut report = String::new();
        for file in &self.0.files {
            if file.counts.is_empty() {
                continue;
            }
            // Adding all operands would report several hits for a single return.
            let mut lines = BTreeMap::new();
            for (line, count) in &file.counts {
                let hits = lines.entry(*line).or_insert(0);
                *hits = (*hits).max(count.load(Ordering::Relaxed));
            }
            writeln!(report, "SF:{}", file.path.display()).unwrap();
            for (line, count) in &lines {
                writeln!(report, "DA:{line},{count}").unwrap();
            }
            let hit = lines.values().filter(|&&n| n > 0).count();
            writeln!(report, "LF:{}\nLH:{hit}\nend_of_record", lines.len()).unwrap();
        }
        report
    }
}
