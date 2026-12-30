use crate::ast::*;

mod text;

pub(crate) use text::same_meaning;
pub use text::{comments, format_source, same_program};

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
        out.push_str(visibility(m, item));
        out.push_str(&format_item(item));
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

fn visibility(m: &Module, item: &Item) -> &'static str {
    match item_name(item) {
        Some(name) if m.public_symbols.contains(name) => "pub ",
        Some(name) if m.private_symbols.contains(name) => "priv ",
        _ => "",
    }
}

/// An item of `m` as a program writes it, without the bodies of functions and tests.
pub(crate) fn outline(m: &Module, item: &Item) -> String {
    let text = match item {
        Item::Fn(f) => format_fn_signature(f),
        Item::Impl(im) => format_impl(im, false),
        Item::Test(test) => format!("test {}", quote(&test.name)),
        _ => format_item(item),
    };
    format!("{}{text}", visibility(m, item))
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
        Item::Impl(im) => format_impl(im, true),
    }
}

pub fn format_fn_signature(f: &FnDef) -> String {
    format_fn(f, None, 0, false)
}

/// The type as a program writes it. `TypeExpr::display` spells a function type `Fn<(A)->B>`.
pub(crate) fn type_source(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Union(alts) => alts
            .iter()
            .map(|alt| {
                let text = type_source(alt);
                match alt {
                    TypeExpr::Union(_) => format!("({text})"),
                    _ if text.starts_with("fn(") => format!("({text})"),
                    _ => text,
                }
            })
            .collect::<Vec<_>>()
            .join(" | "),
        TypeExpr::Secret(owner, inner) => format!("Secret<{}, {}>", owner, type_source(inner)),
        TypeExpr::Tainted(inner) => format!("Tainted<{}>", type_source(inner)),
        TypeExpr::I64
        | TypeExpr::U64
        | TypeExpr::F64
        | TypeExpr::Bool
        | TypeExpr::Str
        | TypeExpr::Unit
        | TypeExpr::Named(_)
        | TypeExpr::Key(_)
        | TypeExpr::Typestate(..) => type_name_source(&ty.display()),
    }
}

/// The name of a type, with each `Fn<(A)->B>` in it written as `fn(A) -> B`.
fn type_name_source(name: &str) -> String {
    const HEAD: &str = "Fn<(";
    let mut out = String::new();
    let mut rest = name;
    while let Some(at) = rest.find(HEAD) {
        let (before, tail) = rest.split_at(at);
        let inner = &tail[HEAD.len()..];
        let in_name = before.ends_with(|c: char| c.is_alphanumeric() || c == '_');
        let parts = (!in_name).then(|| {
            let params = closing(inner, '(', ')')?;
            let ret = inner[params + 1..].strip_prefix("->")?;
            Some((&inner[..params], ret, closing(ret, '<', '>')?))
        });
        let Some((params, ret, ret_end)) = parts.flatten() else {
            out.push_str(before);
            out.push_str(HEAD);
            rest = inner;
            continue;
        };
        out.push_str(before);
        rest = &ret[ret_end + 1..];
        let text = format!(
            "fn({}) -> {}",
            type_name_source(params),
            type_name_source(&ret[..ret_end])
        );
        if before.ends_with("| ") || rest.starts_with(" |") {
            out.push_str(&format!("({text})"));
        } else {
            out.push_str(&text);
        }
    }
    out + rest
}

/// The name of a type where the parser does not go on after a `|`.
fn single_type_source(name: &str) -> String {
    let text = type_name_source(name);
    let mut depth = 0usize;
    let mut before = ' ';
    let union = text.chars().any(|ch| {
        match ch {
            '(' | '<' => depth += 1,
            '>' if before == '-' => {}
            ')' | '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
        before = ch;
        ch == '|' && depth == 0
    });
    if union {
        format!("({text})")
    } else {
        text
    }
}

/// Where the bracket ends that is open at the start of `text`.
fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut before = ' ';
    for (at, ch) in text.char_indices() {
        if ch == open {
            depth += 1;
        } else if ch == close && !(ch == '>' && before == '-') {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        }
        before = ch;
    }
    None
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
        link_name: _,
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
    format!(
        "extern fn {}({}) -> {}{};",
        name,
        format_params(params, None),
        type_source(ret_ty),
        uses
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
        span: _,
    } in methods
    {
        out.push_str(&format!(
            "    fn {}({}) -> {};\n",
            name,
            format_params(params, Some("Self")),
            type_source(ret_ty)
        ));
    }
    out.push('}');
    out
}

fn format_impl(im: &ImplDef, include_bodies: bool) -> String {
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
        let vis = if f.is_priv { "priv " } else { "" };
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
        name,
        type_params,
        fields,
        origin_module: _,
        span: _,
    } = s;
    let mut out = format!("struct {}{} {{\n", name, format_type_params(type_params));
    for f in fields {
        out.push_str(&format!("    {},\n", format_field(f)));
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
            "    fn {}({}) -> {};\n",
            name,
            format_params(params, None),
            type_source(ret_ty)
        ));
    }
    out.push('}');
    out
}

fn format_fn(f: &FnDef, this: Option<&str>, level: usize, include_body: bool) -> String {
    let FnDef {
        tier,
        reactive,
        memo,
        fast_math,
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
    if *ret_ty != TypeExpr::Unit {
        out.push_str(&format!(" -> {}", type_source(ret_ty)));
    }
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
    for stmt in &b.stmts {
        out.push_str(&indent(level + 1));
        out.push_str(&format_stmt(stmt, level + 1));
        out.push('\n');
    }
    if let Some(ref tail) = b.tail {
        out.push_str(&indent(level + 1));
        let text = expr_at(tail, level + 1);
        let bare = match &**tail {
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => block_value_if(then_blk, else_blk),
            _ => true,
        };
        out.push_str(&if bare { text } else { format!("({text})") });
        out.push('\n');
    }
    out.push_str(&indent(level));
    out.push('}');
    out
}

fn format_lvalue(lv: &LValue, level: usize) -> String {
    match lv {
        LValue::Var(v, _) => v.clone(),
        LValue::Field { base, field, .. } => format!("{}.{}", base, field),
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
                expr_at(start, level),
                before_block(end, level),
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

/// An expression in front of a block, where `Name {` would start the literal of a struct.
fn before_block(e: &Expr, level: usize) -> String {
    let text = expr_at(e, level);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let last = text.trim_end_matches(word).len();
    if text[last..].starts_with(char::is_uppercase) {
        format!("({text})")
    } else {
        text
    }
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
    let text = format_expr(e);
    match e {
        Expr::Binary { .. } => text[1..text.len() - 1].to_string(),
        _ => text,
    }
}

fn expr_at(e: &Expr, level: usize) -> String {
    match e {
        Expr::IntLit(v, _) if *v == i64::MIN as i128 => "i64.MIN".into(),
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
        Expr::Var(n, _) => type_name_source(n),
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
            format!("({}{})", p, expr_at(expr, level))
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let left = match &**lhs {
                Expr::Closure { .. } => receiver_at(lhs, level),
                _ => expr_at(lhs, level),
            };
            format!("({} {} {})", left, op.as_str(), expr_at(rhs, level))
        }
        Expr::FieldAccess { expr, field, .. } => format!("{}.{}", receiver_at(expr, level), field),
        Expr::TableIndex { table, key, .. } => format!("{}[{}]", table, expr_at(key, level)),
        Expr::StructLit { name, fields, .. } => {
            let fs: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{}: {}", k, expr_at(v, level)))
                .collect();
            format!("{} {{ {} }}", type_name_source(name), fs.join(", "))
        }
        Expr::VariantLit {
            typestate,
            variant,
            fields,
            ..
        } => {
            let fs: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{}: {}", k, expr_at(v, level)))
                .collect();
            let name = type_name_source(typestate);
            if fs.is_empty() {
                format!("{name}.{variant}")
            } else {
                format!("{name}.{variant} {{ {} }}", fs.join(", "))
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
        } => {
            let a: Vec<String> = args
                .iter()
                .map(|x| format!("{}{}", x.mode.prefix(), expr_at(&x.expr, level)))
                .collect();
            format!(
                "{}.{}({})",
                type_name_source(receiver),
                method,
                a.join(", ")
            )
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
            format!(
                "{}.{}({})",
                receiver_at(receiver, level),
                method,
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
        Pattern::Bind(n) => n.clone(),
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
        } if crate::opt::shorthand::pattern_enum(typestate).is_some() => match bind {
            _ if variant == "None" => variant.clone(),
            bind => format!("{variant}({})", bind.as_deref().unwrap_or("_")),
        },
        Pattern::Variant {
            typestate,
            variant,
            bind,
        } => {
            let name = type_name_source(typestate);
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let state = if variant.chars().all(word) {
                format!("{name}.{variant}")
            } else {
                format!("{name}<{}>", type_name_source(variant))
            };
            match bind {
                Some(b) => format!("{state}({b})"),
                None => state,
            }
        }
    }
}
