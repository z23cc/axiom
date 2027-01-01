//! Scalar source equivalence. Keep the return bits and the first runtime fault
//! separate: an ignored intermediate can trap, a short-circuited RHS cannot.
use super::*;
use std::fmt::Write;

const ZERO: &str = "(_ bv0 64)";
const OK: &str = "#b00";
const OVERFLOW: &str = "#b01";
const UNDERFLOW: &str = "#b10";
const DIV_ZERO: &str = "#b11";
const FAULT: &str = "(_ BitVec 2)";
const BITS: &str = "(_ BitVec 64)";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bool,
    Signed,
    Unsigned,
}

impl Kind {
    fn of(ty: &TypeExpr) -> Option<Self> {
        match ty {
            TypeExpr::Bool => Some(Self::Bool),
            TypeExpr::I64 => Some(Self::Signed),
            TypeExpr::U64 => Some(Self::Unsigned),
            _ => None,
        }
    }

    fn sort(self) -> &'static str {
        if self == Self::Bool { "Bool" } else { BITS }
    }

    fn show(self, value: &str) -> String {
        if let Some(bits) = value
            .strip_prefix("#x")
            .and_then(|x| u64::from_str_radix(x, 16).ok())
        {
            if self == Self::Signed {
                (bits as i64).to_string()
            } else {
                bits.to_string()
            }
        } else {
            value.to_owned()
        }
    }
}

#[derive(Clone)]
struct Value {
    term: String,
    kind: Kind,
}

impl Value {
    fn conform(self, kind: Kind) -> Option<Self> {
        (self.kind == kind || (self.kind == Kind::Unsigned && kind == Kind::Signed))
            .then_some(Self { kind, ..self })
    }
}

#[derive(Clone)]
struct State {
    vars: BTreeMap<String, Value>,
    fault: String,
}

impl State {
    fn new() -> Self {
        Self {
            vars: BTreeMap::new(),
            fault: OK.into(),
        }
    }
}

struct Encoder {
    smt: String,
    next: usize,
    guards: Vec<String>,
}

impl Encoder {
    fn new() -> Self {
        Self {
            smt: "(set-option :rlimit 20000000)\n(set-logic QF_BV)\n".into(),
            next: 0,
            guards: Vec::new(),
        }
    }

    // Use names at every node so repeated assignments do not expand exponentially.
    fn bind(&mut self, sort: &str, body: String) -> String {
        let name = format!("__v{}", self.next);
        self.next += 1;
        writeln!(self.smt, "(define-fun {name} () {sort} {body})").unwrap();
        name
    }

    fn value(&mut self, kind: Kind, body: String) -> Value {
        Value {
            term: self.bind(kind.sort(), body),
            kind,
        }
    }

    fn trap_if(&mut self, state: &mut State, condition: String, code: &str) {
        let prior = &state.fault;
        state.fault = self.bind(
            FAULT,
            format!("(ite (and (= {prior} {OK}) {condition}) {code} {prior})"),
        );
    }

    fn binary(&mut self, op: BinOp, lhs: Value, rhs: Value, state: &mut State) -> Option<Value> {
        use BinOp::*;
        let (a, b) = (lhs.term, rhs.term);
        if lhs.kind.sort() != rhs.kind.sort() {
            return None;
        }
        if let Eq | Ne = op {
            let cmp = if op == Eq { "=" } else { "distinct" };
            return Some(self.value(Kind::Bool, format!("({cmp} {a} {b})")));
        }
        if lhs.kind == Kind::Bool {
            return None;
        }
        let signed = lhs.kind == Kind::Signed || rhs.kind == Kind::Signed;
        let kind = if signed { Kind::Signed } else { Kind::Unsigned };
        let bv_op = match op {
            Add | WrapAdd => "bvadd",
            Sub | WrapSub => "bvsub",
            Mul | WrapMul => "bvmul",
            // Like the interpreter's i128 quotient cast to i64, bvsdiv
            // truncates toward zero and wraps MIN / -1 to MIN.
            Div if signed => "bvsdiv",
            Mod if signed => "bvsrem",
            Div => "bvudiv",
            Mod => "bvurem",
            BitAnd => "bvand",
            BitOr => "bvor",
            BitXor => "bvxor",
            Shl => "bvshl",
            Shr if signed => "bvashr",
            Shr => "bvlshr",
            Lt | Le | Gt | Ge => {
                let cmp = match op {
                    Lt => "lt",
                    Le => "le",
                    Gt => "gt",
                    _ => "ge",
                };
                let sign = if signed { "s" } else { "u" };
                return Some(self.value(Kind::Bool, format!("(bv{sign}{cmp} {a} {b})")));
            }
            _ => return None,
        };
        let b = if matches!(op, Shl | Shr) {
            format!("(bvand {b} (_ bv63 64))")
        } else {
            b
        };
        let result = self.value(kind, format!("({bv_op} {a} {b})"));
        match op {
            Div | Mod => self.trap_if(state, format!("(= {b} {ZERO})"), DIV_ZERO),
            Add | Sub | Mul => {
                // One extra bit suffices for add/sub, multiplication needs the full product.
                let width = if op == Mul { 64 } else { 1 };
                let ext = if signed { "sign_extend" } else { "zero_extend" };
                let widen = |x: &str| format!("((_ {ext} {width}) {x})");
                let exact = format!("({bv_op} {} {})", widen(&a), widen(&b));
                let code = if !signed && op == Sub {
                    UNDERFLOW
                } else {
                    OVERFLOW
                };
                self.trap_if(
                    state,
                    format!("(distinct {exact} {})", widen(&result.term)),
                    code,
                );
            }
            _ => {}
        }
        Some(result)
    }

    fn select(&mut self, cond: &str, yes: Value, no: Value) -> Option<Value> {
        if yes.kind.sort() != no.kind.sort() {
            return None;
        }
        let kind = if no.kind == Kind::Signed {
            Kind::Signed
        } else {
            yes.kind
        };
        Some(self.value(kind, format!("(ite {cond} {} {})", yes.term, no.term)))
    }

    fn join_fault(&mut self, cond: &str, yes: &State, no: &State) -> String {
        self.bind(FAULT, format!("(ite {cond} {} {})", yes.fault, no.fault))
    }

    fn expr(&mut self, expr: &Expr, state: &mut State) -> Option<Value> {
        match expr {
            Expr::IntLit(n, _) if (i64::MIN as i128..=u64::MAX as i128).contains(n) => {
                Some(Value {
                    kind: if *n < 0 { Kind::Signed } else { Kind::Unsigned },
                    term: format!("(_ bv{} 64)", *n as u64),
                })
            }
            Expr::BoolLit(b, _) => Some(Value {
                kind: Kind::Bool,
                term: b.to_string(),
            }),
            Expr::Var(name, _) => state.vars.get(name).cloned(),
            Expr::Unary { op, expr, .. } => {
                let v = self.expr(expr, state)?;
                match op {
                    UnaryOp::Neg if v.kind != Kind::Bool && op.can_fault(expr) => {
                        let zero = Value {
                            kind: Kind::Signed,
                            term: ZERO.into(),
                        };
                        self.binary(BinOp::Sub, zero, v, state)
                    }
                    UnaryOp::Neg if v.kind != Kind::Bool => {
                        Some(self.value(Kind::Signed, format!("(bvneg {})", v.term)))
                    }
                    UnaryOp::Not if v.kind == Kind::Bool => {
                        Some(self.value(Kind::Bool, format!("(not {})", v.term)))
                    }
                    _ => None,
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let a = self.expr(lhs, state)?;
                if matches!(op, BinOp::And | BinOp::Or) {
                    let cond = a.conform(Kind::Bool)?.term;
                    let mut right = state.clone();
                    let b = self.expr(rhs, &mut right)?.conform(Kind::Bool)?;
                    let op = if *op == BinOp::And {
                        state.fault = self.join_fault(&cond, &right, state);
                        "and"
                    } else {
                        state.fault = self.join_fault(&cond, state, &right);
                        "or"
                    };
                    return Some(self.value(Kind::Bool, format!("({op} {cond} {})", b.term)));
                }
                let b = self.expr(rhs, state)?;
                self.binary(*op, a, b, state)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                // A return in expression position exits the enclosing function.
                // Keep expression branches value-only until that flow is modeled.
                if !then_blk.stmts.is_empty() || !else_blk.stmts.is_empty() {
                    return None;
                }
                let cond = self.expr(cond, state)?.conform(Kind::Bool)?.term;
                let (mut yes, mut no) = (state.clone(), state.clone());
                let t = self.expr(then_blk.tail.as_deref()?, &mut yes)?;
                let e = self.expr(else_blk.tail.as_deref()?, &mut no)?;
                state.fault = self.join_fault(&cond, &yes, &no);
                self.select(&cond, t, e)
            }
            _ => None,
        }
    }

    fn join(&mut self, cond: &str, state: &mut State, yes: &State, no: &State) -> Option<()> {
        state.fault = self.join_fault(cond, yes, no);
        for (name, var) in &mut state.vars {
            let (t, e) = (yes.vars.get(name)?, no.vars.get(name)?);
            if t.term != e.term {
                *var = self.select(cond, t.clone(), e.clone())?;
            } else {
                *var = t.clone();
            }
        }
        Some(())
    }

    // The outer Option means supported, the inner Option distinguishes a return
    // from a statement block that falls through.
    fn block(&mut self, block: &Block, state: &mut State) -> Option<Option<Value>> {
        for (i, stmt) in block.stmts.iter().enumerate() {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    let mut v = self.expr(value, state)?;
                    if let Some(ty) = ty {
                        v = v.conform(Kind::of(ty)?)?;
                    }
                    if state.vars.insert(name.clone(), v).is_some() {
                        return None;
                    }
                }
                Stmt::Assign {
                    target: LValue::Var(name, _),
                    op,
                    value,
                    ..
                } => {
                    let old = state.vars.get(name)?.clone();
                    let kind = old.kind;
                    let rhs = self.expr(value, state)?;
                    let v = match op {
                        AssignOp::Assign => rhs,
                        AssignOp::AddAssign => self.binary(BinOp::Add, old, rhs, state)?,
                        AssignOp::SubAssign => self.binary(BinOp::Sub, old, rhs, state)?,
                    };
                    state.vars.insert(name.clone(), v.conform(kind)?);
                }
                Stmt::Return { value: Some(v), .. } => return Some(Some(self.expr(v, state)?)),
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let cond = self.expr(cond, state)?.conform(Kind::Bool)?.term;
                    let (mut yes, mut no) = (state.clone(), state.clone());
                    let t = self.block(then_blk, &mut yes)?;
                    let e = if let Some(b) = else_blk {
                        self.block(b, &mut no)?
                    } else {
                        None
                    };
                    match (t, e) {
                        (None, None) => self.join(&cond, state, &yes, &no)?,
                        (Some(t), Some(e))
                            if then_blk.tail.is_none() && else_blk.as_ref()?.tail.is_none() =>
                        {
                            state.fault = self.join_fault(&cond, &yes, &no);
                            return Some(Some(self.select(&cond, t, e)?));
                        }
                        (Some(t), None)
                            if then_blk.tail.is_none() && i + 1 == block.stmts.len() =>
                        {
                            let e = self.expr(block.tail.as_deref()?, &mut no)?;
                            state.fault = self.join_fault(&cond, &yes, &no);
                            return Some(Some(self.select(&cond, t, e)?));
                        }
                        _ => return None,
                    }
                }
                Stmt::While { cond, body, .. } => self.triangular(cond, body, state)?,
                _ => return None,
            }
        }
        match block.tail.as_deref() {
            Some(expr) => Some(Some(self.expr(expr, state)?)),
            None => Some(None),
        }
    }

    // Exact summary for: while i < n { sum += i; i += 1; }.
    // Prove i starts at zero and n <= 2^32 independently under the original
    // preconditions. The index and n*(n-1) then fit in u64. Since every term
    // is nonnegative, overflow occurs iff adding the full sum overflows.
    fn triangular(&mut self, cond: &Expr, body: &Block, state: &mut State) -> Option<()> {
        let Expr::Binary {
            op: BinOp::Lt,
            lhs,
            rhs,
            ..
        } = cond
        else {
            return None;
        };
        let (Expr::Var(i, _), Expr::Var(n, _)) = (lhs.as_ref(), rhs.as_ref()) else {
            return None;
        };
        let [
            Stmt::Assign {
                target: LValue::Var(sum, _),
                op: AssignOp::AddAssign,
                value: Expr::Var(j, _),
                ..
            },
            Stmt::Assign {
                target: LValue::Var(k, _),
                op: AssignOp::AddAssign,
                value: Expr::IntLit(1, _),
                ..
            },
        ] = body.stmts.as_slice()
        else {
            return None;
        };
        if body.tail.is_some() || i != j || i != k || sum == i || sum == n || i == n {
            return None;
        }
        let idx = state.vars.get(i)?.clone().conform(Kind::Unsigned)?;
        let limit = state.vars.get(n)?.clone().conform(Kind::Unsigned)?;
        let acc = state.vars.get(sum)?.clone().conform(Kind::Unsigned)?;
        let m = &limit.term;
        self.guards.push(format!(
            "(and (= {} {ZERO}) (bvule {m} (_ bv4294967296 64)))",
            idx.term
        ));
        // At m=0, the product is zero even with the modular predecessor.
        let delta = self.value(
            Kind::Unsigned,
            format!("(bvlshr (bvmul {m} (bvsub {m} (_ bv1 64))) (_ bv1 64))"),
        );
        // The optimizer writes this number as a product that is no larger than it. That both are the
        // same for every m up to 2^32 is true, but too hard to find by looking at the bits.
        let odd = format!("(bvadd (bvsub {m} (_ bv1 64)) (bvurem {m} (_ bv2 64)))");
        writeln!(
            self.smt,
            "(assert (=> (bvule {m} (_ bv4294967296 64)) (= {} (bvmul (bvudiv {m} (_ bv2 64)) {odd}))))",
            delta.term
        )
        .unwrap();
        let result = self.binary(BinOp::Add, acc, delta, state)?;
        state.vars.insert(sum.clone(), result);
        state.vars.insert(i.clone(), limit);
        Some(())
    }
}

impl Encoder {
    fn domain(&mut self, f: &FnDef, state: &State) -> Option<String> {
        let mut state = state.clone();
        let mut clauses = vec!["true".to_string()];
        for req in &f.requires {
            clauses.push(self.expr(req, &mut state)?.conform(Kind::Bool)?.term);
        }
        Some(format!(
            "(and (= {} {OK}) {})",
            state.fault,
            clauses.join(" ")
        ))
    }

    fn query(&self, condition: &str, model: Option<&str>) -> Result<z3_pool::Z3Reply, String> {
        let query = format!("{}(assert {condition})\n(check-sat)\n", self.smt);
        let answer = crate::verify::solver::query(&query, model)?;
        match answer.status.as_str() {
            "sat" | "unsat" => Ok(answer),
            status => Err(format!("inconclusive solver result ({status})")),
        }
    }
}

pub(super) fn compare(old: &FnDef, new: &FnDef) -> FnDiffResult {
    let mut result = FnDiffResult {
        fn_name: old.name.clone(),
        status: DiffStatus::Unchecked,
        contract_preserved: false,
        counterexample: BTreeMap::new(),
        detail: String::new(),
    };
    if let Err(reason) = check(old, new, &mut result) {
        result.detail = reason;
    }
    result
}

fn check(old: &FnDef, new: &FnDef, result: &mut FnDiffResult) -> Result<(), String> {
    let supported = |f: &FnDef| {
        f.uses.is_empty()
            && f.fails.is_empty()
            && f.type_params.is_empty()
            && f.params.iter().all(|p| p.mode == ParamMode::Read)
    };
    if !supported(old) || !supported(new) || old.ret_ty != new.ret_ty {
        return Err("unsupported effects, parameter mode, generic or return type change".into());
    }
    let ret = Kind::of(&old.ret_ty).ok_or("unsupported return type")?;
    let mut encoder = Encoder::new();
    let (mut a, mut b) = (State::new(), State::new());
    let mut inputs = Vec::new();
    for (i, (p, q)) in old.params.iter().zip(&new.params).enumerate() {
        if p.ty != q.ty {
            return Err("parameter type changed".into());
        }
        let kind = Kind::of(&p.ty).ok_or("unsupported parameter type")?;
        let term = format!("__arg{i}");
        writeln!(encoder.smt, "(declare-const {term} {})", kind.sort()).unwrap();
        let v = Value { kind, term };
        inputs.push((&p.name, v.clone()));
        a.vars.insert(p.name.clone(), v.clone());
        b.vars.insert(q.name.clone(), v);
    }
    let old_domain = encoder
        .domain(old, &a)
        .ok_or("unsupported original precondition")?;
    let new_domain = encoder
        .domain(new, &b)
        .ok_or("unsupported replacement precondition")?;
    if !old.requires.is_empty() {
        if encoder.query(&old_domain, None)?.status != "sat" {
            return Err("original preconditions admit no inputs".into());
        }
        writeln!(encoder.smt, "(assert {old_domain})").unwrap();
    }
    if !new.requires.is_empty()
        && encoder.query(&format!("(not {new_domain})"), None)?.status == "sat"
    {
        result.status = DiffStatus::ContractWeakened;
        result.detail = "replacement preconditions reject a previously valid input".into();
        return Ok(());
    }
    result.contract_preserved = true;

    let mut body = |f: &FnDef, state: &mut State| {
        encoder
            .block(&f.body, state)
            .flatten()
            .and_then(|v| v.conform(ret))
            .ok_or("unsupported body, call, loop or scalar type")
    };
    let before = body(old, &mut a)?;
    let after = body(new, &mut b)?;
    if !encoder.guards.is_empty() {
        let condition = format!("(not (and {}))", encoder.guards.join(" "));
        if encoder.query(&condition, None)?.status != "unsat" {
            return Err("loop summary requires a zero initial index and a proven bound".into());
        }
    }
    let differs = format!(
        "(or (distinct {} {}) (and (= {} {OK}) (distinct {} {})))",
        a.fault, b.fault, a.fault, before.term, after.term
    );
    let mut symbols: Vec<_> = inputs.iter().map(|(_, v)| v.term.as_str()).collect();
    for (label, value, fault) in [("__old", before, a.fault), ("__new", after, b.fault)] {
        writeln!(
            encoder.smt,
            "(define-fun {label}_result () {} {})",
            ret.sort(),
            value.term
        )
        .unwrap();
        writeln!(encoder.smt, "(define-fun {label}_fault () {FAULT} {fault})").unwrap();
    }
    symbols.extend(["__old_result", "__new_result", "__old_fault", "__new_fault"]);
    let model = format!("(get-value ({}))", symbols.join(" "));
    let reply = encoder.query(&differs, Some(&model))?;
    if reply.status == "unsat" {
        result.status = DiffStatus::Equivalent;
        result.detail = "The solver proved equal results and faults for all inputs satisfying the original preconditions".into();
    } else {
        result.status = DiffStatus::Divergent;
        result.detail = "The solver found different return values or runtime faults".into();
        let values = parse_z3_get_value(&reply.model_raw);
        for (name, v) in inputs {
            if let Some(bits) = values.get(&v.term) {
                result
                    .counterexample
                    .insert(name.clone(), v.kind.show(bits));
            }
        }
        for label in ["old", "new"] {
            let key = format!("{label}_result");
            let value = match values.get(&format!("__{label}_fault")).map(String::as_str) {
                Some(OVERFLOW) => "overflow".into(),
                Some(UNDERFLOW) => "underflow".into(),
                Some(DIV_ZERO) => "division by zero".into(),
                _ => match values.get(&format!("__{key}")) {
                    Some(bits) => ret.show(bits),
                    None => continue,
                },
            };
            result.counterexample.insert(key, value);
        }
    }
    Ok(())
}
