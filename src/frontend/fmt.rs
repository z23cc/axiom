use crate::ast::*;
use crate::frontend::namespaces::VisibilityRule;

mod text;

pub use text::{comments, format_source, same_program};
pub(crate) use text::{made_up_number, rename_expr, same_meaning};

pub fn format_module(m: &Module) -> String {
    let mut out = format!("{}\n", module_line(m));
    if !m.imports.is_empty() {
        out.push('\n');
        for imp in &m.imports {
            out.push_str(&format!("import {};\n", imp));
        }
    }
    for item in &m.items {
        out.push('\n');
        out.push_str(&with_visibility(m, item, format_item(item)));
        out.push('\n');
    }
    out
}

/// The first line of `m`.
pub(crate) fn module_line(m: &Module) -> String {
    let pure = m.pure_modules.contains(&m.name);
    format!("{}module {}", if pure { "pure " } else { "" }, m.name)
}

/// The name that `item` declares.
pub(crate) fn item_name(item: &Item) -> Option<&str> {
    match item {
        Item::Fn(f) => Some(&f.name),
        Item::Struct(s) => Some(&s.name),
        Item::Table(t) => Some(&t.name),
        Item::Typestate(ts) => Some(&ts.name),
        Item::Effect(e) => Some(&e.name),
        Item::ExternFn(ef) => Some(&ef.name),
        Item::TypeAlias(ta) => Some(&ta.name),
        Item::Trait(tr) => Some(&tr.name),
        Item::Test(_) | Item::Impl(_) => None,
    }
}

pub(crate) fn visibility(m: &Module, item: &Item) -> &'static str {
    match item_name(item) {
        Some(name) if m.public_symbols.contains(name) => "pub ",
        Some(name) if m.private_symbols.contains(name) => match VisibilityRule::CURRENT {
            VisibilityRule::Mixed => "priv ",
            VisibilityRule::PrivateByDefault => "",
        },
        _ => "",
    }
}

/// An item of `m` as a program writes it, without the bodies of functions and tests.
pub(crate) fn outline(m: &Module, item: &Item) -> String {
    let text = match item {
        Item::Fn(f) => format_fn_signature(f),
        Item::Impl(im) => format_impl(im, |_| false),
        Item::Test(test) => format!("test {}", quote(&test.name)),
        _ => format_item(item),
    };
    with_visibility(m, item, text)
}

fn with_visibility(m: &Module, item: &Item, mut text: String) -> String {
    let start = if text.starts_with("#[repr(") {
        text.find('\n').unwrap() + 1
    } else {
        0
    };
    text.insert_str(start, visibility(m, item));
    text
}

pub fn format_item(item: &Item) -> String {
    match item {
        Item::Struct(s) => format_struct(s),
        Item::Table(t) => format_table(t),
        Item::Typestate(ts) => format_typestate(ts),
        Item::Effect(ef) => format_effect(ef),
        Item::Fn(f) => format_fn(f, None, 0, true),
        Item::ExternFn(ef) => format_extern_fn(ef),
        Item::Test(TestDef {
            name,
            origin_module: _,
            body,
            span: _,
        }) => format!("test {} {}", quote(name), format_block(body, 0)),
        Item::TypeAlias(RefinementTypeDef {
            name,
            base_ty,
            predicate,
            span: _,
        }) => format!(
            "type {} = {} where {};",
            name,
            type_source(base_ty),
            format_expr(predicate)
        ),
        Item::Trait(tr) => format_trait(tr),
        Item::Impl(im) => format_impl(im, |_| true),
    }
}

pub fn format_fn_signature(f: &FnDef) -> String {
    format_fn(f, None, 0, false)
}

/// The type as a program writes it.
pub(crate) fn type_source(ty: &TypeExpr) -> String {
    let grouped = |ty: &TypeExpr| match ty {
        TypeExpr::Union(_) | TypeExpr::Fn { .. } => format!("({})", type_source(ty)),
        _ => type_source(ty),
    };
    match ty {
        TypeExpr::Union(alts) => alts.iter().map(grouped).collect::<Vec<_>>().join(" | "),
        TypeExpr::Fn { params, ret, uses } => {
            let params: Vec<_> = params.iter().map(type_source).collect();
            let params = params.join(", ");
            let ret = match &**ret {
                TypeExpr::Unit => String::new(),
                ret => format!(" -> {}", grouped(ret)),
            };
            format!("fn({params}){ret}{}", display_uses(uses))
        }
        TypeExpr::Secret(owner, inner) => format!("Secret<{}, {}>", owner, type_source(inner)),
        TypeExpr::Tainted(inner) => format!("Tainted<{}>", type_source(inner)),
        TypeExpr::Named(name) if name == "Vec" => "Vec<u64>".into(),
        TypeExpr::Named(name) if name == "Map" => "Map<u64, u64>".into(),
        TypeExpr::Named(name) => tuple_source(name).unwrap_or_else(|| generic_source(name)),
        TypeExpr::Typestate(..) => generic_source(&ty.display()),
        TypeExpr::I64
        | TypeExpr::U64
        | TypeExpr::F64
        | TypeExpr::Bool
        | TypeExpr::Str
        | TypeExpr::Unit
        | TypeExpr::Key(_) => ty.display(),
    }
}

// Generic arguments are stored as internal type text, where Vec means Vec<u64>, Map means
// Map<u64, u64> and a tuple has a name. Only expand arguments here: Vec and Map themselves can be
// a method namespace.
pub(crate) fn generic_source(name: &str) -> String {
    let Some((base, args)) = name.strip_suffix('>').and_then(|s| s.split_once('<')) else {
        return name.into();
    };
    if !["Vec", "Map", "Tuple"].iter().any(|t| args.contains(t)) {
        return name.into();
    }
    format!("{base}<{}>", argument_sources(args).join(","))
}

fn argument_sources(args: &str) -> Vec<String> {
    let args = split_top_level(args, ',').into_iter();
    args.map(|arg| type_source(&TypeExpr::parse(arg))).collect()
}

/// `(A, B)` for the name `Tuple2<A,B>`.
fn tuple_source(name: &str) -> Option<String> {
    let (base, args) = name.strip_suffix('>')?.split_once('<')?;
    let args = argument_sources(args);
    let is_tuple = (2..=4).contains(&args.len()) && base == format!("Tuple{}", args.len());
    is_tuple.then(|| format!("({})", args.join(", ")))
}

/// The result type after `)`, which a function without a result leaves out.
fn return_source(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Unit => String::new(),
        ty => format!(" -> {}", type_source(ty)),
    }
}

/// The name of a type where the parser does not go on after a `|`.
fn single_type_source(name: &str) -> String {
    let name = type_source(&TypeExpr::parse(name));
    let mut depth = 0usize;
    let mut before = ' ';
    let union = name.chars().any(|ch| {
        match ch {
            '(' | '<' => depth += 1,
            '>' if before == '-' => {}
            ')' | '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
        before = ch;
        ch == '|' && depth == 0
    });
    if union { format!("({name})") } else { name }
}

fn format_type_params(params: &[String]) -> String {
    if params.is_empty() {
        String::new()
    } else {
        format!("<{}>", params.join(", "))
    }
}

/// `this` is the type that `self` has when it is written without one.
fn format_params(params: &[Param], this: Option<&str>) -> String {
    let texts: Vec<String> = params
        .iter()
        .map(
            |Param {
                 mode,
                 name,
                 ty,
                 span: _,
             }| {
                if name == "self"
                    && matches!((ty, this), (TypeExpr::Named(n), Some(this)) if n == this)
                {
                    format!("{}self", mode.prefix())
                } else {
                    format!("{}{}: {}", mode.prefix(), name, type_source(ty))
                }
            },
        )
        .collect();
    texts.join(", ")
}

/// A column or a field of a variant.
fn format_field(f: &FieldDef) -> String {
    let FieldDef {
        name,
        ty,
        is_priv,
        span: _,
    } = f;
    let vis = if *is_priv { "priv " } else { "" };
    format!("{vis}{name}: {}", type_source(ty))
}

fn format_extern_fn(ef: &ExternFnDef) -> String {
    let ExternFnDef {
        name,
        params,
        ret_ty,
        uses,
        link_name,
        trusted_stdlib: _,
        is_priv: _,
        origin_module: _,
        c_signature: _,
        span: _,
    } = ef;
    let uses = uses
        .as_ref()
        .map(|effects| format!(" uses {{ {} }}", effects.join(", ")))
        .unwrap_or_default();
    let symbol = if link_name == name {
        String::new()
    } else {
        format!(" = {link_name}")
    };
    format!(
        "extern fn {}({}){}{}{};",
        name,
        format_params(params, None),
        return_source(ret_ty),
        uses,
        symbol
    )
}

fn format_trait(tr: &TraitDef) -> String {
    let TraitDef {
        name,
        methods,
        span: _,
    } = tr;
    let mut out = format!("trait {name} {{\n");
    for TraitMethodSig {
        name,
        params,
        ret_ty,
        uses,
        span: _,
    } in methods
    {
        out.push_str(&format!(
            "    fn {}({}){}{};\n",
            name,
            format_params(params, Some("Self")),
            return_source(ret_ty),
            display_uses(uses)
        ));
    }
    out.push('}');
    out
}

pub(crate) fn format_impl(im: &ImplDef, expand: impl Fn(&FnDef) -> bool) -> String {
    let ImplDef {
        type_params,
        trait_name,
        target_ty,
        methods,
        span: _,
    } = im;
    let target = single_type_source(target_ty);
    let of_trait = if trait_name.is_empty() {
        String::new()
    } else {
        format!("{} for ", single_type_source(trait_name))
    };
    let mut out = format!(
        "impl{} {of_trait}{target} {{\n",
        format_type_params(type_params)
    );
    for f in methods {
        let vis = match trait_name.is_empty() {
            true => VisibilityRule::of_member(f.is_priv),
            false if f.is_priv => "priv ",
            false => "",
        };
        let include_bodies = expand(f);
        let end = if include_bodies { "" } else { ";" };
        out.push_str(&format!(
            "    {vis}{}{end}\n",
            format_fn(f, Some(target_ty), 1, include_bodies)
        ));
    }
    out.push('}');
    out
}

fn format_struct(s: &StructDef) -> String {
    let StructDef {
        repr,
        name,
        type_params,
        fields,
        origin_module: _,
        span: _,
    } = s;
    let attr = match repr {
        StructRepr::Native => String::new(),
        StructRepr::C { align: None } => "#[repr(C)]\n".into(),
        StructRepr::C { align: Some(n) } => format!("#[repr(C, align({n}))]\n"),
        StructRepr::Packed => "#[repr(packed)]\n".into(),
    };
    let mut out = format!(
        "{attr}struct {}{} {{\n",
        name,
        format_type_params(type_params)
    );
    for FieldDef {
        name,
        ty,
        is_priv,
        span: _,
    } in fields
    {
        let vis = VisibilityRule::of_member(*is_priv);
        out.push_str(&format!("    {vis}{name}: {},\n", type_source(ty)));
    }
    out.push('}');
    out
}

fn format_table(t: &TableDef) -> String {
    let TableDef {
        tier,
        durable,
        name,
        declared: _,
        fields,
        span: _,
    } = t;
    let mut out = String::new();
    if *tier != Tier::Shared {
        out.push_str(tier.as_str());
        out.push(' ');
    }
    if *durable {
        out.push_str("durable ");
    }
    out.push_str(&format!("table {name} {{\n"));
    for f in fields {
        out.push_str(&format!("    {},\n", format_field(f)));
    }
    out.push('}');
    out
}

fn format_typestate(ts: &TypestateDef) -> String {
    let TypestateDef {
        name,
        type_params,
        is_linear,
        variants,
        span: _,
    } = ts;
    let kw = if *is_linear { "typestate" } else { "enum" };
    let mut out = format!("{kw} {name}{} {{\n", format_type_params(type_params));
    for StateVariant {
        name,
        fields,
        span: _,
    } in variants
    {
        if fields.is_empty() {
            out.push_str(&format!("    {name},\n"));
        } else {
            let fields: Vec<String> = fields.iter().map(format_field).collect();
            out.push_str(&format!("    {name} {{ {} }},\n", fields.join(", ")));
        }
    }
    out.push('}');
    out
}

fn format_effect(ef: &EffectDef) -> String {
    let EffectDef { name, ops, span: _ } = ef;
    let mut out = format!("effect {name} {{\n");
    for EffectOpDef {
        name,
        params,
        ret_ty,
        span: _,
    } in ops
    {
        out.push_str(&format!(
            "    fn {}({}){};\n",
            name,
            format_params(params, None),
            return_source(ret_ty)
        ));
    }
    out.push('}');
    out
}

pub(crate) fn format_fn(f: &FnDef, this: Option<&str>, level: usize, include_body: bool) -> String {
    let FnDef {
        tier,
        reactive,
        memo,
        fast_math,
        is_drop_glue: _,
        is_priv: _,
        origin_module: _,
        name,
        type_params,
        type_bounds,
        params,
        ret_ty,
        uses,
        fails,
        requires,
        ensures_bind,
        ensures,
        decreases,
        body,
        span: _,
    } = f;
    let mut out = String::new();
    if *tier != Tier::Shared {
        out.push_str(tier.as_str());
        out.push(' ');
    }
    if *memo {
        out.push_str("@memo ");
    }
    if *fast_math {
        out.push_str("@fast_math ");
    }
    if *reactive {
        out.push_str("reactive ");
    }
    let bounded: Vec<String> = type_params
        .iter()
        .map(|tp| {
            let bounds: Vec<&str> = type_bounds
                .iter()
                .filter(|(p, _)| p == tp)
                .map(|(_, tr)| tr.as_str())
                .collect();
            if bounds.is_empty() {
                tp.clone()
            } else {
                format!("{}: {}", tp, bounds.join(" + "))
            }
        })
        .collect();
    out.push_str(&format!(
        "fn {}{}({})",
        name,
        format_type_params(&bounded),
        format_params(params, this)
    ));
    out.push_str(&return_source(ret_ty));
    let clause = format!("\n{}", indent(level + 1));
    let list = |clauses: &[Expr]| -> String {
        let texts: Vec<String> = clauses.iter().map(format_expr).collect();
        texts.join(", ")
    };
    if !uses.is_empty() {
        out.push_str(&format!("{clause}uses {{ {} }}", uses.join(", ")));
    }
    if !fails.is_empty() {
        out.push_str(&format!("{clause}fails {{ {} }}", fails.join(", ")));
    }
    if !requires.is_empty() {
        out.push_str(&format!("{clause}requires {{ {} }}", list(requires)));
    }
    if !ensures.is_empty() || ensures_bind.is_some() {
        let bind = ensures_bind
            .as_ref()
            .map(|bind| format!("|{bind}| "))
            .unwrap_or_default();
        out.push_str(&format!("{clause}ensures {bind}{{ {} }}", list(ensures)));
    }
    if let Some(measure) = decreases {
        out.push_str(&format!(
            "{clause}decreases {{ {} }}",
            expr_at(measure, level + 1)
        ));
    }
    if include_body {
        out.push_str(&format!("\n{}", indent(level)));
        out.push_str(&format_block(body, level));
    }
    out
}

fn indent(level: usize) -> String {
    "    ".repeat(level)
}

pub fn format_block(b: &Block, level: usize) -> String {
    let mut out = String::from("{\n");
    let mut rest = b.stmts.as_slice();
    let mut before = None;
    while let Some((stmt, tail)) = rest.split_first() {
        let (text, consumed) = tuple_binding(stmt, tail, level + 1)
            .unwrap_or_else(|| (format_stmt(stmt, level + 1), 0));
        if let Some(before) = before.replace(stmt) {
            end_if(&mut out, before, &text);
        }
        rest = &tail[consumed..];
        out.push_str(&format!("{}{text}\n", indent(level + 1)));
    }
    if let Some(ref tail) = b.tail {
        let text = expr_at(tail, level + 1);
        let bare = match &**tail {
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => block_value_if(then_blk, else_blk),
            _ => true,
        };
        let text = if bare { text } else { format!("({text})") };
        if let Some(before) = before {
            end_if(&mut out, before, &text);
        }
        out.push_str(&format!("{}{text}\n", indent(level + 1)));
    } else if let Some(Stmt::If {
        then_blk,
        else_blk: Some(else_blk),
        ..
    }) = before
        && block_value_if(then_blk, else_blk)
    {
        out.insert(out.len() - 1, ';');
    }
    out.push_str(&indent(level));
    out.push('}');
    out
}

/// Puts a `;` after the statement `before` at the end of `out` if it is an `if` whose value the
/// text `next` could go on with.
fn end_if(out: &mut String, before: &Stmt, next: &str) {
    let Stmt::If {
        then_blk, else_blk, ..
    } = before
    else {
        return;
    };
    let has_value = else_blk
        .as_ref()
        .is_some_and(|b| b.tail.is_some() || then_blk.tail.is_some());
    let goes_on = next.starts_with('?') || has_value && next.starts_with(['-', '(', '[', '|']);
    if goes_on {
        out.insert(out.len() - 1, ';');
    }
}

// The parser emits a temporary followed by one projection per named position.
// Only consume projections of this temporary. Missing positions are wildcards.
fn tuple_binding(stmt: &Stmt, tail: &[Stmt], level: usize) -> Option<(String, usize)> {
    let Stmt::Let {
        name: tmp,
        ty,
        value,
        ..
    } = stmt
    else {
        return None;
    };
    let arity = tuple_binding_arity(tmp)?;
    let mut parts = vec!["_".to_owned(); arity];
    let mut consumed = 0;
    for stmt in tail {
        let Stmt::Let {
            mutable,
            name,
            value: Expr::FieldAccess { expr, field, .. },
            ..
        } = stmt
        else {
            break;
        };
        if !matches!(&**expr, Expr::Var(base, _) if base == tmp) {
            break;
        }
        let part = parts.get_mut(tuple_index(field)?)?;
        *part = if *mutable {
            format!("mut {name}")
        } else {
            name.clone()
        };
        consumed += 1;
    }
    let annotation = ty
        .as_ref()
        .map(|ty| format!(": {}", type_source(ty)))
        .unwrap_or_default();
    Some((
        format!(
            "let ({}){annotation} = {};",
            parts.join(", "),
            expr_at(value, level)
        ),
        consumed,
    ))
}

fn format_lvalue(lv: &LValue, level: usize) -> String {
    match lv {
        LValue::Var(v, _) => v.clone(),
        LValue::Field { base, field, .. } => format!("{}.{}", base, field_source(field)),
        LValue::TableField {
            table, key, field, ..
        } if field.starts_with("$index") => {
            format!("{table}.{}[{}]", &field[6..], expr_at(key, level))
        }
        LValue::TableField {
            table, key, field, ..
        } => format!("{}[{}].{}", table, expr_at(key, level), field),
        LValue::Index { base, index, .. } => format!("{}[{}]", base, expr_at(index, level)),
    }
}

pub fn format_stmt(s: &Stmt, level: usize) -> String {
    match s {
        Stmt::Let {
            mutable,
            name,
            ty,
            value,
            ..
        } => {
            let m = if *mutable { "mut " } else { "" };
            let t = ty
                .as_ref()
                .map(|x| format!(": {}", type_source(x)))
                .unwrap_or_default();
            format!("let {}{}{} = {};", m, name, t, expr_at(value, level))
        }
        Stmt::Assign {
            target, op, value, ..
        } => format!(
            "{} {} {};",
            format_lvalue(target, level),
            op.as_str(),
            expr_at(value, level)
        ),
        Stmt::Return { value, .. } => match value {
            Some(v) => format!("return {};", expr_at(v, level)),
            None => "return;".into(),
        },
        Stmt::Fail {
            err_name, message, ..
        } => match message {
            Some(m) => format!("fail {}({});", err_name, expr_at(m, level)),
            None => format!("fail {};", err_name),
        },
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            let mut out = format!(
                "if {} {}",
                condition(cond, level),
                format_block(then_blk, level)
            );
            if let Some(eb) = else_blk {
                out.push_str(" else ");
                out.push_str(&format_block(eb, level));
            }
            out
        }
        Stmt::While {
            cond,
            invariants,
            decreases,
            body,
            ..
        } => {
            let inv = if invariants.is_empty() {
                String::new()
            } else {
                let items: Vec<String> = invariants.iter().map(format_expr).collect();
                format!(" invariant {{ {} }}", items.join(", "))
            };
            let dec = decreases
                .as_ref()
                .map(|d| format!(" decreases {{ {} }}", expr_at(d, level)))
                .unwrap_or_default();
            format!(
                "while {}{}{} {}",
                condition(cond, level),
                inv,
                dec,
                format_block(body, level)
            )
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            ..
        } => format!(
            "for {} in {}..{} {}",
            var,
            condition(start, level),
            condition(end, level),
            format_block(body, level)
        ),
        Stmt::ForIn {
            var, iter, body, ..
        } => format!(
            "for {} in {} {}",
            var,
            condition(iter, level),
            format_block(body, level)
        ),
        Stmt::ParFor {
            var,
            start,
            end,
            reduce,
            body,
            ..
        } => {
            let red = match reduce {
                Some((acc, op)) => format!(" reduce({}: {})", op.as_str(), acc),
                None => String::new(),
            };
            format!(
                "par_for {} in {}..{}{} {}",
                var,
                condition(start, level),
                condition(end, level),
                red,
                format_block(body, level)
            )
        }
        Stmt::Parallel { body, .. } => format!("parallel {}", format_block(body, level)),
        Stmt::Spawn { body, .. } => format!("spawn {}", format_block(body, level)),
        Stmt::Arena { body, .. } => format!("arena {}", format_block(body, level)),
        Stmt::Break(_) => "break;".into(),
        Stmt::Continue(_) => "continue;".into(),
        Stmt::ExprStmt { expr, .. } => match expr {
            Expr::IfExpr { .. } => format!("({});", expr_at(expr, level)),
            _ => format!("{};", expr_at(expr, level)),
        },
    }
}

/// Whether the parser reads an `if` at the end of a block as the value of the block.
fn block_value_if(then_blk: &Block, else_blk: &Block) -> bool {
    let both = [then_blk, else_blk];
    both.iter().any(|b| b.tail.is_some())
        && both
            .iter()
            .all(|b| b.tail.is_some() || block_always_terminates(b))
}

/// `text` as a string literal.
pub(crate) fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            ch => out.push(ch),
        }
    }
    out + "\""
}

/// An expression where a `{` after a type name would start the block of a statement.
fn condition(e: &Expr, level: usize) -> String {
    let text = expr_at(e, level);
    if text.contains("{  }") {
        format!("({text})")
    } else {
        text
    }
}

/// The name after `.`, which for a tuple is the number of the field.
fn field_source(field: &str) -> &str {
    match tuple_index(field) {
        Some(_) => &field[1..],
        None => field,
    }
}

/// The fields of a literal. One that takes the variable of its name is written once.
fn field_values(fields: &[(String, Expr)], level: usize) -> String {
    let texts: Vec<String> = fields
        .iter()
        .map(|(k, v)| match v {
            Expr::Var(name, _) if name == k => k.clone(),
            _ => format!("{k}: {}", expr_at(v, level)),
        })
        .collect();
    texts.join(", ")
}

/// The value in front of `.name` or `?`.
fn receiver_at(e: &Expr, level: usize) -> String {
    let text = expr_at(e, level);
    match e {
        Expr::Closure { .. } | Expr::IfExpr { .. } => format!("({text})"),
        _ => text,
    }
}

pub fn format_expr(e: &Expr) -> String {
    expr_at(e, 0)
}

/// An expression that nothing binds to its neighbours, without brackets around all of it.
pub(crate) fn clause_source(e: &Expr) -> String {
    let mut text = format_expr(e);
    // Generated clauses occupy one line. quote() has already escaped literal newlines.
    if text.contains('\n') {
        text = text
            .lines()
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join(" ");
    }
    match e {
        Expr::Binary { .. } => without_brackets(text),
        _ => text,
    }
}

fn without_brackets(text: String) -> String {
    text[1..text.len() - 1].to_string()
}

fn expr_at(e: &Expr, level: usize) -> String {
    match e {
        Expr::IntLit(v, _) if *v == i64::MIN as i128 => "I64.MIN".into(),
        Expr::IntLit(v, _) => v.to_string(),
        Expr::FloatLit(bits, _) => {
            let f = f64::from_bits(*bits);
            let s = format!("{}", f);
            if s.contains('.') {
                s
            } else {
                format!("{}.0", s)
            }
        }
        Expr::BoolLit(b, _) => b.to_string(),
        Expr::StrLit(s, _) => quote(s),
        Expr::UnitLit(_) => "()".into(),
        Expr::Var(n, _) => generic_source(n),
        Expr::Old(inner, _) => format!("old({})", expr_at(inner, level)),
        Expr::Hole { name, .. } => match name {
            Some(n) => format!("?{}", n),
            None => "?".into(),
        },
        Expr::Unary { op, expr, .. } => {
            let p = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Not => "!",
            };
            // The parser counts brackets as levels, and it takes only so many.
            let text = match &**expr {
                Expr::Unary { .. } => without_brackets(expr_at(expr, level)),
                _ => expr_at(expr, level),
            };
            let gap = if text.starts_with('-') { " " } else { "" };
            format!("({p}{gap}{text})")
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let side = |e: &Expr| match e {
                Expr::Closure { .. } => receiver_at(e, level),
                _ => expr_at(e, level),
            };
            let left = match &**lhs {
                Expr::Binary { op: first, .. }
                    if first.level() == op.level()
                        && !op.is_comparison()
                        && first.is_wrapping() == op.is_wrapping()
                        && (!op.is_bitwise() || first == op) =>
                {
                    without_brackets(expr_at(lhs, level))
                }
                _ => side(lhs),
            };
            format!("({} {} {})", left, op.as_str(), side(rhs))
        }
        Expr::FieldAccess { expr, field, .. } => {
            format!("{}.{}", receiver_at(expr, level), field_source(field))
        }
        Expr::TableIndex { table, key, .. } => format!("{}[{}]", table, expr_at(key, level)),
        Expr::StructLit { name, fields, .. }
            if (2..=4).contains(&fields.len())
                && *name == format!("Tuple{}", fields.len())
                && fields
                    .iter()
                    .enumerate()
                    .all(|(nth, (k, _))| tuple_index(k) == Some(nth)) =>
        {
            let parts: Vec<String> = fields.iter().map(|(_, v)| expr_at(v, level)).collect();
            format!("({})", parts.join(", "))
        }
        Expr::StructLit { name, fields, .. } => {
            let name = generic_source(name);
            if fields.is_empty() {
                format!("new {name} {{}}")
            } else {
                format!("new {name} {{ {} }}", field_values(fields, level))
            }
        }
        Expr::VariantLit {
            typestate,
            variant,
            fields,
            ..
        } => {
            let typestate = generic_source(typestate);
            if !fields.is_empty()
                || !is_type_name(&typestate)
                || !variant.starts_with(char::is_uppercase)
                || matches!(
                    (typestate.as_str(), variant.as_str()),
                    ("U64" | "I64", "MIN" | "MAX")
                )
            {
                format!(
                    "new {typestate}.{variant} {{ {} }}",
                    field_values(fields, level)
                )
            } else {
                format!("{typestate}.{variant}")
            }
        }
        Expr::Call { callee, args, .. } => {
            let a: Vec<String> = args
                .iter()
                .map(|x| format!("{}{}", x.mode.prefix(), expr_at(&x.expr, level)))
                .collect();
            format!("{}({})", callee, a.join(", "))
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } if receiver == "Range"
            && method == "new"
            && matches!(args.as_slice(), [a, b] if (a.mode, b.mode) == (ParamMode::Read, ParamMode::Read)) =>
        {
            let bound = |nth: usize| expr_at(&args[nth].expr, level);
            format!("({}..{})", bound(0), bound(1))
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let a: Vec<String> = args
                .iter()
                .map(|x| format!("{}{}", x.mode.prefix(), expr_at(&x.expr, level)))
                .collect();
            let text_method = match receiver.as_str() {
                crate::verify::builtins::TEXT => Some(method.as_str()),
                "Str" => crate::opt::shorthand::method_of(method),
                _ => None,
            };
            if let (Some(method), Some(text)) = (text_method, args.first()) {
                let text = receiver_at(&text.expr, level);
                return format!("{text}.{method}({})", a[1..].join(", "));
            }
            format!(
                "{}.{}({})",
                generic_source(receiver),
                source_method(method),
                a.join(", ")
            )
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } if method == "$index" => {
            let key = expr_at(&args[0].expr, level);
            format!("{}[{key}]", receiver_at(receiver, level))
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            let a: Vec<String> = args
                .iter()
                .map(|x| format!("{}{}", x.mode.prefix(), expr_at(&x.expr, level)))
                .collect();
            match method.as_str() {
                "$index" => return format!("{}[{}]", receiver_at(receiver, level), a[0]),
                "$set" => return format!("{}[{}] = {}", receiver_at(receiver, level), a[0], a[1]),
                _ => {}
            }
            format!(
                "{}.{}({})",
                receiver_at(receiver, level),
                source_method(method),
                a.join(", ")
            )
        }
        Expr::Declassify { expr, .. } => format!("audit declassify({})", expr_at(expr, level)),
        Expr::Sanitize { expr, .. } => format!("sanitize({})", expr_at(expr, level)),
        Expr::TierRpc { tier, body, .. } => {
            format!("{} {}", tier.as_str(), format_block(body, level))
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            let a: Vec<String> = arms
                .iter()
                .map(|arm| match &arm.guard {
                    Some(g) => format!(
                        "{} if {} => {}",
                        format_pattern(&arm.pattern),
                        expr_at(g, level),
                        expr_at(&arm.body, level)
                    ),
                    None => format!(
                        "{} => {}",
                        format_pattern(&arm.pattern),
                        expr_at(&arm.body, level)
                    ),
                })
                .collect();
            format!(
                "match {} {{ {} }}",
                condition(scrutinee, level),
                a.join(", ")
            )
        }
        Expr::IfExpr { .. } if e.taken().is_some() => {
            format!("take {}", expr_at(e.taken().unwrap(), level))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => format!(
            "if {} {} else {}",
            condition(cond, level),
            format_block(then_blk, level),
            format_block(else_blk, level)
        ),
        Expr::Handle {
            body, effect, arms, ..
        } => {
            let a: Vec<String> = arms
                .iter()
                .map(|arm| {
                    format!(
                        "{}({}) => {}",
                        arm.op_name,
                        arm.params.join(", "),
                        expr_at(&arm.body, level)
                    )
                })
                .collect();
            format!(
                "handle {} with {} {{ {} }}",
                expr_at(body, level),
                effect,
                a.join(", ")
            )
        }
        Expr::Closure { params, body, .. } => {
            format!("|{}| {}", params.join(", "), expr_at(body, level))
        }
        Expr::Comptime { expr, .. } => format!("comptime({})", expr_at(expr, level)),
        Expr::Try { expr, .. } => format!("{}?", receiver_at(expr, level)),
        Expr::FormatStr { parts, .. } => {
            let mut raw = String::new();
            for p in parts {
                match p {
                    FormatPart::Lit(l) => {
                        raw.push_str(&l.replace('{', "{{").replace('}', "}}"));
                    }
                    FormatPart::Expr(e) => raw.push_str(&format!("{{{}}}", expr_at(e, level))),
                }
            }
            format!("f{}", quote(&raw))
        }
        Expr::VecLit { elems, .. } => {
            let items: Vec<String> = elems.iter().map(format_expr).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

pub(crate) fn format_pattern(p: &Pattern) -> String {
    match p {
        Pattern::Wildcard => "_".into(),
        Pattern::Bind(n) => format!("let {n}"),
        Pattern::Int(v) => v.to_string(),
        Pattern::Range {
            start,
            end,
            inclusive,
        } => {
            if *inclusive {
                format!("{start}..={end}")
            } else {
                format!("{start}..{end}")
            }
        }
        Pattern::Bool(b) => b.to_string(),
        Pattern::Str(s) => quote(s),
        Pattern::Tuple(ps) => {
            let parts: Vec<String> = ps.iter().map(format_pattern).collect();
            format!("({})", parts.join(", "))
        }
        Pattern::Or(ps) => {
            let parts: Vec<String> = ps.iter().map(format_pattern).collect();
            parts.join(" | ")
        }
        Pattern::Variant {
            typestate,
            variant,
            bind,
            ..
        } if crate::opt::shorthand::pattern_enum(typestate).is_some() => match bind {
            _ if variant == "None" => variant.clone(),
            bind => format!("{variant}({})", bind.as_deref().unwrap_or("_")),
        },
        Pattern::Variant {
            typestate,
            variant,
            bind,
            payload,
        } => {
            let state = format!("{}.{variant}", generic_source(typestate));
            match bind {
                Some(b) if *payload => format!("{state}({b})"),
                Some(b) => format!("{state} as {b}"),
                None => state,
            }
        }
    }
}

#[test]
fn conditional_clause_keeps_literal_whitespace_on_one_source_line() {
    let expr = crate::parser::parse_expr_str(r#"if true { "a  b\n" } else { "  c" }"#).unwrap();
    let printed = clause_source(&expr);
    assert!(!printed.contains('\n'));
    assert!(printed.contains(r#""a  b\n""#) && printed.contains(r#""  c""#));
    assert_eq!(
        format_expr(&crate::parser::parse_expr_str(&printed).unwrap()),
        format_expr(&expr)
    );
}
