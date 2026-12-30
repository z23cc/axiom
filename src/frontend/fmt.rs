use crate::ast::*;

pub fn format_module(m: &Module) -> String {
    let mut out = String::new();
    if m.pure_modules.contains(&m.name) {
        out.push_str("pure ");
    }
    out.push_str(&format!("module {}\n", m.name));
    if !m.imports.is_empty() {
        out.push('\n');
        for imp in &m.imports {
            out.push_str(&format!("import {};\n", imp));
        }
    }
    for item in &m.items {
        out.push('\n');
        let sym_name = match item {
            Item::Fn(f) => Some(f.name.as_str()),
            Item::Struct(s) => Some(s.name.as_str()),
            Item::Table(t) => Some(t.name.as_str()),
            Item::Typestate(ts) => Some(ts.name.as_str()),
            Item::Effect(e) => Some(e.name.as_str()),
            Item::ExternFn(ef) => Some(ef.name.as_str()),
            Item::TypeAlias(ta) => Some(ta.name.as_str()),
            Item::Trait(tr) => Some(tr.name.as_str()),
            _ => None,
        };
        if let Some(sn) = sym_name {
            if m.public_symbols.contains(sn) {
                out.push_str("pub ");
            } else if m.private_symbols.contains(sn) {
                out.push_str("priv ");
            }
        }
        out.push_str(&format_item(item));
        out.push('\n');
    }
    out
}

pub fn format_item(item: &Item) -> String {
    match item {
        Item::Struct(s) => format_struct(s),
        Item::Table(t) => format_table(t),
        Item::Typestate(ts) => format_typestate(ts),
        Item::Effect(ef) => format_effect(ef),
        Item::Fn(f) => format_fn(f, true),
        Item::ExternFn(ef) => {
            let params: Vec<String> = ef
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.ty.display()))
                .collect();
            format!(
                "extern fn {}({}) -> {};",
                ef.name,
                params.join(", "),
                ef.ret_ty.display()
            )
        }
        Item::Test(t) => format!("test \"{}\" {}", t.name, format_block(&t.body, 0)),
        Item::TypeAlias(td) => format!(
            "type {} = {} where {};",
            td.name,
            td.base_ty.display(),
            format_expr(&td.predicate)
        ),
        Item::Trait(tr) => {
            let mut out = format!("trait {} {{\n", tr.name);
            for m in &tr.methods {
                let ps: Vec<String> = m
                    .params
                    .iter()
                    .map(|p| format!("{}{}: {}", p.mode.prefix(), p.name, p.ty.display()))
                    .collect();
                out.push_str(&format!(
                    "    fn {}({}) -> {};\n",
                    m.name,
                    ps.join(", "),
                    m.ret_ty.display()
                ));
            }
            out.push('}');
            out
        }
        Item::Impl(im) => {
            let tparams = if im.type_params.is_empty() {
                String::new()
            } else {
                format!("<{}>", im.type_params.join(", "))
            };
            let mut out = if im.trait_name.is_empty() {
                format!("impl{} {} {{\n", tparams, im.target_ty)
            } else {
                format!(
                    "impl{} {} for {} {{\n",
                    tparams, im.trait_name, im.target_ty
                )
            };
            for m in &im.methods {
                out.push_str(&format!("    {}\n", format_fn(m, true)));
            }
            out.push('}');
            out
        }
    }
}

pub fn format_fn_signature(f: &FnDef) -> String {
    format_fn(f, false)
}

fn format_struct(s: &StructDef) -> String {
    let tparams = if s.type_params.is_empty() {
        String::new()
    } else {
        format!("<{}>", s.type_params.join(", "))
    };
    let mut out = format!("struct {}{} {{\n", s.name, tparams);
    for f in &s.fields {
        out.push_str(&format!("    {}: {},\n", f.name, f.ty.display()));
    }
    out.push('}');
    out
}

fn format_table(t: &TableDef) -> String {
    let mut prefix = String::new();
    if t.tier != Tier::Shared {
        prefix.push_str(t.tier.as_str());
        prefix.push(' ');
    }
    if t.durable {
        prefix.push_str("durable ");
    }
    let mut out = format!("{}table {} {{\n", prefix, t.name);
    for f in &t.fields {
        out.push_str(&format!("    {}: {},\n", f.name, f.ty.display()));
    }
    out.push('}');
    out
}

fn format_typestate(ts: &TypestateDef) -> String {
    let kw = if ts.is_linear { "typestate" } else { "enum" };
    let tparams = if ts.type_params.is_empty() {
        String::new()
    } else {
        format!("<{}>", ts.type_params.join(", "))
    };
    let mut out = format!("{} {}{} {{\n", kw, ts.name, tparams);
    for v in &ts.variants {
        if v.fields.is_empty() {
            out.push_str(&format!("    {},\n", v.name));
        } else {
            let fields: Vec<String> = v
                .fields
                .iter()
                .map(|f| format!("{}: {}", f.name, f.ty.display()))
                .collect();
            out.push_str(&format!("    {} {{ {} }},\n", v.name, fields.join(", ")));
        }
    }
    out.push('}');
    out
}

fn format_effect(ef: &EffectDef) -> String {
    let mut out = format!("effect {} {{\n", ef.name);
    for op in &ef.ops {
        let params: Vec<String> = op
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty.display()))
            .collect();
        out.push_str(&format!(
            "    fn {}({}) -> {};\n",
            op.name,
            params.join(", "),
            op.ret_ty.display()
        ));
    }
    out.push('}');
    out
}

fn format_fn(f: &FnDef, include_body: bool) -> String {
    let mut out = String::new();
    if f.tier != Tier::Shared {
        out.push_str(f.tier.as_str());
        out.push(' ');
    }
    if f.memo {
        out.push_str("@memo ");
    }
    if f.fast_math {
        out.push_str("@fast_math ");
    }
    if f.reactive {
        out.push_str("reactive ");
    }
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}{}: {}", p.mode.prefix(), p.name, p.ty.display()))
        .collect();
    let tparams = if f.type_params.is_empty() {
        String::new()
    } else {
        let formatted: Vec<String> = f
            .type_params
            .iter()
            .map(|tp| {
                let bs: Vec<&str> = f
                    .type_bounds
                    .iter()
                    .filter(|(p, _)| p == tp)
                    .map(|(_, tr)| tr.as_str())
                    .collect();
                if bs.is_empty() {
                    tp.clone()
                } else {
                    format!("{}: {}", tp, bs.join(" + "))
                }
            })
            .collect();
        format!("<{}>", formatted.join(", "))
    };
    out.push_str(&format!("fn {}{}({})", f.name, tparams, params.join(", ")));
    if f.ret_ty != TypeExpr::Unit {
        out.push_str(&format!(" -> {}", f.ret_ty.display()));
    }
    if !f.uses.is_empty() {
        out.push_str(&format!("\n    uses {{ {} }}", f.uses.join(", ")));
    }
    if !f.fails.is_empty() {
        out.push_str(&format!("\n    fails {{ {} }}", f.fails.join(", ")));
    }
    if !f.requires.is_empty() {
        let reqs: Vec<String> = f.requires.iter().map(format_expr).collect();
        out.push_str(&format!("\n    requires {{ {} }}", reqs.join(", ")));
    }
    if !f.ensures.is_empty() {
        let ens: Vec<String> = f.ensures.iter().map(format_expr).collect();
        if let Some(ref bind) = f.ensures_bind {
            out.push_str(&format!(
                "\n    ensures |{}| {{ {} }}",
                bind,
                ens.join(", ")
            ));
        } else {
            out.push_str(&format!("\n    ensures {{ {} }}", ens.join(", ")));
        }
    }
    if let Some(ref dec) = f.decreases {
        out.push_str(&format!("\n    decreases {}", format_expr(dec)));
    }
    if include_body {
        out.push('\n');
        out.push_str(&format_block(&f.body, 0));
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
        out.push_str(&format_expr(tail));
        out.push('\n');
    }
    out.push_str(&indent(level));
    out.push('}');
    out
}

fn format_lvalue(lv: &LValue) -> String {
    match lv {
        LValue::Var(v, _) => v.clone(),
        LValue::Field { base, field, .. } => format!("{}.{}", base, field),
        LValue::TableField {
            table, key, field, ..
        } => format!("{}[{}].{}", table, format_expr(key), field),
        LValue::Index { base, index, .. } => format!("{}[{}]", base, format_expr(index)),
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
                .map(|x| format!(": {}", x.display()))
                .unwrap_or_default();
            format!("let {}{}{} = {};", m, name, t, format_expr(value))
        }
        Stmt::Assign {
            target, op, value, ..
        } => format!(
            "{} {} {};",
            format_lvalue(target),
            op.as_str(),
            format_expr(value)
        ),
        Stmt::Return { value, .. } => match value {
            Some(v) => format!("return {};", format_expr(v)),
            None => "return;".into(),
        },
        Stmt::Fail {
            err_name, message, ..
        } => match message {
            Some(m) => format!("fail {}({});", err_name, format_expr(m)),
            None => format!("fail {};", err_name),
        },
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            let mut out = format!("if {} {}", format_expr(cond), format_block(then_blk, level));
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
                .map(|d| format!(" decreases {}", format_expr(d)))
                .unwrap_or_default();
            format!(
                "while {}{}{} {}",
                format_expr(cond),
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
            format_expr(start),
            format_expr(end),
            format_block(body, level)
        ),
        Stmt::ForIn {
            var, iter, body, ..
        } => format!(
            "for {} in {} {}",
            var,
            format_expr(iter),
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
                format_expr(start),
                format_expr(end),
                red,
                format_block(body, level)
            )
        }
        Stmt::Parallel { body, .. } => format!("parallel {}", format_block(body, level)),
        Stmt::Spawn { body, .. } => format!("spawn {}", format_block(body, level)),
        Stmt::Arena { body, .. } => format!("arena {}", format_block(body, level)),
        Stmt::Break(_) => "break;".into(),
        Stmt::Continue(_) => "continue;".into(),
        Stmt::ExprStmt { expr, .. } => format!("{};", format_expr(expr)),
    }
}

pub fn format_expr(e: &Expr) -> String {
    match e {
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
        Expr::StrLit(s, _) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        Expr::UnitLit(_) => "()".into(),
        Expr::Var(n, _) => n.clone(),
        Expr::Old(inner, _) => format!("old({})", format_expr(inner)),
        Expr::Hole { name, .. } => match name {
            Some(n) => format!("?{}", n),
            None => "?".into(),
        },
        Expr::Unary { op, expr, .. } => {
            let p = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Not => "!",
            };
            format!("({}{})", p, format_expr(expr))
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            format!(
                "({} {} {})",
                format_expr(lhs),
                op.as_str(),
                format_expr(rhs)
            )
        }
        Expr::FieldAccess { expr, field, .. } => format!("{}.{}", format_expr(expr), field),
        Expr::TableIndex { table, key, .. } => format!("{}[{}]", table, format_expr(key)),
        Expr::StructLit { name, fields, .. } => {
            let fs: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{}: {}", k, format_expr(v)))
                .collect();
            format!("{} {{ {} }}", name, fs.join(", "))
        }
        Expr::VariantLit {
            typestate,
            variant,
            fields,
            ..
        } => {
            let fs: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{}: {}", k, format_expr(v)))
                .collect();
            format!("{}.{} {{ {} }}", typestate, variant, fs.join(", "))
        }
        Expr::Call { callee, args, .. } => {
            let a: Vec<String> = args
                .iter()
                .map(|x| format!("{}{}", x.mode.prefix(), format_expr(&x.expr)))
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
                .map(|x| format!("{}{}", x.mode.prefix(), format_expr(&x.expr)))
                .collect();
            format!("{}.{}({})", receiver, method, a.join(", "))
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            let a: Vec<String> = args
                .iter()
                .map(|x| format!("{}{}", x.mode.prefix(), format_expr(&x.expr)))
                .collect();
            format!("{}.{}({})", format_expr(receiver), method, a.join(", "))
        }
        Expr::Declassify { expr, .. } => format!("audit declassify({})", format_expr(expr)),
        Expr::Sanitize { expr, .. } => format!("sanitize({})", format_expr(expr)),
        Expr::TierRpc { tier, body, .. } => format!("{} {}", tier.as_str(), format_block(body, 0)),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            let a: Vec<String> = arms
                .iter()
                .map(|arm| match &arm.guard {
                    Some(g) => format!(
                        "{} if {} => {}",
                        format_pattern(&arm.pattern),
                        format_expr(g),
                        format_expr(&arm.body)
                    ),
                    None => format!(
                        "{} => {}",
                        format_pattern(&arm.pattern),
                        format_expr(&arm.body)
                    ),
                })
                .collect();
            format!("match {} {{ {} }}", format_expr(scrutinee), a.join(", "))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => format!(
            "if {} {} else {}",
            format_expr(cond),
            format_block(then_blk, 0),
            format_block(else_blk, 0)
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
                        format_expr(&arm.body)
                    )
                })
                .collect();
            format!(
                "handle {} with {} {{ {} }}",
                format_expr(body),
                effect,
                a.join(", ")
            )
        }
        Expr::Closure { params, body, .. } => {
            format!("|{}| {}", params.join(", "), format_expr(body))
        }
        Expr::Comptime { expr, .. } => format!("comptime({})", format_expr(expr)),
        Expr::Try { expr, .. } => format!("{}?", format_expr(expr)),
        Expr::FormatStr { parts, .. } => {
            let mut s = String::from("f\"");
            for p in parts {
                match p {
                    FormatPart::Lit(l) => s.push_str(&l.replace('\\', "\\\\").replace('"', "\\\"")),
                    FormatPart::Expr(e) => {
                        s.push('{');
                        s.push_str(&format_expr(e));
                        s.push('}');
                    }
                }
            }
            s.push('"');
            s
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
        Pattern::Str(s) => format!("{:?}", s),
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
        } => match bind {
            Some(b) => format!("{}<{}>({})", typestate, variant, b),
            None => format!("{}<{}>", typestate, variant),
        },
    }
}
