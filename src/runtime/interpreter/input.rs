//! Arguments that a tool makes for a function of the program.

use super::*;
use crate::runtime::inputs::Input;
use crate::verify::expr_ty::vec_elem_ty;

impl Interpreter<'_> {
    /// Forgets everything that earlier calls have done.
    pub(crate) fn restart(&mut self, seed: u64) {
        self.world = VirtualWorld::new(seed);
        self.memo_cache.clear();
        self.resources = crate::stdlib::Resources::default();
    }

    /// The types of the parameters of `name`, as this interpreter names them.
    pub(crate) fn param_types(&self, name: &str) -> Vec<TypeExpr> {
        let params = self.fns.get(name).map(|f| f.params.iter());
        params.into_iter().flatten().map(|p| p.ty.clone()).collect()
    }

    /// Whether the predicate of a refined type holds for `value`.
    pub(crate) fn admits(&mut self, predicate: &Expr, value: &Input, ty: &TypeExpr) -> bool {
        let value = self.place(value, ty);
        let mut env = BTreeMap::from([("self".to_string(), value)]);
        self.world.steps = 0;
        let holds = self.eval_own_body(predicate, &mut env, None, None);
        matches!(holds, Ok(Value::Bool(true)))
    }

    pub(crate) fn place_rows(&mut self, table: &str, rows: &[Vec<(String, Input)>]) {
        let rows = rows
            .iter()
            .map(|row| self.place_fields(row, |types, column| types.field(table, column).cloned()))
            .collect();
        self.world.tables.insert(table.to_string(), rows);
    }

    /// `input` as a value of type `ty` in the world of this interpreter.
    pub(crate) fn place(&mut self, input: &Input, ty: &TypeExpr) -> Value {
        let ty = self.types.resolve(ty).clone();
        let value = match input {
            Input::U64(n) => Value::U64(*n),
            Input::I64(n) => Value::I64(*n),
            Input::F64(x) => Value::F64(*x),
            Input::Bool(b) => Value::Bool(*b),
            Input::Str(s) => Value::Str(s.clone()),
            Input::Unit => Value::Unit,
            Input::Key(table, id) => Value::Key(table.clone(), *id),
            Input::Struct(_, fields) => {
                let name = ty.display();
                let ty = |types: &DeclaredTypes, field: &str| types.field(&name, field).cloned();
                let fields = self.place_fields(fields, ty);
                Value::Struct(name, fields)
            }
            Input::Variant(_, variant, fields) => {
                let name = match &ty {
                    TypeExpr::Typestate(name, state) if state == variant => name.clone(),
                    ty => ty.display(),
                };
                let fields = self.place_fields(fields, |types, field| {
                    types.variant_field(&name, variant, field).cloned()
                });
                Value::Variant(name, variant.clone(), fields)
            }
            Input::Vec(_, items) => self.place_vec(items, &ty.display()),
            Input::Map(_, entries) => {
                let (key_ty, value_ty) = crate::check::parse_map_kv_tys(&ty.display())
                    .unwrap_or((TypeExpr::U64, TypeExpr::U64));
                let mut map = BTreeMap::new();
                for (key, value) in entries {
                    if let Ok(key) = MapKey::new(self.place(key, &key_ty)) {
                        map.insert(key, self.place(value, &value_ty));
                    }
                }
                let new = self.world.new_map();
                *self.world.maps.last_mut().expect("the new map") = map;
                new
            }
        };
        self.conform(value, &ty)
    }

    fn place_fields(
        &mut self,
        fields: &[(String, Input)],
        ty: impl Fn(&DeclaredTypes, &str) -> Option<TypeExpr>,
    ) -> BTreeMap<String, Value> {
        let types = self.types.clone();
        let place = |(name, input): &(String, Input)| {
            let ty = ty(&types, name).unwrap_or_else(|| input.ty());
            (name.clone(), self.place(input, &ty))
        };
        fields.iter().map(place).collect()
    }

    fn place_vec(&mut self, items: &[Input], name: &str) -> Value {
        let elem = vec_elem_ty(name).unwrap_or(TypeExpr::U64);
        let kind = match (name, self.types.resolve(&elem)) {
            ("Vec<u8>" | "Vec<f32>", _) => name,
            (_, TypeExpr::F64) => "Vec<f64>",
            (_, TypeExpr::Str) => "Vec<str>",
            (_, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Key(_)) => "Vec",
            _ => name,
        };
        let vec = self.world.new_vec(kind);
        for item in items {
            let item = self.place(item, &elem);
            match vec {
                Value::VecHandle(id) => {
                    let word = item.as_i128().or(item.as_bool().map(i128::from));
                    self.world.vecs[id].push(word.unwrap_or(0) as u64);
                }
                Value::VecU8Handle(id) => {
                    self.world.vec_u8s[id].push(item.as_i128().unwrap_or(0) as u8)
                }
                Value::VecF64Handle(id) => {
                    self.world.vec_f64s[id].push(item.as_f64().unwrap_or(0.0))
                }
                Value::VecF32Handle(id) => {
                    self.world.vec_f32s[id].push(item.as_f64().unwrap_or(0.0) as f32)
                }
                Value::VecStrHandle(id) => {
                    if let Value::Str(s) = item {
                        self.world.vec_strs[id].push(s);
                    }
                }
                Value::VecStructHandle(id) => self.world.vec_structs[id].push(item),
                _ => unreachable!("`new_vec` makes a vector"),
            }
        }
        vec
    }
}
