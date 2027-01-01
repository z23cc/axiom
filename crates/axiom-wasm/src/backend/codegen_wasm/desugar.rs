//! SSA lowering would compile the body of a tier block into the module.

use crate::ast::*;
use crate::opt::mono::REFUSED_CALL;
use crate::opt::walk::each_expr;

/// Puts a call that stops the build in the place of each tier block, but it stops the build only if
/// the function that has it is compiled.
pub(super) fn desugar(m: &mut Module) {
    for item in &mut m.items {
        match item {
            Item::Fn(f) => each_expr(&mut f.body, &mut refuse_tier),
            Item::Impl(im) => {
                let methods = im.methods.iter_mut();
                methods.for_each(|f| each_expr(&mut f.body, &mut refuse_tier));
            }
            _ => {}
        }
    }
}

/// Returns whether `e` can have other tier blocks in it.
fn refuse_tier(e: &mut Expr) -> bool {
    let Expr::TierRpc { tier, span, .. } = e else {
        return true;
    };
    let Span { line, col, .. } = *span;
    let tier = tier.as_str();
    *e = Expr::Call {
        callee: format!("{REFUSED_CALL}{line}:{col}: a `{tier}` block needs `axiom split`"),
        args: Vec::new(),
        span: *span,
    };
    false
}
