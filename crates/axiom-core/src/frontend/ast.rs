#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Span {
    pub line: usize,
    pub col: usize,
    pub start: usize,
    pub end: usize,
}

impl Span {
    /// The place as a key.
    pub(crate) fn place(self) -> (usize, usize, usize, usize) {
        (self.line, self.col, self.start, self.end)
    }
}

/// Position is not meaning: moving or reformatting code must not change its hash
/// (`frontend::fn_key` builds cache keys from it).
impl std::hash::Hash for Span {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VisibilityViolation {
    pub caller_module: String,
    pub target_module: String,
    pub symbol: String,
    pub problem: NameProblem,
    pub span: Span,
}

/// Why a module cannot use the name of an item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NameProblem {
    Private,
    /// The module `other` has an item of this name, too, and both are imported.
    Ambiguous {
        other: String,
    },
    NotImported,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Module {
    pub name: String,
    pub imports: Vec<String>,
    pub items: Vec<Item>,
    pub public_symbols: std::collections::BTreeSet<String>,
    pub private_symbols: std::collections::BTreeSet<String>,
    /// Original modules whose functions must stay pure after workspace linking.
    pub pure_modules: std::collections::BTreeSet<String>,
    pub visibility_violations: Vec<VisibilityViolation>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Item {
    Struct(StructDef),
    Table(TableDef),
    Typestate(TypestateDef),
    Effect(EffectDef),
    Fn(FnDef),
    ExternFn(ExternFnDef),
    Test(TestDef),
    TypeAlias(RefinementTypeDef),
    Trait(TraitDef),
    Impl(ImplDef),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TraitMethodSig {
    pub uses: Vec<String>,
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TraitDef {
    pub name: String,
    pub methods: Vec<TraitMethodSig>,
    pub span: Span,
}

impl TypestateDef {
    /// Whether `Name<state>` is this enum in one of its states.
    pub fn has_state(&self, state: &str) -> bool {
        self.type_params.is_empty() && self.variants.iter().any(|v| v.name == state)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImplDef {
    pub type_params: Vec<String>,
    pub trait_name: String,
    pub target_ty: String,
    pub methods: Vec<FnDef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RefinementTypeDef {
    pub name: String,
    pub base_ty: TypeExpr,
    pub predicate: Expr,
    pub origin_module: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectOpDef {
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectDef {
    pub name: String,
    pub ops: Vec<EffectOpDef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestDef {
    pub name: String,
    pub origin_module: Option<String>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HandlerArm {
    pub op_name: String,
    pub params: Vec<String>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExternFnDef {
    pub name: String,
    /// The C symbol: `name`, or what stands after the `=`. Joining modules can change `name`.
    pub link_name: String,
    pub params: Vec<Param>,
    pub ret_ty: TypeExpr,
    pub uses: Option<Vec<String>>,
    pub trusted_stdlib: bool,
    pub is_priv: bool,
    pub origin_module: Option<String>,
    /// Known once the types of the module are linked.
    pub c_signature: Option<CSignature>,
    pub span: Span,
}

/// The types that C gives to the parameters and to the result of an `extern fn`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CSignature {
    pub params: Vec<CType>,
    pub ret: CType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CType {
    U8,
    U16,
    U32,
    I32,
    F32,
    Bool,
    /// One word, as inside Axiom: a 64-bit number or a pointer.
    Word,
    Aggregate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    Shared,
    Server,
    Client,
    Edge,
    Gpu,
}

impl Tier {
    pub fn as_str(&self) -> &'static str {
        match self {
            Tier::Shared => "shared",
            Tier::Server => "@server",
            Tier::Client => "@client",
            Tier::Edge => "@edge",
            Tier::Gpu => "@gpu",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FieldDef {
    pub name: String,
    pub ty: TypeExpr,
    pub is_priv: bool,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum StructRepr {
    #[default]
    Native,
    C {
        align: Option<usize>,
    },
    Packed,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StructDef {
    pub repr: StructRepr,
    pub name: String,
    pub type_params: Vec<String>,
    pub fields: Vec<FieldDef>,
    pub origin_module: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TableDef {
    pub tier: Tier,
    pub durable: bool,
    pub name: String,
    /// The name in the source. Joining modules can change `name`.
    pub declared: String,
    pub fields: Vec<FieldDef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StateVariant {
    pub name: String,
    pub fields: Vec<FieldDef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypestateDef {
    pub name: String,
    pub type_params: Vec<String>,
    pub is_linear: bool,
    pub variants: Vec<StateVariant>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeExpr {
    Fn {
        params: Vec<TypeExpr>,
        ret: Box<TypeExpr>,
        uses: Vec<String>,
    },
    I64,
    U64,
    F64,
    Bool,
    Str,
    Unit,
    Named(String),
    Key(String),
    Typestate(String, String),
    Union(Vec<TypeExpr>),
    Secret(String, Box<TypeExpr>),
    Tainted(Box<TypeExpr>),
}

impl TypeExpr {
    pub fn display(&self) -> String {
        match self {
            TypeExpr::Fn { params, ret, uses } => {
                let params = params
                    .iter()
                    .map(Self::display)
                    .collect::<Vec<_>>()
                    .join(", ");
                // Group nested returns so an outer uses clause or union stays unambiguous.
                let ret = match ret.as_ref() {
                    Self::Fn { .. } | Self::Union(_) => format!("({})", ret.display()),
                    _ => ret.display(),
                };
                format!("fn({params}) -> {ret}{}", display_uses(uses))
            }
            TypeExpr::I64 => "i64".into(),
            TypeExpr::U64 => "u64".into(),
            TypeExpr::F64 => "f64".into(),
            TypeExpr::Bool => "bool".into(),
            TypeExpr::Str => "str".into(),
            TypeExpr::Unit => "unit".into(),
            TypeExpr::Named(n) => n.clone(),
            TypeExpr::Key(t) => format!("Key<{}>", t),
            TypeExpr::Typestate(ts, v) => format!("{}<{}>", ts, v),
            TypeExpr::Union(items) => items
                .iter()
                .map(|t| t.display())
                .collect::<Vec<_>>()
                .join(" | "),
            TypeExpr::Secret(owner, inner) => format!("Secret<{}, {}>", owner, inner.display()),
            TypeExpr::Tainted(inner) => format!("Tainted<{}>", inner.display()),
        }
    }

    /// Whether an f-string and `Console.print` can write a value of this type, which has neither
    /// an alias nor a label. The check and the backends have this one rule.
    pub fn has_text(&self) -> bool {
        matches!(
            self,
            Self::U64 | Self::I64 | Self::F64 | Self::Bool | Self::Str | Self::Key(_)
        )
    }

    pub(crate) fn fn_signature(&self) -> Option<(Vec<TypeExpr>, TypeExpr)> {
        match self {
            Self::Fn { params, ret, .. } => Some((params.clone(), (**ret).clone())),
            _ => None,
        }
    }

    fn parse_signature(rest: &str) -> Option<Self> {
        let parts = split_top_level(rest, ')');
        let [params, tail] = parts.as_slice() else {
            return None;
        };
        let result = tail.trim().strip_prefix("->")?;
        let params = if params.trim().is_empty() {
            Vec::new()
        } else {
            split_top_level(params, ',')
                .into_iter()
                .map(Self::parse)
                .collect()
        };
        let (result, uses) = match split_top_level(result, '{').as_slice() {
            [head, list] => {
                let result = head.trim_end().strip_suffix("uses")?;
                let uses = list
                    .strip_suffix('}')?
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
                (result, normalize_uses(uses))
            }
            _ => (result, vec![]),
        };
        Some(Self::Fn {
            params,
            ret: Box::new(Self::parse(result)),
            uses,
        })
    }

    /// The type that `display` writes as `text`. A type in brackets is kept as this text.
    pub fn parse(text: &str) -> TypeExpr {
        let text = text.trim();
        let alts = split_top_level(text, '|');
        if alts.len() > 1 {
            return TypeExpr::Union(alts.into_iter().map(TypeExpr::parse).collect());
        }
        if let Some(signature) = text.strip_prefix("fn(").and_then(Self::parse_signature) {
            return signature;
        }
        if text == "()" {
            return TypeExpr::Unit;
        }
        if let Some(inner) = text.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            let parts = split_top_level(inner, ',');
            let arity = parts.len();
            if arity == 1 {
                return Self::parse(inner);
            }
            if (2..=4).contains(&arity) {
                let joined = parts
                    .into_iter()
                    .map(|p| TypeExpr::parse(p).display())
                    .collect::<Vec<_>>()
                    .join(",");
                return TypeExpr::Named(format!("Tuple{}<{}>", arity, joined));
            }
        }
        let in_brackets_of = |base| {
            let args = text.strip_prefix(base)?.strip_prefix('<')?;
            args.strip_suffix('>')
        };
        if let Some(inner) = in_brackets_of("Tainted") {
            return TypeExpr::Tainted(Box::new(TypeExpr::parse(inner)));
        }
        if let Some((owner, inner)) = in_brackets_of("Secret").and_then(|a| a.split_once(',')) {
            return TypeExpr::Secret(owner.trim().into(), Box::new(TypeExpr::parse(inner)));
        }
        if let Some(table) = in_brackets_of("Key") {
            return TypeExpr::Key(table.into());
        }
        match text {
            "i64" => TypeExpr::I64,
            "u64" => TypeExpr::U64,
            "f64" => TypeExpr::F64,
            "bool" => TypeExpr::Bool,
            "str" => TypeExpr::Str,
            "unit" => TypeExpr::Unit,
            _ => TypeExpr::Named(text.into()),
        }
    }

    pub fn is_numeric(&self) -> bool {
        matches!(self, TypeExpr::I64 | TypeExpr::U64 | TypeExpr::F64)
    }

    pub fn is_float(&self) -> bool {
        matches!(self, TypeExpr::F64)
    }

    pub fn is_typestate(&self) -> bool {
        match self {
            TypeExpr::Typestate(_, _) => true,
            TypeExpr::Union(v) => v.iter().any(|t| t.is_typestate()),
            _ => false,
        }
    }

    /// A value of a union can be one of any of its types.
    pub fn is_secret(&self) -> bool {
        match self {
            TypeExpr::Union(alts) => alts.iter().any(TypeExpr::is_secret),
            ty => matches!(ty, TypeExpr::Secret(..)),
        }
    }

    pub(crate) fn is_tainted(&self) -> bool {
        match self {
            TypeExpr::Union(alts) => alts.iter().any(TypeExpr::is_tainted),
            ty => matches!(ty, TypeExpr::Tainted(_)),
        }
    }

    /// The type of `audit declassify(e)` for an `e` of this type.
    pub(crate) fn declassified(self) -> TypeExpr {
        match self {
            TypeExpr::Secret(_, inner) => *inner,
            TypeExpr::Union(alts) => {
                TypeExpr::Union(alts.into_iter().map(TypeExpr::declassified).collect())
            }
            ty => ty,
        }
    }

    /// The type of `sanitize(e)` for an `e` of this type.
    pub(crate) fn sanitized(self) -> TypeExpr {
        match self {
            TypeExpr::Tainted(inner) => *inner,
            TypeExpr::Union(alts) => {
                TypeExpr::Union(alts.into_iter().map(TypeExpr::sanitized).collect())
            }
            ty => ty,
        }
    }
}

pub(crate) fn normalize_uses(mut uses: Vec<String>) -> Vec<String> {
    uses.sort_unstable();
    uses.dedup();
    uses
}

pub fn display_uses(uses: &[String]) -> String {
    if uses.is_empty() {
        String::new()
    } else {
        format!(" uses {{ {} }}", uses.join(", "))
    }
}

/// The parts of the text of a type between each `separator` that is not in brackets.
pub fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in text.char_indices() {
        match ch {
            _ if ch == separator && depth == 0 => {
                parts.push(&text[start..i]);
                start = i + ch.len_utf8();
            }
            '<' | '(' | '{' => depth += 1,
            '>' if text[..i].ends_with('-') => {}
            '>' | ')' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Whether a name in an expression is the name of a type. A capital letter says so, in the source
/// (`lib::Point`) and in the joined module (`lib__Point`).
pub fn is_type_name(name: &str) -> bool {
    let head = name.split('<').next().unwrap_or(name);
    let own = head.rsplit("::").next().unwrap_or(head);
    own.split("__")
        .any(|part| part.trim_start_matches('_').starts_with(char::is_uppercase))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamMode {
    Read,
    Mut,
    Take,
}

impl ParamMode {
    pub fn prefix(&self) -> &'static str {
        match self {
            ParamMode::Read => "",
            ParamMode::Mut => "mut ",
            ParamMode::Take => "take ",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Param {
    pub mode: ParamMode,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FnDef {
    pub tier: Tier,
    pub reactive: bool,
    pub memo: bool,
    pub fast_math: bool,
    /// Set only on functions synthesized by the drop pass.
    pub is_drop_glue: bool,
    pub is_priv: bool,
    pub origin_module: Option<String>,
    pub name: String,
    pub type_params: Vec<String>,
    pub type_bounds: Vec<(String, String)>, // (type_param, trait_name)
    pub effect_params: Vec<String>,
    pub params: Vec<Param>,
    pub ret_ty: TypeExpr,
    pub uses: Vec<String>,
    pub fails: Vec<String>,
    pub requires: Vec<Expr>,
    pub ensures_bind: Option<String>,
    pub ensures: Vec<Expr>,
    pub decreases: Option<Expr>,
    pub body: Block,
    pub span: Span,
}

impl FnDef {
    /// `body` as a function of `module` without parameters, effects or a contract.
    pub fn of_body(name: String, module: &str, body: Block, span: Span) -> Self {
        FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            fast_math: false,
            is_drop_glue: false,
            is_priv: false,
            origin_module: Some(module.into()),
            name,
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            effect_params: Vec::new(),
            params: Vec::new(),
            ret_ty: TypeExpr::Unit,
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body,
            span,
        }
    }

    /// The words before `fn`. Destructured so that a new one cannot be left out by accident.
    pub fn modifiers(&self) -> std::collections::BTreeSet<&'static str> {
        let FnDef {
            tier,
            reactive,
            memo,
            fast_math,
            is_drop_glue: _,
            is_priv,
            origin_module: _,
            name: _,
            type_params: _,
            type_bounds: _,
            effect_params: _,
            params: _,
            ret_ty: _,
            uses: _,
            fails: _,
            requires: _,
            ensures_bind: _,
            ensures: _,
            decreases: _,
            body: _,
            span: _,
        } = self;
        let words = [
            (*tier != Tier::Shared, tier.as_str()),
            (*reactive, "reactive"),
            (*memo, "@memo"),
            (*fast_math, "@fast_math"),
            (!*is_priv, "pub"),
        ];
        let written = words.into_iter().filter(|(written, _)| *written);
        written.map(|(_, word)| word).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

/// What ends a path before the end of a block.
#[derive(Clone, Copy, PartialEq)]
enum PathEnd {
    /// `return` and `fail`.
    Function,
    /// Also `break` and `continue`.
    LoopTurn,
}

fn expr_always_ends(e: &Expr, at: PathEnd) -> bool {
    if let Some(block) = e.as_block() {
        return block_always_ends(block, at);
    }
    match e.transparent() {
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => block_always_ends(then_blk, at) && block_always_ends(else_blk, at),
        Expr::Match { arms, .. } => {
            !arms.is_empty() && arms.iter().all(|a| expr_always_ends(&a.body, at))
        }
        _ => false,
    }
}

fn stmts_always_end(stmts: &[Stmt], at: PathEnd) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return { .. } | Stmt::Fail { .. } => true,
        Stmt::Break(_) | Stmt::Continue(_) => at == PathEnd::LoopTurn,
        Stmt::If {
            then_blk,
            else_blk: Some(eb),
            ..
        } => block_always_ends(then_blk, at) && block_always_ends(eb, at),
        Stmt::ExprStmt { expr, .. } => expr_always_ends(expr, at),
        _ => false,
    })
}

fn block_always_ends(b: &Block, at: PathEnd) -> bool {
    let tail = b.tail.as_deref();
    stmts_always_end(&b.stmts, at) || tail.is_some_and(|e| expr_always_ends(e, at))
}

pub fn expr_always_terminates(e: &Expr) -> bool {
    expr_always_ends(e, PathEnd::Function)
}

pub(crate) fn stmts_always_terminate(stmts: &[Stmt]) -> bool {
    stmts_always_end(stmts, PathEnd::Function)
}

pub fn block_always_terminates(b: &Block) -> bool {
    block_always_ends(b, PathEnd::Function)
}

/// Whether nothing after `b` runs in the same turn of the loop.
pub(crate) fn block_always_leaves(b: &Block) -> bool {
    block_always_ends(b, PathEnd::LoopTurn)
}

/// Whether nothing after `e` runs in the same turn of the loop.
pub(crate) fn expr_always_leaves(e: &Expr) -> bool {
    expr_always_ends(e, PathEnd::LoopTurn)
}

impl Block {
    /// This block where the program needs a value. Without a statement it is just its value.
    pub(crate) fn into_value(self) -> Expr {
        if !self.stmts.is_empty() {
            return Expr::of_block(self);
        }
        self.tail.map_or(Expr::UnitLit(self.span), |tail| *tail)
    }

    // Lower an owner-valued conditional to separate return edges. On each edge
    // only the selected value leaves the scope, and the other owners stay live.
    pub(crate) fn split_owner_returns(&mut self, returns_tail: bool) {
        if returns_tail && let Some(tail) = self.tail.take() {
            self.stmts.push(Stmt::Return {
                span: tail.span(),
                value: Some(*tail),
            });
        }
        for stmt in &mut self.stmts {
            match stmt {
                Stmt::Return {
                    value: value @ Some(Expr::IfExpr { .. }),
                    ..
                } => {
                    let Some(Expr::IfExpr {
                        cond,
                        mut then_blk,
                        mut else_blk,
                        span,
                    }) = value.take()
                    else {
                        unreachable!()
                    };
                    then_blk.split_owner_returns(true);
                    else_blk.split_owner_returns(true);
                    *stmt = Stmt::If {
                        cond: *cond,
                        then_blk,
                        else_blk: Some(else_blk),
                        span,
                    };
                }
                Stmt::If {
                    then_blk, else_blk, ..
                } => {
                    then_blk.split_owner_returns(false);
                    if let Some(other) = else_blk {
                        other.split_owner_returns(false);
                    }
                }
                Stmt::While { body, .. }
                | Stmt::ForIn { body, .. }
                | Stmt::ForRange { body, .. }
                | Stmt::Arena { body, .. } => body.split_owner_returns(false),
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
}

impl AssignOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            AssignOp::Assign => "=",
            AssignOp::AddAssign => "+=",
            AssignOp::SubAssign => "-=",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LValue {
    Var(String, Span),
    Field {
        base: String,
        field: String,
        span: Span,
    },
    TableField {
        table: String,
        key: Box<Expr>,
        field: String,
        span: Span,
    },
    Index {
        base: String,
        index: Box<Expr>,
        span: Span,
    },
}

// Lowering drops wildcard projections. Keep the full pattern arity on the
// temporary using a prefix that cannot occur in a source identifier.
pub(crate) const TUPLE_BINDINGS: [(usize, &str); 3] =
    [(2, "$tuple2_"), (3, "$tuple3_"), (4, "$tuple4_")];

pub(crate) fn tuple_binding_arity(name: &str) -> Option<usize> {
    TUPLE_BINDINGS
        .into_iter()
        .find_map(|(arity, prefix)| name.starts_with(prefix).then_some(arity))
}

pub(crate) fn tuple_index(field: &str) -> Option<usize> {
    ["_0", "_1", "_2", "_3"].iter().position(|&s| s == field)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Stmt {
    Let {
        mutable: bool,
        name: String,
        ty: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    Assign {
        target: LValue,
        op: AssignOp,
        value: Expr,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Fail {
        err_name: String,
        message: Option<Expr>,
        span: Span,
    },
    If {
        cond: Expr,
        then_blk: Block,
        else_blk: Option<Block>,
        span: Span,
    },
    While {
        cond: Expr,
        invariants: Vec<Expr>,
        decreases: Option<Expr>,
        body: Block,
        span: Span,
    },
    ForRange {
        var: String,
        start: Expr,
        end: Expr,
        body: Block,
        span: Span,
    },
    ForIn {
        var: String,
        iter: Expr,
        body: Block,
        span: Span,
    },
    ParFor {
        var: String,
        start: Expr,
        end: Expr,
        reduce: Option<(String, BinOp)>,
        body: Block,
        span: Span,
    },
    Parallel {
        body: Block,
        span: Span,
    },
    Spawn {
        body: Block,
        span: Span,
    },
    Arena {
        body: Block,
        span: Span,
    },
    Break(Span),
    Continue(Span),
    ExprStmt {
        expr: Expr,
        span: Span,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    WrapAdd,
    WrapSub,
    WrapMul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl UnaryOp {
    /// Whether the operation can stop the program. No `i64` holds `-x` for `I64.MIN`.
    pub fn can_fault(self, operand: &Expr) -> bool {
        const MIN: i128 = i64::MIN as i128;
        self == UnaryOp::Neg
            && match operand {
                Expr::IntLit(n, _) => *n == MIN,
                Expr::FloatLit(..) => false,
                _ => true,
            }
    }
}

impl BinOp {
    pub(crate) fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge
        )
    }

    pub(crate) fn is_bitwise(self) -> bool {
        matches!(
            self,
            Self::BitAnd | Self::BitOr | Self::BitXor | Self::Shl | Self::Shr
        )
    }

    pub(crate) fn is_wrapping(self) -> bool {
        matches!(self, Self::WrapAdd | Self::WrapSub | Self::WrapMul)
    }

    /// How tightly the operator binds within a legal chain.
    pub(crate) fn level(self) -> u8 {
        match self {
            BinOp::Or => 0,
            BinOp::And => 1,
            BinOp::BitOr => 2,
            BinOp::BitXor => 3,
            BinOp::BitAnd => 4,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 5,
            BinOp::Shl | BinOp::Shr => 6,
            BinOp::Add | BinOp::Sub | BinOp::WrapAdd | BinOp::WrapSub => 7,
            BinOp::Mul | BinOp::WrapMul | BinOp::Div | BinOp::Mod => 8,
        }
    }

    /// Whether the operation with the right operand `rhs` can stop the program.
    pub fn can_fault(self, rhs: &Expr) -> bool {
        match self {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => true,
            BinOp::Shl | BinOp::Shr => !matches!(rhs, Expr::IntLit(0..=63, _)),
            _ => false,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::WrapAdd => "+%",
            BinOp::WrapSub => "-%",
            BinOp::WrapMul => "*%",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CallArg {
    pub mode: ParamMode,
    pub expr: Expr,
    pub span: Span,
}

impl CallArg {
    pub fn read(expr: Expr) -> Self {
        CallArg {
            mode: ParamMode::Read,
            span: expr.span(),
            expr,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pattern {
    Variant {
        typestate: String,
        variant: String,
        bind: Option<String>,
        /// A source-level payload binding, cleared once field projections are inserted.
        payload: bool,
    },
    Bind(String),
    Wildcard,
    Int(i128),
    Range {
        start: i128,
        end: i128,
        inclusive: bool,
    },
    Bool(bool),
    Str(String),
    Tuple(Vec<Pattern>),
    Or(Vec<Pattern>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatPart {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    IntLit(i128, Span),
    FloatLit(u64, Span),
    BoolLit(bool, Span),
    StrLit(String, Span),
    UnitLit(Span),
    Var(String, Span),
    Old(Box<Expr>, Span),
    Hole {
        name: Option<String>,
        span: Span,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
        span: Span,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    FieldAccess {
        expr: Box<Expr>,
        field: String,
        span: Span,
    },
    TableIndex {
        table: String,
        key: Box<Expr>,
        span: Span,
    },
    StructLit {
        name: String,
        fields: Vec<(String, Expr)>,
        span: Span,
    },
    VariantLit {
        typestate: String,
        variant: String,
        fields: Vec<(String, Expr)>,
        span: Span,
    },
    Call {
        callee: String,
        args: Vec<CallArg>,
        span: Span,
    },
    MethodCall {
        receiver: String,
        method: String,
        args: Vec<CallArg>,
        span: Span,
    },
    MethodCallExpr {
        receiver: Box<Expr>,
        method: String,
        args: Vec<CallArg>,
        span: Span,
    },
    Declassify {
        expr: Box<Expr>,
        span: Span,
    },
    Sanitize {
        expr: Box<Expr>,
        span: Span,
    },
    TierRpc {
        tier: Tier,
        body: Block,
        span: Span,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
        span: Span,
    },
    IfExpr {
        cond: Box<Expr>,
        then_blk: Block,
        else_blk: Block,
        span: Span,
    },
    Handle {
        body: Box<Expr>,
        effect: String,
        arms: Vec<HandlerArm>,
        span: Span,
    },
    Closure {
        params: Vec<String>,
        body: Box<Expr>,
        span: Span,
    },
    Comptime {
        expr: Box<Expr>,
        span: Span,
    },
    Try {
        expr: Box<Expr>,
        span: Span,
    },
    FormatStr {
        parts: Vec<FormatPart>,
        span: Span,
    },
    VecLit {
        elems: Vec<Expr>,
        /// The vector type supplied by its place or inferred during lowering.
        ty: Option<TypeExpr>,
        span: Span,
    },
}

// Name-aware hashers restore module names and renumber parser temporaries in
// string writes. Literal bytes must bypass both operations, even inside patterns
// and interpolated strings. Keep the same 0xff terminator as str::hash.
fn hash_literal(text: &str, state: &mut impl std::hash::Hasher) {
    for byte in text.bytes() {
        state.write_u8(byte);
    }
    state.write_u8(0xff);
}

impl std::hash::Hash for TestDef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let Self {
            name,
            origin_module,
            body,
            span: _,
        } = self;
        hash_literal(name, state);
        (origin_module, body).hash(state);
    }
}

impl std::hash::Hash for Pattern {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Variant {
                typestate,
                variant,
                bind,
                payload,
            } => (typestate, variant, bind, payload).hash(state),
            Self::Bind(name) => name.hash(state),
            Self::Wildcard => {}
            Self::Int(n) => n.hash(state),
            Self::Range {
                start,
                end,
                inclusive,
            } => (start, end, inclusive).hash(state),
            Self::Bool(b) => b.hash(state),
            Self::Str(text) => hash_literal(text, state),
            Self::Tuple(parts) | Self::Or(parts) => parts.hash(state),
        }
    }
}

impl std::hash::Hash for FormatPart {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Lit(text) => hash_literal(text, state),
            Self::Expr(expr) => expr.hash(state),
        }
    }
}

impl std::hash::Hash for Expr {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::IntLit(n, _) => n.hash(state),
            Self::FloatLit(n, _) => n.hash(state),
            Self::BoolLit(b, _) => b.hash(state),
            Self::StrLit(text, _) => hash_literal(text, state),
            Self::UnitLit(_) => {}
            Self::Var(name, _) => name.hash(state),
            Self::Old(expr, _)
            | Self::Declassify { expr, span: _ }
            | Self::Sanitize { expr, span: _ }
            | Self::Comptime { expr, span: _ }
            | Self::Try { expr, span: _ } => expr.hash(state),
            Self::Hole { name, span: _ } => name.hash(state),
            Self::Unary { op, expr, span: _ } => (op, expr).hash(state),
            Self::Binary {
                op,
                lhs,
                rhs,
                span: _,
            } => (op, lhs, rhs).hash(state),
            Self::FieldAccess {
                expr,
                field,
                span: _,
            } => (expr, field).hash(state),
            Self::TableIndex {
                table,
                key,
                span: _,
            } => (table, key).hash(state),
            Self::StructLit {
                name,
                fields,
                span: _,
            } => (name, fields).hash(state),
            Self::VariantLit {
                typestate,
                variant,
                fields,
                span: _,
            } => (typestate, variant, fields).hash(state),
            Self::Call {
                callee,
                args,
                span: _,
            } => (callee, args).hash(state),
            Self::MethodCall {
                receiver,
                method,
                args,
                span: _,
            } => (receiver, method, args).hash(state),
            Self::MethodCallExpr {
                receiver,
                method,
                args,
                span: _,
            } => (receiver, method, args).hash(state),
            Self::TierRpc {
                tier,
                body,
                span: _,
            } => (tier, body).hash(state),
            Self::Match {
                scrutinee,
                arms,
                span: _,
            } => (scrutinee, arms).hash(state),
            Self::IfExpr {
                cond,
                then_blk,
                else_blk,
                span: _,
            } => (cond, then_blk, else_blk).hash(state),
            Self::Handle {
                body,
                effect,
                arms,
                span: _,
            } => (body, effect, arms).hash(state),
            Self::Closure {
                params,
                body,
                span: _,
            } => (params, body).hash(state),
            Self::FormatStr { parts, span: _ } => parts.hash(state),
            Self::VecLit { elems, ty, span: _ } => (elems, ty).hash(state),
        }
    }
}

impl Stmt {
    pub(crate) fn span_mut(&mut self) -> &mut Span {
        match self {
            Stmt::Let { span, .. }
            | Stmt::Assign { span, .. }
            | Stmt::Return { span, .. }
            | Stmt::Fail { span, .. }
            | Stmt::If { span, .. }
            | Stmt::While { span, .. }
            | Stmt::ForRange { span, .. }
            | Stmt::ForIn { span, .. }
            | Stmt::ParFor { span, .. }
            | Stmt::Parallel { span, .. }
            | Stmt::Spawn { span, .. }
            | Stmt::Arena { span, .. }
            | Stmt::Break(span)
            | Stmt::Continue(span)
            | Stmt::ExprStmt { span, .. } => span,
        }
    }
}

/// How the names start that a pipeline gives to the arguments of a function with a name.
pub(crate) const PIPELINE_ARG: &str = "__pipeline_arg_";

impl Expr {
    /// The `e` in `taint(e)`, `secret(e)`, `sanitize(e)` and `declassify(e)`. Each of them is the
    /// value `e` itself, with another label in the checker.
    pub(crate) fn relabelled(&self) -> Option<&Expr> {
        match self {
            Expr::Sanitize { expr, .. } | Expr::Declassify { expr, .. } => Some(expr),
            Expr::Call { callee, args, .. } if matches!(callee.as_str(), "taint" | "secret") => {
                match args.as_slice() {
                    [arg] => Some(&arg.expr),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The expression that decides which value `self` is and who owns it.
    pub(crate) fn transparent(&self) -> &Expr {
        match self {
            Expr::Comptime { expr, .. } => expr.transparent(),
            _ => self.relabelled().map_or(self, Expr::transparent),
        }
    }

    /// The parameters and the body of a closure with `N` parameters. The body of a closure or a
    /// function that has a name is a call.
    pub(crate) fn as_closure<const N: usize>(&self) -> Option<([String; N], Expr)> {
        match self {
            Expr::Closure { params, body, .. } => {
                Some((params.clone().try_into().ok()?, (**body).clone()))
            }
            Expr::Var(callee, span) => {
                let params: [String; N] = std::array::from_fn(|nth| format!("{PIPELINE_ARG}{nth}"));
                let args = params.iter().map(|p| Expr::Var(p.clone(), *span));
                let call = Expr::Call {
                    callee: callee.clone(),
                    args: args.map(CallArg::read).collect(),
                    span: *span,
                };
                Some((params, call))
            }
            _ => None,
        }
    }

    /// `self` in a block of its own, after `stmts`.
    pub(crate) fn in_block(self, stmts: Vec<Stmt>) -> Expr {
        let span = self.span();
        Expr::of_block(Block {
            stmts,
            tail: Some(Box::new(self)),
            span,
        })
    }

    /// `take self` as a value: the variable gives its value away. Both branches give it, so every
    /// pass can read this as an `if`. Only the type checker and the formatter look for it.
    pub(crate) fn into_taken(self, span: Span) -> Expr {
        let block = |tail| Block {
            stmts: Vec::new(),
            tail: Some(Box::new(tail)),
            span,
        };
        Expr::IfExpr {
            cond: Box::new(Expr::BoolLit(true, span)),
            then_blk: block(self.clone()),
            else_blk: block(self),
            span,
        }
    }

    /// The operand of `take`, which `into_taken` made. Only there the condition is a literal with the
    /// place of the blocks: an index of a fixed array also has two blocks with one place.
    pub(crate) fn taken(&self) -> Option<&Expr> {
        match self {
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } if matches!(**cond, Expr::BoolLit(true, at) if at == then_blk.span)
                && then_blk.span == else_blk.span
                && then_blk.stmts.is_empty()
                && else_blk.stmts.is_empty() =>
            {
                else_blk.tail.as_deref().and(then_blk.tail.as_deref())
            }
            _ => None,
        }
    }

    /// `block` as an expression, such as the block of a `match` arm. Every pass can read it as an
    /// `if` that always takes this branch.
    pub(crate) fn of_block(block: Block) -> Expr {
        let span = block.span;
        Expr::IfExpr {
            cond: Box::new(Expr::BoolLit(true, span)),
            then_blk: block,
            else_blk: Block {
                stmts: Vec::new(),
                tail: None,
                span,
            },
            span,
        }
    }

    /// The block that `of_block` or `in_block` made an expression. Both branches have one place,
    /// unlike those of an `if true { x } else {}` in a program.
    pub(crate) fn as_block(&self) -> Option<&Block> {
        match self {
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } if matches!(**cond, Expr::BoolLit(true, _))
                && then_blk.span.start == else_blk.span.start
                && else_blk.stmts.is_empty()
                && else_blk.tail.is_none() =>
            {
                Some(then_blk)
            }
            _ => None,
        }
    }

    /// The block with a value that `in_block` or the block of a `match` arm made.
    pub(crate) fn own_block(&mut self) -> Option<&mut Block> {
        match self {
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } if matches!(**cond, Expr::BoolLit(true, _))
                && then_blk.tail.is_some()
                && else_blk.stmts.is_empty()
                && else_blk.tail.is_none() =>
            {
                Some(then_blk)
            }
            _ => None,
        }
    }

    /// A constant of type `i64`. A bare non-negative `IntLit` means `u64`; a negation is
    /// always `i64`, so it carries the type of a non-negative one.
    pub fn i64_const(n: i64, span: Span) -> Expr {
        if n < 0 {
            return Expr::IntLit(n as i128, span);
        }
        Expr::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(Expr::IntLit(-(n as i128), span)),
            span,
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Expr::IntLit(_, s)
            | Expr::FloatLit(_, s)
            | Expr::BoolLit(_, s)
            | Expr::StrLit(_, s)
            | Expr::UnitLit(s)
            | Expr::Var(_, s)
            | Expr::Old(_, s)
            | Expr::Hole { span: s, .. }
            | Expr::Unary { span: s, .. }
            | Expr::Binary { span: s, .. }
            | Expr::FieldAccess { span: s, .. }
            | Expr::TableIndex { span: s, .. }
            | Expr::StructLit { span: s, .. }
            | Expr::VariantLit { span: s, .. }
            | Expr::Call { span: s, .. }
            | Expr::MethodCall { span: s, .. }
            | Expr::MethodCallExpr { span: s, .. }
            | Expr::Declassify { span: s, .. }
            | Expr::Sanitize { span: s, .. }
            | Expr::TierRpc { span: s, .. }
            | Expr::Match { span: s, .. }
            | Expr::IfExpr { span: s, .. }
            | Expr::Handle { span: s, .. }
            | Expr::Closure { span: s, .. }
            | Expr::Comptime { span: s, .. }
            | Expr::Try { span: s, .. }
            | Expr::FormatStr { span: s, .. }
            | Expr::VecLit { span: s, .. } => *s,
        }
    }
}

/// A method of a list or a map that gives an `Option`.
///
/// `get` and `pop` are also the names of the element read and the removal that the compiler itself
/// writes, for `v[i]` and the like. They give the element, and stop the program without one. So the
/// parser writes a call in the source with a name of its own. `opt::shorthand` or `opt::generic_fns`
/// replaces it, as soon as the type of the receiver is known.
pub(crate) struct OptionRead {
    pub plain: &'static str,
    pub marked: &'static str,
    pub args: usize,
}

pub(crate) const OPTION_READS: [OptionRead; 3] = [
    OptionRead {
        plain: "get",
        marked: "$get",
        args: 1,
    },
    OptionRead {
        plain: "pop",
        marked: "$pop",
        args: 0,
    },
    // Only the name of one that gives an `Option`.
    OptionRead {
        plain: "find",
        marked: "$find",
        args: 1,
    },
];

/// The name in the source of the method `name`, if it is the marked one of `OPTION_READS`.
pub(crate) fn option_read(name: &str) -> Option<&'static str> {
    let found = OPTION_READS.iter().find(|read| read.marked == name);
    found.map(|read| read.plain)
}

/// The name of a method as the source has it.
pub fn source_method(name: &str) -> &str {
    option_read(name).unwrap_or(name)
}

/// Whether the function `name` is `v.pop()` with its `Option`. It puts nothing into the list.
pub(crate) fn is_list_pop(name: &str) -> bool {
    name.starts_with("__axiom_vec_pop")
}
