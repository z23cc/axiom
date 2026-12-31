//! Bounded diagnostics, separate from the proof cache and codegen. A survivor
//! must differ on a legal input AND independently pass Tier 1.
use super::*;
use serde::Serialize;
use std::fmt::Write;

const PER_FUNCTION: usize = 8;
const PER_MODULE: usize = 64;
pub const WARNING: &str = "WEAK_OR_VACUOUS_ENSURES";

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Equivalent,
    Survived,
    RejectedByEnsures,
    RejectedBySafety,
    Inconclusive,
}

#[derive(Clone, Debug, Serialize)]
pub struct Mutant {
    pub line: usize,
    pub col: usize,
    pub from: String,
    pub to: String,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub witness: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Determinacy {
    Unique,
    Multiple {
        inputs: BTreeMap<String, String>,
        results: [String; 2],
    },
    Inconclusive,
}

#[derive(Clone, Debug, Serialize)]
pub struct Assessment {
    pub function: String,
    /// None means unsupported or inconclusive.
    pub vacuous: Option<bool>,
    pub determinacy: Determinacy,
    pub mutants: Vec<Mutant>,
    pub truncated: bool,
    pub warning: Option<&'static str>,
}

impl Assessment {
    pub fn reason(&self) -> &'static str {
        if self.vacuous == Some(true) {
            "every result of the declared type satisfies the postconditions"
        } else {
            "an observably different implementation still satisfies the postconditions"
        }
    }
}

// Only self-contained scalar contracts can be checked without other declarations.
fn eligible(f: &FnDef) -> bool {
    fn scalar(t: &TypeExpr) -> bool {
        matches!(t, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool)
    }
    fn pure(e: &Expr) -> bool {
        match e {
            Expr::IntLit(..) | Expr::BoolLit(..) | Expr::Var(..) => true,
            Expr::Unary { expr, .. } | Expr::Old(expr, _) => pure(expr),
            Expr::Binary { lhs, rhs, .. } => pure(lhs) && pure(rhs),
            _ => false,
        }
    }
    scalar(&f.ret_ty)
        && f.params
            .iter()
            .all(|p| p.mode == ParamMode::Read && scalar(&p.ty))
        && f.type_params.is_empty()
        && f.uses.is_empty()
        && f.fails.is_empty()
        && f.decreases.is_none()
        && f.requires.iter().chain(&f.ensures).all(pure)
}

fn prove(f: FnDef) -> FnVerification {
    let m = Module {
        name: "probe".into(),
        imports: vec![],
        items: vec![Item::Fn(f)],
        public_symbols: BTreeSet::new(),
        private_symbols: BTreeSet::new(),
        pure_modules: BTreeSet::new(),
        visibility_violations: vec![],
    };
    crate::smt::verify_module(&m).pop().unwrap()
}

/// Replace the entire implementation with an independent argument. Keep the
/// input domain and result type, never assumptions from a particular path.
pub(crate) fn vacuous(f: &FnDef, clauses: &[Expr]) -> Option<bool> {
    if clauses.is_empty() || !eligible(f) {
        return None;
    }
    let mut probe = f.clone();
    let mut name = "__arbitrary_return".to_string();
    while f.params.iter().any(|p| p.name == name) || f.ensures_bind.as_ref() == Some(&name) {
        name.push('_');
    }
    probe.params.push(Param {
        name: name.clone(),
        ty: f.ret_ty.clone(),
        mode: ParamMode::Read,
        span: f.span,
    });
    probe.body.stmts.clear();
    probe.body.tail = Some(Box::new(Expr::Var(name, f.span)));
    probe.ensures = clauses.to_vec();
    let v = prove(probe);
    match v.status {
        VerifyStatus::Proven => Some(true),
        // A result with which the contract itself faults is not accepted either.
        VerifyStatus::ProofFailed if v.counterexample.is_some() => Some(false),
        _ => None,
    }
}

// Ask if two arbitrary results can both satisfy the postconditions for one input.
// The implementation is deliberately absent from this query.
fn determinacy(f: &FnDef) -> Option<Determinacy> {
    fn rename(expr: &mut Expr, bind: &str, replacement: &str) {
        match expr {
            Expr::Var(n, _) if n == bind => replacement.clone_into(n),
            Expr::Binary { lhs, rhs, .. } => {
                rename(lhs, bind, replacement);
                rename(rhs, bind, replacement);
            }
            Expr::Unary { expr, .. } | Expr::Old(expr, _) => rename(expr, bind, replacement),
            _ => {}
        }
    }
    let bind = f.ensures_bind.as_deref()?;
    let mut probe = f.clone();
    let mut names = ["__left_result".to_owned(), "__right_result".to_owned()];
    for name in &mut names {
        while f.params.iter().any(|p| p.name == *name) || name == bind {
            name.push('_');
        }
        probe.params.push(Param {
            name: name.clone(),
            ty: f.ret_ty.clone(),
            mode: ParamMode::Read,
            span: f.span,
        });
    }
    let var = |n: usize| Expr::Var(names[n].clone(), f.span);
    let binary = |op, a, b| Expr::Binary {
        op,
        lhs: Box::new(a),
        rhs: Box::new(b),
        span: f.span,
    };
    let both = names
        .iter()
        .flat_map(|name| {
            f.ensures.iter().cloned().map(move |mut e| {
                rename(&mut e, bind, name);
                e
            })
        })
        .reduce(|a, b| binary(BinOp::And, a, b))?;
    probe.body.stmts.clear();
    probe.body.tail = Some(Box::new(var(0)));
    probe.ensures_bind = None;
    probe.ensures = vec![binary(
        BinOp::Or,
        binary(BinOp::Eq, var(0), var(1)),
        Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(both),
            span: f.span,
        },
    )];
    let result = prove(probe);
    if result.status == VerifyStatus::Proven && result.obligations_checked > 0 {
        return Some(Determinacy::Unique);
    }
    let c = result.counterexample?;
    if c.fault != "postcondition_violated" {
        return None;
    }
    let results = [
        c.values.get(&names[0])?.clone(),
        c.values.get(&names[1])?.clone(),
    ];
    let inputs = f
        .params
        .iter()
        .map(|p| Some((p.name.clone(), c.values.get(&p.name)?.clone())))
        .collect::<Option<_>>()?;
    Some(Determinacy::Multiple { inputs, results })
}

fn replacement(op: BinOp) -> Option<BinOp> {
    use BinOp::*;
    Some(match op {
        Add => Sub,
        Sub => Add,
        WrapAdd => WrapSub,
        WrapSub => WrapAdd,
        Lt => Le,
        Le => Lt,
        Gt => Ge,
        Ge => Gt,
        Eq => Ne,
        Ne => Eq,
        And => Or,
        Or => And,
        _ => return None,
    })
}

enum Site<'a> {
    Divisor(&'a mut i128),
    Binary(&'a mut BinOp, BinOp),
    Compound(&'a mut AssignOp, AssignOp),
}

impl Site<'_> {
    fn apply(self) -> (String, String) {
        let (old, new) = match self {
            Self::Divisor(n) => {
                let old = n.to_string();
                *n *= 10;
                return (old, n.to_string());
            }
            Self::Binary(op, new) => (std::mem::replace(op, new).as_str(), new.as_str()),
            Self::Compound(op, new) => (std::mem::replace(op, new).as_str(), new.as_str()),
        };
        (old.into(), new.into())
    }
}

// Visit only the body. Nested binary expressions may share a source position,
// so independently select one site by traversal order for each probe.
fn sites<'a>(block: &'a mut Block, out: &mut Vec<(Site<'a>, Span)>) {
    fn visit<'a>(e: &'a mut Expr, out: &mut Vec<(Site<'a>, Span)>) {
        if out.len() > PER_FUNCTION {
            return;
        }
        match e {
            Expr::Binary { op, lhs, rhs, span } => {
                let divisor = *op == BinOp::Div;
                if let Some(new) = replacement(*op) {
                    out.push((Site::Binary(op, new), *span));
                }
                visit(lhs, out);
                match rhs.as_mut() {
                    Expr::IntLit(n, span) => {
                        if divisor && (1..=i64::MAX as i128 / 10).contains(n) {
                            out.push((Site::Divisor(n), *span));
                        }
                    }
                    other => visit(other, out),
                }
            }
            Expr::Unary { expr, .. } => visit(expr, out),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                visit(cond, out);
                sites(then_blk, out);
                sites(else_blk, out);
            }
            _ => {}
        }
    }
    for stmt in &mut block.stmts {
        if out.len() > PER_FUNCTION {
            return;
        }
        match stmt {
            Stmt::Assign {
                value, op, span, ..
            } => {
                let new = match op {
                    AssignOp::AddAssign => Some(AssignOp::SubAssign),
                    AssignOp::SubAssign => Some(AssignOp::AddAssign),
                    AssignOp::Assign => None,
                };
                if let Some(new) = new {
                    out.push((Site::Compound(op, new), *span));
                }
                visit(value, out);
            }
            Stmt::Let { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            } => visit(value, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                visit(cond, out);
                sites(then_blk, out);
                if let Some(b) = else_blk {
                    sites(b, out);
                }
            }
            _ => {}
        }
    }
    if let Some(e) = &mut block.tail {
        visit(e, out);
    }
}

// A range-only contract often admits a stub, even for a body with no
// mutable operators. Try both a constant and a same-typed input.
fn mutate(f: &mut FnDef, index: usize) -> Option<(Span, String, String)> {
    let mut ops = Vec::new();
    sites(&mut f.body, &mut ops);
    let count = ops.len();
    if let Some((site, span)) = ops.into_iter().nth(index) {
        let (from, to) = site.apply();
        return Some((span, from, to));
    }
    let span = f.body.span;
    let result = match index - count {
        0 if f.ret_ty == TypeExpr::Bool => Expr::BoolLit(false, span),
        0 => Expr::IntLit(0, span),
        1 => Expr::Var(
            f.params.iter().find(|p| p.ty == f.ret_ty)?.name.clone(),
            span,
        ),
        _ => return None,
    };
    let to = fmt::format_expr(&result);
    f.body.stmts.clear();
    f.body.tail = Some(Box::new(result));
    Some((span, "body".into(), to))
}

fn assess_one(f: &FnDef, budget: &mut usize) -> Assessment {
    let mut report = Assessment {
        function: f.name.clone(),
        vacuous: None,
        determinacy: Determinacy::Inconclusive,
        mutants: vec![],
        truncated: false,
        warning: None,
    };
    if !eligible(f) {
        return report;
    }
    if *budget == 0 {
        report.truncated = true;
        return report;
    }
    *budget -= 1;
    report.vacuous = vacuous(f, &f.ensures);
    if report.vacuous == Some(true) {
        report.warning = Some(WARNING);
    }
    for index in 0..=PER_FUNCTION {
        let mut probe = f.clone();
        let Some((span, from, to)) = mutate(&mut probe, index) else {
            break;
        };
        if *budget == 0 || index == PER_FUNCTION {
            report.truncated = true;
            break;
        }
        *budget -= 1;
        let diff = equivalence::compare(f, &probe);
        let outcome = match diff.status {
            DiffStatus::Equivalent => Outcome::Equivalent,
            DiffStatus::Divergent => {
                let v = prove(probe);
                match (v.status, v.counterexample) {
                    (VerifyStatus::Proven, _) => {
                        report.warning = Some(WARNING);
                        Outcome::Survived
                    }
                    (VerifyStatus::ProofFailed, Some(c)) if c.fault == "postcondition_violated" => {
                        Outcome::RejectedByEnsures
                    }
                    (VerifyStatus::ProofFailed, Some(_)) => Outcome::RejectedBySafety,
                    _ => Outcome::Inconclusive,
                }
            }
            _ => Outcome::Inconclusive,
        };
        report.mutants.push(Mutant {
            line: span.line,
            col: span.col,
            from,
            to,
            outcome,
            witness: diff.counterexample,
        });
    }
    report
}

pub fn assess(m: &Module, proofs: &[FnVerification]) -> Vec<Assessment> {
    let proven: BTreeSet<_> = proofs
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.as_str())
        .collect();
    let mut budget = PER_MODULE;
    let functions = m.items.iter().filter_map(|item| match item {
        Item::Fn(f) if !f.ensures.is_empty() && proven.contains(f.name.as_str()) => Some(f),
        _ => None,
    });
    // Give the original mutation checks first use of the shared module budget.
    let mut rows: Vec<_> = functions
        .clone()
        .map(|f| assess_one(f, &mut budget))
        .collect();
    for (f, row) in functions.zip(&mut rows) {
        if !eligible(f) {
            continue;
        }
        if budget == 0 {
            row.truncated = true;
            continue;
        }
        budget -= 1;
        row.determinacy = determinacy(f).unwrap_or(Determinacy::Inconclusive);
    }
    rows
}

/// Preserve the existing JSON schema and the cost of ordinary checks unless
/// the caller explicitly requested the additional queries.
pub(crate) fn append_json(mut json: String, rows: Option<&[Assessment]>) -> String {
    if let Some(rows) = rows {
        json.truncate(json.rfind('}').expect("report is a JSON object"));
        write!(
            json,
            ",\"contract_strength\":{}}}",
            serde_json::to_string(rows).unwrap()
        )
        .unwrap();
    }
    json
}

pub(crate) fn human(rows: &[Assessment]) -> String {
    let mut out = String::new();
    for row in rows {
        let name = &row.function;
        if let Some(code) = row.warning {
            writeln!(out, "  [{code}] {name} — {}", row.reason()).unwrap();
        }
        let independent = match row.vacuous {
            Some(true) => "unrestricted",
            Some(false) => "constrained",
            None => "inconclusive",
        };
        writeln!(
            out,
            "  {name} — result {independent}, {} mutations{}",
            row.mutants.len(),
            if row.truncated {
                " (budget reached)"
            } else {
                ""
            }
        )
        .unwrap();
        match &row.determinacy {
            Determinacy::Unique => writeln!(out, "    unique result per input"),
            Determinacy::Multiple { inputs, results } => {
                writeln!(out, "    allowed results {results:?} for {inputs:?}")
            }
            Determinacy::Inconclusive => writeln!(out, "    result uniqueness inconclusive"),
        }
        .unwrap();
        for m in &row.mutants {
            writeln!(
                out,
                "    {}:{} {} → {}  {:?} {:?}",
                m.line, m.col, m.from, m.to, m.outcome, m.witness
            )
            .unwrap();
        }
    }
    out
}
