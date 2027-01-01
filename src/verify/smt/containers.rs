//! Vectors and maps. The length of every vector is exact, so each access has an obligation.
//! Elements are followed if every engine keeps them as words, and any other element that is read
//! is a new value. The same holds for a map with words or texts as keys.

use super::*;
use crate::verify::check::parse_map_kv_tys;
use crate::verify::expr_ty::{container_elem_ty, vec_elem_ty};

/// Above this a vector that changes its type loses its elements, but not its length.
const MAX_CONVERTED: usize = 64;

/// The range of the elements of a vector of type `ty_name`, if a proof follows them. `elem_ty` is
/// the type behind their aliases.
fn elem_range(ty_name: &str, elem_ty: &TypeExpr) -> Option<Range> {
    match elem_ty {
        TypeExpr::U64 if ty_name == "Vec<u8>" => Some(("0", "255")),
        _ => word_range(elem_ty),
    }
}

/// Integer words shared by vectors and maps. A refinement is checked on writes.
fn word_range(val_ty: &TypeExpr) -> Option<Range> {
    match val_ty {
        TypeExpr::U64 | TypeExpr::I64 => int_range(val_ty),
        _ => None,
    }
}

/// Why a proof stops at a read of the map `label`, whose keys it does not follow.
pub(super) fn unknown_key(label: &str) -> String {
    format!("a proof does not know whether the map `{label}` has the key that is read")
}

/// Whether a proof can choose between two values of type `ty` with one term.
fn is_plain(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_plain(inner),
        TypeExpr::Named(_) | TypeExpr::Typestate(..) | TypeExpr::Union(_) => false,
        _ => true,
    }
}

impl SmtBuilder<'_> {
    fn vec_with(
        &mut self,
        ty_name: &str,
        len: String,
        elems: impl FnOnce(&mut Self, Range) -> String,
    ) -> Option<SymVal> {
        let elem_ty = self.types.resolve(&vec_elem_ty(ty_name)?).clone();
        Some(SymVal::Vec {
            arr: match elem_range(ty_name, &elem_ty) {
                Some(range) => elems(self, range),
                None => String::new(),
            },
            len,
            ty_name: ty_name.into(),
            elem_ty,
            shared: false,
        })
    }

    /// A vector of type `ty_name` with unknown elements. `None` if the type is not a vector.
    pub(super) fn any_vec(&mut self, label: &str, ty_name: &str, len: String) -> Option<SymVal> {
        self.vec_with(ty_name, len, |this, range| {
            this.symbols.fresh_array(label, range)
        })
    }

    /// The type of the values in a map of type `ty_name`, if a proof follows its keys.
    pub(super) fn map_val_ty(&self, ty_name: &str) -> Option<TypeExpr> {
        let (key, val) = parse_map_kv_tys(ty_name)?;
        matches!(
            self.types.resolve(&key),
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Key(_) | TypeExpr::Str
        )
        .then(|| self.types.resolve(&val).clone())
    }

    /// Whether `ty` is a map. A read of one stops without the key.
    pub(super) fn get_needs_key(&self, ty: &TypeExpr) -> bool {
        let TypeExpr::Named(name) = self.types.resolve(ty) else {
            return false;
        };
        parse_map_kv_tys(name).is_some()
    }

    /// The value of `Vec.new()` and `Map.new()`, if a proof follows this container.
    pub(super) fn empty_container(&mut self, ty_name: &str) -> Option<SymVal> {
        if let Some(val_ty) = self.map_val_ty(ty_name) {
            return Some(SymVal::Map {
                vals: word_range(&val_ty).map_or(String::new(), |_| ZEROS.into()),
                has: "((as const (Array Int Bool)) false)".into(),
                len: "0".into(),
                ty_name: ty_name.into(),
                val_ty,
                shared: false,
            });
        }
        self.vec_with(ty_name, "0".into(), |_, _| ZEROS.into())
    }

    /// A map of type `ty_name` with unknown content.
    pub(super) fn any_map(&mut self, label: &str, ty_name: &str, len: String) -> Option<SymVal> {
        let val_ty = self.map_val_ty(ty_name)?;
        Some(SymVal::Map {
            vals: match word_range(&val_ty) {
                Some(range) => self.symbols.fresh_array(label, range),
                None => String::new(),
            },
            has: self
                .symbols
                .fresh(&format!("{label}.has"), "(Array Int Bool)"),
            len,
            ty_name: ty_name.into(),
            val_ty,
            shared: false,
        })
    }

    /// `elems` in a vector of type `ty_name`.
    pub(super) fn vec_of(&mut self, ty_name: &str, elems: Vec<SymVal>) -> Option<SymVal> {
        let len = elems.len().to_string();
        let SymVal::Vec {
            mut arr, elem_ty, ..
        } = self.empty_container(ty_name)?
        else {
            return None;
        };
        if !arr.is_empty() {
            for (i, elem) in elems.into_iter().enumerate() {
                let Some(word) = self.stored_word(elem, &elem_ty) else {
                    return self.untracked(|this| this.any_vec("elems", ty_name, len));
                };
                arr = self.symbols.vector_store(arr, &i.to_string(), word);
            }
        }
        Some(SymVal::Vec {
            arr,
            len,
            ty_name: ty_name.into(),
            elem_ty,
            shared: false,
        })
    }

    /// The word that a vector of `elem_ty` keeps for `v`.
    fn stored_word(&mut self, v: SymVal, elem_ty: &TypeExpr) -> Option<String> {
        match v {
            SymVal::Bool(b) => Some(format!("(ite {b} 1 0)")),
            v => self.conform(v, elem_ty).smt_expr(),
        }
    }

    /// Writing `value`, which `label` shows in the source, into a vector of type `ty_name` stops
    /// the program if the vector holds bytes and `value` is not one.
    pub(super) fn byte_fits(
        &mut self,
        value: &SymVal,
        label: &str,
        ty_name: &str,
        state: &mut SymState,
    ) -> Option<()> {
        if ty_name != "Vec<u8>" {
            return Some(());
        }
        let word = value.clone().smt_expr()?;
        if word.parse::<u8>().is_err() {
            self.require(
                format!("byte safety: {label}"),
                format!("u8_overflow on {label}"),
                format!("(and (<= 0 {word}) (<= {word} 255))"),
                vec![format!("write `{label} & 255` to keep its low 8 bits")],
                state,
            );
        }
        Some(())
    }

    /// The container `v` in a place of type `ty_name`. A literal and an empty container get their
    /// type from the place.
    pub(super) fn conform_container(&mut self, v: SymVal, ty_name: &str) -> SymVal {
        let is_shared = v.is_shared();
        let converted = match v {
            SymVal::LengthOnly {
                ty_name: ref ty, ..
            }
            | SymVal::Vec {
                ty_name: ref ty, ..
            }
            | SymVal::Map {
                ty_name: ref ty, ..
            } if ty == ty_name => {
                return v;
            }
            SymVal::Vec {
                arr, len, elem_ty, ..
            } => match len.parse::<usize>() {
                Ok(n) if n <= MAX_CONVERTED && (n == 0 || !arr.is_empty()) => {
                    // The elements were evaluated as words, and no obligation says that they fit.
                    if n > 0 && ty_name == "Vec<u8>" {
                        self.unsupported_reason =
                            Some("a literal of words becomes a `Vec<u8>` here".into());
                    }
                    let elem = |i| SymVal::Int(format!("(select {arr} {i})"), elem_ty.clone());
                    self.vec_of(ty_name, (0..n).map(elem).collect())
                }
                _ => self.untracked(|this| this.any_vec("elems", ty_name, len)),
            },
            SymVal::Map {
                vals,
                has,
                len,
                val_ty,
                ..
            } => match self.map_val_ty(ty_name) {
                Some(ty) if ty == val_ty => Some(SymVal::Map {
                    vals,
                    has,
                    len,
                    ty_name: ty_name.into(),
                    val_ty,
                    shared: false,
                }),
                Some(_) if len == "0" => self.empty_container(ty_name),
                _ => self.untracked(|this| this.any_map("elems", ty_name, len)),
            },
            _ => None,
        };
        let mut converted =
            converted.unwrap_or_else(|| SymVal::Struct(ty_name.into(), BTreeMap::new()));
        if is_shared {
            converted.share();
        }
        converted
    }

    /// `(select array index)`. Only the constants of a proof have a range that can be assumed. An
    /// element that the program stored has the range of what it stored.
    pub(super) fn select(&mut self, array: &str, index: &str, state: &mut SymState) -> String {
        for source in self.symbols.array_sources(array) {
            let Symbol { name, elems, .. } = &self.symbols.list[source];
            if let Some(range) = elems {
                state.assume(in_range(&format!("(select {name} {index})"), *range));
            }
        }
        format!("(select {array} {index})")
    }

    /// The key or the index as a word, as every engine passes it on. A text has a number.
    fn word(v: SymVal) -> Option<String> {
        match v {
            SymVal::Text { id, .. } => Some(id),
            v => v.into_u64().smt_expr(),
        }
    }

    fn vec_bounds(
        &mut self,
        label: &str,
        len: &str,
        index: &Expr,
        word: &str,
        state: &mut SymState,
    ) {
        let index = self.label(index);
        self.require(
            format!("vec bounds safety: {label}[{index}]"),
            "vec_index_out_of_bounds".into(),
            format!("(and (>= {word} 0) (< {word} {len}))"),
            vec![format!(
                "ensure 0 <= {index} && {index} < {label}.len() before indexing"
            )],
            state,
        );
    }

    /// `s.byte_at(i)` and `s.byte_at_or(i, default)`. A text has the same bytes at each call.
    pub(super) fn text_byte(
        &mut self,
        method: &str,
        args: &[CallArg],
        values: &[SymVal],
        state: &mut SymState,
    ) -> Option<SymVal> {
        let (SymVal::Text { id, len }, at) = (values.first()?, values.get(1)?) else {
            return None;
        };
        let at = at.clone().into_u64().smt_expr()?;
        let bytes = self.symbols.text_bytes();
        let byte = format!("(select (select {bytes} {id}) {at})");
        let term = match method {
            "byte_at" => {
                let (text, index) = (self.label(&args[0].expr), self.label(&args[1].expr));
                self.require(
                    format!("str bounds safety: {text}.byte_at({index})"),
                    "str_index_out_of_bounds".into(),
                    format!("(and (>= {at} 0) (< {at} {len}))"),
                    vec![format!(
                        "ensure 0 <= {index} && {index} < {text}.len() before indexing"
                    )],
                    state,
                );
                byte.clone()
            }
            "byte_at_or" => {
                let default = values.get(2)?.clone().into_u64().smt_expr()?;
                format!("(ite (< {at} {len}) {byte} {default})")
            }
            _ => return None,
        };
        state.assume(in_range(&byte, ("0", "255")));
        Some(SymVal::Int(self.symbols.short("Int", term), TypeExpr::U64))
    }

    /// `container[index]`.
    pub(super) fn read_elem(
        &mut self,
        container: &SymVal,
        label: &str,
        index: &Expr,
        at: SymVal,
        state: &mut SymState,
    ) -> Option<SymVal> {
        match container {
            SymVal::Vec {
                arr, len, elem_ty, ..
            } => {
                let at = Self::word(at)?;
                self.vec_bounds(label, len, index, &at, state);
                if !arr.is_empty() {
                    let elem = self.select(arr, &at, state);
                    return Some(SymVal::Int(elem, elem_ty.clone()));
                }
                Some(self.any_elem(elem_ty, state))
            }
            SymVal::Map {
                vals,
                has,
                len,
                val_ty,
                ..
            } => {
                let at = Self::word(at)?;
                let present = self.has_key(has, len, &at, state);
                let key = self.label(index);
                self.require(
                    format!("map key safety: {label}[{key}]"),
                    "map_key_missing".into(),
                    present,
                    vec![format!(
                        "check `{label}.has({key})` before, or use `{label}.get_or({key}, default)`"
                    )],
                    state,
                );
                if vals.is_empty() {
                    return Some(self.any_elem(val_ty, state));
                }
                let raw = self.select(vals, &at, state);
                Some(SymVal::Int(raw, val_ty.clone()))
            }
            other => {
                if self.get_needs_key(&other.ty()) {
                    self.unsupported_reason = Some(unknown_key(label));
                    return None;
                }
                let elem_ty = container_elem_ty(&other.ty())?;
                Some(self.any_elem(&elem_ty, state))
            }
        }
    }

    /// Any value that a container can hold. Each read of it gives the same value a further name.
    pub(super) fn any_elem(&mut self, elem_ty: &TypeExpr, state: &mut SymState) -> SymVal {
        let facts = &mut state.assumptions;
        let mut elem = self.untracked(|this| this.fresh_val_for_type("element", elem_ty, facts));
        elem.share();
        elem
    }

    /// Goes on after a change through one name of `old`, which `new` replaces there. The other
    /// names see it, too. `inside` tells whether the values that `old` holds can have changed.
    pub(super) fn changed(
        &mut self,
        old: &SymVal,
        mut new: SymVal,
        inside: bool,
        state: &mut SymState,
    ) -> SymVal {
        if old.is_shared() {
            new.share();
        }
        if old.is_shared() || (inside && old.holds_nested()) {
            self.forget_shared(state);
        }
        new
    }

    /// Forgets the content of each container that can have a second name.
    pub(super) fn forget_shared(&mut self, state: &mut SymState) {
        let mut vars = std::mem::take(&mut state.vars);
        let mut shadowed = std::mem::take(&mut state.shadowed);
        let hidden = shadowed.iter_mut().filter_map(|(_, v, _)| v.as_mut());
        for v in vars.values_mut().chain(hidden) {
            v.containers_mut(&mut |v| {
                if v.is_shared() {
                    *v = self.any_elem(&v.ty(), state);
                }
            });
        }
        (state.vars, state.shadowed) = (vars, shadowed);
    }

    /// Notes that `value`, which `expr` gives, gets one more name. A place in `expr` keeps its own,
    /// which a clause can use after the move.
    pub(super) fn second_name(&mut self, expr: &Expr, value: &mut SymVal, state: &mut SymState) {
        let mut is_named = false;
        for_each_place(expr, &mut |place| {
            if let Some(held) = current_place_mut(state, place).filter(|v| v.holds_container()) {
                held.share();
                is_named = true;
            }
        });
        if is_named {
            value.share();
        }
    }

    /// Forgets what `expr` names, because a call took it and can change it at any later time.
    pub(super) fn give_away(&mut self, expr: &Expr, state: &mut SymState) {
        let mut places = Vec::new();
        for_each_place(expr, &mut |place| places.push(place.clone()));
        for place in places {
            let Some(held) = current_place(state, &place).filter(|v| v.holds_container()) else {
                continue;
            };
            let ty = match held.ty() {
                // The new owner may have put another variant there.
                TypeExpr::Typestate(typestate, _) => TypeExpr::Named(typestate),
                ty => ty,
            };
            let unknown = self.any_elem(&ty, state);
            if let Some(held) = current_place_mut(state, &place) {
                *held = unknown;
            }
        }
    }

    /// `arr` with `value` at `at`. A vector whose elements are not followed has no array.
    fn store_elem(
        &mut self,
        arr: String,
        at: &str,
        value: SymVal,
        ty_name: &str,
        elem_ty: &TypeExpr,
    ) -> Option<String> {
        if arr.is_empty() {
            return Some(arr);
        }
        let Some(word) = self.stored_word(value, elem_ty) else {
            self.unsupported_reason = Some(format!("a `{ty_name}` cannot hold such an element"));
            return None;
        };
        Some(self.symbols.vector_store(arr, at, word))
    }

    /// `container` after `container[index] = value`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_elem(
        &mut self,
        container: SymVal,
        label: &str,
        index: &Expr,
        at: SymVal,
        value: SymVal,
        state: &mut SymState,
    ) -> Option<SymVal> {
        match container {
            SymVal::Vec {
                arr,
                len,
                ty_name,
                elem_ty,
                shared,
            } => {
                let at = Self::word(at)?;
                self.vec_bounds(label, &len, index, &at, state);
                Some(SymVal::Vec {
                    arr: self.store_elem(arr, &at, value, &ty_name, &elem_ty)?,
                    len,
                    ty_name,
                    elem_ty,
                    shared,
                })
            }
            SymVal::Map {
                vals,
                has,
                len,
                ty_name,
                val_ty,
                shared,
            } => {
                let at = Self::word(at)?;
                let present = self.has_key(&has, &len, &at, state);
                Some(SymVal::Map {
                    vals: if vals.is_empty() {
                        vals
                    } else {
                        let word = self.conform(value, &val_ty).smt_expr()?;
                        let store = format!("(store {vals} {at} {word})");
                        self.symbols.short(INT_ARRAY, store)
                    },
                    has: self
                        .symbols
                        .short("(Array Int Bool)", format!("(store {has} {at} true)")),
                    len: self
                        .symbols
                        .short("Int", format!("(ite {present} {len} (+ {len} 1))")),
                    ty_name,
                    val_ty,
                    shared,
                })
            }
            other => container_elem_ty(&other.ty()).map(|_| other),
        }
    }

    /// Whether the map with these keys has `key`. Then it is not empty.
    fn has_key(&mut self, has: &str, len: &str, key: &str, state: &mut SymState) -> String {
        let present = format!("(select {has} {key})");
        state.assume(format!("(=> {present} (>= {len} 1))"));
        present
    }

    /// The result of a method of a container, and the container after it if it changes. `None` if
    /// the method has no translation.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn container_method(
        &mut self,
        container: SymVal,
        label: &str,
        method: &str,
        args: &[CallArg],
        state: &mut SymState,
        values: Vec<SymVal>,
    ) -> Option<(SymVal, Option<SymVal>)> {
        for (arg, value) in args.iter().zip(&values) {
            self.not_shared(&arg.expr, value)?;
            self.give_away(&arg.expr, state);
        }
        let mut values = values.into_iter();
        match (method, args) {
            ("get" | "get_unchecked", [index]) => {
                let at = values.next()?;
                let elem = self.read_elem(&container, label, &index.expr, at, state)?;
                return Some((elem, None));
            }
            ("set" | "set_unchecked", [index, written]) => {
                let (at, value) = (values.next()?, values.next()?);
                let ty_name = container.ty().display();
                self.byte_fits(&value, &self.label(&written.expr), &ty_name, state)?;
                let changed = self.write_elem(container, label, &index.expr, at, value, state)?;
                return Some((SymVal::Unit, Some(changed)));
            }
            ("reserve", [_]) => return Some((SymVal::Unit, None)),
            _ => {}
        }
        match container {
            SymVal::Vec { ref len, .. } | SymVal::Map { ref len, .. }
                if method == "len" && args.is_empty() =>
            {
                Some((SymVal::Int(len.clone(), TypeExpr::U64), None))
            }
            SymVal::Vec {
                arr,
                len,
                ty_name,
                elem_ty,
                shared,
            } => {
                let with = |arr: String, len: String| {
                    Some(SymVal::Vec {
                        arr,
                        len,
                        ty_name: ty_name.clone(),
                        elem_ty: elem_ty.clone(),
                        shared,
                    })
                };
                match (method, args) {
                    ("clear", []) => Some((SymVal::Unit, with(arr, "0".into()))),
                    ("byte_size", []) => {
                        let size = match ty_name.as_str() {
                            "Vec<u8>" => len,
                            "Vec<f32>" => format!("(* {len} 4)"),
                            _ => format!("(* {len} 8)"),
                        };
                        Some((SymVal::Int(size, TypeExpr::U64), None))
                    }
                    ("push", [pushed]) => {
                        let value = values.next()?;
                        self.byte_fits(&value, &self.label(&pushed.expr), &ty_name, state)?;
                        let pushed = self.store_elem(arr, &len, value, &ty_name, &elem_ty)?;
                        let len = self.symbols.short("Int", format!("(+ {len} 1)"));
                        Some((SymVal::Unit, with(pushed, len)))
                    }
                    ("pop", []) => {
                        let popped = if arr.is_empty() {
                            self.any_elem(&elem_ty, state)
                        } else {
                            let last = self.select(&arr, &format!("(- {len} 1)"), state);
                            let last = format!("(ite (= {len} 0) 0 {last})");
                            SymVal::Int(self.symbols.short("Int", last), elem_ty.clone())
                        };
                        let rest = format!("(ite (= {len} 0) 0 (- {len} 1))");
                        let rest = self.symbols.short("Int", rest);
                        Some((popped, with(arr, rest)))
                    }
                    ("contains", [arg])
                        if matches!(ty_name.as_str(), "Vec" | "Vec<u64>")
                            && elem_ty == TypeExpr::U64
                            && !arr.is_empty()
                            && matches!(arg.expr, Expr::Var(..) | Expr::IntLit(..)) =>
                    {
                        let SymVal::Int(key, TypeExpr::U64) = values.next()? else {
                            return None;
                        };
                        Some((self.membership(&arr, &len, &key, state), None))
                    }
                    ("wrapping_sum", []) if !arr.is_empty() => {
                        Some((self.vec_sum(&arr, &len, &elem_ty, state), None))
                    }
                    ("sort" | "reverse", []) => {
                        let moved = self.untracked(|this| this.any_vec(label, &ty_name, len));
                        Some((SymVal::Unit, moved))
                    }
                    _ => None,
                }
            }
            SymVal::Map {
                vals,
                has,
                len,
                ty_name,
                val_ty,
                shared,
            } => match (method, args) {
                ("clear", []) => Some((SymVal::Unit, self.empty_container(&ty_name))),
                ("has", [_]) => {
                    let key = Self::word(values.next()?)?;
                    let present = self.has_key(&has, &len, &key, state);
                    Some((SymVal::Bool(present), None))
                }
                ("get_or", [_, _]) if is_plain(&val_ty) => {
                    let key = Self::word(values.next()?)?;
                    let default = values.next()?;
                    let present = self.has_key(&has, &len, &key, state);
                    let stored = if vals.is_empty() {
                        self.any_elem(&val_ty, state)
                    } else {
                        SymVal::Int(self.select(&vals, &key, state), val_ty)
                    };
                    Some((self.either(&present, stored, default)?, None))
                }
                ("remove", [_]) => {
                    let key = Self::word(values.next()?)?;
                    let present = self.has_key(&has, &len, &key, state);
                    let without = SymVal::Map {
                        vals: if vals.is_empty() {
                            vals
                        } else {
                            self.symbols
                                .short(INT_ARRAY, format!("(store {vals} {key} 0)"))
                        },
                        has: self
                            .symbols
                            .short("(Array Int Bool)", format!("(store {has} {key} false)")),
                        len: self
                            .symbols
                            .short("Int", format!("(ite {present} (- {len} 1) {len})")),
                        ty_name,
                        val_ty,
                        shared,
                    };
                    Some((SymVal::Bool(present), Some(without)))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn vec_sum(
        &mut self,
        arr: &str,
        len: &str,
        elem_ty: &TypeExpr,
        state: &mut SymState,
    ) -> SymVal {
        const MAX_TERMS: usize = 16;
        let bound = stmt::known_vec_len(len, state, &self.symbols);
        let Some(bound) = bound.filter(|b| b.max <= MAX_TERMS) else {
            return self
                .untracked(|this| this.fresh_val_for_type("sum", elem_ty, &mut state.assumptions));
        };
        let mut terms = Vec::with_capacity(bound.max);
        for i in 0..bound.max {
            let elem = self.select(arr, &i.to_string(), state);
            // A slot after the end counts as zero, whatever the array holds there.
            terms.push(if bound.exact {
                elem
            } else {
                format!("(ite (< {i} {len}) {elem} 0)")
            });
        }
        match terms.len() {
            0 => SymVal::Int("0".into(), elem_ty.clone()),
            1 => SymVal::Int(terms.remove(0), elem_ty.clone()),
            _ => SymVal::wrapped(elem_ty.clone(), &format!("(+ {})", terms.join(" "))),
        }
    }
}
