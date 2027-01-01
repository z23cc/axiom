//! Arguments that a tool makes for a function of the program.

use super::*;
use crate::runtime::inputs::Input;
use crate::verify::expr_ty::vec_elem_ty;

impl Interpreter<'_> {
    /// Forgets everything that earlier calls have done.
    pub(crate) fn restart(&mut self, seed: u64) {
        // The new world counts from what the runtime has counted without the old one.
        drop(std::mem::take(&mut self.world.owners));
        self.world = VirtualWorld::new(seed);
        self.memo_cache.clear();
        self.resources = crate::stdlib::Resources::default();
    }

    /// The function `name` of the program as it runs.
    pub(crate) fn function(&self, name: &str) -> Option<&FnDef> {
        self.fns.get(name).map(|f| &**f)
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
        let holds = self.eval_own_body(predicate, &mut env);
        self.steps_of_checks += std::mem::take(&mut self.world.steps);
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
            Input::Str(s) => Value::Str(s.as_str().into()),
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
                let mut map = OrderedMap::default();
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
            .expect("an input has its declared type")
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
        let ty = vec_elem_ty(name).unwrap_or(TypeExpr::U64);
        let elem = Elem::of(&self.types, name).unwrap_or(Elem::U64);
        let items: Vec<_> = items.iter().map(|item| self.place(item, &ty)).collect();
        let vec = Vector::holding(elem, &items).expect("an input has its declared type");
        self.world.new_vec(vec)
    }
}
