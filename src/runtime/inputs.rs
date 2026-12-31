//! The inputs that `axiom sim` and `axiom fuzz` give to a function.
//!
//! An `Input` belongs to no interpreter, so one failing case can run again in a new world, shrink
//! and become the text of a test. The ranges of the integers are data (`Lanes`): the native loop in
//! `sweep.rs` reads the same rows, and so it tries the same numbers.

use crate::ast::*;
use crate::check::parse_map_kv_tys;
use crate::fmt;
use crate::lexer::{TokenKind, tokenize};
use crate::opt::generic_types::{parse_generic_inst_str, subst_type_expr};
use crate::runtime::{Interpreter, VirtualWorld};
use crate::verify::expr_ty::vec_elem_ty;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Input {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(String),
    Unit,
    Key(String, u64),
    /// The name is the type as the program writes it. The same holds for the other ones.
    Struct(String, Vec<(String, Input)>),
    Variant(String, String, Vec<(String, Input)>),
    Vec(String, Vec<Input>),
    Map(String, Vec<(Input, Input)>),
}

pub(crate) type Rows = Vec<Vec<(String, Input)>>;

/// Everything that one call depends on.
#[derive(Debug, Clone)]
pub(crate) struct Case {
    pub tables: BTreeMap<String, Rows>,
    pub args: Vec<Input>,
}

/// Why there is no input.
pub(crate) enum NoInput {
    /// The tool cannot make values of this type.
    Unsupported(String),
    /// The value breaks the predicate of its refined type.
    Refused,
}

impl Input {
    pub(crate) fn ty(&self) -> TypeExpr {
        match self {
            Input::U64(_) => TypeExpr::U64,
            Input::I64(_) => TypeExpr::I64,
            Input::F64(_) => TypeExpr::F64,
            Input::Bool(_) => TypeExpr::Bool,
            Input::Str(_) => TypeExpr::Str,
            Input::Unit => TypeExpr::Unit,
            Input::Key(table, _) => TypeExpr::Key(table.clone()),
            Input::Struct(name, _)
            | Input::Variant(name, _, _)
            | Input::Vec(name, _)
            | Input::Map(name, _) => TypeExpr::Named(name.clone()),
        }
    }

    pub(crate) fn display(&self) -> String {
        let list = |items: &[Input]| {
            let items: Vec<_> = items.iter().map(Input::display).collect();
            items.join(", ")
        };
        let named = |fields: &[(String, Input)]| {
            let fields: Vec<_> = fields
                .iter()
                .map(|(name, value)| format!("{name}: {}", value.display()))
                .collect();
            fields.join(", ")
        };
        match self {
            Input::U64(n) => n.to_string(),
            Input::I64(n) => n.to_string(),
            Input::F64(x) => x.to_string(),
            Input::Bool(b) => b.to_string(),
            Input::Str(s) => fmt::format_expr(&Expr::StrLit(s.clone(), Span::default())),
            Input::Unit => "()".into(),
            Input::Key(table, id) => format!("Key<{table}>#{id}"),
            Input::Struct(name, fields) if name.starts_with("Tuple") => {
                let items: Vec<_> = fields.iter().map(|(_, value)| value.clone()).collect();
                format!("({})", list(&items))
            }
            Input::Struct(name, fields) => format!("{name} {{ {} }}", named(fields)),
            Input::Variant(name, variant, fields) if fields.is_empty() => {
                format!("{name}.{variant}")
            }
            Input::Variant(name, variant, fields) => {
                format!("{name}.{variant} {{ {} }}", named(fields))
            }
            Input::Vec(_, items) => format!("[{}]", list(items)),
            Input::Map(_, entries) => {
                let entries: Vec<_> = entries
                    .iter()
                    .map(|(key, value)| format!("{}: {}", key.display(), value.display()))
                    .collect();
                format!("{{{}}}", entries.join(", "))
            }
        }
    }

    /// An expression of the language for this value. What needs statements first goes to `lets`.
    /// `None` if a program cannot write the value.
    fn to_source(&self, lets: &mut Vec<String>) -> Option<String> {
        let mut fields_source = |fields: &[(String, Input)]| {
            let fields: Option<Vec<_>> = fields
                .iter()
                .map(|(name, value)| Some(format!("{name}: {}", value.to_source(lets)?)))
                .collect();
            Some(fields?.join(", "))
        };
        Some(match self {
            Input::F64(x) if x.is_nan() => "(0.0 / 0.0)".into(),
            Input::F64(x) if x.is_infinite() => {
                format!("({}1.0 / 0.0)", if *x < 0.0 { "-" } else { "" })
            }
            Input::F64(x) if x.fract() == 0.0 => format!("{x:.1}"),
            Input::Key(..) => return None,
            Input::Struct(name, fields) if name.starts_with("Tuple") => {
                let items: Option<Vec<_>> = fields
                    .iter()
                    .map(|(_, value)| value.to_source(lets))
                    .collect();
                format!("({})", items?.join(", "))
            }
            Input::Struct(name, fields) => format!("new {name} {{ {} }}", fields_source(fields)?),
            Input::Variant(name, variant, fields) if !fields.is_empty() => {
                format!("new {name}.{variant} {{ {} }}", fields_source(fields)?)
            }
            Input::Vec(ty, items) => {
                let items: Option<Vec<_>> = items.iter().map(|i| i.to_source(lets)).collect();
                let pushes = items?.into_iter().map(|item| format!("push({item})"));
                container(ty, pushes.collect(), lets)
            }
            Input::Map(ty, entries) => {
                let entries: Option<Vec<_>> = entries
                    .iter()
                    .map(|(key, value)| {
                        let (key, value) = (key.to_source(lets)?, value.to_source(lets)?);
                        Some(format!("set({key}, {value})"))
                    })
                    .collect();
                container(ty, entries?, lets)
            }
            other => other.display(),
        })
    }

    /// Simpler values, the simplest first.
    fn smaller(&self) -> Vec<Input> {
        match self {
            Input::U64(n) => towards_zero(*n).map(Input::U64).collect(),
            Input::I64(n) => towards_zero(n.unsigned_abs())
                .map(|size| {
                    let size = size as i64;
                    Input::I64(if *n < 0 { -size } else { size })
                })
                .collect(),
            Input::F64(x) => [0.0, x.trunc(), x / 2.0]
                .into_iter()
                .filter(|y| y.abs() < x.abs() || (x.is_nan() && *y == 0.0))
                .map(Input::F64)
                .collect(),
            Input::Bool(true) => vec![Input::Bool(false)],
            Input::Str(s) => {
                let chars: Vec<char> = s.chars().collect();
                towards_zero(chars.len() as u64)
                    .map(|n| Input::Str(chars[..n as usize].iter().collect()))
                    .collect()
            }
            Input::Struct(name, fields) => smaller_fields(fields)
                .map(|fields| Input::Struct(name.clone(), fields))
                .collect(),
            Input::Variant(name, variant, fields) => smaller_fields(fields)
                .map(|fields| Input::Variant(name.clone(), variant.clone(), fields))
                .collect(),
            Input::Vec(ty, items) => {
                let shorter = towards_zero(items.len() as u64).map(|n| items[..n as usize].into());
                let without = (0..items.len()).map(|i| without(items, i));
                let smaller = (0..items.len()).flat_map(|i| {
                    let smaller = items[i].smaller().into_iter();
                    smaller.map(move |item| with(items, i, item))
                });
                shorter
                    .chain(without)
                    .chain(smaller)
                    .map(|items| Input::Vec(ty.clone(), items))
                    .collect()
            }
            Input::Map(ty, entries) => {
                let without = (0..entries.len()).map(|i| without(entries, i));
                let smaller = (0..entries.len()).flat_map(|i| {
                    let (key, value) = &entries[i];
                    let smaller = value.smaller().into_iter();
                    smaller.map(move |value| with(entries, i, (key.clone(), value)))
                });
                without
                    .chain(smaller)
                    .map(|entries| Input::Map(ty.clone(), entries))
                    .collect()
            }
            Input::Bool(false) | Input::Unit | Input::Key(..) => Vec::new(),
        }
    }
}

/// `0`, and then values that come closer to `n`, up to `n - 1`.
fn towards_zero(n: u64) -> impl Iterator<Item = u64> {
    std::iter::successors(Some(n).filter(|n| *n > 0), |step| {
        Some(step / 2).filter(|step| *step > 0)
    })
    .map(move |step| n - step)
}

fn with<T: Clone>(items: &[T], at: usize, item: T) -> Vec<T> {
    let mut items = items.to_vec();
    items[at] = item;
    items
}

fn without<T: Clone>(items: &[T], at: usize) -> Vec<T> {
    let mut items = items.to_vec();
    items.remove(at);
    items
}

fn smaller_fields(
    fields: &[(String, Input)],
) -> impl Iterator<Item = Vec<(String, Input)>> + use<'_> {
    (0..fields.len()).flat_map(move |i| {
        let (name, value) = &fields[i];
        let smaller = value.smaller().into_iter();
        smaller.map(move |value| with(fields, i, (name.clone(), value)))
    })
}

fn container(ty: &str, calls: Vec<String>, lets: &mut Vec<String>) -> String {
    let name = format!("input_{}", lets.len());
    let mut text = format!("let mut {name}: {ty} = {ty}.new();");
    for call in calls {
        text.push_str(&format!(" {name}.{call};"));
    }
    lets.push(text);
    name
}

impl Case {
    /// Cases with one simpler argument.
    pub(crate) fn smaller(&self) -> impl Iterator<Item = Case> + '_ {
        (0..self.args.len()).flat_map(move |i| {
            self.args[i].smaller().into_iter().map(move |arg| Case {
                tables: self.tables.clone(),
                args: with(&self.args, i, arg),
            })
        })
    }

    pub(crate) fn describe(&self, params: &[Param]) -> BTreeMap<String, String> {
        let names = params.iter().map(|p| p.name.clone());
        names.zip(self.args.iter().map(Input::display)).collect()
    }

    /// A test that makes this call, or `None` if a program cannot write the arguments.
    pub(crate) fn regression_test(&self, f: &FnDef) -> Option<String> {
        let mut lets = Vec::new();
        for (table, rows) in &self.tables {
            for row in rows {
                let columns = row.iter().map(|(_, value)| value.to_source(&mut lets));
                let columns: Option<Vec<_>> = columns.collect();
                lets.push(format!("{table}.insert({});", columns?.join(", ")));
            }
        }
        let mut args = Vec::new();
        for (param, arg) in f.params.iter().zip(&self.args) {
            let source = arg.to_source(&mut lets)?;
            args.push(match param.mode {
                ParamMode::Read => source,
                ParamMode::Mut | ParamMode::Take => {
                    let name = format!("arg_{}", param.name);
                    lets.push(format!(
                        "let mut {name}: {} = {source};",
                        param.ty.display()
                    ));
                    let mode = if param.mode == ParamMode::Mut {
                        "mut"
                    } else {
                        "take"
                    };
                    format!("{mode} {name}")
                }
            });
        }
        let lets: String = lets.iter().map(|text| format!("    {text}\n")).collect();
        let (name, args) = (&f.name, args.join(", "));
        Some(format!(
            "test \"fuzz_regression_{name}\" {{\n{lets}    let _r = {name}({args});\n}}"
        ))
    }
}

/// The numbers from `lo`, `span` of them, in two's complement. A span of 0 stands for all.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Row {
    pub lo: u64,
    pub span: u64,
}

pub(crate) const LANES: u64 = 8;

/// What kinds of numbers there are. Each case takes one lane for each number.
pub(crate) type Lanes = [Vec<Row>; LANES as usize];

/// The number of the row in `rows` and the place in it come from the same random word.
fn draw(rows: &[Row], word: u64) -> u64 {
    let n = rows.len() as u64;
    let Row { lo, span } = rows[(word % n) as usize];
    match span {
        0 => word,
        span => lo.wrapping_add(word / n % span),
    }
}

fn lanes(ranges: [(i64, u64); 5], edges: &[u64], near: Vec<Row>) -> Lanes {
    let [a, b, c, d, e] = ranges.map(|(lo, span)| {
        vec![Row {
            lo: lo as u64,
            span,
        }]
    });
    let edges = edges.iter().map(|&lo| Row { lo, span: 1 }).collect();
    [a, b, edges, c, d, e, near, vec![Row { lo: 0, span: 0 }]]
}

/// Rows around the numbers that the program compares with, and between each two of them.
fn rows_near(numbers: &[i128], min: i128, max: i128) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut row = |lo: i128, hi: i128| {
        let (lo, hi) = (lo.max(min), hi.min(max));
        if lo <= hi {
            let span = (hi - lo + 1) as u64;
            rows.push(Row {
                lo: lo as u64,
                span,
            });
        }
    };
    for &n in numbers {
        row(n.saturating_sub(1), n.saturating_add(1));
    }
    for pair in numbers.windows(2) {
        row(pair[0].saturating_add(1), pair[1].saturating_sub(1));
    }
    row(0, 24);
    rows
}

/// The random numbers of one case.
struct Draws {
    world: VirtualWorld,
    case: u64,
    numbers: u64,
}

impl Draws {
    fn number(&mut self, lanes: &Lanes) -> u64 {
        // The first number takes the lane of the case. The other ones take each mix of lanes.
        let step = self.numbers.wrapping_mul(self.case / LANES);
        let lane = self.case.wrapping_add(step) % LANES;
        self.numbers += 1;
        draw(&lanes[lane as usize], self.world.next_u64())
    }

    fn below(&mut self, n: usize) -> usize {
        (self.world.next_u64() % n as u64) as usize
    }
}

/// A type that is this deep in itself gets a variant without fields.
const MAX_DEPTH: usize = 4;
const TABLE_ROWS: u64 = 4;
/// A refined field or element gets a new value this many times.
const TRIES: usize = 32;
const MAX_NUMBERS: usize = 96;

/// Makes the inputs of one function.
pub(crate) struct Inputs {
    fields: BTreeMap<String, (Vec<String>, Vec<FieldDef>)>,
    variants: BTreeMap<String, (Vec<String>, Vec<StateVariant>)>,
    aliases: BTreeMap<String, RefinementTypeDef>,
    tables: Vec<TableDef>,
    params: Vec<TypeExpr>,
    pub unsigned: Lanes,
    pub signed: Lanes,
    /// The numbers in the text of the function and of its refined types.
    pub numbers: Vec<i128>,
    strings: Vec<String>,
}

impl Inputs {
    pub(crate) fn of(m: &Module, f: &FnDef) -> Self {
        let linked = crate::stdlib::with_referenced_stdlib(m);
        let mut fields = BTreeMap::new();
        let mut variants = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        let mut tables = Vec::new();
        let mut text = fmt::format_item(&Item::Fn(f.clone()));
        for item in &linked.items {
            match item {
                Item::Struct(s) => {
                    fields.insert(s.name.clone(), (s.type_params.clone(), s.fields.clone()));
                }
                Item::Typestate(t) => {
                    variants.insert(t.name.clone(), (t.type_params.clone(), t.variants.clone()));
                }
                Item::TypeAlias(a) => {
                    text.push_str(&format!("\n{}\n", fmt::format_expr(&a.predicate)));
                    aliases.insert(a.name.clone(), a.clone());
                }
                Item::Table(t) => tables.push(t.clone()),
                Item::Fn(_)
                | Item::ExternFn(_)
                | Item::Effect(_)
                | Item::Test(_)
                | Item::Trait(_)
                | Item::Impl(_) => {}
            }
        }
        let (numbers, strings) = literals(&text);
        let u64_edges = [0, 1, 2, 10, 100, u64::MAX - 1, u64::MAX];
        let i64_edges = [0, 1, -1, 2, i64::MIN, i64::MIN + 1, i64::MAX, i64::MAX - 1];
        Inputs {
            fields,
            variants,
            aliases,
            tables,
            params: f.params.iter().map(|p| p.ty.clone()).collect(),
            unsigned: lanes(
                [(0, 25), (0, 500), (0, 10_000), (1, 64), (0, 1 << 20)],
                &u64_edges,
                rows_near(&numbers, 0, u64::MAX.into()),
            ),
            signed: lanes(
                [
                    (-100, 200),
                    (-500, 1000),
                    (-10_000, 20_000),
                    (1, 64),
                    (-(1 << 20), 2 << 20),
                ],
                &i64_edges.map(|n| n as u64),
                rows_near(&numbers, i64::MIN.into(), i64::MAX.into()),
            ),
            numbers,
            strings,
        }
    }

    /// The input number `case`, whose random numbers start at `seed`.
    pub(crate) fn case(&self, vm: &mut Interpreter, seed: u64, case: u64) -> Result<Case, NoInput> {
        let mut draws = Draws {
            world: VirtualWorld::new(seed),
            case,
            numbers: 0,
        };
        let mut tables = BTreeMap::new();
        for table in &self.tables {
            let rows: Result<Rows, _> = (0..TABLE_ROWS)
                .map(|_| self.fields(&table.fields, &BTreeMap::new(), &mut draws, vm, 1))
                .collect();
            tables.insert(table.name.clone(), rows?);
        }
        let args: Result<Vec<_>, _> = self
            .params
            .iter()
            .map(|ty| self.value(ty, &mut draws, vm, 0))
            .collect();
        Ok(Case {
            tables,
            args: args?,
        })
    }

    /// Whether every part of the arguments meets the predicates of its type.
    pub(crate) fn accept(&self, vm: &mut Interpreter, case: &Case) -> bool {
        let mut args = self.params.iter().zip(&case.args);
        args.all(|(ty, arg)| self.accepts(vm, ty, arg))
    }

    fn accepts(&self, vm: &mut Interpreter, ty: &TypeExpr, input: &Input) -> bool {
        if !self.predicates_hold(vm, ty, input) {
            return false;
        }
        match input {
            Input::Struct(name, fields) => {
                let Some((defs, subst)) = self.struct_fields(name) else {
                    return true;
                };
                self.accepts_fields(vm, &defs, &subst, fields)
            }
            Input::Variant(name, variant, fields) => {
                let Some((variants, subst)) = instance(&self.variants, name) else {
                    return true;
                };
                let def = variants.iter().find(|v| v.name == *variant);
                def.is_none_or(|def| self.accepts_fields(vm, &def.fields, &subst, fields))
            }
            Input::Vec(name, items) => match vec_elem_ty(name) {
                Some(elem) => items.iter().all(|item| self.accepts(vm, &elem, item)),
                None => true,
            },
            Input::Map(name, entries) => match parse_map_kv_tys(name) {
                Some((key_ty, value_ty)) => entries.iter().all(|(key, value)| {
                    self.accepts(vm, &key_ty, key) && self.accepts(vm, &value_ty, value)
                }),
                None => true,
            },
            _ => true,
        }
    }

    fn accepts_fields(
        &self,
        vm: &mut Interpreter,
        defs: &[FieldDef],
        subst: &BTreeMap<String, TypeExpr>,
        fields: &[(String, Input)],
    ) -> bool {
        let mut fields = defs.iter().zip(fields);
        fields.all(|(def, (_, value))| self.accepts(vm, &subst_type_expr(&def.ty, subst), value))
    }

    /// Whether `input` meets every predicate on the way to the base type of `ty`.
    fn predicates_hold<'t>(
        &'t self,
        vm: &mut Interpreter,
        mut ty: &'t TypeExpr,
        input: &Input,
    ) -> bool {
        loop {
            ty = match ty {
                TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(name) => match self.aliases.get(name) {
                    Some(alias) if vm.admits(&alias.predicate, input, &alias.base_ty) => {
                        &alias.base_ty
                    }
                    Some(_) => return false,
                    None => return true,
                },
                _ => return true,
            };
        }
    }

    fn base_ty<'t>(&'t self, mut ty: &'t TypeExpr) -> &'t TypeExpr {
        loop {
            ty = match ty {
                TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(name) => match self.aliases.get(name) {
                    Some(alias) => &alias.base_ty,
                    None => return ty,
                },
                _ => return ty,
            };
        }
    }

    /// A value of type `ty`. A part of a value gets several tries to meet its predicate. A whole
    /// argument gets one, like in the native loop.
    fn value(
        &self,
        ty: &TypeExpr,
        draws: &mut Draws,
        vm: &mut Interpreter,
        depth: usize,
    ) -> Result<Input, NoInput> {
        let base = self.base_ty(ty);
        for _ in 0..if depth == 0 { 1 } else { TRIES } {
            let input = self.base_value(base, draws, vm, depth)?;
            if self.predicates_hold(vm, ty, &input) {
                return Ok(input);
            }
        }
        Err(NoInput::Refused)
    }

    fn base_value(
        &self,
        ty: &TypeExpr,
        draws: &mut Draws,
        vm: &mut Interpreter,
        depth: usize,
    ) -> Result<Input, NoInput> {
        let unsupported = || Err(NoInput::Unsupported(ty.display()));
        Ok(match ty {
            TypeExpr::U64 => Input::U64(draws.number(&self.unsigned)),
            TypeExpr::I64 => Input::I64(draws.number(&self.signed) as i64),
            TypeExpr::F64 => Input::F64(float(draws)),
            TypeExpr::Bool => Input::Bool(draws.below(2) == 0),
            TypeExpr::Str => Input::Str(self.string(draws)),
            TypeExpr::Unit => Input::Unit,
            TypeExpr::Key(table) => Input::Key(table.clone(), draws.world.next_u64() % TABLE_ROWS),
            TypeExpr::Typestate(name, state) => match self.variants.get(name) {
                Some((_, variants)) if variants.iter().any(|v| v.name == *state) => {
                    let def = variants.iter().find(|v| v.name == *state);
                    let fields = &def.expect("the variant is there").fields;
                    let fields = self.fields(fields, &BTreeMap::new(), draws, vm, depth + 1)?;
                    Input::Variant(name.clone(), state.clone(), fields)
                }
                // `Option<Point>` reads like a state of `Option`.
                _ => self.named(&format!("{name}<{state}>"), draws, vm, depth)?,
            },
            TypeExpr::Named(name) => self.named(name, draws, vm, depth)?,
            TypeExpr::Union(_) | TypeExpr::Fn { .. } => return unsupported(),
            TypeExpr::Secret(..) | TypeExpr::Tainted(_) => unreachable!("`base_ty` removes labels"),
        })
    }

    fn named(
        &self,
        name: &str,
        draws: &mut Draws,
        vm: &mut Interpreter,
        depth: usize,
    ) -> Result<Input, NoInput> {
        let unsupported = || Err(NoInput::Unsupported(name.to_string()));
        if depth > 2 * MAX_DEPTH {
            return unsupported();
        }
        if let Some((fields, subst)) = self.struct_fields(name) {
            let fields = self.fields(&fields, &subst, draws, vm, depth + 1)?;
            return Ok(Input::Struct(name.into(), fields));
        }
        if let Some((variants, subst)) = instance(&self.variants, name) {
            let simple: Vec<_> = variants.iter().filter(|v| v.fields.is_empty()).collect();
            let all: Vec<_> = variants.iter().collect();
            let from = if depth >= MAX_DEPTH && !simple.is_empty() {
                simple
            } else {
                all
            };
            if from.is_empty() {
                return unsupported();
            }
            let variant = from[draws.below(from.len())];
            let fields = self.fields(&variant.fields, &subst, draws, vm, depth + 1)?;
            return Ok(Input::Variant(name.into(), variant.name.clone(), fields));
        }
        if let Some(elem) = vec_elem_ty(name) {
            if !self.fits_in_container(&elem) {
                return unsupported();
            }
            let items: Result<Vec<_>, _> = (0..length(draws))
                .map(|_| self.value(&elem, draws, vm, depth + 1))
                .collect();
            let mut items = items?;
            if name == "Vec<u8>" {
                for item in &mut items {
                    if let Input::U64(n) = item {
                        *n &= 0xff;
                    }
                }
            }
            return Ok(Input::Vec(name.into(), items));
        }
        if let Some((key_ty, value_ty)) = parse_map_kv_tys(name) {
            if !self.fits_in_container(&key_ty) || !self.fits_in_container(&value_ty) {
                return unsupported();
            }
            let mut entries: Vec<(Input, Input)> = Vec::new();
            for _ in 0..length(draws) {
                let key = self.value(&key_ty, draws, vm, depth + 1)?;
                let value = self.value(&value_ty, draws, vm, depth + 1)?;
                if !entries.iter().any(|(k, _)| *k == key) {
                    entries.push((key, value));
                }
            }
            return Ok(Input::Map(name.into(), entries));
        }
        unsupported()
    }

    fn fits_in_container(&self, ty: &TypeExpr) -> bool {
        match self.base_ty(ty) {
            TypeExpr::Named(name) => {
                self.struct_fields(name).is_some() || instance(&self.variants, name).is_some()
            }
            TypeExpr::Typestate(..) => true,
            TypeExpr::Union(_) | TypeExpr::Unit => false,
            _ => true,
        }
    }

    fn fields(
        &self,
        fields: &[FieldDef],
        subst: &BTreeMap<String, TypeExpr>,
        draws: &mut Draws,
        vm: &mut Interpreter,
        depth: usize,
    ) -> Result<Vec<(String, Input)>, NoInput> {
        let value = |field: &FieldDef| {
            let ty = subst_type_expr(&field.ty, subst);
            Ok((field.name.clone(), self.value(&ty, draws, vm, depth)?))
        };
        fields.iter().map(value).collect()
    }

    fn struct_fields(&self, name: &str) -> Option<(Vec<FieldDef>, BTreeMap<String, TypeExpr>)> {
        if let Some((fields, subst)) = instance(&self.fields, name) {
            return Some((fields.to_vec(), subst));
        }
        let (base, args) = parse_generic_inst_str(name)?;
        if base != format!("Tuple{}", args.len()) {
            return None;
        }
        let fields = args.into_iter().enumerate().map(|(nth, ty)| FieldDef {
            name: format!("_{nth}"),
            ty,
            is_priv: false,
            span: Span::default(),
        });
        Some((fields.collect(), BTreeMap::new()))
    }

    fn string(&self, draws: &mut Draws) -> String {
        const WORDS: [&str; 8] = ["", " ", "a", "é", "日本", "0", "-1", "a b,c"];
        match draws.below(4) {
            0 if !self.strings.is_empty() => self.strings[draws.below(self.strings.len())].clone(),
            1 => WORDS[draws.below(WORDS.len())].into(),
            2 => {
                let words = (0..length(draws)).map(|_| WORDS[draws.below(WORDS.len())]);
                words.collect()
            }
            _ => format!("s{}", draws.world.next_u64() % 100),
        }
    }
}

fn length(draws: &mut Draws) -> usize {
    match draws.below(8) {
        0 | 1 => 0,
        2 => 1,
        3 => 9 + draws.below(24),
        _ => 2 + draws.below(7),
    }
}

fn float(draws: &mut Draws) -> f64 {
    const EDGES: [f64; 12] = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        f64::EPSILON,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let quarters = |word: u64| (word % 1000) as f64 * 0.25;
    match draws.below(8) {
        0 => EDGES[draws.below(EDGES.len())],
        1 => f64::from_bits(draws.world.next_u64()),
        2 | 3 => -quarters(draws.world.next_u64()),
        4 => (draws.world.next_u64() % (1 << 53)) as f64,
        _ => quarters(draws.world.next_u64()),
    }
}

fn instance<'d, D>(
    defs: &'d BTreeMap<String, (Vec<String>, Vec<D>)>,
    name: &str,
) -> Option<(&'d [D], BTreeMap<String, TypeExpr>)> {
    if let Some((_, def)) = defs.get(name) {
        return Some((def, BTreeMap::new()));
    }
    let (base, args) = parse_generic_inst_str(name)?;
    let (type_params, def) = defs.get(&base)?;
    Some((def, type_params.iter().cloned().zip(args).collect()))
}

/// The numbers and the strings in `text`, which is source code.
fn literals(text: &str) -> (Vec<i128>, Vec<String>) {
    let mut numbers = BTreeSet::new();
    let mut strings = BTreeSet::new();
    let tokens = tokenize(text).unwrap_or_default();
    for (i, token) in tokens.iter().enumerate() {
        match &token.kind {
            TokenKind::Int(n) => {
                numbers.insert(*n);
                if i > 0 && tokens[i - 1].kind == TokenKind::Minus {
                    numbers.insert(-*n);
                }
            }
            TokenKind::Str(s) => {
                strings.insert(s.clone());
            }
            _ => {}
        }
    }
    let numbers = numbers.into_iter().take(MAX_NUMBERS).collect();
    (numbers, strings.into_iter().collect())
}
