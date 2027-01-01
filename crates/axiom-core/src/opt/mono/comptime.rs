use super::*;
use crate::opt::walk::each_expr;
use crate::runtime::{Interpreter, Value};

const THUNK: &str = "$comptime";

/// Puts the value of each `comptime(e)` in its place. One that has no value here, because it stops
/// or gives a container, stays and runs with the program.
pub(super) fn eval_comptime_exprs(m: &mut Module, stats: &mut MonoStats) {
    let mut found = false;
    each_body(m, |body| {
        each_expr(body, &mut |e| {
            found |= matches!(e, Expr::Comptime { .. });
            !found
        });
    });
    if !found {
        return;
    }
    let mut program = m.clone();
    // Without this, `comptime(fib(30))` takes an exponential number of steps.
    for item in &mut program.items {
        if let Item::Fn(f) = item {
            f.memo |= f.uses.is_empty()
                && f.fails.is_empty()
                && f.type_params.is_empty()
                && matches!(f.params.as_slice(), [p] if p.mode == ParamMode::Read
                    && matches!(p.ty, TypeExpr::U64 | TypeExpr::I64));
        }
    }
    each_body(m, |body| {
        each_expr(body, &mut |e| {
            let Expr::Comptime { expr, span } = e else {
                return true;
            };
            let Some(value) = eval(&mut program, expr, *span) else {
                return true;
            };
            *e = value;
            stats.comptime_exprs_folded += 1;
            false
        });
    });
}

fn each_body(m: &mut Module, mut visit: impl FnMut(&mut Block)) {
    for item in &mut m.items {
        match item {
            Item::Fn(f) => visit(&mut f.body),
            Item::Test(t) => visit(&mut t.body),
            Item::Impl(im) => (im.methods.iter_mut()).for_each(|f| visit(&mut f.body)),
            _ => {}
        }
    }
}

fn eval(program: &mut Module, e: &Expr, span: Span) -> Option<Expr> {
    program.items.push(Item::Fn(FnDef {
        tier: Tier::Shared,
        reactive: false,
        memo: false,
        fast_math: false,
        is_drop_glue: false,
        is_priv: false,
        origin_module: None,
        name: THUNK.into(),
        type_params: Vec::new(),
        type_bounds: Vec::new(),
        effect_params: Vec::new(),
        params: Vec::new(),
        // The expression's type is not known here. `unit` converts nothing, so the value
        // comes back with its own type.
        ret_ty: TypeExpr::Unit,
        uses: Vec::new(),
        fails: Vec::new(),
        requires: Vec::new(),
        ensures_bind: None,
        ensures: Vec::new(),
        decreases: None,
        body: Block {
            stmts: Vec::new(),
            tail: Some(Box::new(e.clone())),
            span,
        },
        span,
    }));
    let value = Interpreter::new(program, 0xC0DE_0001).call_fn(THUNK, &mut []);
    program.items.pop();
    match value.ok()? {
        Value::U64(n) => Some(Expr::IntLit(n.into(), span)),
        Value::I64(n) => Some(Expr::i64_const(n, span)),
        Value::F64(x) => Some(Expr::FloatLit(x.to_bits(), span)),
        Value::Bool(b) => Some(Expr::BoolLit(b, span)),
        Value::Str(text) => {
            // The literals of native code end at their first NUL.
            let text = text.as_utf8().filter(|text| !text.contains('\0'));
            text.map(|text| Expr::StrLit(text.to_string(), span))
        }
        _ => None,
    }
}

// ============================================================================
// PART 0: ZERO-COST Z3 REFINEMENT TYPE LOWERING (AFTER Z3 PROOF!)
// ============================================================================

pub(super) fn lower_refinement_types(m: &mut Module, stats: &mut MonoStats) {
    let aliases = Aliases::of(m);
    if aliases.len() == 0 {
        return;
    }
    stats.refinement_types_lowered = aliases.len();
    map_module_types(m, &aliases);
}
