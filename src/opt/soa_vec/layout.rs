//! Which columns a vector of a struct has, and how a field is kept in its column.

use super::*;

/// How a column keeps the values of a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Repr {
    /// `u64`, `u16` and `u32`.
    Word,
    /// `i64` and `i32`. Not every engine has a `Vec<i64>`, so the column holds the bits, and each
    /// read gives them their type back.
    Signed,
    /// `bool`, as 0 or 1.
    Flag,
    Float,
    Text,
    /// `u8`, packed.
    Byte,
    /// `f32`, packed.
    Single,
}

impl Repr {
    fn of(ty: &TypeExpr) -> Option<Repr> {
        Some(match ty {
            TypeExpr::U64 => Repr::Word,
            TypeExpr::I64 => Repr::Signed,
            TypeExpr::F64 => Repr::Float,
            TypeExpr::Bool => Repr::Flag,
            TypeExpr::Str => Repr::Text,
            TypeExpr::Named(name) => match name.as_str() {
                "u8" => Repr::Byte,
                "u16" | "u32" => Repr::Word,
                "i32" => Repr::Signed,
                "f32" => Repr::Single,
                _ => return None,
            },
            TypeExpr::Unit
            | TypeExpr::Fn { .. }
            | TypeExpr::Key(_)
            | TypeExpr::Typestate(..)
            | TypeExpr::Union(_)
            | TypeExpr::Secret(..)
            | TypeExpr::Tainted(_) => return None,
        })
    }

    pub(super) fn vec_ty(self) -> TypeExpr {
        let name = match self {
            Repr::Word | Repr::Signed | Repr::Flag => "Vec",
            Repr::Float => "Vec<f64>",
            Repr::Text => "Vec<str>",
            Repr::Byte => "Vec<u8>",
            Repr::Single => "Vec<f32>",
        };
        TypeExpr::Named(name.into())
    }

    /// The type of a variable that holds the value of the field.
    pub(super) fn value_ty(self) -> TypeExpr {
        match self {
            Repr::Word | Repr::Byte => TypeExpr::U64,
            Repr::Signed => TypeExpr::I64,
            Repr::Flag => TypeExpr::Bool,
            Repr::Float | Repr::Single => TypeExpr::F64,
            Repr::Text => TypeExpr::Str,
        }
    }

    pub(super) fn is_float(self) -> bool {
        self.value_ty() == TypeExpr::F64
    }

    /// The runtime copies a whole column of any other kind with `slice`.
    pub(super) fn is_packed(self) -> bool {
        matches!(self, Repr::Byte | Repr::Single)
    }

    /// `Vec.new()` or `Vec.with_capacity(capacity)` for the column.
    pub(super) fn constructor(self, capacity: Option<Expr>, span: Span) -> Expr {
        let suffix = match self {
            Repr::Word | Repr::Signed | Repr::Flag => "",
            Repr::Float => "_f64",
            Repr::Text => "_str",
            Repr::Byte => "_u8",
            Repr::Single => "_f32",
        };
        let method = match capacity {
            Some(_) => format!("with_capacity{suffix}"),
            None => format!("new{suffix}"),
        };
        method_call("Vec", &method, capacity.into_iter().collect(), span)
    }

    /// The element that stands for `value` in the column.
    pub(super) fn encode(self, value: Expr) -> Expr {
        let span = value.span();
        match (self, value) {
            (Repr::Flag, Expr::BoolLit(flag, _)) => Expr::IntLit(flag.into(), span),
            (Repr::Flag, value) => {
                let word = |n| Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(Expr::IntLit(n, span))),
                    span,
                };
                Expr::IfExpr {
                    cond: Box::new(value),
                    then_blk: word(1),
                    else_blk: word(0),
                    span,
                }
            }
            (_, value) => value,
        }
    }

    /// The value of the field for the `element` of the column. The bits in a `Signed` column are
    /// an `i64` only in a variable of type `value_ty`.
    pub(super) fn decode(self, element: Expr) -> Expr {
        let span = element.span();
        match self {
            Repr::Flag => Expr::Binary {
                op: BinOp::Ne,
                lhs: Box::new(element),
                rhs: Box::new(Expr::IntLit(0, span)),
                span,
            },
            Repr::Word | Repr::Signed | Repr::Float | Repr::Text | Repr::Byte | Repr::Single => {
                element
            }
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Column {
    /// `["pos", "x"]` for the field `x` of the field `pos`.
    pub(super) path: Vec<String>,
    pub(super) repr: Repr,
}

#[derive(Debug, PartialEq)]
pub(super) struct Layout {
    pub(super) struct_name: String,
    pub(super) columns: Vec<Column>,
}

impl Layout {
    /// None if a field has a type that no column holds.
    pub(super) fn of(
        struct_name: &str,
        structs: &BTreeMap<String, StructDef>,
        types: &DeclaredTypes,
    ) -> Option<Self> {
        let mut columns = Vec::new();
        let def = &structs[struct_name];
        flatten(def, structs, types, &mut Vec::new(), &mut columns)?;
        (!columns.is_empty()).then(|| Layout {
            struct_name: struct_name.into(),
            columns,
        })
    }

    pub(super) fn column(&self, path: &[String]) -> Option<usize> {
        self.columns.iter().position(|c| c.path == path)
    }

    /// The struct that holds the columns while a function returns the vector.
    pub(super) fn returned_struct(&self) -> String {
        format!("__SoaVec_{}", self.struct_name)
    }

    pub(super) fn returned_ty(&self) -> TypeExpr {
        TypeExpr::Named(self.returned_struct())
    }

    pub(super) fn returned_field(nth: usize) -> String {
        format!("c{nth}")
    }

    pub(super) fn returned_def(&self, span: Span) -> StructDef {
        let field = |(nth, column): (usize, &Column)| FieldDef {
            name: Self::returned_field(nth),
            ty: column.repr.vec_ty(),
            is_priv: false,
            span,
        };
        StructDef {
            repr: Default::default(),
            name: self.returned_struct(),
            type_params: Vec::new(),
            fields: self.columns.iter().enumerate().map(field).collect(),
            origin_module: None,
            span,
        }
    }
}

const MAX_NESTING: usize = 5;

fn flatten(
    def: &StructDef,
    structs: &BTreeMap<String, StructDef>,
    types: &DeclaredTypes,
    path: &mut Vec<String>,
    columns: &mut Vec<Column>,
) -> Option<()> {
    if path.len() >= MAX_NESTING {
        return None;
    }
    for field in &def.fields {
        path.push(field.name.clone());
        let ty = types.resolve(&field.ty);
        if let Some(repr) = Repr::of(ty) {
            columns.push(Column {
                path: path.clone(),
                repr,
            });
        } else {
            let TypeExpr::Named(name) = ty else {
                return None;
            };
            flatten(structs.get(name)?, structs, types, path, columns)?;
        }
        path.pop();
    }
    Some(())
}

pub(super) fn method_call(receiver: &str, method: &str, args: Vec<Expr>, span: Span) -> Expr {
    Expr::MethodCall {
        receiver: receiver.into(),
        method: method.into(),
        args: args.into_iter().map(CallArg::read).collect(),
        span,
    }
}

pub(super) fn bind(name: &str, ty: Option<TypeExpr>, value: Expr, span: Span) -> Stmt {
    Stmt::Let {
        mutable: false,
        name: name.into(),
        ty,
        value,
        span,
    }
}

/// The numbers identify the column. The name helps to read the output.
pub(super) fn column_name(vector: &str, number: usize, nth: usize) -> String {
    format!("__soa_{}__{number}_{nth}", name_in_columns(vector))
}

/// The name of a vector in the names of its columns. The drop pass gives `__soa_read_` a meaning.
pub(crate) fn name_in_columns(vector: &str) -> &str {
    let clashes = format!("__soa_{vector}__").contains("__soa_read_");
    if clashes {
        "v"
    } else {
        vector
    }
}

/// The name and the number of the vector that has this column.
pub(crate) fn vector_of_column(column: &str) -> Option<(&str, usize)> {
    let (vector, numbers) = column.strip_prefix("__soa_")?.rsplit_once("__")?;
    let (number, _) = numbers.split_once('_')?;
    Some((vector, number.parse().ok()?))
}
