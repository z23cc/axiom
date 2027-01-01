//! Turns closures, callbacks and effect handlers into functions where the engines that make code
//! can do it, so that the drop pass gives owners to what is made in them. The interpreter also has
//! values for closures, and runs the rest with those.

use crate::ast::*;
use crate::opt::mono::REFUSED_CALL;
use crate::opt::walk::each_expr;
use std::collections::BTreeSet;

/// The list that has the item, and its name.
type Id = (List, String);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum List {
    Fns,
    Tests,
    /// The methods of the nth `impl`.
    Impl(usize),
}

pub(super) fn lower_closures(m: &mut Module) {
    let mut before = m.items.clone();
    let mut known = BTreeSet::new();
    each_body(&mut before, &mut |id, _| {
        known.insert(id);
    });
    crate::opt::mono::lower_closures(m, &mut Default::default());

    let mut ops = Vec::new();
    for item in &m.items {
        if let Item::Effect(effect) = item {
            let op = |op: &EffectOpDef| (effect.name.clone(), op.name.clone());
            ops.extend(effect.ops.iter().map(op));
        }
    }
    // A copy with a call that was refused is no use, and nor is what calls it.
    let mut refused = BTreeSet::new();
    let mut bad_copies = BTreeSet::new();
    loop {
        let count = refused.len();
        each_body(&mut m.items, &mut |id, body| {
            if !refused.contains(&id) && calls_refused(body, &bad_copies, &ops) {
                if !known.contains(&id) {
                    bad_copies.insert(id.1.clone());
                }
                refused.insert(id);
            }
        });
        if refused.len() == count {
            break;
        }
    }

    // A contract or a tool can call by name what now has only copies.
    let mut kept = BTreeSet::new();
    each_body(&mut m.items, &mut |id, _| {
        if !refused.contains(&id) {
            kept.insert(id);
        }
    });
    let keep = |items: &mut Vec<Item>, is_kept: &dyn Fn(&Id) -> bool| {
        let mut impls = 0;
        items.retain_mut(|item| match item {
            Item::Fn(f) => is_kept(&(List::Fns, f.name.clone())),
            Item::Test(t) => is_kept(&(List::Tests, t.name.clone())),
            Item::Impl(im) => {
                let list = List::Impl(impls);
                impls += 1;
                im.methods.retain(|f| is_kept(&(list, f.name.clone())));
                true
            }
            _ => true,
        });
    };
    keep(&mut m.items, &|id| kept.contains(id));
    keep(&mut before, &|id| !kept.contains(id));
    let mut impls = Vec::new();
    for item in before {
        match item {
            Item::Fn(_) | Item::Test(_) => m.items.push(item),
            Item::Impl(im) => impls.push(im.methods),
            _ => {}
        }
    }
    let lowered = m.items.iter_mut().filter_map(|item| match item {
        Item::Impl(im) => Some(&mut im.methods),
        _ => None,
    });
    for (methods, back) in lowered.zip(impls) {
        methods.extend(back);
    }
}

fn each_body(items: &mut [Item], visit: &mut dyn FnMut(Id, &mut Block)) {
    let mut impls = 0;
    for item in items {
        match item {
            Item::Fn(f) => visit((List::Fns, f.name.clone()), &mut f.body),
            Item::Test(t) => visit((List::Tests, t.name.clone()), &mut t.body),
            Item::Impl(im) => {
                for f in &mut im.methods {
                    visit((List::Impl(impls), f.name.clone()), &mut f.body);
                }
                impls += 1;
            }
            _ => {}
        }
    }
}

/// Whether `body` calls one of `bad_copies`, what the pass refused, or an operation of an effect:
/// the pass leaves that where no handler is around the closure, only around its calls.
fn calls_refused(
    body: &mut Block,
    bad_copies: &BTreeSet<String>,
    ops: &[(String, String)],
) -> bool {
    let mut found = false;
    each_expr(body, &mut |e| {
        if let Expr::MethodCall {
            receiver, method, ..
        } = e
        {
            found |= ops.iter().any(|(e, op)| e == receiver && op == method);
        }
        if let Expr::Call { callee: name, .. }
        | Expr::MethodCall { method: name, .. }
        | Expr::MethodCallExpr { method: name, .. } = e
        {
            found |= name.starts_with(REFUSED_CALL) || bad_copies.contains(name);
        }
        !found
    });
    found
}
