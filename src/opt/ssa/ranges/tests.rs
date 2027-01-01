//! Random loops whose values are close to the end of `u64`. In every run each value must lie in the
//! range that it has at that place, and no operation that loses its check may overflow.

use super::*;
use crate::runtime::{Interpreter, Value};
use crate::stdlib::parse_linked as parse_module;
use std::fmt::Write;

#[derive(Clone, Copy, Debug)]
enum Val {
    Int(u64),
    Bool(bool),
    /// An index in `Machine::vecs`.
    Vec(usize),
    /// An index in `Machine::slots`.
    Slot(usize),
    Unit,
}

/// Runs a function step by step, and compares every value that it reads or makes with the ranges.
struct Machine<'a> {
    source: &'a str,
    ssa: &'a SsaFn,
    ranges: &'a Ranges<'a>,
    unchecked: &'a HashSet<Place>,
    values: Vec<Val>,
    vecs: Vec<Vec<u64>>,
    slots: Vec<Val>,
}

/// The kind of a fault, with the word that the interpreter begins its text with.
type Stop = &'static str;
const TOO_LONG: Stop = "deterministic step fuel exhausted";

impl Machine<'_> {
    fn run(&mut self, args: [u64; 2]) -> Result<u64, Stop> {
        let ssa = self.ssa;
        for ((_, _, v), n) in ssa.params.iter().zip(args) {
            self.values[*v] = Val::Int(n);
        }
        let (mut at, mut from) = (ssa.entry, None);
        for _ in 0..4000 {
            let bb = &ssa.blocks[at];
            let phis: Vec<Val> = bb
                .phis
                .iter()
                .map(|phi| {
                    let way = phi.incoming.iter().find(|(pred, _)| Some(*pred) == from);
                    let &(pred, v) = way.unwrap();
                    self.read(v, (pred, AT_END))
                })
                .collect();
            for (phi, val) in bb.phis.iter().zip(phis) {
                self.write(phi.id, val, (at, 0));
            }
            for (i, inst) in bb.insts.iter().enumerate() {
                let args: Vec<Val> = (inst.op.operands().iter())
                    .map(|&v| self.read(v, (at, i)))
                    .collect();
                let val = match &inst.op {
                    SsaOp::Param(n, _) => self.values[ssa.params[*n].2],
                    op => self.step(op, &args, (at, i))?,
                };
                self.write(inst.id, val, (at, i));
            }
            from = Some(at);
            at = match bb.term {
                Terminator::Jump(next) => next,
                Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => match self.read(cond, (at, AT_END)) {
                    Val::Bool(true) => then_bb,
                    Val::Bool(false) => else_bb,
                    other => panic!("{other:?} as a condition"),
                },
                Terminator::Return(Some(v)) => match self.read(v, (at, AT_END)) {
                    Val::Int(n) => return Ok(n),
                    other => panic!("{other:?} as the result"),
                },
                ref other => panic!("{other:?}"),
            };
        }
        Err(TOO_LONG)
    }

    fn read(&self, v: ValueId, place: Place) -> Val {
        let val = self.values[v];
        self.compare(v, val, self.ranges.at(v, place), place);
        val
    }

    fn write(&mut self, v: ValueId, val: Val, place: Place) {
        self.compare(v, val, self.ranges.values[v].unwrap_or(ANY), place);
        self.values[v] = val;
    }

    fn compare(&self, v: ValueId, val: Val, (lo, hi): Range, place: Place) {
        if let Val::Int(n) = val {
            assert!(
                lo <= n && n <= hi,
                "v{v} = {n} is not in {lo}..={hi} at {place:?}\n{}\n{}",
                self.source,
                self.ssa.dump()
            );
        }
    }

    fn step(&mut self, op: &SsaOp, args: &[Val], place: Place) -> Result<Val, Stop> {
        Ok(match (op, args) {
            (SsaOp::ConstInt(c), _) => Val::Int(u64::try_from(*c).unwrap()),
            (SsaOp::ConstBool(b), _) => Val::Bool(*b),
            (SsaOp::ConstUnit, _) => Val::Unit,
            (SsaOp::Copy(_) | SsaOp::Coerce { .. }, [val]) => *val,
            (SsaOp::UnaryOp { .. }, [Val::Bool(b)]) => Val::Bool(!b),
            (SsaOp::Select { .. }, [Val::Bool(cond), yes, no]) => *if *cond { yes } else { no },
            (SsaOp::Assert { .. }, [Val::Bool(true)]) => Val::Unit,
            (SsaOp::Assert { .. }, _) => return Err("assertion failed"),
            (SsaOp::BinOp { op, .. }, [Val::Int(a), Val::Int(b)]) => {
                self.arithmetic(*op, *a, *b, place)?
            }
            (SsaOp::BinOp { op, .. }, [Val::Bool(a), Val::Bool(b)]) => Val::Bool(match op {
                BinOp::And => *a && *b,
                BinOp::Or => *a || *b,
                BinOp::Eq => a == b,
                BinOp::Ne => a != b,
                _ => panic!("{op:?} of bools"),
            }),
            (SsaOp::Alloca(_), _) => {
                self.slots.push(Val::Unit);
                Val::Slot(self.slots.len() - 1)
            }
            (SsaOp::Load { .. }, [Val::Slot(slot)]) => self.slots[*slot],
            (SsaOp::Store { .. }, [Val::Slot(slot), val]) => {
                self.slots[*slot] = *val;
                Val::Unit
            }
            (SsaOp::VecLen { .. }, args) => self.vec("len", args)?,
            (SsaOp::VecGet { .. }, args) => self.vec("get", args)?,
            (SsaOp::VecSet { .. }, args) => self.vec("set", args)?,
            (SsaOp::MethodCall { method, .. }, args) => self.vec(method, args)?,
            (SsaOp::RuntimeCall { callee, .. }, args) => {
                let method = callee.trim_start_matches("axiom_vec_");
                self.vec(method.trim_start_matches("u8_"), args)?
            }
            _ => panic!("{op:?} of {args:?}"),
        })
    }

    fn arithmetic(&self, op: BinOp, a: u64, b: u64, place: Place) -> Result<Val, Stop> {
        let exact = match op {
            BinOp::Add => a.checked_add(b).ok_or("overflow"),
            BinOp::Sub => a.checked_sub(b).ok_or("underflow"),
            BinOp::Mul => a.checked_mul(b).ok_or("overflow"),
            BinOp::Div => a.checked_div(b).ok_or("div_by_zero"),
            BinOp::Mod => a.checked_rem(b).ok_or("div_by_zero"),
            BinOp::WrapAdd => Ok(a.wrapping_add(b)),
            BinOp::WrapSub => Ok(a.wrapping_sub(b)),
            BinOp::WrapMul => Ok(a.wrapping_mul(b)),
            BinOp::BitAnd => Ok(a & b),
            BinOp::BitOr => Ok(a | b),
            BinOp::BitXor => Ok(a ^ b),
            BinOp::Shl => Ok(a << b),
            BinOp::Shr => Ok(a >> b),
            BinOp::Eq => return Ok(Val::Bool(a == b)),
            BinOp::Ne => return Ok(Val::Bool(a != b)),
            BinOp::Lt => return Ok(Val::Bool(a < b)),
            BinOp::Le => return Ok(Val::Bool(a <= b)),
            BinOp::Gt => return Ok(Val::Bool(a > b)),
            BinOp::Ge => return Ok(Val::Bool(a >= b)),
            _ => panic!("{op:?} of integers"),
        };
        assert!(
            exact.is_ok() || !self.unchecked.contains(&place),
            "{a} {op:?} {b} loses its check at {place:?}\n{}\n{}",
            self.source,
            self.ssa.dump()
        );
        exact.map(Val::Int)
    }

    fn vec(&mut self, method: &str, args: &[Val]) -> Result<Val, Stop> {
        let outside = "runtime error";
        Ok(match (method, args) {
            ("new" | "new_u8", _) => {
                self.vecs.push(Vec::new());
                Val::Vec(self.vecs.len() - 1)
            }
            ("push", [Val::Vec(vec), Val::Int(n)]) => {
                self.vecs[*vec].push(*n);
                Val::Unit
            }
            ("drop" | "__drop", [Val::Vec(_)]) => Val::Unit,
            ("len", [Val::Vec(vec)]) => Val::Int(self.vecs[*vec].len() as u64),
            ("get" | "get_unchecked", [Val::Vec(vec), Val::Int(at)]) => {
                Val::Int(*self.vecs[*vec].get(*at as usize).ok_or(outside)?)
            }
            ("set" | "set_unchecked", [Val::Vec(vec), Val::Int(at), Val::Int(n)]) => {
                *self.vecs[*vec].get_mut(*at as usize).ok_or(outside)? = *n;
                Val::Unit
            }
            _ => panic!("{method} of {args:?}"),
        })
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    fn of<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
}

const VARS: [&str; 5] = ["a", "b", "x", "y", "i"];

struct Program {
    rng: Rng,
    text: String,
    trips: u64,
    step: u64,
    loops: u32,
    /// The variables that count the loops around the next statement.
    counters: Vec<String>,
    /// Has vectors, `break` and `continue`, which only the full lowering takes.
    full: bool,
}

impl Program {
    /// A number that is small, close to the end, or as large as fits `trips` times.
    fn number(&mut self) -> u64 {
        let near = self.rng.below(4);
        match self.rng.below(9) {
            0..=2 => self.rng.below(9),
            3 => u64::MAX - self.rng.below(9),
            4 => self.trips.wrapping_add(near).wrapping_sub(1),
            5 => self.step.wrapping_add(near).wrapping_sub(1),
            6 => u64::MAX / (2 + self.rng.below(8)) - near,
            7 => self
                .step
                .wrapping_mul(self.trips)
                .wrapping_neg()
                .wrapping_add(near)
                .wrapping_sub(2),
            _ => 1 << self.rng.below(64),
        }
    }

    fn operand(&mut self) -> String {
        let (var, n) = (self.rng.of(&VARS), self.number());
        match self.rng.below(if self.full { 21 } else { 17 }) {
            0..=2 => "b".into(),
            3..=6 => var.into(),
            7 => format!("({var} & {})", self.rng.of(&[1, 3, 7, 255, u64::MAX >> 3])),
            8 => format!("({var} | {n})"),
            9 => format!("(b % {})", n.max(1)),
            10 => format!("({var} / {})", n.max(1)),
            11 => format!("({var} >> {})", self.rng.below(64)),
            12 => format!("(b << {})", self.rng.below(5)),
            13 => {
                let (cond, other) = (self.cond(1), self.number());
                format!("(if {cond} {{ {n} }} else {{ {other} }})")
            }
            14 => format!("({var} / {})", self.rng.of(&VARS)),
            17 => "v[b % 2]".into(),
            18 => "v[i % 3]".into(),
            19 => "w[i % 2]".into(),
            20 => "v.len()".into(),
            _ => n.to_string(),
        }
    }

    fn cond(&mut self, depth: u32) -> String {
        let form = self.rng.below(if depth < 3 { 12 } else { 8 });
        if form >= 8 {
            let (first, second) = (self.cond(depth + 1), self.cond(depth + 1));
            return match form {
                8 => format!("!({first})"),
                9 => format!("({first}) && ({second})"),
                10 => format!("({first}) || ({second})"),
                _ => {
                    let third = self.cond(depth + 1);
                    format!("(if {first} {{ {second} }} else {{ {third} }})")
                }
            };
        }
        let lhs = self.rng.of(&VARS);
        let op = self.rng.of(&["<", "<=", ">", ">=", "==", "!="]);
        if self.rng.one_in(3) {
            format!("{lhs} {op} {}", self.rng.of(&VARS))
        } else {
            format!("{lhs} {op} {}", self.number())
        }
    }

    fn line(&mut self, line: std::fmt::Arguments) {
        writeln!(self.text, "{line}").unwrap();
    }

    fn block(&mut self, depth: u32) {
        for _ in 0..=self.rng.below(2) {
            self.statement(depth);
        }
    }

    fn statement(&mut self, depth: u32) {
        let around = self.counters.len() as u64;
        let var = match self.rng.below(6) {
            0..=2 => "x".to_string(),
            3 | 4 => "y".to_string(),
            _ if around == 0 => "i".to_string(),
            _ => self.counters[self.rng.below(around) as usize].clone(),
        };
        let value = self.operand();
        match self.rng.below(if depth < 3 { 18 } else { 11 }) {
            0..=3 => self.line(format_args!("{var} = {var} + {value};")),
            4 => self.line(format_args!("{var} = {var} +% {value};")),
            5 => self.line(format_args!("{var} = {var} - {value};")),
            6 => self.line(format_args!("{var} = {value} + {var};")),
            7 => {
                let op = self.rng.of(&["*", "-%", "-", "+"]);
                self.line(format_args!("{var} = {var} {op} {value};"));
            }
            8 => {
                let less = self.rng.below(5);
                self.line(format_args!("{var} = {var} + {value} - {less};"));
            }
            9 if self.full => {
                let to = self.rng.of(&["v.push(", "v.set(i % 2, ", "w.push(255 & "]);
                self.line(format_args!("{to}{value});"));
            }
            10 => {
                let cond = self.cond(1);
                self.line(format_args!("assert({cond});"));
            }
            11..=13 => {
                let cond = self.cond(0);
                self.line(format_args!("if {cond} {{"));
                self.block(depth + 1);
                if self.rng.one_in(2) {
                    self.line(format_args!("}} else {{"));
                    self.block(depth + 1);
                }
                self.line(format_args!("}}"));
            }
            14 | 15 => self.counted_loop(depth + 1),
            16 if self.full && around > 0 => {
                let cond = self.cond(1);
                self.line(format_args!("if {cond} {{ {var} = {value}; break; }}"));
            }
            _ => self.line(format_args!("{var} = {value};")),
        }
    }

    fn counted_loop(&mut self, depth: u32) {
        self.loops += 1;
        let i = if self.loops > 1 && !self.rng.one_in(3) {
            let i = format!("i{}", self.loops);
            let start = self.operand();
            self.line(format_args!("let mut {i}: u64 = {start};"));
            i
        } else {
            "i".to_string()
        };
        let limit = match self.rng.below(4) {
            0 | 1 => "a".to_string(),
            2 => self.operand(),
            _ => self.number().to_string(),
        };
        let (cond, step) = match self.rng.below(13) {
            0..=4 => (format!("{i} < {limit}"), "+ 1"),
            5 => (format!("{i} <= {limit}"), "+ 1"),
            6 => (format!("{limit} > {i}"), "+ 2"),
            7 => (format!("{i} != {limit}"), "+ 1"),
            8 => (format!("{i} > 0"), "- 1"),
            9 => (format!("{i} >= {limit}"), "- 1"),
            10 => (format!("{i} < {limit} && ({})", self.cond(1)), "+ 1"),
            11 => (format!("{i} < {limit}"), "+ 5 - 3"),
            _ => (format!("{i} < {limit}"), "+% 3"),
        };
        self.line(format_args!("while {cond} {{"));
        self.counters.push(i.clone());
        let moves = match self.rng.below(8) {
            0 => format!("if {} {{ {i} = {i} {step}; }}", self.cond(1)),
            1 => format!("{i} = {i} + {};", self.operand()),
            _ => format!("{i} = {i} {step};"),
        };
        if self.full && self.rng.one_in(4) {
            let cond = self.cond(1);
            self.line(format_args!("if {cond} {{"));
            self.block(3);
            self.line(format_args!("{moves} continue; }}"));
        }
        let moves_first = self.rng.one_in(3);
        if moves_first {
            self.line(format_args!("{moves}"));
        }
        self.block(depth);
        if !moves_first {
            self.line(format_args!("{moves}"));
        }
        self.counters.pop();
        self.line(format_args!("}}"));
    }
}

fn program(seed: u64) -> Program {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    rng.next();
    let trips = 1 + rng.below(7);
    let step = match rng.below(4) {
        0 => 1 + rng.below(4),
        1 => u64::MAX / trips,
        2 => u64::MAX / (trips + 1),
        _ => rng.next() / trips,
    };
    let mut p = Program {
        full: rng.one_in(2),
        rng,
        text: format!("module m\n// seed {seed}\nfn f(a: u64, b: u64) -> u64 {{\n"),
        trips,
        step,
        loops: 0,
        counters: Vec::new(),
    };
    if !p.rng.one_in(5) {
        p.line(format_args!("assert(a <= {trips});"));
    }
    if !p.rng.one_in(5) {
        p.line(format_args!("assert(b <= {step});"));
    }
    for var in ["i", "x", "y"] {
        let start = match p.rng.below(6) {
            0..=2 => "0".to_string(),
            3 => p.rng.of(&["a", "b"]).to_string(),
            _ => p.number().to_string(),
        };
        p.line(format_args!("let mut {var}: u64 = {start};"));
    }
    if p.full {
        let (first, second) = (p.number(), p.number());
        p.line(format_args!("let mut v: Vec<u64> = Vec.new();"));
        p.line(format_args!("v.push({first}); v.push({second});"));
        p.line(format_args!("let mut w: Vec<u8> = Vec.new();"));
        p.line(format_args!("w.push(255); w.push(b % 3);"));
    }
    p.counted_loop(1);
    if p.rng.one_in(3) {
        p.block(0);
    }
    p.line(format_args!("(x ^ (y *% 3)) ^ i\n}}"));
    p
}

#[derive(Debug, Default)]
struct Count {
    forms: usize,
    checks_fewer: usize,
    runs: usize,
    faults: usize,
    overflows: usize,
    too_long: usize,
}

/// Runs `f`, the first item of `source`, in every form that the pass gets it in.
fn examine(source: &str, args: &[[u64; 2]], count: &mut Count) {
    let mut module = parse_module(source).unwrap_or_else(|e| panic!("{e:?}\n{source}"));
    crate::mono::specialize_module(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        panic!("no function\n{source}")
    };
    let lowering = SsaLowering::new(&module);
    let mut functions = vec![lowering.lower_full(f, &mut 0).unwrap().0];
    if let Some(ssa) = build_ssa_fn(f, &lowering.sigs) {
        let mut flat = ssa.clone();
        flat.if_convert_diamonds();
        functions.extend([ssa, flat]);
    }

    let expected: Vec<_> = (args.iter())
        .map(|&[a, b]| {
            let mut interp = Interpreter::new(&module, 0);
            interp.world.max_steps = 4000;
            match interp.call_fn("f", &mut [Value::U64(a), Value::U64(b)]) {
                Ok(Value::U64(n)) => Ok(n),
                Ok(other) => panic!("{other:?}"),
                Err(fault) => Err(fault.display()),
            }
        })
        .collect();

    for ssa in &functions {
        let Some(ranges) = Ranges::of(ssa) else {
            continue;
        };
        let unchecked: HashSet<Place> = (ranges.safe_arithmetic().into_iter())
            .map(|(place, _)| place)
            .collect();
        count.forms += 1;
        count.checks_fewer += unchecked.len();
        for (args, expected) in args.iter().zip(&expected) {
            let result = Machine {
                source,
                ssa,
                ranges: &ranges,
                unchecked: &unchecked,
                values: vec![Val::Unit; ssa.next_val],
                vecs: Vec::new(),
                slots: Vec::new(),
            }
            .run(*args);
            let expected = match expected {
                Ok(n) => Ok(*n),
                Err(text) if text.contains(TOO_LONG) => Err(TOO_LONG),
                Err(text) => Err(text.split(':').next().unwrap()),
            };
            if [result, expected].contains(&Err(TOO_LONG)) {
                count.too_long += 1;
                continue;
            }
            count.runs += 1;
            count.faults += usize::from(result.is_err());
            count.overflows += usize::from(matches!(result, Err("overflow" | "underflow")));
            assert_eq!(result, expected, "f{args:?}\n{source}\n{}", ssa.dump());
        }
    }
}

#[test]
fn every_value_of_a_run_lies_in_its_range() {
    let number = |name, other| std::env::var(name).map_or(other, |n| n.parse().unwrap());
    let first: u64 = number("AX_RANGE_FIRST", 0);
    let programs: u64 = number("AX_RANGE_PROGRAMS", 40);
    let mut count = Count::default();
    for seed in first..first + programs {
        let mut p = program(seed);
        let near = |n: u64| [n.wrapping_sub(1), n, n.wrapping_add(1), 0, 1, u64::MAX];
        let mut args: Vec<[u64; 2]> = near(p.trips)
            .into_iter()
            .flat_map(|a| near(p.step).map(|b| [a, b]))
            .collect();
        args.extend([(); 6].map(|()| [p.rng.below(8), p.rng.next() % p.step]));
        examine(&p.text, &args, &mut count);
    }
    println!("{programs} programs: {count:?}");
}

#[test]
fn a_counter_that_wraps_in_an_inner_loop_counts_no_rounds() {
    let source = "module m
        fn f(a: u64, b: u64) -> u64 {
            assert(a <= 6);
            let mut x: u64 = 18446744073709551000;
            let mut i: u64 = 1;
            while i < a {
                let mut j: u64 = 0;
                while j < 1 { i +%= b; j += 1; }
                x += 9;
                i += 1;
            }
            x
        }";
    examine(
        source,
        &[[5, u64::MAX], [5, 0], [3, 1]],
        &mut Count::default(),
    );
}

/// The code of `f` that the backends get: the full form, and the direct form if it has one.
fn compiled(source: &str) -> Vec<SsaFn> {
    let mut module = parse_module(source).unwrap_or_else(|e| panic!("{e:?}\n{source}"));
    crate::mono::specialize_module(&mut module);
    let Item::Fn(f) = &module.items[0] else {
        panic!("no function\n{source}")
    };
    let lowering = SsaLowering::new(&module);
    let full = lowering.lower_full(f, &mut 0).unwrap().0;
    lowering.for_codegen(f).into_iter().chain([full]).collect()
}

/// The arithmetic that still has its overflow check.
fn checked(ssa: &SsaFn) -> Vec<BinOp> {
    (ssa.blocks.iter().flat_map(|bb| &bb.insts))
        .filter(|inst| inst.may_overflow())
        .filter_map(|inst| match inst.op {
            SsaOp::BinOp { op, .. } => Some(op),
            _ => None,
        })
        .collect()
}

fn has(ssa: &SsaFn, found: fn(&SsaOp) -> bool) -> bool {
    (ssa.blocks.iter().flat_map(|bb| &bb.insts)).any(|inst| found(&inst.op))
}

#[test]
fn these_loops_keep_no_overflow_check() {
    const MAX: u64 = u64::MAX;
    // `f` with other parameters than two numbers has no arguments here, and does not run.
    let programs: &[(&str, &str, &[[u64; 2]])] = &[
        (
            "sum of the bytes of a vector",
            "fn f(v: Vec<u8>) -> u64 {
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < v.len() { s += v[i]; i += 1; }
                s
            }",
            &[],
        ),
        (
            "sum of the bytes of a text",
            "fn f(t: str) -> u64 {
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < Str.len(t) { s += Str.byte_at(t, i); i += 1; }
                s
            }",
            &[],
        ),
        (
            "sum of the bytes of a vector of its own",
            "fn f(a: u64, b: u64) -> u64 {
                let mut v: Vec<u8> = [];
                v.push(255); v.push(a % 256); v.push(b % 256);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < v.len() { s += v[i]; i += 1; }
                s
            }",
            &[[255, 255], [0, MAX]],
        ),
        (
            "count of a filter without a limit",
            "fn f(v: Vec<u64>, m: u64) -> u64 {
                let mut n: u64 = 0;
                let mut i: u64 = 0;
                while i < m { if v[i] > 9 { n += 1; } i += 1; }
                n
            }",
            &[],
        ),
        (
            "count of a filter over a vector of its own",
            "fn f(a: u64, b: u64) -> u64 {
                let mut v: Vec<u64> = [];
                v.push(b); v.push(10); v.push(9);
                let mut n: u64 = 0;
                let mut i: u64 = 0;
                while i < a { if v[i] > 9 { n += 1; } i += 1; }
                n
            }",
            &[[3, MAX], [2, 0], [MAX, 10]],
        ),
        (
            "elements below an assert",
            "fn f(a: u64, b: u64) -> u64 {
                let mut v: Vec<u64> = [];
                v.push(a); v.push(b);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < v.len() { let x = v[i]; assert(x <= 1000); s += x; i += 1; }
                s
            }",
            &[[1000, 1000], [1000, 1001]],
        ),
        (
            "elements below a smaller limit",
            "fn f(a: u64, b: u64) -> u64 {
                let mut v: Vec<u64> = [];
                v.push(a); v.push(b);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < v.len() {
                    let x = v[i];
                    let y = if x < 1000 { x } else { 1000 };
                    s += y;
                    i += 1;
                }
                s
            }",
            &[[999, 1000], [MAX, MAX]],
        ),
        (
            "a limit from an assert before the loop",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1000);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a { s += i; i += 1; }
                s
            }",
            &[[1000, 0], [1001, 0]],
        ),
        (
            "the largest step that fits",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 5);
                assert(b <= 3689348814741910323);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a { s += b; i += 1; }
                s
            }",
            &[[5, MAX / 5], [5, MAX / 5 + 1]],
        ),
        (
            "nested loops",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1000);
                assert(b <= 1000);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a {
                    let mut j: u64 = 0;
                    while j < b { s += i * j; j += 1; }
                    i += 1;
                }
                s
            }",
            &[[40, 40], [3, 1000]],
        ),
        (
            "a counter that goes down",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1000000);
                let mut s: u64 = b & 7;
                let mut i: u64 = a;
                while i > 0 { i -= 1; s += 5; }
                s
            }",
            &[[200, 7], [0, MAX]],
        ),
        (
            "a counter that goes by two",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1001);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a { s += 3; i += 2; }
                s
            }",
            &[[1000, 0], [1001, 0]],
        ),
        (
            "a counter that goes up and down",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1001);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a { s += 3; i = i + 5 - 3; }
                s
            }",
            &[[1000, 0], [1001, 0]],
        ),
        (
            "a sum that grows only in the inner loop",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1000);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a {
                    let mut j: u64 = 0;
                    while j < 10 { s += (b & 255); j += 1; }
                    i += 1;
                }
                s
            }",
            &[[100, 255], [1, MAX]],
        ),
        (
            "a loop with a break",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1000);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a { if i == b { break; } s += 7; i += 1; }
                s
            }",
            &[[1000, 3], [100, MAX]],
        ),
        (
            "a loop with a continue",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1000);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a { i += 1; if i == b { continue; } s += 7; }
                s
            }",
            &[[1000, 3], [100, MAX]],
        ),
        (
            "a filter without a branch",
            "fn f(a: u64, b: u64) -> u64 {
                assert(a <= 1000);
                let mut s: u64 = 0;
                let mut i: u64 = 0;
                while i < a { if ((i ^ b) & 1) == 1 { s += 7; } i += 1; }
                s
            }",
            &[[1000, 0], [999, 1]],
        ),
    ];
    let mut count = Count::default();
    for (name, function, args) in programs {
        let source = format!("module m\n{function}");
        let forms = compiled(&source);
        for ssa in &forms {
            assert_eq!(checked(ssa), [], "{name}\n{source}\n{}", ssa.dump());
            // The loop is still there.
            let adds = has(ssa, |op| {
                matches!(
                    op,
                    SsaOp::BinOp {
                        op: BinOp::WrapAdd,
                        ..
                    }
                )
            });
            assert!(adds, "{name}\n{}", ssa.dump());
        }
        if *name == "a filter without a branch" {
            let select = has(&forms[0], |op| matches!(op, SsaOp::Select { .. }));
            assert!(select, "{}", forms[0].dump());
        }
        examine(&source, args, &mut count);
    }
}

#[test]
fn these_loops_keep_their_overflow_check() {
    const MAX: u64 = u64::MAX;
    use BinOp::{Add, Mul, Sub};
    // The first arguments overflow, the second ones do not.
    let programs: &[(&str, BinOp, &str, [[u64; 2]; 2])] = &[
        (
            "sum of any elements",
            Add,
            "let mut v: Vec<u64> = Vec.new();
            v.push(a); v.push(b);
            let mut s: u64 = 0;
            let mut i: u64 = 0;
            while i < v.len() { s = s + v[i]; i = i + 1; }
            s",
            [[MAX, 1], [MAX, 0]],
        ),
        (
            "a step of any size",
            Add,
            "assert(a <= 1000);
            let mut s: u64 = 0;
            let mut i: u64 = 0;
            while i < a { s = s + b; i = i + 1; }
            s",
            [[2, MAX], [1, MAX]],
        ),
        (
            "a step that is one too large",
            Add,
            "assert(a <= 5);
            assert(b <= 3689348814741910324);
            let mut s: u64 = 0;
            let mut i: u64 = 0;
            while i < a { s = s + b; i = i + 1; }
            s",
            [[5, MAX / 5 + 1], [5, MAX / 5]],
        ),
        (
            "a counter that wraps",
            Add,
            "let mut s: u64 = 18446744073709551610;
            let mut i: u64 = 0;
            while i < a { s = s + 1; i = i +% 9223372036854775808; }
            s",
            [[MAX, 0], [0, 0]],
        ),
        (
            "a counter that can stand still",
            Add,
            "assert(a <= 3);
            let mut s: u64 = 18446744073709551610;
            let mut i: u64 = 0;
            while i < a { s = s + 1; if b > 5 { i = i + 1; } }
            s",
            [[3, 5], [3, 6]],
        ),
        (
            "a counter that is set back",
            Add,
            "assert(a <= 3);
            let mut s: u64 = 18446744073709551610;
            let mut i: u64 = 0;
            while i < a { s = s + 1; i = i + 1; if b > 5 { i = 0; } }
            s",
            [[3, 6], [3, 5]],
        ),
        (
            "a sum that doubles",
            Add,
            "assert(a <= 100);
            let mut x: u64 = 1;
            let mut i: u64 = 0;
            while i < a { x = x + x; i = i + 1; }
            x",
            [[64, 0], [63, 0]],
        ),
        (
            "a sum before its assert",
            Add,
            "let y = a + 5;
            assert(a < 10);
            y",
            [[MAX, 0], [9, 0]],
        ),
        (
            "a test of one branch after the join",
            Add,
            "let mut y: u64 = b;
            if a >= 10 { y = 1; }
            (a + 5) ^ y",
            [[MAX, 0], [9, 0]],
        ),
        (
            "a test that one side of an or replaces",
            Add,
            "let mut y: u64 = 0;
            if a < 10 || b == 0 { y = a + 5; }
            y",
            [[MAX, 0], [9, 1]],
        ),
        (
            "a test that does not hold",
            Add,
            "let mut y: u64 = 0;
            if !(a < 10) { y = a + 5; }
            y",
            [[MAX, 0], [9, 0]],
        ),
        (
            "a counter that a continue sets back",
            Add,
            "assert(a <= 3);
            let mut s: u64 = 18446744073709551610;
            let mut i: u64 = 0;
            while i < a { s = s + 1; if b > 5 { i = 0; continue; } i = i + 1; }
            s",
            [[3, 6], [3, 5]],
        ),
        (
            "all rounds of an inner loop",
            Add,
            "assert(a <= 5);
            assert(b <= 1229782938247303442);
            let mut s: u64 = 0;
            let mut i: u64 = 0;
            while i < a {
                let mut j: u64 = 0;
                while j < 3 { s = s + b; j = j + 1; }
                i = i + 1;
            }
            s",
            [[5, MAX / 15 + 1], [5, MAX / 15]],
        ),
        (
            "a loop that a break leaves early",
            Sub,
            "let mut i: u64 = 0;
            while i < a { if i == b { break; } i = i + 1; }
            i - a",
            [[4, 3], [4, 4]],
        ),
        (
            "a square",
            Mul,
            "assert(a <= 4294967296);
            a * a",
            [[1 << 32, 0], [u32::MAX as u64, 0]],
        ),
        (
            "the last step of a counter",
            Add,
            "let mut i: u64 = 18446744073709551610;
            while i <= a { i = i + 1; }
            i",
            [[MAX, 0], [MAX - 1, 0]],
        ),
    ];
    for (name, op, body, args) in programs {
        let source = format!("module m\nfn f(a: u64, b: u64) -> u64 {{\n{body}\n}}");
        for ssa in compiled(&source) {
            assert_eq!(checked(&ssa), [*op], "{name}\n{source}\n{}", ssa.dump());
        }
        let mut count = Count::default();
        examine(&source, args, &mut count);
        let once_in_each_form = (count.forms, 2 * count.forms, count.forms);
        assert!(count.forms > 0, "{name}");
        assert_eq!(
            (count.overflows, count.runs, count.faults),
            once_in_each_form,
            "{name}\n{source}"
        );
    }
}
