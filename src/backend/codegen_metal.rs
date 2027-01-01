//! Axiom `@gpu fn` -> Apple Metal Shading Language (MSL) Compiler.
//!
//! The compiled CPU function defines what a kernel means. A kernel is only
//! given to Metal when every operation has an exact MSL equivalent, and the
//! decision is made here, from types, before anything is dispatched:
//!
//! - `Direct`: no operation can fault, so one pass writes in place.
//! - `Checked`: a first pass finds the lowest row that would fault without
//!   writing anything. A second pass writes the rows before it and the CPU
//!   continues from that row, raising the ordinary fault.
//! - `CpuOnly`: MSL cannot reproduce the result, for example `f64`.

use crate::ast::*;
use std::collections::HashMap;

/// Name the runtime looks up in the source of every `Checked` kernel.
const FIRST_FAULT_KERNEL: &str = "axiom_first_fault";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuKernelBody {
    Direct(String),
    Checked(String),
    /// Reason reported by `AXIOM_GPU_TRACE`.
    CpuOnly(&'static str),
}

#[derive(Clone, Debug)]
pub struct CompiledGpuKernel {
    pub kernel_name: String,
    pub body: GpuKernelBody,
    /// Loop free with at most two arithmetic operators.
    pub short: bool,
}

pub(crate) fn kernel_prefix(columns: usize) -> &'static str {
    if columns == 1 {
        "axiom_kernel_"
    } else {
        "axiom_kernel2_"
    }
}

/// Compile a `@gpu fn` mapping `columns` table columns (1 or 2) and an optional
/// scalar argument onto the first of those columns.
pub fn compile_gpu_fn(f: &FnDef, columns: usize) -> Result<CompiledGpuKernel, String> {
    if f.params.len() < columns || f.params.len() > columns + 1 {
        return Err(if columns == 1 {
            format!(
                "@gpu fn `{}` must take 1 or 2 scalar u64/i64 parameters (elem[, arg])",
                f.name
            )
        } else {
            format!(
                "dual-column @gpu fn `{}` must take 2 or 3 scalar parameters (col_a, col_b[, arg])",
                f.name
            )
        });
    }
    let kernel_name = format!("{}{}", kernel_prefix(columns), f.name);
    let mut emitter = Emitter::default();
    let body = match emitter.function(f) {
        Ok(()) => {
            let source = emitter.finish(f, columns, &kernel_name);
            if emitter.can_fault {
                GpuKernelBody::Checked(source)
            } else {
                GpuKernelBody::Direct(source)
            }
        }
        Err(reason) => GpuKernelBody::CpuOnly(reason),
    };
    Ok(CompiledGpuKernel {
        kernel_name,
        short: !matches!(body, GpuKernelBody::CpuOnly(_))
            && !emitter.has_loop
            && emitter.arithmetic_ops <= 2,
        body,
    })
}

/// Both integer types are `ulong` in MSL, where signed overflow is undefined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ty {
    U64,
    I64,
    Bool,
}

impl Ty {
    fn of(mut ty: &TypeExpr) -> Result<Ty, &'static str> {
        while let TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) = ty {
            ty = inner;
        }
        match ty {
            TypeExpr::U64 | TypeExpr::Key(_) => Ok(Ty::U64),
            TypeExpr::I64 => Ok(Ty::I64),
            TypeExpr::Bool => Ok(Ty::Bool),
            TypeExpr::F64 => Err("f64"),
            _ => Err("type"),
        }
    }

    fn msl(self) -> &'static str {
        if self == Ty::Bool { "bool" } else { "ulong" }
    }
}

/// An MSL operand without side effects: a literal or the name of a local.
#[derive(Clone, Debug)]
struct Val {
    code: String,
    ty: Ty,
}

impl Val {
    fn new(code: impl Into<String>, ty: Ty) -> Val {
        Val {
            code: code.into(),
            ty,
        }
    }

    /// The conversions `emit_llvm_coerce` performs.
    fn coerce(self, ty: Ty) -> Val {
        match (self.ty == Ty::Bool, ty == Ty::Bool) {
            (true, false) => Val::new(format!("ulong({})", self.code), ty),
            (false, true) => Val::new(format!("({} != 0ul)", self.code), ty),
            _ => Val::new(self.code, ty),
        }
    }
}

type Env = HashMap<String, Val>;

/// Statement by statement emission keeps evaluation order, short circuits and
/// statements inside `if` expressions identical to the SSA lowering. Locals get
/// fresh names, since `let x = x + 1` reads the new `x` in C++ and Axiom names
/// may be MSL keywords.
#[derive(Default)]
struct Emitter {
    out: String,
    next: usize,
    can_fault: bool,
    has_loop: bool,
    arithmetic_ops: usize,
    ret: Option<Ty>,
}

type Emit<T> = Result<T, &'static str>;

impl Emitter {
    fn line(&mut self, code: &str) {
        self.out.push_str("    ");
        self.out.push_str(code);
        self.out.push('\n');
    }

    fn name(&mut self) -> String {
        self.next += 1;
        format!("v{}", self.next)
    }

    fn temp(&mut self, ty: Ty, init: &str) -> Val {
        let name = self.name();
        self.line(&format!("const {} {name} = {init};", ty.msl()));
        Val::new(name, ty)
    }

    fn variable(&mut self, ty: Ty, init: &str) -> Val {
        let name = self.name();
        self.line(&format!("{} {name} = {init};", ty.msl()));
        Val::new(name, ty)
    }

    fn fault_if(&mut self, condition: &str) {
        self.can_fault = true;
        self.line(&format!(
            "if (CHECK && {condition}) {{ fault = true; return 0ul; }}"
        ));
    }

    fn function(&mut self, f: &FnDef) -> Emit<()> {
        let mut env = Env::new();
        for (i, p) in f.params.iter().enumerate() {
            let ty = Ty::of(&p.ty)?;
            // A bool slot holds its value in the lowest bit, as in table loads.
            let slot = if ty == Ty::Bool {
                format!("(p{i} & 1ul) != 0ul")
            } else {
                format!("p{i}")
            };
            let val = self.temp(ty, &slot);
            env.insert(p.name.clone(), val);
        }
        self.ret = Some(Ty::of(&f.ret_ty)?);
        let (value, terminated) = self.block(&f.body, &env)?;
        if !terminated {
            self.return_value(value);
        }
        Ok(())
    }

    fn return_value(&mut self, value: Option<Val>) {
        let ret = self.ret.unwrap_or(Ty::U64);
        let slot = value
            .unwrap_or_else(|| Val::new("0ul", Ty::U64))
            .coerce(ret)
            .coerce(Ty::U64);
        self.line(&format!("return {};", slot.code));
    }

    /// Returns the tail value and whether control cannot reach the end.
    fn block(&mut self, blk: &Block, outer: &Env) -> Emit<(Option<Val>, bool)> {
        let mut env = outer.clone();
        for stmt in &blk.stmts {
            if self.stmt(stmt, &mut env)? {
                return Ok((None, true));
            }
        }
        match &blk.tail {
            Some(tail) => Ok((self.expr(tail, &env)?, false)),
            None => Ok((None, false)),
        }
    }

    fn stmt(&mut self, stmt: &Stmt, env: &mut Env) -> Emit<bool> {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let mut val = self.value(value, env)?;
                if let Some(ty) = ty {
                    val = val.coerce(Ty::of(ty)?);
                }
                let var = self.variable(val.ty, &val.code);
                env.insert(name.clone(), var);
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let LValue::Var(name, _) = target else {
                    return Err("assignment");
                };
                let rhs = self.value(value, env)?;
                let var = env.get(name).cloned().ok_or("variable")?;
                let rhs = rhs.coerce(var.ty);
                let result = match op {
                    AssignOp::Assign => rhs,
                    AssignOp::AddAssign => self.binary(BinOp::Add, var.clone(), rhs)?,
                    AssignOp::SubAssign => self.binary(BinOp::Sub, var.clone(), rhs)?,
                };
                self.line(&format!("{} = {};", var.code, result.code));
            }
            Stmt::Return { value, .. } => {
                let value = match value {
                    Some(value) => self.expr(value, env)?,
                    None => None,
                };
                self.return_value(value);
                return Ok(true);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let cond = self.value(cond, env)?.coerce(Ty::Bool);
                self.line(&format!("if ({}) {{", cond.code));
                let (_, then_ends) = self.block(then_blk, env)?;
                self.line("} else {");
                let else_ends = match else_blk {
                    Some(blk) => self.block(blk, env)?.1,
                    None => false,
                };
                self.line("}");
                return Ok(then_ends && else_ends);
            }
            Stmt::While { cond, body, .. } => {
                self.has_loop = true;
                self.line("while (true) {");
                let cond = self.value(cond, env)?.coerce(Ty::Bool);
                self.line(&format!("if (!{}) break;", cond.code));
                self.block(body, env)?;
                self.line("}");
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.has_loop = true;
                let start = self.value(start, env)?;
                let end = self.value(end, env)?;
                let ty = if start.ty == Ty::I64 || end.ty == Ty::I64 {
                    Ty::I64
                } else {
                    Ty::U64
                };
                // The bound is evaluated once, even if the body changes its inputs.
                let index = self.variable(ty, &start.coerce(ty).code);
                let end = self.temp(ty, &end.coerce(ty).code);
                let cast = if ty == Ty::I64 { "(long)" } else { "" };
                self.line(&format!(
                    "for (; {cast}{i} < {cast}{end}; {i}++) {{",
                    i = index.code,
                    end = end.code
                ));
                let mut body_env = env.clone();
                body_env.insert(var.clone(), index);
                self.block(body, &body_env)?;
                self.line("}");
            }
            Stmt::Break(_) => {
                self.line("break;");
                return Ok(true);
            }
            Stmt::Continue(_) => {
                self.line("continue;");
                return Ok(true);
            }
            Stmt::ExprStmt {
                expr: Expr::Call { callee, args, .. },
                ..
            } if callee == "assert" && args.len() == 1 => {
                let holds = self.value(&args[0].expr, env)?.coerce(Ty::Bool);
                self.fault_if(&format!("!{}", holds.code));
            }
            Stmt::ExprStmt { expr, .. } => {
                self.expr(expr, env)?;
            }
            Stmt::ParFor { .. } | Stmt::Parallel { .. } | Stmt::Spawn { .. } => {
                return Err("parallel");
            }
            Stmt::Arena { .. } => return Err("arena"),
            Stmt::ForIn { .. } => return Err("for_in"),
            Stmt::Fail { .. } => return Err("fail"),
        }
        Ok(false)
    }

    /// An expression without a value only occurs where control has left the
    /// block, so the placeholder is never observed.
    fn value(&mut self, e: &Expr, env: &Env) -> Emit<Val> {
        Ok(self
            .expr(e, env)?
            .unwrap_or_else(|| Val::new("0ul", Ty::U64)))
    }

    fn expr(&mut self, e: &Expr, env: &Env) -> Emit<Option<Val>> {
        Ok(Some(match e {
            Expr::IntLit(v, _) => {
                let ty = if *v >= 0 { Ty::U64 } else { Ty::I64 };
                Val::new(format!("{}ul", *v as u64), ty)
            }
            Expr::BoolLit(b, _) => Val::new(if *b { "true" } else { "false" }, Ty::Bool),
            Expr::FloatLit(..) => return Err("f64"),
            // Copied because a later operand may contain an assignment.
            Expr::Var(name, _) => {
                let var = env.get(name).cloned().ok_or("variable")?;
                self.temp(var.ty, &var.code)
            }
            Expr::Unary { op, expr, .. } => {
                let val = self.value(expr, env)?;
                match op {
                    UnaryOp::Not => self.temp(Ty::Bool, &format!("!{}", val.coerce(Ty::Bool).code)),
                    UnaryOp::Neg if op.can_fault(expr) => {
                        self.binary(BinOp::Sub, Val::new("0ul", Ty::I64), val)?
                    }
                    UnaryOp::Neg => {
                        self.temp(Ty::I64, &format!("0ul - {}", val.coerce(Ty::I64).code))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, .. } if matches!(op, BinOp::And | BinOp::Or) => {
                let lhs = self.value(lhs, env)?.coerce(Ty::Bool);
                let result = self.variable(Ty::Bool, &lhs.code);
                let negate = if *op == BinOp::And { "" } else { "!" };
                self.line(&format!("if ({negate}{}) {{", result.code));
                let rhs = self.value(rhs, env)?.coerce(Ty::Bool);
                self.line(&format!("{} = {};", result.code, rhs.code));
                self.line("}");
                result
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let lhs = self.value(lhs, env)?;
                let rhs = self.value(rhs, env)?;
                self.binary(*op, lhs, rhs)?
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => return self.if_expr(cond, then_blk, else_blk, env),
            Expr::Call { .. } | Expr::MethodCall { .. } | Expr::MethodCallExpr { .. } => {
                return Err("call");
            }
            _ => return Err("expression"),
        }))
    }

    fn if_expr(
        &mut self,
        cond: &Expr,
        then_blk: &Block,
        else_blk: &Block,
        env: &Env,
    ) -> Emit<Option<Val>> {
        let cond = self.value(cond, env)?.coerce(Ty::Bool);
        // The branches decide the type of the result declared before them.
        let before = std::mem::take(&mut self.out);
        let (then_val, _) = self.block(then_blk, env)?;
        let then_code = std::mem::take(&mut self.out);
        let (else_val, _) = self.block(else_blk, env)?;
        let else_code = std::mem::replace(&mut self.out, before);
        // Same rule as `join_branch_ty` in the SSA lowering.
        let ty = match (&then_val, &else_val) {
            (Some(a), Some(b)) if a.ty == Ty::I64 || b.ty == Ty::I64 => Some(Ty::I64),
            (Some(v), _) | (None, Some(v)) => Some(v.ty),
            (None, None) => None,
        };
        let result = ty.map(|ty| {
            let zero = Val::new("0ul", Ty::U64).coerce(ty);
            self.variable(ty, &zero.code)
        });
        self.line(&format!("if ({}) {{", cond.code));
        for (code, val, end) in [
            (then_code, then_val, "} else {"),
            (else_code, else_val, "}"),
        ] {
            self.out.push_str(&code);
            if let (Some(result), Some(val)) = (&result, val) {
                let val = val.coerce(result.ty);
                self.line(&format!("{} = {};", result.code, val.code));
            }
            self.line(end);
        }
        Ok(result)
    }

    fn binary(&mut self, op: BinOp, lhs: Val, rhs: Val) -> Emit<Val> {
        let compares = matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        );
        if compares && (lhs.ty == Ty::Bool || rhs.ty == Ty::Bool) {
            let (a, b) = (lhs.coerce(Ty::Bool).code, rhs.coerce(Ty::Bool).code);
            return Ok(self.temp(Ty::Bool, &format!("{a} {} {b}", op.as_str())));
        }
        // One signed operand makes the operation signed, unlike in C++.
        let signed = lhs.ty == Ty::I64 || rhs.ty == Ty::I64;
        let ty = if signed { Ty::I64 } else { Ty::U64 };
        let (a, b) = (lhs.coerce(ty).code, rhs.coerce(ty).code);
        if matches!(
            op,
            BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::WrapAdd
                | BinOp::WrapSub
                | BinOp::WrapMul
                | BinOp::Div
                | BinOp::Mod
        ) {
            self.arithmetic_ops += 1;
        }
        let cast = if signed { "(long)" } else { "" };
        Ok(match op {
            BinOp::Add | BinOp::WrapAdd => {
                let r = self.temp(ty, &format!("{a} + {b}")).code;
                if op == BinOp::Add {
                    self.fault_if(&if signed {
                        format!("(long)(({a} ^ {r}) & ({b} ^ {r})) < 0")
                    } else {
                        format!("{r} < {a}")
                    });
                }
                Val::new(r, ty)
            }
            BinOp::Sub | BinOp::WrapSub => {
                let r = self.temp(ty, &format!("{a} - {b}")).code;
                if op == BinOp::Sub {
                    self.fault_if(&if signed {
                        format!("(long)(({a} ^ {b}) & ({a} ^ {r})) < 0")
                    } else {
                        format!("{a} < {b}")
                    });
                }
                Val::new(r, ty)
            }
            BinOp::Mul | BinOp::WrapMul => {
                let r = self.temp(ty, &format!("{a} * {b}")).code;
                if op == BinOp::Mul {
                    self.fault_if(&if signed {
                        format!("mulhi((long){a}, (long){b}) != ((long){r} >> 63)")
                    } else {
                        format!("mulhi({a}, {b}) != 0ul")
                    });
                }
                Val::new(r, ty)
            }
            BinOp::Div | BinOp::Mod => {
                if b == "0ul" || !b.ends_with("ul") {
                    self.fault_if(&format!("{b} == 0ul"));
                }
                if signed {
                    let min = 1u64 << 63;
                    self.fault_if(&format!("{a} == {min}ul && {b} == {}ul", u64::MAX));
                }
                let op = op.as_str();
                self.temp(ty, &format!("ulong({cast}{a} {op} {cast}{b})"))
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                self.temp(ty, &format!("{a} {} {b}", op.as_str()))
            }
            BinOp::Shl | BinOp::Shr => {
                if !(0..64).any(|n| b == format!("{n}ul")) {
                    self.fault_if(&format!("{b} > 63ul"));
                }
                // Without the checks the kernel stays defined.
                if op == BinOp::Shl {
                    self.temp(ty, &format!("{a} << ({b} & 63ul)"))
                } else {
                    self.temp(ty, &format!("ulong({cast}{a} >> ({b} & 63ul))"))
                }
            }
            _ if compares => self.temp(Ty::Bool, &format!("{cast}{a} {} {cast}{b}", op.as_str())),
            _ => return Err("expression"),
        })
    }

    fn finish(&self, f: &FnDef, columns: usize, kernel_name: &str) -> String {
        let params: String = (0..f.params.len())
            .map(|i| format!("ulong p{i}, "))
            .collect();
        let args: String = ["col_a[gid], ", "col_b[gid], ", "arg1, "]
            .into_iter()
            .filter(|a| columns == 2 || *a != "col_b[gid], ")
            .take(f.params.len())
            .collect();
        let bindings = |written: &str| {
            let second = if columns == 2 {
                "    device const ulong* col_b [[buffer(1)]],\n"
            } else {
                ""
            };
            format!(
                "    device {written}ulong* col_a [[buffer(0)]],\n{second}\
                 \x20   constant ulong& arg1 [[buffer({columns})]],\n"
            )
        };
        let mut msl = format!(
            "#include <metal_stdlib>\nusing namespace metal;\n\n\
             template <bool CHECK> static ulong axiom_dev_{name}({params}thread bool& fault) {{\n\
             {body}}}\n\n",
            name = f.name,
            body = self.out
        );
        let stop = columns + 1;
        let (stop_binding, guard) = if self.can_fault {
            msl.push_str(&format!(
                "kernel void {FIRST_FAULT_KERNEL}(\n{bindings}\
                 \x20   device atomic_uint& stop [[buffer({stop})]],\n\
                 \x20   uint gid [[thread_position_in_grid]])\n\
                 {{\n\
                 \x20   bool fault = false;\n\
                 \x20   axiom_dev_{name}<true>({args}fault);\n\
                 \x20   if (fault) atomic_fetch_min_explicit(&stop, gid, memory_order_relaxed);\n\
                 }}\n\n",
                bindings = bindings("const "),
                name = f.name
            ));
            (
                format!("    device const uint& stop [[buffer({stop})]],\n"),
                "if (gid < stop) ",
            )
        } else {
            (String::new(), "")
        };
        // Rows before `stop` passed every check, so they are not repeated here.
        msl.push_str(&format!(
            "kernel void {kernel_name}(\n{bindings}{stop_binding}\
             \x20   uint gid [[thread_position_in_grid]])\n\
             {{\n\
             \x20   bool fault = false;\n\
             \x20   {guard}col_a[gid] = axiom_dev_{name}<false>({args}fault);\n\
             }}\n",
            bindings = bindings(""),
            name = f.name
        ));
        msl
    }
}
