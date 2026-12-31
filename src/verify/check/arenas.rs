//! `arena { ... }` frees everything that was allocated in it when it ends. This pass refuses a
//! program that can still use such a value then.
//!
//! It finds the region of the newest memory that each value can point into. Whatever keeps the
//! value (a variable, a container, a table, a channel, a task or a result) must not live longer
//! than that region. A function is known to its callers by a [`Summary`].

use super::*;
use crate::verify::expr_ty::{
    base_name, container_elem_ty, pipeline_elem_ty, vec_elem_ty, DeclaredTypes, TryKind, VarTy,
};
use std::collections::HashMap;

/// Some memory, by how soon it is freed. The `arena` blocks of a function are `CALL + 1` and up,
/// from the outside in.
type Region = usize;

/// No arena frees it: literals, table rows, messages, and what a task allocates.
const STATIC: Region = 0;
/// What the arguments of the function point into.
const ARGS: Region = 1;
/// What the function allocates outside of its own arenas. It is in the innermost arena of the
/// caller.
const CALL: Region = 2;

/// Where a stored value ends up.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Place {
    /// The place can live as long as this region, and no value in it may point into a newer one.
    region: Region,
    /// The parameters that the place can belong to, one bit for each. The caller knows how long
    /// these live.
    params: u64,
}

impl Place {
    const NOWHERE: Place = Place::within(Region::MAX);
    const SHARED: Place = Place::within(STATIC);

    const fn within(region: Region) -> Self {
        Place { region, params: 0 }
    }

    fn of_param(i: usize) -> Self {
        Place {
            region: ARGS,
            params: 1 << i.min(63),
        }
    }

    fn or(self, other: Self) -> Self {
        Place {
            region: self.region.min(other.region),
            params: self.params | other.params,
        }
    }

    /// Whether it can still be there when `region` is freed.
    fn can_outlive(self, region: Region) -> bool {
        region > self.region || (self.params != 0 && region > STATIC)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Memory {
    /// The newest memory that the value can point into.
    newest: Region,
    /// If that is `ARGS`, the arguments that it can be from, one bit for each.
    args: u64,
    /// Where a change of the containers in the value goes. Another name for a container is not
    /// a copy.
    inside: Place,
}

impl Memory {
    const PLAIN: Memory = Memory {
        newest: STATIC,
        args: 0,
        inside: Place::NOWHERE,
    };

    fn or(self, other: Self) -> Self {
        Memory {
            newest: self.newest.max(other.newest),
            args: self.args | other.args,
            inside: self.inside.or(other.inside),
        }
    }

    fn without_place(self) -> Self {
        Memory {
            inside: Place::NOWHERE,
            ..self
        }
    }
}

impl Default for Memory {
    fn default() -> Self {
        Memory::PLAIN
    }
}

/// What a function does with memory that its caller owns or gives it, `CALL` or older.
#[derive(Clone, Default)]
struct Summary {
    returns: Memory,
    /// What it leaves in a table, a channel or a task.
    shares: Memory,
    /// What it leaves in each of its parameters.
    stores: BTreeMap<usize, Memory>,
    calls: BTreeSet<GivenCall>,
}

/// A call of a function that is a parameter. Only the caller knows what runs then.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct GivenCall {
    param: usize,
    in_task: bool,
    /// In an arena of the function that calls it.
    in_arena: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Callee<'m> {
    /// By its place in `Program::functions`.
    Function(usize),
    /// An operation of an effect. Any of its handlers can run.
    Operation(&'m str, &'m str),
}

struct Function<'m> {
    name: String,
    params: &'m [Param],
    declaration: Option<&'m FnDef>,
    body: &'m Block,
}

impl Function<'_> {
    fn ret_ty(&self) -> Option<&TypeExpr> {
        self.declaration.map(|f| &f.ret_ty)
    }

    fn uses(&self) -> Vec<String> {
        self.declaration.map(|f| f.uses.clone()).unwrap_or_default()
    }
}

struct Program<'m> {
    types: DeclaredTypes,
    functions: Vec<Function<'m>>,
    fns: BTreeMap<&'m str, usize>,
    /// By the name of the type without its arguments, and the name of the method.
    methods: BTreeMap<(&'m str, &'m str), Vec<usize>>,
    /// The types that have a `drop`, and that function.
    drops: Vec<(&'m str, usize)>,
    tables: BTreeSet<&'m str>,
    /// Whether another error can be why the type of a value is unknown.
    has_errors: bool,
}

/// What is known so far. It only grows, and a function that depends on something new is walked
/// again.
#[derive(Default)]
struct Known<'m> {
    summaries: BTreeMap<Callee<'m>, Summary>,
    callers: BTreeMap<Callee<'m>, BTreeSet<usize>>,
    /// What assignments add to a variable, by function, declaration and name.
    assigned: BTreeMap<(usize, usize, usize, &'m str), Memory>,
    to_walk: BTreeSet<usize>,
    walked: BTreeSet<usize>,
    // Allocated only for an explicit capture report.
    captures: Option<Box<CaptureLog>>,
}

#[derive(Clone, Copy)]
struct Closure<'m> {
    params: &'m [String],
    body: &'m Expr,
    /// How many of the variables it can see.
    scope: usize,
}

/// What a value of a function type runs. It is checked where it runs, and so the value itself
/// does not count as a pointer to what it uses.
#[derive(Clone, Copy)]
enum Code<'m> {
    Closure(Closure<'m>),
    Function(usize),
    /// What the caller gave for this parameter.
    Given(usize),
}

/// Where a change of a value goes, and the variable that has the value.
type Target = (Place, Option<usize>);

/// The receiver of a method is one, too.
struct Arg<'m> {
    /// For messages.
    name: &'m str,
    value: Memory,
    target: Target,
    code: Option<Code<'m>>,
}

struct Var<'m> {
    /// Its number in the walk of the function.
    id: usize,
    name: &'m str,
    ty: Option<TypeExpr>,
    declared: Span,
    place: Place,
    value: Memory,
    /// Whether it got something new after it was made.
    is_changed: bool,
    code: Option<Code<'m>>,
}

/// The code of one function or handler.
struct Frame<'m> {
    callee: Callee<'m>,
    vars: Vec<Var<'m>>,
    /// The arenas around the code here, from the outside in. The first is `CALL + 1`. One without a
    /// span is of a function that runs this closure in it.
    arenas: Vec<Option<Span>>,
    /// Where new values are: in the innermost arena, or `STATIC` in a task.
    alloc: Region,
    /// The variables up to here are not of the task that runs the code.
    outside_task: usize,
}

/// What would keep a value for too long.
enum Keeper<'k> {
    Variable(&'k str),
    Container(&'k str),
    Table(&'k str),
    Channel,
    /// A task that uses this variable.
    Task(&'k str),
    Caller,
    /// A function that leaves it in a table, a channel or a task.
    Shared(&'k str),
    /// A function that leaves it in this argument.
    Argument(&'k str, &'k str),
}

struct Walk<'a, 'm> {
    program: &'a Program<'m>,
    known: &'a mut Known<'m>,
    function: usize,
    frame: Frame<'m>,
    /// The function that runs the code here in an arena or a task of its own.
    runner: Option<&'a str>,
    /// How many variables there were so far.
    bound: usize,
    /// The results of the closures that ran. Closures that run each other twice would take as many
    /// steps as `2^n`.
    ran: HashMap<Run<'a>, Memory>,
    found: Found,
}

/// All that the result of a closure depends on, and what it does with memory.
#[derive(PartialEq, Eq, Hash)]
struct Run<'a> {
    body: *const Expr,
    /// The newest variable that the closure can see. It stands for all of them, as those before it
    /// stay the same while it is there.
    newest_var: Option<usize>,
    args: Vec<(Option<TypeExpr>, Memory)>,
    arenas: Vec<Option<Span>>,
    alloc: Region,
    outside_task: usize,
    in_task: Option<bool>,
    runner: Option<&'a str>,
}

#[derive(Clone, Default)]
struct Found {
    escapes: Vec<Diagnostic>,
    /// The arenas that a value in `escapes` was made in, and those that run what a caller gave.
    unsafe_arenas: Vec<Span>,
}

/// A conservative may-analysis of memory origins and callback contexts.
/// A missing entry is not a proof of purity, ownership or non-escape.
#[derive(Debug, Default, serde::Serialize)]
pub struct CaptureReport {
    pub functions: Vec<FunctionCaptures>,
    pub limitations: Vec<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct FunctionCaptures {
    pub name: String,
    /// Declared effects, independent of whether a callback actually runs.
    pub uses: Vec<String>,
    /// Parameters invoked on some path, including through other functions.
    pub callbacks: Vec<CallbackCapture>,
    /// Resolved named functions passed to higher-order calls in this body.
    pub named_callbacks: Vec<NamedCallback>,
    /// Parameters whose memory may be reachable from the return value.
    pub returned: Vec<String>,
    /// Parameters whose memory may be shared with a table, channel or task.
    pub shared: Vec<String>,
    /// Destination parameter to the source parameters retained in it.
    pub stored_in: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, serde::Serialize)]
pub struct CallbackCapture {
    pub parameter: String,
    pub in_arena: bool,
    pub in_task: bool,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct NamedCallback {
    pub line: usize,
    pub col: usize,
    pub callee: String,
    pub parameter: String,
    pub callback: String,
    pub uses: Vec<String>,
    pub in_arena: bool,
    pub in_task: bool,
}

#[derive(Default)]
struct CaptureLog {
    sites: BTreeMap<usize, BTreeSet<NamedCallback>>,
    in_task: bool,
}

/// Report the same fixed point used by the arena checker, even for modules
/// with no explicit arenas. This does not run or change the type checker.
pub fn capture_report(m: &Module) -> CaptureReport {
    let mut report = CaptureReport::default();
    let mut m = crate::stdlib::with_referenced_stdlib(m);
    let recursive = |m: &Module| !alias_cycles(m).is_empty() || !endless_growth(m).is_empty();
    if recursive(&m) {
        report
            .limitations
            .push("Recursive aliases or unbounded type growth prevent capture analysis.".into());
        return report;
    }
    if crate::opt::generic_types::has_generic_adts(&m)
        || m.items
            .iter()
            .any(|it| matches!(it, Item::Fn(f) if !f.type_params.is_empty()))
    {
        let copies = m.to_mut();
        let generic = monomorphize_generic_fns(copies, OnUnknownType::KeepCall);
        if !generic.endless.is_empty() {
            report
                .limitations
                .push("Unbounded generic instantiation prevents capture analysis.".into());
            return report;
        }
        crate::opt::generic_types::monomorphize_generic_types(copies);
        if recursive(copies) {
            report
                .limitations
                .push("Recursive types after specialization prevent capture analysis.".into());
            return report;
        }
        report.limitations.push(
            "Only concrete generic instances are analyzed. Unresolved calls may be missing.".into(),
        );
    }
    let mut program = Program::of(&m, false);
    for ((owner, method), indices) in &program.methods {
        for &index in indices {
            program.functions[index].name = format!("{owner}::{method}");
        }
    }
    let mut known = Known {
        captures: Some(Box::default()),
        ..Known::default()
    };
    let found = walk(&program, (0..program.functions.len()).collect(), &mut known);
    if found.into_iter().any(|f| !f.escapes.is_empty()) {
        report.limitations.push("Arena escape diagnostics were encountered. Run axiom check before relying on the summaries.".into());
    }
    let mut sites = known.captures.unwrap().sites;
    for (index, f) in program.functions.iter().enumerate() {
        let summary = known
            .summaries
            .remove(&Callee::Function(index))
            .unwrap_or_default();
        if f.params.len() > 64 {
            report.limitations.push(format!(
                "{}: parameters 64 and later share a memory-origin bit and are reported together.",
                f.name
            ));
        }
        let sources = |memory: Memory| {
            f.params
                .iter()
                .enumerate()
                .filter(|(i, _)| memory.args & Place::of_param(*i).params != 0)
                .map(|(_, p)| p.name.clone())
                .collect::<Vec<_>>()
        };
        let mut stored_in = BTreeMap::new();
        for (i, dest) in f.params.iter().enumerate() {
            // The last origin bit represents *all* parameters from index 63.
            if let Some(&memory) = summary.stores.get(&i.min(63)) {
                let retained = sources(memory);
                if !retained.is_empty() {
                    stored_in.insert(dest.name.clone(), retained);
                }
            }
        }
        let callbacks = summary
            .calls
            .iter()
            .map(|call| CallbackCapture {
                parameter: f.params[call.param].name.clone(),
                in_arena: call.in_arena,
                in_task: call.in_task,
            })
            .collect();
        report.functions.push(FunctionCaptures {
            name: f.name.clone(),
            uses: f.uses(),
            callbacks,
            named_callbacks: sites
                .remove(&index)
                .unwrap_or_default()
                .into_iter()
                .collect(),
            returned: sources(summary.returns),
            shared: sources(summary.shares),
            stored_in,
        });
    }
    report
}

/// One error for each value that can be used after its `arena` block ended. `m` has no generic
/// functions: what a value of type `T` points into is only known in a copy.
pub(super) fn escapes(m: &Module, has_errors: bool) -> Vec<Diagnostic> {
    let mut reported = BTreeSet::new();
    let program = Program::of(m, has_errors);
    let found = walk(
        &program,
        (0..program.functions.len()).collect(),
        &mut Known::default(),
    );
    let mut found: Vec<_> = found.into_iter().flat_map(|f| f.escapes).collect();
    found.retain(|d| reported.insert((d.line, d.col)));
    found
}

/// The function, line and column of each `arena` block in `functions` that may free something too
/// early. If it is in another one, that can be unsafe as well, and only shows without the inner one.
pub(crate) fn unsafe_arenas(
    m: &Module,
    functions: &BTreeSet<String>,
) -> BTreeSet<(String, usize, usize)> {
    let program = Program::of(m, false);
    let functions = functions.iter().map(|name| program.fns[name.as_str()]);
    let found = walk(&program, functions.collect(), &mut Known::default());
    let by_function = program.functions.iter().zip(found);
    by_function
        .flat_map(|(f, found)| {
            let arenas = found.unsafe_arenas.into_iter();
            arenas.map(|span| (f.name.clone(), span.line, span.col))
        })
        .collect()
}

/// What is wrong in each of the functions `to_walk`, and in those that they call.
fn walk<'m>(program: &Program<'m>, to_walk: BTreeSet<usize>, known: &mut Known<'m>) -> Vec<Found> {
    known.to_walk = to_walk;
    let mut found = vec![Found::default(); program.functions.len()];
    // In rounds, or a caller of many functions would be walked again after each of them.
    while !known.to_walk.is_empty() {
        for function in std::mem::take(&mut known.to_walk) {
            known.to_walk.remove(&function);
            known.walked.insert(function);
            found[function] = Walk::new(program, known, function).run();
        }
    }
    found
}

impl<'m> Program<'m> {
    fn of(m: &'m Module, has_errors: bool) -> Self {
        let mut program = Program {
            types: DeclaredTypes::of(m),
            functions: Vec::new(),
            fns: BTreeMap::new(),
            methods: BTreeMap::new(),
            drops: Vec::new(),
            tables: BTreeSet::new(),
            has_errors,
        };
        for item in &m.items {
            match item {
                Item::Fn(f) => {
                    program.fns.insert(&f.name, program.functions.len());
                    program.add(f);
                }
                Item::Impl(im) => {
                    for f in &im.methods {
                        let key = (base_name(&im.target_ty), f.name.as_str());
                        let same = program.methods.entry(key).or_default();
                        same.push(program.functions.len());
                        if im.trait_name == "Drop" {
                            program.drops.push((key.0, program.functions.len()));
                        }
                        program.add(f);
                    }
                }
                Item::Test(t) => program.functions.push(Function {
                    name: format!("test::{}", t.name),
                    params: &[],
                    declaration: None,
                    body: &t.body,
                }),
                Item::Table(t) => {
                    program.tables.insert(&t.name);
                }
                _ => {}
            }
        }
        program
    }

    fn add(&mut self, f: &'m FnDef) {
        self.functions.push(Function {
            name: f.name.clone(),
            params: &f.params,
            declaration: Some(f),
            body: &f.body,
        });
    }

    /// The name and the parameters.
    fn callee(&self, callee: Callee<'m>) -> (&str, &[Param]) {
        match callee {
            Callee::Function(f) => (&self.functions[f].name, self.functions[f].params),
            Callee::Operation(effect, op) => {
                let params = self.types.effect_op(effect, op).map(|op| &op.params[..]);
                (op, params.unwrap_or_default())
            }
        }
    }

    /// The types of the parameters, if `ty` is the type of a function.
    fn fn_params(&self, ty: &TypeExpr) -> Option<Vec<TypeExpr>> {
        let (params, _) = self.types.resolve(ty).fn_signature()?;
        Some(params)
    }

    /// Whether a value of type `ty` can point into an arena. One of unknown type can, but that
    /// is not worth an error after the one that hides its type.
    fn points(&self, ty: Option<&TypeExpr>) -> bool {
        let pointer = |part: &TypeExpr| *part == TypeExpr::Str || is_container(part);
        ty.map_or(!self.has_errors, |ty| self.types.has_part(ty, &pointer))
    }

    fn has_container(&self, ty: Option<&TypeExpr>) -> bool {
        ty.is_none_or(|ty| self.types.has_part(ty, &is_container))
    }

    /// Whether the function that has a value of type `ty` frees something of it, or runs its `drop`.
    fn has_end(&self, ty: Option<&TypeExpr>) -> bool {
        let is_owned = |part: &TypeExpr| match part {
            TypeExpr::Named(n) if n == "Ptr" => false,
            TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => {
                is_container(part) || self.drops.iter().any(|(owner, _)| *owner == base_name(n))
            }
            _ => false,
        };
        ty.map_or(!self.has_errors, |ty| self.types.has_part(ty, &is_owned))
    }

    /// What a value of type `ty` can have of `value`. A number has nothing of the string that it
    /// was read from.
    fn limit(&self, mut value: Memory, ty: Option<&TypeExpr>) -> Memory {
        if !self.has_container(ty) {
            value = value.without_place();
        }
        if !self.points(ty) {
            (value.newest, value.args) = (STATIC, 0);
        }
        value
    }

    /// Whether a value of type `ty` has a container in it that can keep a pointer.
    fn can_keep_pointers(&self, ty: &TypeExpr) -> bool {
        let can_keep = |part: &TypeExpr| {
            let elem = container_elem_ty(part);
            elem.is_some_and(|elem| self.points(Some(&elem)))
        };
        self.types.has_part(ty, &can_keep)
    }
}

/// A channel is not one: it is never in an arena, and so are the messages in it.
fn is_container(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(n) if matches!(n.as_str(), "StrBuf" | "Tensor" | "Ptr")
        || vec_elem_ty(n).is_some()
        || parse_map_kv_tys(n).is_some())
}

impl<'a, 'm> Walk<'a, 'm> {
    fn new(program: &'a Program<'m>, known: &'a mut Known<'m>, function: usize) -> Self {
        Walk {
            program,
            known,
            function,
            frame: Frame::new(Callee::Function(function)),
            runner: None,
            bound: 0,
            ran: HashMap::new(),
            found: Found::default(),
        }
    }

    fn run(mut self) -> Found {
        let f = &self.program.functions[self.function];
        for (i, p) in f.params.iter().enumerate() {
            self.bind_param(i, &p.name, &p.ty, p.span);
        }
        let result = self.block(f.body);
        if let Some(tail) = &f.body.tail {
            self.give_back(result, f.ret_ty(), tail.span());
        }
        let params = self.frame.vars.split_off(0);
        for (var, p) in params.into_iter().zip(f.params) {
            if var.is_changed && p.mode == ParamMode::Take {
                self.drop_value(var.name, var.value, var.ty.as_ref(), true, var.declared);
            }
        }
        self.found
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.frame.vars.iter().rposition(|v| v.name == name)
    }

    fn var_ty(&self, name: &str) -> VarTy {
        Some(self.frame.vars[self.find(name)?].ty.clone())
    }

    fn ty(&self, e: &Expr) -> Option<TypeExpr> {
        self.program.types.expr_ty(e, &|name| self.var_ty(name))
    }

    fn fresh(&self) -> Memory {
        Memory {
            newest: self.frame.alloc,
            args: 0,
            inside: Place::within(self.frame.alloc),
        }
    }

    fn bind_param(&mut self, i: usize, name: &'m str, ty: &TypeExpr, declared: Span) {
        let place = Place::of_param(i);
        let summary = self.known.summaries.get(&self.frame.callee);
        let stored = summary.and_then(|s| s.stores.get(&i).copied());
        let given = Memory {
            newest: ARGS,
            args: place.params,
            inside: place,
        };
        let value = given.or(stored.unwrap_or_default());
        self.bind(name, Some(ty.clone()), value, declared);
        let var = self.frame.vars.last_mut().expect("just bound");
        var.place = place;
        var.code = self.program.fn_params(ty).map(|_| Code::Given(i));
    }

    fn bind(&mut self, name: &'m str, ty: Option<TypeExpr>, mut value: Memory, declared: Span) {
        value = self.program.limit(value, ty.as_ref());
        let key = (self.function, declared.line, declared.col, name);
        let assigned = self.known.assigned.get(&key);
        self.bound += 1;
        self.frame.vars.push(Var {
            id: self.bound,
            name,
            ty,
            declared,
            place: Place::within(self.frame.alloc),
            value: assigned.map_or(value, |assigned| value.or(*assigned)),
            is_changed: assigned.is_some(),
            code: None,
        });
    }

    /// Variable `i` can now also have the value `value`, and could at an earlier place of a loop.
    fn assign(&mut self, i: usize, mut value: Memory) {
        let var = &mut self.frame.vars[i];
        // One that is newer than the variable was refused.
        value.newest = value.newest.min(var.place.region.max(CALL));
        let both = var.value.or(value);
        if both != var.value {
            var.value = both;
            var.is_changed = true;
            let key = (self.function, var.declared.line, var.declared.col, var.name);
            self.known.assigned.insert(key, both);
            self.known.to_walk.insert(self.function);
        }
    }

    fn read(&mut self, i: usize, span: Span) -> Memory {
        let Var {
            name, ty, value, ..
        } = &self.frame.vars[i];
        let (name, value) = (*name, *value);
        if i < self.frame.outside_task {
            let ty = ty.clone();
            // `Checker::check_spawn_race_freedom` finds this in the function that has the task.
            let runner = self.runner.filter(|_| self.program.has_end(ty.as_ref()));
            if let Some(runner) = runner {
                self.report_lent(runner, name, ty.as_ref(), span);
            } else if value.newest > STATIC {
                let keeper = Keeper::Task(name);
                self.keep(value, Place::SHARED, ty.as_ref(), span, keeper);
            }
        }
        value
    }

    /// The function `runner` runs this closure in a task, and the closure uses the variable `name`
    /// of the function that made it.
    fn report_lent(&mut self, runner: &str, name: &str, ty: Option<&TypeExpr>, span: Span) {
        let ty = ty.map_or("unknown type".into(), TypeExpr::display);
        self.found.escapes.push(Diagnostic {
            code: "CONCURRENT_SHARED_OWNED_HANDLE".into(),
            severity: "ERROR".into(),
            symbol: self.program.functions[self.function].name.clone(),
            line: span.line,
            col: span.col,
            message: format!(
                "'{runner}' runs this closure in a task, which can still use '{name}' ({ty}) when it is freed"
            ),
            suggestions: vec![
                "read what the closure needs into a variable before the closure".into(),
                "or call a function that does not start a task with the closure".into(),
            ],
            quick_fix: None,
            auto_patches: Vec::new(),
        });
    }

    /// Where a change of `e`, which has the value `value`, goes, and the variable that has it.
    fn target(&self, e: &Expr, value: Memory) -> Target {
        let name = match e.transparent() {
            Expr::FieldAccess { expr, .. } => return self.target(expr, value),
            Expr::Var(name, _) => name,
            Expr::TableIndex { table, .. } if self.program.tables.contains(table.as_str()) => {
                return (Place::SHARED, None);
            }
            Expr::TableIndex { table, .. } => table,
            _ => return (value.inside, None),
        };
        match self.find(name) {
            Some(i) => (self.place_in(i), Some(i)),
            None => (value.inside, None),
        }
    }

    fn place_in(&self, i: usize) -> Place {
        let var = &self.frame.vars[i];
        var.place.or(var.value.inside)
    }

    /// `e` is stored in `place`, which `keeper` names, and in variable `i` if there is one.
    fn store(
        &mut self,
        e: &'m Expr,
        value: Memory,
        (place, i): Target,
        span: Span,
        keeper: Keeper,
    ) {
        if place.can_outlive(value.newest) {
            let ty = self.ty(e);
            self.keep(value, place, ty.as_ref(), span, keeper);
        }
        if let Some(i) = i {
            let value = self.as_part(e, value);
            self.assign(i, value);
        }
    }

    /// `value`, the value of `e`, as a part of another value.
    fn as_part(&self, e: &Expr, value: Memory) -> Memory {
        if value == Memory::PLAIN {
            return value;
        }
        self.program.limit(value, self.ty(e).as_ref())
    }

    /// Something of type `ty`, which has the memory `value`, is kept in `place`, which can live
    /// longer.
    fn keep(
        &mut self,
        value: Memory,
        place: Place,
        ty: Option<&TypeExpr>,
        span: Span,
        keeper: Keeper,
    ) {
        if !self.program.points(ty) {
            return;
        }
        if value.newest > CALL {
            self.report(value.newest, ty, span, keeper);
        } else if place.params == 0 {
            self.add(value, |summary| &mut summary.shares);
        } else {
            for i in (0..64).filter(|i| place.params >> i & 1 == 1) {
                self.add(value, |summary| summary.stores.entry(i).or_default());
            }
        }
    }

    /// The function gives a value of type `ty` to its caller.
    fn give_back(&mut self, value: Memory, ty: Option<&TypeExpr>, span: Span) {
        if value.newest == STATIC || ty.is_none() || !self.program.points(ty) {
            return;
        }
        if value.newest > CALL {
            self.report(value.newest, ty, span, Keeper::Caller);
        } else {
            self.add(value, |summary| &mut summary.returns);
        }
    }

    /// Adds `value` to a part of the summary.
    fn add(&mut self, value: Memory, part: impl FnOnce(&mut Summary) -> &mut Memory) {
        self.learn(|summary| {
            let part = part(summary);
            let both = part.or(value.without_place());
            std::mem::replace(part, both) != both
        });
    }

    /// `add` adds to what callers know about this function, and says whether that was new.
    fn learn(&mut self, add: impl FnOnce(&mut Summary) -> bool) {
        let callee = self.frame.callee;
        if add(self.known.summaries.entry(callee).or_default()) {
            let callers = self.known.callers.get(&callee);
            self.known.to_walk.extend(callers.into_iter().flatten());
            self.known.to_walk.insert(self.function);
        }
    }

    /// `region` is an arena.
    fn mark_unsafe(&mut self, region: Region) {
        let arena = self.frame.arenas.get(region - CALL - 1);
        let span = arena.copied().flatten();
        self.found.unsafe_arenas.extend(span);
    }

    /// Something of type `ty` that can point into arena `region` is kept for too long.
    fn report(&mut self, region: Region, ty: Option<&TypeExpr>, span: Span, keeper: Keeper) {
        self.mark_unsafe(region);
        let ty = ty.map_or("unknown type".into(), TypeExpr::display);
        let mut message = match keeper {
            Keeper::Variable(name) => format!(
                "cannot assign arena-scoped value ({ty}) to outer variable '{name}' (compile-time escape rejected!)"
            ),
            Keeper::Container(name) => format!(
                "cannot store arena-scoped value ({ty}) in '{name}', which lives on after `arena {{ ... }}`"
            ),
            Keeper::Table(name) => format!(
                "cannot store arena-scoped value ({ty}) in table '{name}', which lives on after `arena {{ ... }}`"
            ),
            Keeper::Channel => format!(
                "cannot send arena-scoped value ({ty}): it can be received after `arena {{ ... }}` ended"
            ),
            Keeper::Task(name) => format!(
                "a task cannot use arena-scoped value '{name}' ({ty}): it can run on after `arena {{ ... }}` ended"
            ),
            Keeper::Caller => format!(
                "cannot return arena-scoped value ({ty}) out of `arena {{ ... }}` (prevents dangling pointer!)"
            ),
            Keeper::Shared(callee) => format!(
                "cannot call '{callee}' with or for arena-scoped values: it leaves them in a table, a channel or a task, which live on after `arena {{ ... }}`"
            ),
            Keeper::Argument(callee, name) => format!(
                "cannot call '{callee}' here: it can store arena-scoped values in '{name}', which lives on after `arena {{ ... }}`"
            ),
        };
        if let Some(name) = self.runner {
            message += &format!(" ('{name}' runs this closure in an arena or a task of its own)");
        }
        self.found.escapes.push(Diagnostic {
            code: "ARENA_ESCAPE_VIOLATION".into(),
            severity: "ERROR".into(),
            symbol: self.program.functions[self.function].name.clone(),
            line: span.line,
            col: span.col,
            message,
            suggestions: vec![
                "extract scalar values before exiting `arena { ... }` or allocate outside the arena"
                    .into(),
                "append text to a `StrBuf` made outside the arena, which copies it".into(),
            ],
            quick_fix: None,
            auto_patches: Vec::new(),
        });
    }

    fn block(&mut self, b: &'m Block) -> Memory {
        let outer = self.frame.vars.len();
        for stmt in &b.stmts {
            self.stmt(stmt);
        }
        let value = b.tail.as_ref().map_or(Memory::PLAIN, |e| self.expr(e));
        for var in self.frame.vars.split_off(outer) {
            if var.is_changed {
                self.drop_value(var.name, var.value, var.ty.as_ref(), true, var.declared);
            }
        }
        value
    }

    /// Runs what the type of this value, and of its parts if `with_parts`, does when it ends. That
    /// is checked where each value is made, and for a variable that got something new later.
    fn drop_value(
        &mut self,
        name: &'m str,
        value: Memory,
        ty: Option<&TypeExpr>,
        with_parts: bool,
        span: Span,
    ) {
        let program = self.program;
        for &(owner, function) in &program.drops {
            let is_owner = |part: &TypeExpr| match part {
                TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => base_name(name) == owner,
                _ => false,
            };
            let is_dropped = |ty: &TypeExpr| match with_parts {
                true => program.types.has_part(ty, &is_owner),
                false => is_owner(program.types.resolve(ty)),
            };
            if ty.is_some_and(is_dropped) {
                let dropped = Arg {
                    name,
                    value,
                    target: (value.inside, None),
                    code: None,
                };
                self.apply(Callee::Function(function), &[dropped], span);
            }
        }
    }

    /// `body` with a variable of its own.
    fn block_with(
        &mut self,
        name: &'m str,
        ty: Option<TypeExpr>,
        value: Memory,
        span: Span,
        body: &'m Block,
    ) {
        self.bind(name, ty, value, span);
        self.block(body);
        self.frame.vars.pop();
    }

    fn stmt(&mut self, stmt: &'m Stmt) {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => self.let_stmt(name, ty.as_ref(), value, *span),
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => self.assignment(target, value, *span),
            Stmt::Return { value, span } => {
                if let Some(e) = value {
                    let value = self.expr(e);
                    let ret_ty = self.program.functions[self.function].ret_ty();
                    self.give_back(value, ret_ty, *span);
                }
            }
            // The message ends the program.
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.expr(e);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                if let Some(else_blk) = else_blk {
                    self.block(else_blk);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
            }
            | Stmt::ParFor {
                var,
                start,
                end,
                body,
                span,
                ..
            } => {
                self.expr(start);
                self.expr(end);
                self.block_with(var, Some(TypeExpr::U64), Memory::PLAIN, *span, body);
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
            } => {
                let value = self.expr(iter);
                let ty = self.ty(iter).and_then(|ty| {
                    let ty = self.program.types.resolve(&ty);
                    container_elem_ty(ty).or_else(|| pipeline_elem_ty(ty))
                });
                self.block_with(var, ty, value, *span, body);
            }
            Stmt::Parallel { body, .. } => {
                self.block(body);
            }
            Stmt::Spawn { body, .. } => self.in_task(|walk| {
                walk.block(body);
            }),
            Stmt::Arena { body, span } => self.in_arena(Some(*span), |walk| {
                walk.block(body);
            }),
            Stmt::ExprStmt { expr, .. } => {
                self.expr(expr);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    fn in_task(&mut self, run: impl FnOnce(&mut Self)) {
        let frame = &mut self.frame;
        let outer = (frame.alloc, frame.outside_task);
        (frame.alloc, frame.outside_task) = (STATIC, frame.vars.len());
        // A task can start before the first local binding (outside_task == 0).
        let was_task = self
            .known
            .captures
            .as_mut()
            .map(|log| std::mem::replace(&mut log.in_task, true));
        run(self);
        if let (Some(log), Some(previous)) = (&mut self.known.captures, was_task) {
            log.in_task = previous;
        }
        (self.frame.alloc, self.frame.outside_task) = outer;
    }

    fn in_arena(&mut self, arena: Option<Span>, run: impl FnOnce(&mut Self)) {
        let outer = self.frame.alloc;
        self.frame.arenas.push(arena);
        self.frame.alloc = CALL + self.frame.arenas.len();
        run(self);
        self.frame.arenas.pop();
        self.frame.alloc = outer;
    }

    fn let_stmt(&mut self, name: &'m str, ty: Option<&TypeExpr>, value: &'m Expr, span: Span) {
        if let Some(code) = self.code(value) {
            let ty = self.ty(value);
            self.bind(name, ty, Memory::PLAIN, span);
            self.frame.vars.last_mut().expect("just bound").code = Some(code);
            return;
        }
        let mut memory = self.expr(value);
        let ty = ty.cloned().or_else(|| self.ty(value));
        // An arena does not give back a container that it has a name for.
        if self.frame.alloc > CALL && self.program.has_container(ty.as_ref()) {
            memory.newest = memory.newest.max(self.frame.alloc);
        }
        self.bind(name, ty, memory, span);
    }

    fn assignment(&mut self, target: &'m LValue, e: &'m Expr, span: Span) {
        let value = self.expr(e);
        let (name, index) = match target {
            LValue::Var(name, _) | LValue::Field { base: name, .. } => (name, None),
            LValue::Index { base, index, .. } => (base, Some(index)),
            LValue::TableField { table, key, .. } => (table, Some(key)),
        };
        if let Some(index) = index {
            self.expr(index);
        }
        let Some(i) = self.find(name) else {
            let place = (Place::SHARED, None);
            return self.store(e, value, place, span, Keeper::Table(name));
        };
        let (place, keeper) = match target {
            LValue::Var(..) => (self.frame.vars[i].place, Keeper::Variable(name)),
            LValue::Field { .. } => (self.frame.vars[i].place, Keeper::Container(name)),
            _ => (self.place_in(i), Keeper::Container(name)),
        };
        self.store(e, value, (place, Some(i)), span, keeper);
    }

    fn expr(&mut self, e: &'m Expr) -> Memory {
        if let Some(inner) = e.relabelled() {
            return self.expr(inner);
        }
        match e {
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Closure { .. }
            | Expr::Hole { .. } => Memory::PLAIN,
            Expr::Var(name, span) => match self.find(name) {
                Some(i) => self.read(i, *span),
                None => Memory::PLAIN,
            },
            Expr::Old(inner, _)
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. } => self.expr(inner),
            Expr::Unary { expr, .. } => {
                self.expr(expr);
                Memory::PLAIN
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
                Memory::PLAIN
            }
            Expr::TableIndex { table, key, span } => {
                self.expr(key);
                match self.find(table) {
                    Some(i) => self.read(i, *span),
                    None => Memory {
                        inside: Place::SHARED,
                        ..Memory::PLAIN
                    },
                }
            }
            Expr::StructLit { fields, span, .. } | Expr::VariantLit { fields, span, .. } => {
                let value = self.parts(fields.iter().map(|(_, e)| e), Memory::PLAIN);
                if !self.program.drops.is_empty() {
                    let ty = self.ty(e);
                    self.drop_value("the value", value, ty.as_ref(), false, *span);
                }
                value
            }
            Expr::VecLit { elems, .. } => self.parts(elems, self.fresh()),
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.expr(e);
                    }
                }
                self.fresh()
            }
            Expr::Call { callee, args, span } => self.call(callee, args, *span),
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => match self.find(receiver) {
                Some(i) => {
                    let ty = self.frame.vars[i].ty.clone();
                    let receiver = Arg {
                        name: receiver,
                        value: self.read(i, *span),
                        target: (self.place_in(i), Some(i)),
                        code: None,
                    };
                    self.method_call(receiver, ty, method, args, *span)
                }
                None => self.module_call(receiver, method, args, *span),
            },
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                span,
            } => {
                let value = self.expr(receiver);
                let ty = self.ty(receiver);
                let receiver = self.arg(receiver, value);
                self.method_call(receiver, ty, method, args, *span)
            }
            Expr::TierRpc { body, .. } => self.block(body),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                let then = self.block(then_blk);
                then.or(self.block(else_blk))
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let value = self.expr(scrutinee);
                let mut result = Memory::PLAIN;
                for arm in arms {
                    let outer = self.frame.vars.len();
                    let types = &self.program.types;
                    let env = |name: &str| self.var_ty(name);
                    for (name, ty) in types.pattern_vars(&arm.pattern, scrutinee, &env) {
                        self.bind(name, ty, value, arm.span);
                    }
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    result = result.or(self.expr(&arm.body));
                    self.frame.vars.truncate(outer);
                }
                result
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                for arm in arms {
                    self.handler(effect, arm);
                }
                self.expr(body)
            }
            Expr::Try { expr, span } => {
                let value = self.expr(expr);
                if value.newest > STATIC {
                    let types = &self.program.types;
                    let kind = self.ty(expr).and_then(|ty| types.classify_try_ty(&ty));
                    if let Some(TryKind::Result { err_ty, .. }) = kind {
                        self.give_back(value, Some(&err_ty), *span);
                    }
                }
                value
            }
        }
    }

    /// A value `whole` that also has the values of `parts` in it.
    fn parts(&mut self, parts: impl IntoIterator<Item = &'m Expr>, whole: Memory) -> Memory {
        parts.into_iter().fold(whole, |whole, e| {
            let value = self.expr(e);
            whole.or(self.as_part(e, value))
        })
    }

    /// What the value of `e` runs, if it is a closure or a function.
    fn code(&self, e: &'m Expr) -> Option<Code<'m>> {
        match e {
            Expr::Closure { params, body, .. } => Some(Code::Closure(Closure {
                params,
                body,
                scope: self.frame.vars.len(),
            })),
            Expr::Var(name, _) => self.code_of(name),
            _ => None,
        }
    }

    fn code_of(&self, name: &str) -> Option<Code<'m>> {
        match self.find(name) {
            Some(i) => self.frame.vars[i].code,
            None => self.program.fns.get(name).map(|f| Code::Function(*f)),
        }
    }

    /// Runs `code` here with `args`, which have types `tys`. A closure gets numbers for the
    /// parameters that are not in `tys`.
    fn run_code(
        &mut self,
        code: Code<'m>,
        tys: &[Option<TypeExpr>],
        args: &[Arg<'m>],
        span: Span,
    ) -> Memory {
        let closure = match code {
            Code::Closure(closure) => closure,
            Code::Function(f) => return self.apply(Callee::Function(f), args, span),
            Code::Given(param) => return self.call_given(param, args, span),
        };
        let given = |nth: usize| {
            let ty = tys.get(nth).cloned().unwrap_or(Some(TypeExpr::U64));
            let value = args.get(nth).map_or(Memory::PLAIN, |arg| arg.value);
            (ty, value)
        };
        let frame = &self.frame;
        let visible = &frame.vars[..closure.scope];
        let run = Run {
            body: closure.body,
            newest_var: visible.last().map(|var| var.id),
            args: (0..closure.params.len()).map(given).collect(),
            arenas: frame.arenas.clone(),
            alloc: frame.alloc,
            outside_task: frame.outside_task.min(closure.scope),
            in_task: self.known.captures.as_ref().map(|log| log.in_task),
            runner: self.runner,
        };
        if let Some(result) = self.ran.get(&run) {
            return *result;
        }
        let hidden = self.frame.vars.split_off(closure.scope);
        let outside_task = std::mem::replace(&mut self.frame.outside_task, run.outside_task);
        for (name, (ty, value)) in closure.params.iter().zip(&run.args) {
            self.bind(name, ty.clone(), *value, span);
        }
        let result = self.expr(closure.body);
        self.frame.vars.truncate(closure.scope);
        self.frame.vars.extend(hidden);
        self.frame.outside_task = outside_task;
        self.ran.insert(run, result);
        result
    }

    /// Calls the function that this function got as parameter `param`.
    fn call_given(&mut self, param: usize, args: &[Arg<'m>], span: Span) -> Memory {
        let call = GivenCall {
            param,
            in_task: self.frame.outside_task > 0,
            in_arena: self.frame.alloc > CALL,
        };
        self.learn(|summary| summary.calls.insert(call));
        if call.in_arena {
            self.mark_unsafe(self.frame.alloc);
        }
        let value = args.iter().fold(self.fresh(), |all, arg| all.or(arg.value));
        let program = self.program;
        let given = &program.callee(self.frame.callee).1[param];
        let tys = program.fn_params(&given.ty).unwrap_or_default();
        for (ty, arg) in tys.iter().zip(args) {
            if program.can_keep_pointers(ty) {
                self.leave_in(arg, value, &given.name, span);
            }
        }
        // A closure can give back a container of its own function.
        Memory {
            inside: Place::SHARED,
            ..value
        }
    }

    fn handler(&mut self, effect: &'m str, arm: &'m HandlerArm) {
        let program = self.program;
        let Some(op) = program.types.effect_op(effect, &arm.op_name) else {
            return;
        };
        let callee = Callee::Operation(effect, &arm.op_name);
        let outer = std::mem::replace(&mut self.frame, Frame::new(callee));
        for (i, (name, param)) in arm.params.iter().zip(&op.params).enumerate() {
            self.bind_param(i, name, &param.ty, arm.span);
        }
        let result = self.expr(&arm.body);
        self.give_back(result, Some(&op.ret_ty), arm.span);
        self.frame = outer;
    }

    fn call(&mut self, callee: &'m str, args: &'m [CallArg], span: Span) -> Memory {
        let program = self.program;
        let function = || program.fns.get(callee).map(|f| Code::Function(*f));
        let code = self.code_of(callee).or_else(function);
        let tys: Vec<_> = args.iter().map(|arg| self.ty(&arg.expr)).collect();
        let args = self.args(args);
        if let Some(code) = code {
            return self.run_code(code, &tys, &args, span);
        }
        match program.types.extern_fn(callee) {
            // Foreign code cannot allocate in an arena, but it can give back an argument.
            Some(f) if !f.trusted_stdlib => {
                let given = f.params.iter().zip(&args);
                let given = given.map(|(p, arg)| program.limit(arg.value, Some(&p.ty)));
                Memory {
                    inside: self.fresh().inside,
                    ..given.fold(Memory::PLAIN, Memory::or)
                }
            }
            _ => self.fresh(),
        }
    }

    fn args(&mut self, args: &'m [CallArg]) -> Vec<Arg<'m>> {
        let mut values = Vec::new();
        for arg in args {
            let value = self.expr(&arg.expr);
            values.push(Arg {
                code: self.code(&arg.expr),
                ..self.arg(&arg.expr, value)
            });
        }
        values
    }

    fn arg(&self, e: &'m Expr, value: Memory) -> Arg<'m> {
        let target = self.target(e, value);
        let name = target.1.map_or("the value", |i| self.frame.vars[i].name);
        Arg {
            name,
            value,
            target,
            code: None,
        }
    }

    fn record_callback(&mut self, code: Code<'m>, callee: &str, parameter: &str, span: Span) {
        let (Some(log), Code::Function(index)) = (&mut self.known.captures, code) else {
            return;
        };
        let callback = &self.program.functions[index];
        log.sites
            .entry(self.function)
            .or_default()
            .insert(NamedCallback {
                line: span.line,
                col: span.col,
                callee: callee.into(),
                parameter: parameter.into(),
                callback: callback.name.clone(),
                uses: callback.uses(),
                in_arena: self.frame.alloc > CALL,
                in_task: log.in_task,
            });
    }

    /// A call of `callee` with these arguments.
    fn apply(&mut self, callee: Callee<'m>, args: &[Arg<'m>], span: Span) -> Memory {
        let callers = self.known.callers.entry(callee).or_default();
        if callers.insert(self.function) {
            let all = 0..self.program.functions.len();
            let code = match callee {
                Callee::Function(f) => f..f + 1,
                // The handlers can be anywhere.
                Callee::Operation(..) => all,
            };
            let new = code.filter(|f| !self.known.walked.contains(f));
            self.known.to_walk.extend(new);
        }
        let summary = self.known.summaries.get(&callee);
        let summary = summary.cloned().unwrap_or_default();
        let program = self.program;
        let (name, params) = program.callee(callee);
        for call in &summary.calls {
            let code = args.get(call.param).and_then(|arg| arg.code);
            let tys = program.fn_params(&params[call.param].ty);
            let (Some(code), Some(tys)) = (code, tys) else {
                continue;
            };
            let run = |walk: &mut Self| {
                walk.record_callback(code, name, &params[call.param].name, span);
                let value = walk.fresh();
                let given = |_| Arg {
                    name: "the value",
                    value,
                    target: (value.inside, None),
                    code: None,
                };
                let given: Vec<_> = tys.iter().map(given).collect();
                let tys: Vec<_> = tys.iter().cloned().map(Some).collect();
                walk.run_code(code, &tys, &given, span);
            };
            let run = |walk: &mut Self| match call.in_arena {
                true => walk.in_arena(None, run),
                false => run(walk),
            };
            let runner = self.runner;
            if call.in_arena || call.in_task {
                self.runner = Some(name);
            }
            match call.in_task {
                true => self.in_task(run),
                false => run(self),
            }
            self.runner = runner;
        }
        let given: Vec<Memory> = params
            .iter()
            .zip(args)
            .map(|(p, arg)| program.limit(arg.value, Some(&p.ty)))
            .collect();
        let fresh = self.fresh();
        // Here, for the function. What is in argument `except` already is there.
        let here = |value: Memory, except: Option<usize>| {
            let is_new = value.newest >= CALL;
            let from = |i: usize| is_new || value.args & Place::of_param(i).params != 0;
            let others = given.iter().enumerate();
            others
                .filter(|(i, _)| from(*i) && Some(*i) != except)
                .map(|(_, value)| *value)
                .chain(is_new.then_some(fresh))
                .fold(Memory::PLAIN, Memory::or)
                .without_place()
        };
        let shared = here(summary.shares, None);
        if shared.newest > STATIC {
            let text = Some(&TypeExpr::Str);
            self.keep(shared, Place::SHARED, text, span, Keeper::Shared(name));
        }
        for (&i, &value) in &summary.stores {
            let taken = params.get(i).is_none_or(|p| p.mode == ParamMode::Take);
            if let Some(arg) = args.get(i).filter(|_| !taken) {
                self.leave_in(arg, here(value, Some(i)), name, span);
            }
        }
        Memory {
            inside: fresh.inside,
            ..here(summary.returns, None)
        }
    }

    /// `callee` can leave `value` in `arg`.
    fn leave_in(&mut self, arg: &Arg<'m>, value: Memory, callee: &str, span: Span) {
        let (place, var) = arg.target;
        if place.can_outlive(value.newest) {
            let text = Some(&TypeExpr::Str);
            let keeper = Keeper::Argument(callee, arg.name);
            self.keep(value, place, text, span, keeper);
        }
        if let Some(var) = var {
            self.assign(var, value.without_place());
        }
    }

    /// `receiver.method(args)` for a value of type `ty`.
    fn method_call(
        &mut self,
        receiver: Arg<'m>,
        ty: Option<TypeExpr>,
        method: &'m str,
        args: &'m [CallArg],
        span: Span,
    ) -> Memory {
        let program = self.program;
        let ty = ty.map(|ty| program.types.resolve(&ty).clone());
        let owner = match &ty {
            Some(TypeExpr::Named(owner) | TypeExpr::Typestate(owner, _)) => base_name(owner),
            _ => "",
        };
        if let Some(methods) = program.methods.get(&(owner, method)) {
            let mut values = vec![receiver];
            values.extend(self.args(args));
            return self.apply_any(methods, &values, span);
        }
        let mut last = Memory::PLAIN;
        for arg in args {
            last = match self.code(&arg.expr) {
                // `map`, `fold` and the like give it numbers.
                Some(code) => {
                    if self.known.captures.is_some()
                        && crate::verify::expr_ty::is_pipeline_method(method)
                    {
                        self.record_callback(code, method, "callback", span);
                    }
                    self.run_code(code, &[], &[], span)
                }
                None => self.expr(&arg.expr),
            };
        }
        match (method, args.last()) {
            ("send", Some(arg)) => {
                let place = (Place::SHARED, None);
                self.store(&arg.expr, last, place, span, Keeper::Channel);
                Memory::PLAIN
            }
            ("recv", _) => Memory {
                newest: STATIC,
                ..self.fresh()
            },
            // A map copies its keys.
            ("push" | "set", Some(arg)) => {
                let keeper = Keeper::Container(receiver.name);
                self.store(&arg.expr, last, receiver.target, span, keeper);
                Memory::PLAIN
            }
            ("get" | "pop", _) => receiver.value,
            // The last argument is for a key that the map does not have.
            ("get_or", _) => receiver.value.or(last),
            _ => self.fresh(),
        }
    }

    /// `module.method(args)` for a name that is not a variable.
    fn module_call(
        &mut self,
        module: &'m str,
        method: &'m str,
        args: &'m [CallArg],
        span: Span,
    ) -> Memory {
        let program = self.program;
        if program.tables.contains(module) {
            for arg in args {
                let value = self.expr(&arg.expr);
                if method == "insert" {
                    let place = (Place::SHARED, None);
                    self.store(&arg.expr, value, place, arg.span, Keeper::Table(module));
                }
            }
            return Memory::PLAIN;
        }
        let values = self.args(args);
        if program.types.effect_op(module, method).is_some() {
            return self.apply(Callee::Operation(module, method), &values, span);
        }
        if let Some(methods) = program.methods.get(&(base_name(module), method)) {
            return self.apply_any(methods, &values, span);
        }
        if parse_channel_elem_ty(module).is_some() {
            return Memory::PLAIN;
        }
        self.fresh()
    }

    /// A call of one of these functions.
    fn apply_any(&mut self, functions: &[usize], args: &[Arg<'m>], span: Span) -> Memory {
        functions.iter().fold(Memory::PLAIN, |result, &f| {
            result.or(self.apply(Callee::Function(f), args, span))
        })
    }
}

impl<'m> Frame<'m> {
    fn new(callee: Callee<'m>) -> Self {
        Frame {
            callee,
            vars: Vec::new(),
            arenas: Vec::new(),
            alloc: CALL,
            outside_task: 0,
        }
    }
}
