//! Rewrites one function to columns, in one walk that knows what each name stands for.
//!
//! A vector has a number, not a name: `let w = v` gives the number of `v` another name, and a
//! new `let v` hides it. Every struct that is read from a vector is read where the program reads
//! it, so later writes to the vector cannot change it.

use super::dead_columns::{INDEX_CHECK, MadeHere};
use super::replaced::{ReplacedParams, names_in};
use super::walk::{Part, expr_parts, stmt_parts};
use super::*;
use crate::opt::drop_pass::{Group, Known, group, run_before};
use crate::opt::mono::REFUSED_CALL;
use crate::verify::expr_ty::{VarTy, closure_sig, hides_fn, vec_elem_ty};

pub(super) struct SigParam {
    pub(super) mode: ParamMode,
    pub(super) ty: TypeExpr,
    pub(super) layout: Option<Rc<Layout>>,
    /// The variable of the caller can have another value after the call.
    pub(super) replaced: bool,
}

/// What a caller sees of a function. The parameters of a method do not count `self`.
pub(super) struct Signature {
    pub(super) params: Vec<SigParam>,
    pub(super) returned: Option<Rc<Layout>>,
}

impl Signature {
    fn has_columns(&self) -> bool {
        self.returned.is_some() || self.params.iter().any(|p| p.layout.is_some())
    }
}

/// What the module declared before this pass changed it.
pub(super) struct Program {
    pub(super) structs: BTreeMap<String, StructDef>,
    pub(super) layouts: BTreeMap<String, Rc<Layout>>,
    pub(super) types: DeclaredTypes,
    pub(super) fns: BTreeMap<String, Signature>,
    pub(super) methods: BTreeMap<(String, String), Signature>,
    pub(super) replaced: ReplacedParams,
    /// The structs with a vector whose elements a function can replace through something else than
    /// the parameter that holds it: another parameter for the same vector, or a closure.
    pub(super) aliased: BTreeSet<String>,
}

/// What the functions of a module need from it.
#[derive(Default)]
pub(super) struct Found {
    /// The last number in a name.
    pub(super) next: usize,
    /// The structs whose vectors need `returned_struct`.
    pub(super) packed: BTreeSet<String>,
    /// See `Program::aliased`.
    pub(super) aliased: BTreeSet<String>,
}

impl Program {
    pub(super) fn vector_layout(&self, ty: &TypeExpr) -> Option<Rc<Layout>> {
        let TypeExpr::Named(name) = self.types.resolve(ty) else {
            return None;
        };
        let elem = name.strip_prefix("Vec<")?.strip_suffix('>')?;
        self.struct_layout(&TypeExpr::Named(elem.into()))
    }

    fn struct_layout(&self, ty: &TypeExpr) -> Option<Rc<Layout>> {
        match self.types.resolve(ty) {
            TypeExpr::Named(name) => self.layouts.get(name).cloned(),
            _ => None,
        }
    }
}

type VectorId = usize;
type ElementId = usize;

#[derive(Clone)]
enum Binding {
    Vector(VectorId),
    /// A struct that was read from a vector, as one variable for each field that is used.
    Element(ElementId),
    Other(Option<TypeExpr>),
}

struct Vector {
    layout: Rc<Layout>,
    columns: Vec<String>,
    /// The columns start with a constructor in this function.
    made_here: bool,
    /// More than one variable of the program stands for this vector.
    shared: bool,
    reassigned: Option<Span>,
}

struct Element {
    layout: Rc<Layout>,
    used: BTreeSet<usize>,
    /// The program needs the struct itself.
    whole: bool,
}

/// Where the fields of an element are read.
struct Read {
    element: ElementId,
    /// The variable of the program.
    name: String,
    columns: Vec<String>,
    /// A variable or a literal.
    index: Expr,
    checked: bool,
    span: Span,
}

#[derive(Clone, Copy, PartialEq)]
enum Change {
    Grown,
    /// An element has another value, or the variable another vector.
    Replaced,
}

/// What the tail of a block is.
#[derive(Clone)]
enum Tail {
    Value,
    /// The vector that leaves the block. A vector older than `first` keeps its owner outside, so
    /// it cannot leave.
    Vector {
        layout: Rc<Layout>,
        first: VectorId,
    },
}

pub(super) struct Lowering<'p> {
    program: &'p Program,
    found: &'p mut Found,
    scope: Vec<(String, Binding)>,
    vectors: Vec<Vector>,
    /// How many of the vectors are parameters.
    params: usize,
    elements: Vec<Element>,
    changes: Vec<(VectorId, Change)>,
    /// The vectors with elements that a closure or a handler can replace whenever it runs.
    replaced_in_closures: BTreeSet<VectorId>,
    closures: usize,
    returned: Option<Rc<Layout>>,
}

impl<'p> Lowering<'p> {
    pub(super) fn new(program: &'p Program, found: &'p mut Found) -> Self {
        Self {
            program,
            found,
            scope: Vec::new(),
            vectors: Vec::new(),
            params: 0,
            elements: Vec::new(),
            changes: Vec::new(),
            replaced_in_closures: BTreeSet::new(),
            closures: 0,
            returned: None,
        }
    }

    /// Returns how many vectors the function handles.
    pub(super) fn function(mut self, f: &mut FnDef, self_ty: Option<&str>) -> usize {
        for param in std::mem::take(&mut f.params) {
            if let Some(layout) = self.program.vector_layout(&param.ty) {
                let id = self.new_vector(&layout, &param.name, false);
                for (name, column) in self.vectors[id].columns.iter().zip(&layout.columns) {
                    f.params.push(Param {
                        mode: param.mode,
                        name: name.clone(),
                        ty: column.repr.vec_ty(),
                        span: param.span,
                    });
                }
                self.declare(param.name, Binding::Vector(id));
            } else {
                let ty = match self_ty {
                    Some(target) if param.name == "self" => TypeExpr::Named(target.into()),
                    _ => param.ty.clone(),
                };
                self.declare(param.name.clone(), Binding::Other(Some(ty)));
                f.params.push(param);
            }
        }
        self.params = self.vectors.len();
        for clause in f.requires.iter_mut().chain(&mut f.decreases) {
            self.expr(clause);
        }
        let params = self.scope.len();
        if let Some(result) = &f.ensures_bind {
            self.declare(result.clone(), Binding::Other(Some(f.ret_ty.clone())));
        }
        for clause in &mut f.ensures {
            self.expr(clause);
        }
        self.scope.truncate(params);

        self.returned = self.program.vector_layout(&f.ret_ty);
        let tail = match &self.returned {
            Some(layout) => {
                f.ret_ty = layout.returned_ty();
                Tail::Vector {
                    layout: layout.clone(),
                    first: 0,
                }
            }
            None => Tail::Value,
        };
        self.body(&mut f.body, tail)
    }

    pub(super) fn test(self, body: &mut Block) -> usize {
        self.body(body, Tail::Value)
    }

    fn body(mut self, body: &mut Block, tail: Tail) -> usize {
        self.block(body, tail);
        for vector in self.vectors.iter().filter(|v| v.shared) {
            if let Some(span) = vector.reassigned {
                let what = "an assignment to one of two variables that share a vector of";
                let expr = refusal(what, &vector.layout, span);
                body.stmts.insert(0, Stmt::ExprStmt { expr, span });
            }
        }
        let columns = |v: &Vector| -> MadeHere {
            let float = v.layout.columns.iter().map(|c| c.repr.is_float());
            v.columns.iter().cloned().zip(float).collect()
        };
        let made_here = self.vectors.iter().filter(|v| v.made_here).map(columns);
        dead_columns::remove(body, &made_here.collect::<Vec<_>>(), &mut self.found.next);
        let in_closures = self.replaced_in_closures.iter();
        let aliased = in_closures.map(|id| self.vectors[*id].layout.struct_name.clone());
        self.found.aliased.extend(aliased);
        self.vectors.len()
    }

    // --- Names -------------------------------------------------------------------------------

    fn fresh(&mut self, what: &str) -> String {
        self.found.next += 1;
        format!("__ax_soa_{what}_{}", self.found.next)
    }

    fn declare(&mut self, name: String, binding: Binding) {
        self.scope.push((name, binding));
    }

    fn lookup(&self, name: &str) -> Option<&Binding> {
        let mut found = self.scope.iter().rev();
        found.find(|(n, _)| n == name).map(|(_, binding)| binding)
    }

    fn vector(&self, name: &str) -> Option<VectorId> {
        match self.lookup(name) {
            Some(Binding::Vector(id)) => Some(*id),
            _ => None,
        }
    }

    fn element(&self, name: &str) -> Option<ElementId> {
        match self.lookup(name) {
            Some(Binding::Element(id)) => Some(*id),
            _ => None,
        }
    }

    fn var_ty(&self, name: &str) -> VarTy {
        let ty = match self.lookup(name)? {
            Binding::Vector(id) => {
                let elem = &self.vectors[*id].layout.struct_name;
                Some(TypeExpr::Named(format!("Vec<{elem}>")))
            }
            Binding::Element(id) => {
                let layout = &self.elements[*id].layout;
                Some(TypeExpr::Named(layout.struct_name.clone()))
            }
            Binding::Other(ty) => ty.clone(),
        };
        Some(ty)
    }

    /// The type of an expression that is not rewritten yet.
    /// See `drop_pass::group`.
    fn group(&self, out: &mut Vec<Stmt>, from: usize, kind: Group, span: Span) -> usize {
        let (types, vars) = (&self.program.types, &|name: &str| self.var_ty(name));
        group(out, from, kind, span, Known { types, vars })
    }

    fn run_before(&self, stmts: Vec<Stmt>, e: &mut Expr) {
        let (types, vars) = (&self.program.types, &|name: &str| self.var_ty(name));
        run_before(stmts, e, Known { types, vars });
    }

    fn ty_of(&self, e: &Expr) -> Option<TypeExpr> {
        self.program.types.expr_ty(e, &|name| self.var_ty(name))
    }

    fn layout_of(&self, e: &Expr) -> Option<Rc<Layout>> {
        self.program.vector_layout(&self.ty_of(e)?)
    }

    fn new_vector(&mut self, layout: &Rc<Layout>, name: &str, made_here: bool) -> VectorId {
        self.found.next += 1;
        let number = self.found.next;
        let column = |nth| column_name(name, number, nth);
        self.vectors.push(Vector {
            layout: layout.clone(),
            columns: (0..layout.columns.len()).map(column).collect(),
            made_here,
            shared: false,
            reassigned: None,
        });
        self.vectors.len() - 1
    }

    fn new_element(&mut self, layout: &Rc<Layout>) -> ElementId {
        self.elements.push(Element {
            layout: layout.clone(),
            used: BTreeSet::new(),
            whole: false,
        });
        self.elements.len() - 1
    }

    fn changed(&mut self, id: VectorId, change: Change) {
        self.changes.push((id, change));
        if self.closures > 0 && change == Change::Replaced {
            self.replaced_in_closures.insert(id);
        }
    }

    // --- Vectors -----------------------------------------------------------------------------

    /// The vector that `value` is. If it is a new one, `out` declares its columns.
    fn bind_vector(
        &mut self,
        mut value: Expr,
        layout: &Rc<Layout>,
        name: &str,
        out: &mut Vec<Stmt>,
    ) -> VectorId {
        let span = value.span();
        if let Expr::Var(var, _) = &value
            && let Some(id) = self.vector(var)
        {
            return id;
        }
        match value {
            Expr::VecLit { elems, .. } => {
                let id = self.construct(layout, name, None, span, out);
                for elem in elems {
                    self.push(id, elem, span, out);
                }
                id
            }
            Expr::MethodCall { args, .. } if is_constructor(&value) => {
                let capacity = args.into_iter().next().map(|arg| {
                    let mut capacity = arg.expr;
                    self.expr(&mut capacity);
                    self.settle("cap", TypeExpr::U64, capacity, out)
                });
                self.construct(layout, name, capacity, span, out)
            }
            Expr::Call { .. }
            | Expr::MethodCall { .. }
            | Expr::MethodCallExpr { .. }
            | Expr::IfExpr { .. }
            | Expr::Match { .. } => {
                let first = self.vectors.len();
                self.pack(&mut value, layout, first);
                self.found.packed.insert(layout.struct_name.clone());
                let whole = self.fresh("vec");
                out.push(bind(&whole, Some(layout.returned_ty()), value, span));
                let id = self.new_vector(layout, name, false);
                for (nth, column) in layout.columns.iter().enumerate() {
                    out.push(Stmt::Let {
                        mutable: true,
                        name: self.vectors[id].columns[nth].clone(),
                        ty: Some(column.repr.vec_ty()),
                        value: Expr::FieldAccess {
                            expr: Box::new(Expr::Var(whole.clone(), span)),
                            field: Layout::returned_field(nth),
                            span,
                        },
                        span,
                    });
                }
                id
            }
            _ => {
                let expr = refusal("this use of a vector of", layout, span);
                out.push(Stmt::ExprStmt { expr, span });
                self.construct(layout, name, None, span, out)
            }
        }
    }

    fn construct(
        &mut self,
        layout: &Rc<Layout>,
        name: &str,
        capacity: Option<Expr>,
        span: Span,
        out: &mut Vec<Stmt>,
    ) -> VectorId {
        let id = self.new_vector(layout, name, true);
        for (name, column) in self.vectors[id].columns.iter().zip(&layout.columns) {
            out.push(Stmt::Let {
                mutable: true,
                name: name.clone(),
                ty: Some(column.repr.vec_ty()),
                value: column.repr.constructor(capacity.clone(), span),
                span,
            });
        }
        id
    }

    /// Turns `e`, which is a vector, into the struct that a function returns for it.
    fn pack(&mut self, e: &mut Expr, layout: &Rc<Layout>, first: VectorId) {
        let tail = Tail::Vector {
            layout: layout.clone(),
            first,
        };
        match e {
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk, tail.clone());
                self.block(else_blk, tail);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => self.arms(scrutinee, arms, &mut |lowering, body| {
                lowering.pack(body, layout, first)
            }),
            _ => {
                let mut stmts = Vec::new();
                self.pack_after(e, layout, first, &mut stmts);
                self.run_before(stmts, e);
            }
        }
    }

    /// `pack` for a place that can run statements before `e`.
    fn pack_after(
        &mut self,
        e: &mut Expr,
        layout: &Rc<Layout>,
        first: VectorId,
        out: &mut Vec<Stmt>,
    ) {
        let span = e.span();
        match e {
            Expr::IfExpr { .. } | Expr::Match { .. } => self.pack(e, layout, first),
            Expr::Call { .. } | Expr::MethodCall { .. } | Expr::MethodCallExpr { .. }
                if !is_constructor(e) =>
            {
                self.call(e)
            }
            _ => {
                let value = std::mem::replace(e, Expr::UnitLit(span));
                let id = self.bind_vector(value, layout, "ret", out);
                *e = if id < first {
                    refusal("a second owner for a vector of", layout, span)
                } else {
                    let column = |(nth, name): (usize, &String)| {
                        let field = Layout::returned_field(nth);
                        (field, Expr::Var(name.clone(), span))
                    };
                    let columns = self.vectors[id].columns.iter().enumerate();
                    Expr::StructLit {
                        name: layout.returned_struct(),
                        fields: columns.map(column).collect(),
                        span,
                    }
                };
            }
        }
    }

    /// `method` on the vector `id`, or None if no vector of structs has it. Only `get`, `pop`
    /// and `len` give a value.
    fn vector_method(
        &mut self,
        id: VectorId,
        method: &str,
        args: Vec<CallArg>,
        span: Span,
        out: &mut Vec<Stmt>,
    ) -> Option<Expr> {
        let mut args = args.into_iter().map(|arg| arg.expr);
        let value = match (method, args.next(), args.next(), args.next()) {
            ("len", None, None, None) => {
                method_call(&self.vectors[id].columns[0], "len", Vec::new(), span)
            }
            ("get" | "get_unchecked", Some(index), None, None) => {
                self.read_struct(id, index, method == "get", span)
            }
            ("push", Some(value), None, None) => {
                self.push(id, value, span, out);
                Expr::UnitLit(span)
            }
            ("set" | "set_unchecked", Some(mut index), Some(value), None) => {
                self.expr(&mut index);
                let index = self.settle("i", TypeExpr::U64, index, out);
                let fields = self.fields(id, value, out, is_quiet);
                self.set(id, index, fields, span, out);
                Expr::UnitLit(span)
            }
            // `Vec.pop` of the library calls it, if there is an element.
            ("pop", None, None, None) => {
                let len = method_call(&self.vectors[id].columns[0], "len", Vec::new(), span);
                let last = Expr::Binary {
                    op: BinOp::Sub,
                    lhs: Box::new(len),
                    rhs: Box::new(Expr::IntLit(1, span)),
                    span,
                };
                let value = self.read_struct(id, last, true, span);
                let name = self.fresh("popped");
                let ty = TypeExpr::Named(self.vectors[id].layout.struct_name.clone());
                out.push(bind(&name, Some(ty), value, span));
                for column in &self.vectors[id].columns {
                    let expr = method_call(column, "pop", Vec::new(), span);
                    out.push(Stmt::ExprStmt { expr, span });
                }
                self.changed(id, Change::Replaced);
                Expr::Var(name, span)
            }
            ("reserve", Some(mut capacity), None, None) => {
                self.expr(&mut capacity);
                let capacity = self.settle("cap", TypeExpr::U64, capacity, out);
                for column in &self.vectors[id].columns {
                    let expr = method_call(column, "reserve", vec![capacity.clone()], span);
                    out.push(Stmt::ExprStmt { expr, span });
                }
                Expr::UnitLit(span)
            }
            _ => return None,
        };
        Some(value)
    }

    fn push(&mut self, id: VectorId, value: Expr, span: Span, out: &mut Vec<Stmt>) {
        for (nth, value) in self.fields(id, value, out, is_simple) {
            let repr = self.vectors[id].layout.columns[nth].repr;
            let column = &self.vectors[id].columns[nth];
            let expr = method_call(column, "push", vec![repr.encode(value)], span);
            out.push(Stmt::ExprStmt { expr, span });
        }
        self.changed(id, Change::Grown);
    }

    /// Each `set` checks the index, so the first one stops the program before any field changes.
    fn set(
        &mut self,
        id: VectorId,
        index: Expr,
        fields: Vec<(usize, Expr)>,
        span: Span,
        out: &mut Vec<Stmt>,
    ) {
        for (nth, value) in fields {
            let repr = self.vectors[id].layout.columns[nth].repr;
            let column = &self.vectors[id].columns[nth];
            let args = vec![index.clone(), repr.encode(value)];
            let expr = method_call(column, "set", args, span);
            out.push(Stmt::ExprStmt { expr, span });
        }
        self.changed(id, Change::Replaced);
    }

    // --- Structs -----------------------------------------------------------------------------

    /// The value for each column of a struct that goes into the vector `id`. Nothing is stored
    /// before all fields have their value, and `out` computes them in the order of the program.
    /// If `stays` holds for all of them, they need no variables.
    fn fields(
        &mut self,
        id: VectorId,
        value: Expr,
        out: &mut Vec<Stmt>,
        stays: fn(&Expr) -> bool,
    ) -> Vec<(usize, Expr)> {
        let layout = self.vectors[id].layout.clone();
        let mut found = Vec::new();
        let mut stmts = Vec::new();
        self.split(value, &layout, &mut Vec::new(), &mut found, &mut stmts);

        let mut values = BTreeMap::new();
        for stmt in &stmts {
            match stmt {
                Stmt::Let { name, value, .. } if stays(value) => {
                    values.insert(name.clone(), value.clone());
                }
                _ => {
                    out.extend(stmts);
                    return found;
                }
            }
        }
        for (_, field) in &mut found {
            let mut root = field;
            while let Expr::FieldAccess { expr, .. } = root {
                root = expr;
            }
            if let Expr::Var(name, _) = root
                && let Some(value) = values.get(name)
            {
                *root = value.clone();
            }
        }
        found
    }

    /// `path` is the field that `value` belongs to, and empty for the whole struct.
    fn split(
        &mut self,
        mut value: Expr,
        layout: &Rc<Layout>,
        path: &mut Vec<String>,
        found: &mut Vec<(usize, Expr)>,
        out: &mut Vec<Stmt>,
    ) {
        let span = value.span();
        if let Some(nth) = layout.column(path) {
            self.expr(&mut value);
            let ty = layout.columns[nth].repr.value_ty();
            found.push((nth, self.settle("f", ty, value, out)));
            return;
        }
        if let Expr::StructLit { fields, .. } = value {
            for (name, value) in fields {
                path.push(name);
                self.split(value, layout, path, found, out);
                path.pop();
            }
            return;
        }
        let all = 0..layout.columns.len();
        if path.is_empty() {
            let copied = match &value {
                Expr::Var(name, _) => self.element(name),
                _ => None,
            };
            let copied = copied.or_else(|| {
                let (id, index, checked) = self.element_read(&value)?;
                let read = self.start_read(id, String::new(), index, checked, span, out);
                self.elements[read.element].used.extend(all.clone());
                let element = read.element;
                out.extend(self.finish_read(read));
                Some(element)
            });
            if let Some(element) = copied {
                self.elements[element].used.extend(all.clone());
                found.extend(all.map(|nth| (nth, Expr::Var(field_name(element, nth), span))));
                return;
            }
        }
        self.expr(&mut value);
        let ty = path.is_empty().then(|| layout.struct_name.clone());
        let whole = self.fresh("struct");
        out.push(bind(&whole, ty.map(TypeExpr::Named), value, span));
        for nth in all {
            if let Some(rest) = layout.columns[nth].path.strip_prefix(path.as_slice()) {
                let part = |expr, field: &String| Expr::FieldAccess {
                    expr: Box::new(expr),
                    field: field.clone(),
                    span,
                };
                let field = rest.iter().fold(Expr::Var(whole.clone(), span), part);
                found.push((nth, field));
            }
        }
    }

    /// A literal, or a variable that `out` declares with the value of `e`.
    fn settle(&mut self, what: &str, ty: TypeExpr, e: Expr, out: &mut Vec<Stmt>) -> Expr {
        if is_literal(&e) {
            return e;
        }
        let span = e.span();
        let name = self.fresh(what);
        out.push(bind(&name, Some(ty), e, span));
        Expr::Var(name, span)
    }

    /// `v[i]`, `v.get(i)` or `v.get_unchecked(i)`: the vector, the index and whether the read
    /// checks it.
    fn element_read(&self, e: &Expr) -> Option<(VectorId, Expr, bool)> {
        match e {
            Expr::TableIndex { table, key, .. } => {
                Some((self.vector(table)?, (**key).clone(), true))
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if matches!(method.as_str(), "get" | "get_unchecked") => match args.as_slice() {
                [index] => {
                    let id = self.vector(receiver)?;
                    Some((id, index.expr.clone(), method == "get"))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn start_read(
        &mut self,
        id: VectorId,
        name: String,
        mut index: Expr,
        checked: bool,
        span: Span,
        out: &mut Vec<Stmt>,
    ) -> Read {
        self.expr(&mut index);
        if !matches!(index, Expr::Var(..)) {
            index = self.settle("i", TypeExpr::U64, index, out);
        }
        let layout = self.vectors[id].layout.clone();
        Read {
            element: self.new_element(&layout),
            name,
            columns: self.vectors[id].columns.clone(),
            index,
            checked,
            span,
        }
    }

    /// The statements that read the fields that the program uses, now that all uses are known.
    /// All columns have the same length, so one check is enough.
    fn finish_read(&mut self, read: Read) -> Vec<Stmt> {
        let span = read.span;
        let element = &self.elements[read.element];
        let layout = element.layout.clone();
        let whole = element.whole;
        let used: Vec<usize> = match whole {
            true => (0..layout.columns.len()).collect(),
            false => element.used.iter().copied().collect(),
        };
        let mut checked = read.checked;
        let mut get = |column: &String| {
            let method = if checked { "get" } else { "get_unchecked" };
            checked = false;
            method_call(column, method, vec![read.index.clone()], span)
        };
        let mut stmts = Vec::new();
        for nth in &used {
            let repr = layout.columns[*nth].repr;
            let value = repr.decode(get(&read.columns[*nth]));
            let name = field_name(read.element, *nth);
            stmts.push(bind(&name, Some(repr.value_ty()), value, span));
        }
        if used.is_empty() && read.checked {
            let check = get(&read.columns[0]);
            self.found.next += 1;
            let name = format!("{INDEX_CHECK}{}", self.found.next);
            stmts.push(bind(&name, None, check, span));
        }
        if whole {
            let value = self.whole_struct(read.element, span);
            let ty = TypeExpr::Named(layout.struct_name.clone());
            stmts.push(bind(&read.name, Some(ty), value, span));
        }
        stmts
    }

    /// The struct with the fields of `element`. The drop pass knows by the name `__soa_read_`
    /// that the vector still owns it.
    fn whole_struct(&mut self, element: ElementId, span: Span) -> Expr {
        let layout = self.elements[element].layout.clone();
        self.found.next += 1;
        let name = format!("__soa_read_{}", self.found.next);
        let ty = TypeExpr::Named(layout.struct_name.clone());
        let mut columns = 0..layout.columns.len();
        let value = self.struct_lit(&layout.struct_name, element, &mut columns, span);
        let read = bind(&name, Some(ty), value, span);
        Expr::Var(name, span).in_block(vec![read])
    }

    /// `columns` are in the order of the fields.
    fn struct_lit(
        &self,
        name: &str,
        element: ElementId,
        columns: &mut std::ops::Range<usize>,
        span: Span,
    ) -> Expr {
        let layout = &self.elements[element].layout;
        let field = |field: &FieldDef| {
            let nested = match self.program.types.resolve(&field.ty) {
                TypeExpr::Named(name) if self.program.structs.contains_key(name) => Some(name),
                _ => None,
            };
            let value = match nested {
                Some(name) => self.struct_lit(name, element, columns, span),
                None => {
                    let nth = columns.next().expect("a column for each field");
                    debug_assert_eq!(layout.columns[nth].path.last(), Some(&field.name));
                    Expr::Var(field_name(element, nth), span)
                }
            };
            (field.name.clone(), value)
        };
        Expr::StructLit {
            name: name.into(),
            fields: self.program.structs[name]
                .fields
                .iter()
                .map(field)
                .collect(),
            span,
        }
    }

    fn read_struct(&mut self, id: VectorId, index: Expr, checked: bool, span: Span) -> Expr {
        let mut stmts = Vec::new();
        let read = self.start_read(id, String::new(), index, checked, span, &mut stmts);
        let element = read.element;
        self.elements[element].used = (0..self.elements[element].layout.columns.len()).collect();
        stmts.extend(self.finish_read(read));
        let mut value = self.whole_struct(element, span);
        self.run_before(stmts, &mut value);
        value
    }

    /// Rewrites a field of an element to a read of its column.
    fn projection(&mut self, e: &mut Expr) -> bool {
        let span = e.span();
        let Some((root, path)) = field_chain(e) else {
            return false;
        };
        if let Expr::Var(name, _) = root {
            let Some(element) = self.element(name) else {
                return false;
            };
            let Some(nth) = self.elements[element].layout.column(&path) else {
                return false;
            };
            self.elements[element].used.insert(nth);
            *e = Expr::Var(field_name(element, nth), span);
            return true;
        }
        let Some((id, mut index, checked)) = self.element_read(root) else {
            return false;
        };
        let Some(nth) = self.vectors[id].layout.column(&path) else {
            return false;
        };
        self.expr(&mut index);
        let method = if checked { "get" } else { "get_unchecked" };
        let element = method_call(&self.vectors[id].columns[nth], method, vec![index], span);
        let repr = self.vectors[id].layout.columns[nth].repr;
        *e = repr.decode(element);
        if repr == Repr::Signed {
            let name = self.fresh("f");
            let read = bind(&name, Some(repr.value_ty()), e.clone(), span);
            *e = Expr::Var(name, span).in_block(vec![read]);
        }
        true
    }

    // --- Statements --------------------------------------------------------------------------

    fn block(&mut self, block: &mut Block, tail: Tail) {
        let outside = self.scope.len();
        let mut out = Vec::with_capacity(block.stmts.len());
        let mut reads = Vec::new();
        for mut stmt in std::mem::take(&mut block.stmts) {
            let (span, from) = (*stmt.span_mut(), out.len());
            let first_read = reads.len();
            self.stmt(stmt, &mut out, &mut reads);
            let moved = self.group(&mut out, from, Group::Statement, span);
            for (at, _) in &mut reads[first_read..] {
                *at += moved;
            }
            // In a `parallel` block they are one branch.
            for made in &mut out[from..] {
                *made.span_mut() = span;
            }
        }
        if let Some(value) = &mut block.tail {
            match &tail {
                Tail::Value => self.expr(value),
                Tail::Vector { layout, first } => {
                    let from = out.len();
                    self.pack_after(value, layout, *first, &mut out);
                    self.group(&mut out, from, Group::Tail, value.span());
                }
            }
        }
        for (at, read) in reads.into_iter().rev() {
            let stmts = self.finish_read(read);
            out.splice(at..at, stmts);
        }
        block.stmts = out;
        self.scope.truncate(outside);
    }

    fn part(&mut self, part: Part<'_>) {
        match part {
            Part::Expr(e) => self.expr(e),
            Part::Block(b) => self.block(b, Tail::Value),
        }
    }

    /// `reads` gets the reads that belong at some place in `out` once the block is complete.
    fn stmt(&mut self, mut stmt: Stmt, out: &mut Vec<Stmt>, reads: &mut Vec<(usize, Read)>) {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                mut value,
                span,
            } => {
                let known = ty.clone().or_else(|| self.ty_of(&value));
                let layout = known.as_ref().and_then(|t| self.program.vector_layout(t));
                if let Some(layout) = layout {
                    let old = self.vectors.len();
                    let id = self.bind_vector(value, &layout, &name, out);
                    self.vectors[id].shared |= id < old;
                    self.declare(name, Binding::Vector(id));
                    return;
                }
                if let (false, Some((id, index, checked))) = (mutable, self.element_read(&value)) {
                    let read = self.start_read(id, name.clone(), index, checked, span, out);
                    self.declare(name, Binding::Element(read.element));
                    reads.push((out.len(), read));
                    return;
                }
                self.expr(&mut value);
                self.declare(name.clone(), Binding::Other(known));
                out.push(Stmt::Let {
                    mutable,
                    name,
                    ty,
                    value,
                    span,
                });
            }
            Stmt::ExprStmt { mut expr, span } => {
                if let Expr::MethodCall { receiver, .. } = &expr
                    && let Some(id) = self.vector(receiver)
                {
                    let Expr::MethodCall { method, args, .. } = expr else {
                        unreachable!()
                    };
                    let layout = self.vectors[id].layout.clone();
                    match self.vector_method(id, &method, args, span, out) {
                        Some(Expr::UnitLit(_)) => {}
                        Some(expr) => out.push(Stmt::ExprStmt { expr, span }),
                        None => {
                            let expr = refused_method(&method, &layout, span);
                            out.push(Stmt::ExprStmt { expr, span });
                        }
                    }
                    return;
                }
                if let Some(layout) = self.layout_of(&expr) {
                    self.bind_vector(expr, &layout, "unused", out);
                    return;
                }
                self.expr(&mut expr);
                out.push(Stmt::ExprStmt { expr, span });
            }
            Stmt::Assign {
                target: LValue::Index { base, index, span },
                value,
                ..
            } if self.vector(&base).is_some() => {
                let id = self.vector(&base).unwrap();
                let mut index = *index;
                self.expr(&mut index);
                let index = self.settle("i", TypeExpr::U64, index, out);
                let fields = self.fields(id, value, out, is_quiet);
                self.set(id, index, fields, span, out);
            }
            Stmt::Assign {
                target: LValue::Var(name, _),
                op,
                value,
                span,
            } if self.vector(&name).is_some() => {
                let id = self.vector(&name).unwrap();
                let layout = self.vectors[id].layout.clone();
                let first = self.vectors.len();
                let new = self.bind_vector(value, &layout, &name, out);
                if new < first {
                    let expr = refusal("a second owner for a vector of", &layout, span);
                    out.push(Stmt::ExprStmt { expr, span });
                    return;
                }
                for nth in 0..layout.columns.len() {
                    out.push(Stmt::Assign {
                        target: LValue::Var(self.vectors[id].columns[nth].clone(), span),
                        op,
                        value: Expr::Var(self.vectors[new].columns[nth].clone(), span),
                        span,
                    });
                }
                self.vectors[id].reassigned = Some(span);
                self.changed(id, Change::Replaced);
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
            } => self.for_in(var, iter, body, span, out),
            Stmt::ForRange {
                ref var,
                ref mut start,
                ref mut end,
                ref mut body,
                ..
            }
            | Stmt::ParFor {
                ref var,
                ref mut start,
                ref mut end,
                ref mut body,
                ..
            } => {
                let ty = {
                    let types = &self.program.types;
                    types.range_ty(start, end, &|name| self.var_ty(name))
                };
                self.expr(start);
                self.expr(end);
                self.declare(var.clone(), Binding::Other(Some(ty)));
                self.block(body, Tail::Value);
                self.scope.pop();
                out.push(stmt);
            }
            Stmt::Return {
                value: Some(ref mut value),
                ..
            } if self.returned.is_some() => {
                let layout = self.returned.clone().unwrap();
                self.pack_after(value, &layout, 0, out);
                out.push(stmt);
            }
            _ => {
                stmt_parts(&mut stmt, &mut |part| self.part(part));
                out.push(stmt);
            }
        }
    }

    fn for_in(
        &mut self,
        var: String,
        mut iter: Expr,
        mut body: Block,
        span: Span,
        out: &mut Vec<Stmt>,
    ) {
        let Some(layout) = self.layout_of(&iter) else {
            let elem = match self.ty_of(&iter) {
                Some(TypeExpr::Named(name)) => vec_elem_ty(&name),
                _ => None,
            };
            self.expr(&mut iter);
            self.declare(var.clone(), Binding::Other(elem));
            self.block(&mut body, Tail::Value);
            self.scope.pop();
            out.push(Stmt::ForIn {
                var,
                iter,
                body,
                span,
            });
            return;
        };
        let from = out.len();
        let id = self.bind_vector(iter, &layout, "iter", out);
        let is_aliased =
            id < self.params && self.program.aliased.contains(layout.struct_name.as_str());
        let runs_closure = is_aliased && self.runs_closure(&mut body);
        let before = self.changes.len();
        let element = self.new_element(&layout);
        self.declare(var.clone(), Binding::Element(element));
        self.block(&mut body, Tail::Value);
        self.scope.pop();

        let index = Expr::Var(self.fresh("i"), span);
        let len = Expr::Var(self.fresh("n"), span);
        let mut columns = self.vectors[id].columns.clone();
        let read_len = method_call(&columns[0], "len", Vec::new(), span);
        out.push(bind(var_name(&len), Some(TypeExpr::U64), read_len, span));
        // The loop gives the elements that were there at its start.
        let is_same = |other: VectorId| {
            let is_param = other < self.params;
            other == id || (is_aliased && is_param && self.vectors[other].layout == layout)
        };
        let mut changes = self.changes[before..].iter();
        if changes.any(|(other, change)| *change == Change::Replaced && is_same(*other))
            || self.replaced_in_closures.contains(&id)
            || runs_closure
        {
            for (nth, column) in layout.columns.iter().enumerate() {
                let element = &self.elements[element];
                if element.whole || element.used.contains(&nth) {
                    columns[nth] = self.copy_column(&columns[nth], column.repr, &len, out);
                }
            }
        }
        let read = Read {
            element,
            name: var,
            columns,
            index: index.clone(),
            checked: false,
            span,
        };
        let stmts = self.finish_read(read);
        body.stmts.splice(0..0, stmts);
        out.push(Stmt::ForRange {
            var: var_name(&index).into(),
            start: Expr::IntLit(0, span),
            end: len,
            body,
            span,
        });
        self.group(out, from, Group::For, span);
    }

    fn copy_column(&mut self, column: &str, repr: Repr, len: &Expr, out: &mut Vec<Stmt>) -> String {
        let span = len.span();
        let copy = self.fresh("copy");
        if !repr.is_packed() {
            let range = vec![Expr::IntLit(0, span), len.clone()];
            let value = method_call(column, "slice", range, span);
            out.push(bind(&copy, Some(repr.vec_ty()), value, span));
            return copy;
        }
        out.push(Stmt::Let {
            mutable: true,
            name: copy.clone(),
            ty: Some(repr.vec_ty()),
            value: repr.constructor(Some(len.clone()), span),
            span,
        });
        let index = Expr::Var(self.fresh("i"), span);
        let value = method_call(column, "get_unchecked", vec![index.clone()], span);
        let expr = method_call(&copy, "push", vec![value], span);
        out.push(Stmt::ForRange {
            var: var_name(&index).into(),
            start: Expr::IntLit(0, span),
            end: len.clone(),
            body: Block {
                stmts: vec![Stmt::ExprStmt { expr, span }],
                tail: None,
                span,
            },
            span,
        });
        copy
    }

    // --- Expressions -------------------------------------------------------------------------

    fn expr(&mut self, e: &mut Expr) {
        if self.projection(e) {
            return;
        }
        let span = e.span();
        match e {
            Expr::Var(name, _) => match self.lookup(name) {
                Some(Binding::Vector(id)) => {
                    let layout = &self.vectors[*id].layout;
                    *e = refusal("this use of a vector of", layout, span);
                }
                Some(Binding::Element(id)) => {
                    let id = *id;
                    self.elements[id].whole = true;
                }
                Some(Binding::Other(_)) => {}
                None => {
                    let sig = self.program.fns.get(name.as_str());
                    if sig.is_some_and(Signature::has_columns) {
                        let what =
                            format!("`{name}` as a value, because it has a vector of structs");
                        *e = refused(&what, span);
                    }
                }
            },
            Expr::TableIndex { table, key, .. } => match self.vector(table) {
                Some(id) => {
                    let index = std::mem::replace(&mut **key, Expr::UnitLit(span));
                    *e = self.read_struct(id, index, true, span);
                }
                None => self.expr(key),
            },
            Expr::VecLit { .. } if self.layout_of(e).is_some() => self.refuse_vector(e),
            Expr::Binary {
                op: BinOp::Eq | BinOp::Ne,
                lhs,
                rhs,
                ..
            } if self.layout_of(lhs).is_some() && self.layout_of(rhs).is_some() => {
                // Two vectors are equal if they are the same one.
                let mut stmts = Vec::new();
                for side in [lhs, rhs] {
                    let layout = self.layout_of(side).expect("a vector of structs");
                    let vector = std::mem::replace(&mut **side, Expr::UnitLit(span));
                    let id = self.bind_vector(vector, &layout, "side", &mut stmts);
                    **side = Expr::Var(self.vectors[id].columns[0].clone(), span);
                }
                self.run_before(stmts, e);
            }
            Expr::Call { .. } | Expr::MethodCall { .. } | Expr::MethodCallExpr { .. } => {
                self.call_for_value(e)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => self.arms(scrutinee, arms, &mut Self::expr),
            Expr::Closure { params, body, .. } => {
                let outside = self.scope.len();
                for param in params.iter() {
                    self.declare(param.clone(), Binding::Other(None));
                }
                self.closures += 1;
                self.expr(body);
                self.closures -= 1;
                self.scope.truncate(outside);
            }
            Expr::Handle { body, arms, .. } => {
                // The body runs the arms, so what they change has to be known first.
                self.closures += 1;
                for arm in arms {
                    let outside = self.scope.len();
                    for param in &arm.params {
                        self.declare(param.clone(), Binding::Other(None));
                    }
                    self.expr(&mut arm.body);
                    self.scope.truncate(outside);
                }
                self.closures -= 1;
                self.expr(body);
            }
            _ => expr_parts(e, &mut |part| self.part(part)),
        }
    }

    fn refuse_vector(&mut self, e: &mut Expr) {
        if let Some(layout) = self.layout_of(e) {
            *e = refusal("this use of a vector of", &layout, e.span());
        }
    }

    fn arms(
        &mut self,
        scrutinee: &mut Expr,
        arms: &mut [MatchArm],
        body: &mut dyn FnMut(&mut Self, &mut Expr),
    ) {
        let types = &self.program.types;
        let vars: Vec<Vec<(String, Binding)>> = arms
            .iter()
            .map(|arm| {
                let vars = types.pattern_vars(&arm.pattern, scrutinee, &|name| self.var_ty(name));
                let binding = |(name, ty): (&str, _)| (name.to_string(), Binding::Other(ty));
                vars.into_iter().map(binding).collect()
            })
            .collect();
        self.expr(scrutinee);
        for (arm, vars) in arms.iter_mut().zip(vars) {
            let outside = self.scope.len();
            self.scope.extend(vars);
            if let Some(guard) = &mut arm.guard {
                self.expr(guard);
            }
            body(self, &mut arm.body);
            self.scope.truncate(outside);
        }
    }

    fn signature(&self, call: &Expr) -> Option<&'p Signature> {
        let (receiver, method) = match call {
            Expr::Call { callee, .. } if hides_fn(&self.var_ty(callee)) => return None,
            Expr::Call { callee, .. } => return self.program.fns.get(callee),
            Expr::MethodCall {
                receiver, method, ..
            } => match self.var_ty(receiver) {
                None => (TypeExpr::Named(receiver.clone()), method),
                Some(ty) => (ty?, method),
            },
            Expr::MethodCallExpr {
                receiver, method, ..
            } => (self.ty_of(receiver)?, method),
            _ => return None,
        };
        match self.program.types.resolve(&receiver) {
            TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => {
                self.program.methods.get(&(name.clone(), method.clone()))
            }
            _ => None,
        }
    }

    /// A call in a place that takes no vector of structs.
    fn call_for_value(&mut self, e: &mut Expr) {
        let span = e.span();
        if let Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } = e
            && let Some(id) = self.vector(receiver)
        {
            let mut stmts = Vec::new();
            let method = std::mem::take(method);
            let args = std::mem::take(args);
            let value = self.vector_method(id, &method, args, span, &mut stmts);
            let layout = &self.vectors[id].layout;
            *e = value.unwrap_or_else(|| refused_method(&method, layout, span));
            self.run_before(stmts, e);
            return;
        }
        if let Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } = e
            && let Some(layout) = self.layout_of(receiver)
        {
            let mut stmts = Vec::new();
            let vector = std::mem::replace(&mut **receiver, Expr::UnitLit(span));
            let id = self.bind_vector(vector, &layout, "recv", &mut stmts);
            let args = std::mem::take(args);
            let value = self.vector_method(id, method, args, span, &mut stmts);
            *e = value.unwrap_or_else(|| refused_method(method, &layout, span));
            self.run_before(stmts, e);
            return;
        }
        if (is_constructor(e) || self.signature(e).is_some_and(|sig| sig.returned.is_some()))
            && let Some(layout) = self.layout_of(e)
        {
            *e = refusal("this use of a vector of", &layout, span);
            return;
        }
        self.call(e);
    }

    /// Gives each vector in the arguments as its columns.
    fn call(&mut self, e: &mut Expr) {
        let sig = self.signature(e);
        let span = e.span();
        let mut stmts = Vec::new();
        match e {
            Expr::Call { args, .. } => self.args(args, sig, &mut stmts),
            Expr::MethodCall { receiver, args, .. } => {
                if let Some(element) = self.element(receiver) {
                    self.elements[element].whole = true;
                }
                self.args(args, sig, &mut stmts);
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let ty = self.ty_of(receiver);
                self.expr(receiver);
                self.args(args, sig, &mut stmts);
                if !stmts.is_empty() {
                    let name = self.fresh("recv");
                    let value = std::mem::replace(&mut **receiver, Expr::UnitLit(span));
                    stmts.insert(0, bind(&name, ty, value, span));
                    *e = Expr::MethodCall {
                        receiver: name,
                        method: std::mem::take(method),
                        args: std::mem::take(args),
                        span,
                    };
                }
            }
            _ => {}
        }
        self.run_before(stmts, e);
    }

    fn args(&mut self, args: &mut Vec<CallArg>, sig: Option<&Signature>, out: &mut Vec<Stmt>) {
        let param = |nth: usize| sig.and_then(|sig| sig.params.get(nth));
        let layout = |nth: usize| param(nth).and_then(|p| p.layout.clone());
        // A new vector is made before the call. What is to the left of it still runs first.
        let is_new = |(nth, arg): (usize, &CallArg)| {
            let named = matches!(&arg.expr, Expr::Var(name, _) if self.vector(name).is_some());
            layout(nth).is_some() && !named
        };
        let last_new = args.iter().enumerate().rposition(is_new).unwrap_or(0);
        let mut later: Vec<Expr> = args
            .iter()
            .take(last_new + 1)
            .map(|a| a.expr.clone())
            .collect();

        let mut given = BTreeSet::new();
        for (nth, mut arg) in std::mem::take(args).into_iter().enumerate() {
            let runs_first = nth < last_new;
            let later = later.get_mut(nth + 1..).unwrap_or_default();
            if let Some(layout) = layout(nth) {
                let id = self.bind_vector(arg.expr, &layout, "arg", out);
                if !given.insert(id) {
                    self.found.aliased.insert(layout.struct_name.clone());
                }
                let mode = match arg.mode {
                    ParamMode::Read => param(nth).map_or(ParamMode::Read, |p| p.mode),
                    mode => mode,
                };
                if mode != ParamMode::Read {
                    self.changed(id, Change::Replaced);
                }
                if param(nth).is_some_and(|p| p.replaced) {
                    self.vectors[id].reassigned = Some(arg.span);
                }
                args.extend(self.vectors[id].columns.iter().map(|column| CallArg {
                    mode,
                    expr: Expr::Var(column.clone(), arg.span),
                    span: arg.span,
                }));
                continue;
            }
            let is_place = match &arg.expr {
                Expr::Var(..) => !param(nth).is_some_and(|p| self.is_copied(&p.ty)),
                e => matches!(e, Expr::Closure { .. }),
            };
            // The call gets the last vector that such a variable had.
            let ty = self.ty_of(&arg.expr);
            let is_vector = matches!(&ty, Some(TypeExpr::Named(ty)) if vec_elem_ty(ty).is_some());
            if runs_first && (is_place || arg.mode == ParamMode::Mut) {
                if !is_vector && self.replaced_by(later, &mut arg.expr) {
                    let what = "an argument that changes while the call makes a vector of";
                    let layout = layout(last_new).expect("a new vector");
                    let expr = refusal(what, &layout, arg.span);
                    out.push(Stmt::ExprStmt {
                        expr,
                        span: arg.span,
                    });
                }
                self.expr(&mut arg.expr);
            } else {
                self.expr(&mut arg.expr);
                if runs_first && !is_literal(&arg.expr) {
                    let name = self.fresh("arg");
                    let value = std::mem::replace(&mut arg.expr, Expr::Var(name.clone(), arg.span));
                    out.push(bind(
                        &name,
                        param(nth).map(|p| p.ty.clone()),
                        value,
                        arg.span,
                    ));
                }
            }
            args.push(arg);
        }
    }

    fn runs_closure(&self, body: &mut Block) -> bool {
        let no_names = BTreeSet::new();
        let is_closure = |name: &str| self.is_closure(name);
        self.program.replaced.block(body, &no_names, &is_closure)
    }

    fn is_closure(&self, name: &str) -> bool {
        match self.var_ty(name) {
            Some(Some(ty)) => closure_sig(&ty).is_some(),
            var => hides_fn(&var),
        }
    }

    /// Whether another variable can hold a copy of the value, with nothing to drop twice.
    fn is_copied(&self, ty: &TypeExpr) -> bool {
        match self.program.types.resolve(ty) {
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Str => true,
            TypeExpr::Named(name) => {
                matches!(name.as_str(), "u8" | "u16" | "u32" | "i32" | "f32")
                    || (self.program.layouts.contains_key(name) && !self.has_drop(name))
            }
            _ => false,
        }
    }

    /// Whether the struct, or a struct inside it, has a `drop` method.
    fn has_drop(&self, name: &str) -> bool {
        let Some(def) = self.program.structs.get(name) else {
            return false;
        };
        let method = (name.to_string(), "drop".to_string());
        self.program.methods.contains_key(&method)
            || def.fields.iter().any(|field| {
                matches!(self.program.types.resolve(&field.ty), TypeExpr::Named(name) if self.has_drop(name))
            })
    }

    /// Whether one of the `later` arguments can replace what `arg` reads.
    fn replaced_by(&self, later: &mut [Expr], arg: &mut Expr) -> bool {
        let names = names_in(arg);
        let is_closure = |name: &str| self.is_closure(name);
        let mut later = later.iter_mut();
        later.any(|e| self.program.replaced.expr(e, &names, &is_closure))
    }
}

fn field_name(element: ElementId, nth: usize) -> String {
    format!("__ax_soa_e{element}_{nth}")
}

fn var_name(var: &Expr) -> &str {
    match var {
        Expr::Var(name, _) => name,
        _ => unreachable!("not a variable"),
    }
}

/// `a` and `["b", "c"]` for `a.b.c`.
fn field_chain(e: &Expr) -> Option<(&Expr, Vec<String>)> {
    let mut path = Vec::new();
    let mut root = e;
    while let Expr::FieldAccess { expr, field, .. } = root {
        path.push(field.clone());
        root = expr;
    }
    path.reverse();
    (!path.is_empty()).then_some((root, path))
}

/// `Vec<S>.new()`, or `Vec.new()` where a `Vec<S>` belongs.
fn is_constructor(e: &Expr) -> bool {
    matches!(e, Expr::MethodCall { receiver, method, .. }
        if (receiver == "Vec" || receiver.starts_with("Vec<"))
            && matches!(method.as_str(), "new" | "with_capacity"))
}

fn is_literal(e: &Expr) -> bool {
    matches!(
        e,
        Expr::IntLit(..) | Expr::FloatLit(..) | Expr::BoolLit(..) | Expr::StrLit(..)
    )
}

/// Neither faults nor changes a variable.
fn is_quiet(e: &Expr) -> bool {
    is_literal(e) || matches!(e, Expr::Var(..))
}

/// Changes no variable and reads no container. It can still fault.
fn is_simple(e: &Expr) -> bool {
    match e {
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => is_simple(expr),
        Expr::Binary { lhs, rhs, .. } => is_simple(lhs) && is_simple(rhs),
        e => is_quiet(e),
    }
}

/// No compiled engine has another layout for a vector of structs, so what has no columns stops
/// the build with this message.
fn refused(what: &str, span: Span) -> Expr {
    Expr::Call {
        callee: format!(
            "{REFUSED_CALL}line {}: only the interpreter runs {what} so far",
            span.line
        ),
        args: Vec::new(),
        span,
    }
}

fn refusal(what: &str, layout: &Layout, span: Span) -> Expr {
    refused(&format!("{what} `{}`", layout.struct_name), span)
}

fn refused_method(method: &str, layout: &Layout, span: Span) -> Expr {
    refusal(&format!("`{method}` on a vector of"), layout, span)
}
