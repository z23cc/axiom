//! A `pure module` declares no effects. The signatures of its functions tell what they do, as
//! everywhere, so nothing in it can have one.
use super::*;

fn violation(name: &str, span: Span, what: &str) -> Diagnostic {
    Diagnostic {
        code: "PURE_EFFECT_VIOLATION".into(),
        severity: "ERROR".into(),
        symbol: name.into(),
        line: span.line,
        col: span.col,
        message: format!("a pure module cannot have {what}"),
        suggestions: vec![
            "do this in another module and pass the result to this one as a value".into(),
        ],
        quick_fix: None,
        auto_patches: vec![],
    }
}

pub(super) fn check_declarations(m: &Module, diagnostics: &mut Vec<Diagnostic>) {
    let is_pure =
        |origin: &Option<String>| (m.pure_modules).contains(origin.as_ref().unwrap_or(&m.name));
    let mut check = |name: &str, uses: &[String], span: Span| {
        if !uses.is_empty() {
            let what = format!(
                "effects, but '{name}' declares `uses {{ {} }}`",
                uses.join(", ")
            );
            diagnostics.push(violation(name, span, &what));
        }
    };
    for item in &m.items {
        match item {
            Item::Fn(f) if is_pure(&f.origin_module) => check(&f.name, &f.uses, f.span),
            Item::Impl(im) => {
                for f in im.methods.iter().filter(|f| is_pure(&f.origin_module)) {
                    check(&format!("{}.{}", im.target_ty, f.name), &f.uses, f.span);
                }
            }
            _ => {}
        }
    }
    for item in &m.items {
        match item {
            Item::ExternFn(f) if is_pure(&f.origin_module) => {
                let what = format!("external functions, but declares '{}'", f.name);
                diagnostics.push(violation(&f.name, f.span, &what));
            }
            _ => {}
        }
    }
}
