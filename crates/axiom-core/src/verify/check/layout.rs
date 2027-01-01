//! The fields of a struct with `repr`. Every number of a program takes 64 bits, so such a struct
//! cannot hold one that C stores in fewer.
use super::*;
use crate::opt::c_abi::compact_type;
use crate::opt::generic_types::{parse_generic_inst_str, subst_type_expr};

/// Checks the program as it is written: the copies of a generic type name `u64` for a `u32`.
pub(super) fn narrow_fields(m: &Module) -> Vec<Diagnostic> {
    let mut structs = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Struct(s) => drop(structs.insert(s.name.as_str(), s)),
            Item::TypeAlias(a) => drop(aliases.insert(a.name.as_str(), &a.base_ty)),
            _ => {}
        }
    }
    let types = Types { structs, aliases };
    let with_repr = types.structs.values();
    let with_repr = with_repr.filter(|s| s.repr != StructRepr::Native);
    with_repr
        .flat_map(|s| s.fields.iter().filter_map(|field| types.problem(s, field)))
        .collect()
}

struct Types<'a> {
    structs: BTreeMap<&'a str, &'a StructDef>,
    aliases: BTreeMap<&'a str, &'a TypeExpr>,
}

impl Types<'_> {
    fn problem(&self, st: &StructDef, field: &FieldDef) -> Option<Diagnostic> {
        let name = self.narrow(&field.ty, &st.type_params, &mut BTreeSet::new())?;
        let (reason, suggestion) = match compact_type(&name) {
            Some((wide, _)) => (
                format!(
                    "holds a value of type `{name}`, which takes 8 bytes here and {} in C",
                    c_size(&name)
                ),
                format!(
                    "write `{}` here and its 64-bit type in C, or leave out `#[repr]`",
                    wide.display()
                ),
            ),
            None => (
                format!(
                    "has a type with the parameter `{name}`, which can be a `u32` that takes 8 bytes here and 4 in C"
                ),
                "name the type of the field, or leave out `#[repr]`".into(),
            ),
        };
        Some(Diagnostic {
            code: "INVALID_REPR".into(),
            severity: "ERROR".into(),
            symbol: st.name.clone(),
            line: field.span.line,
            col: field.span.col,
            message: format!(
                "the field `{}` {reason}, so `{}` cannot have the layout of C",
                field.name, st.name
            ),
            suggestions: vec![suggestion],
            quick_fix: None,
            auto_patches: Vec::new(),
        })
    }

    /// The narrow type, or the one of `params`, that a value of the type `ty` holds.
    fn narrow(
        &self,
        ty: &TypeExpr,
        params: &[String],
        seen: &mut BTreeSet<String>,
    ) -> Option<String> {
        let name = ty.display();
        // A generic type that grows without an end is an error of its own.
        if seen.len() > 256 || !seen.insert(name.clone()) {
            return None;
        }
        if params.contains(&name) || compact_type(&name).is_some() {
            return Some(name);
        }
        if let Some(target) = self.aliases.get(name.as_str()) {
            return self.narrow(target, params, seen);
        }
        let (base, args) = parse_generic_inst_str(&name).unwrap_or((name, Vec::new()));
        let Some(st) = self.structs.get(base.as_str()) else {
            // A type of the library, such as a tuple, holds its arguments.
            return args.iter().find_map(|arg| self.narrow(arg, params, seen));
        };
        let args: BTreeMap<_, _> = st.type_params.iter().cloned().zip(args).collect();
        let mut fields = st.fields.iter();
        fields.find_map(|f| self.narrow(&subst_type_expr(&f.ty, &args), params, seen))
    }
}

fn c_size(name: &str) -> u32 {
    match name {
        "u8" => 1,
        "u16" => 2,
        _ => 4,
    }
}
