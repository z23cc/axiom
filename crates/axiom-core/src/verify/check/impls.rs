use super::*;
use crate::opt::generic_types::{Aliases, parse_generic_inst_str};

/// A trait or a method that an impl gives to a type.
struct Given<'m> {
    im: &'m ImplDef,
    span: Span,
    /// `None` if it is from an `impl<..>`, which is for every type with this base.
    only_for: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Name<'m> {
    Trait(&'m str),
    Method(&'m str),
}

/// The impls that give a type a trait or a method that it already has. A call could reach only
/// one of the two.
pub(super) fn duplicate_impls(m: &Module) -> Vec<Diagnostic> {
    if !m.items.iter().any(|item| matches!(item, Item::Impl(_))) {
        return Vec::new();
    }
    let aliases = Aliases::of(m);
    let mut variants = BTreeSet::new();
    for item in &m.items {
        if let Item::Typestate(def) = item {
            for variant in &def.variants {
                variants.insert((def.name.as_str(), variant.name.as_str()));
            }
        }
    }
    let mut known: BTreeMap<(String, usize, Name), Vec<Given>> = BTreeMap::new();
    let mut found = Vec::new();
    let impls = m.items.iter().filter_map(|item| match item {
        Item::Impl(im) => Some(im),
        _ => None,
    });
    // An error in the source of a library would not help.
    let (of_library, own): (Vec<_>, Vec<_>) = impls.partition(|im| {
        let modules = im.methods.iter().filter_map(|f| f.origin_module.as_ref());
        modules.into_iter().any(|name| name.starts_with("<stdlib>"))
    });
    for im in of_library.into_iter().chain(own) {
        let mut target = im.target_ty.clone();
        // An impl of an alias is not one of the type behind it.
        if im.type_params.is_empty() && aliases.target(&target).is_none() {
            target = aliases.expand(&TypeExpr::Named(target)).display();
        }
        let (base, args) = parse_generic_inst_str(&target).unwrap_or((target.clone(), Vec::new()));
        let only_for = im.type_params.is_empty().then_some(target);
        let mut is_new = |name, span: Span| {
            if let Name::Method(method) = name {
                let conflict = if variants.contains(&(base.as_str(), method)) {
                    Some("an enum variant")
                } else if builtin_method(&base, only_for.as_deref(), method) {
                    Some("a built-in method")
                } else {
                    None
                };
                if let Some(kind) = conflict {
                    let target = &im.target_ty;
                    found.push(Diagnostic {
                        code: "DUPLICATE_METHOD".into(),
                        severity: "ERROR".into(),
                        symbol: target.clone(),
                        line: span.line,
                        col: span.col,
                        message: format!(
                            "method '{method}' conflicts with {kind} of type '{target}'"
                        ),
                        suggestions: vec!["remove or rename the method".into()],
                        quick_fix: None,
                        auto_patches: Vec::new(),
                    });
                    return false;
                }
            }
            let others = known.entry((base.clone(), args.len(), name)).or_default();
            let overlaps = |other: &&Given| match (&other.only_for, &only_for) {
                (Some(other), Some(this)) => other == this,
                _ => true,
            };
            let given = Given {
                im,
                span,
                only_for: only_for.clone(),
            };
            if let Some(first) = others.iter().find(overlaps) {
                found.push(duplicate(name, first, &given));
                return false;
            }
            others.push(given);
            true
        };
        if im.trait_name.is_empty() || is_new(Name::Trait(&im.trait_name), im.span) {
            for f in &im.methods {
                // reserve_builtin_module already rejects every associated function here.
                if builtins::is_module(&im.target_ty)
                    && f.params.first().is_none_or(|p| p.name != "self")
                {
                    continue;
                }
                is_new(Name::Method(&f.name), f.span);
            }
        }
    }
    found
}

fn builtin_method(base: &str, only_for: Option<&str>, method: &str) -> bool {
    if let Some(target) = only_for {
        return builtins::lookup(target, method, false).is_some()
            || builtins::lookup(target, method, true).is_some();
    }
    // A blanket impl also covers specialized receivers such as Vec<f64>.
    builtins::OPS.iter().any(|op| {
        op.name == method
            && op.owner.split('<').next() == Some(base)
            && builtins::lookup(op.owner, method, op.module).is_some()
    })
}

fn duplicate(name: Name, first: &Given, second: &Given) -> Diagnostic {
    let (code, what) = match name {
        Name::Trait("Drop") => ("INVALID_DROP_IMPL", "trait 'Drop' is implemented".into()),
        Name::Trait(name) => ("DUPLICATE_IMPL", format!("trait '{name}' is implemented")),
        Name::Method(name) => ("DUPLICATE_METHOD", format!("method '{name}' is defined")),
    };
    let target = &second.im.target_ty;
    let mut message = format!(
        "{what} twice for type '{target}': the first one is on line {}",
        first.span.line
    );
    let module = |given: &Given| given.im.methods.first()?.origin_module.clone();
    if let Some(other) = module(first).filter(|other| module(second).as_ref() != Some(other)) {
        message = format!("{message} of module '{other}'");
    }
    if first.im.target_ty != *target {
        message = format!("{message}, for '{}'", first.im.target_ty);
    }
    let mut suggestions = vec!["remove or rename one of the two".to_string()];
    if let Some(Given { im, .. }) = [first, second].iter().find(|g| g.only_for.is_none()) {
        let base = im.target_ty.split('<').next().unwrap_or_default();
        suggestions.push(format!(
            "`impl<{}> {}` is for every `{base}<..>`",
            im.type_params.join(", "),
            im.target_ty
        ));
    }
    Diagnostic {
        code: code.into(),
        severity: "ERROR".into(),
        symbol: target.clone(),
        line: second.span.line,
        col: second.span.col,
        message,
        suggestions,
        quick_fix: None,
        auto_patches: Vec::new(),
    }
}
