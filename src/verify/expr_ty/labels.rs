//! Which labels a result has: the ones of every value that it depends on.
use super::*;

#[derive(Default)]
struct Labels {
    owners: Vec<String>,
    tainted: bool,
}

impl DeclaredTypes {
    /// Whether a value of type `ty` is a secret or has one in itself.
    pub(crate) fn has_secret(&self, ty: &TypeExpr) -> bool {
        !self.labels([ty]).owners.is_empty()
    }

    /// Whether a value of type `ty` is tainted or has a tainted part.
    pub(crate) fn has_tainted(&self, ty: &TypeExpr) -> bool {
        self.labels([ty]).tainted
    }

    /// `T` for `Tainted<T>`, and nothing for any other type.
    pub(crate) fn untainted<'t>(&'t self, mut ty: &'t TypeExpr) -> Option<&'t TypeExpr> {
        loop {
            ty = match ty {
                TypeExpr::Tainted(inner) => return Some(inner),
                TypeExpr::Named(name) => self.aliases.target(name)?,
                _ => return None,
            };
        }
    }

    /// The type of the field `name` of a value of type `whole`.
    pub(crate) fn part(&self, whole: &TypeExpr, name: &str) -> Option<TypeExpr> {
        Some(self.part_of(whole, self.member(whole, name)?))
    }

    /// The type of a part of a value of type `whole`. It is tainted like the value.
    pub(crate) fn part_of(&self, whole: &TypeExpr, part: TypeExpr) -> TypeExpr {
        if self.untainted(whole).is_none() || self.untainted(&part).is_some() {
            return part;
        }
        TypeExpr::Tainted(Box::new(part))
    }

    /// The type of a `result` that depends on values of the types `reads`.
    pub(crate) fn depends_on<'t>(
        &self,
        result: TypeExpr,
        reads: impl IntoIterator<Item = &'t TypeExpr>,
    ) -> TypeExpr {
        if result == TypeExpr::Unit {
            return result;
        }
        let mut own = Vec::new();
        let mut ty = &result;
        loop {
            ty = match ty {
                TypeExpr::Secret(owner, inner) => {
                    own.push(owner.clone());
                    inner
                }
                TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(name) => match self.aliases.target(name) {
                    Some(target) => target,
                    None => break,
                },
                _ => break,
            };
        }
        let owners = self.labels(reads).owners.into_iter();
        let missing = owners.filter(|owner| !own.contains(owner));
        missing.fold(result, |ty, owner| TypeExpr::Secret(owner, Box::new(ty)))
    }

    /// What `method` of the built-in type `container` returns for arguments of the types `gets`,
    /// which is a `ret` for clean values. The number of elements is no secret, but which ones are
    /// there is.
    pub(crate) fn container_result(
        &self,
        ret: TypeExpr,
        container: &str,
        method: &str,
        gets: &[TypeExpr],
    ) -> TypeExpr {
        let elem = match (parse_map_kv_tys(container), method) {
            (Some((key, _)), "get" | "get_or" | "has" | "remove") => Some(key),
            (Some((key, _)), "keys") => return self.vec_of(&key),
            (Some((_, value)), "values") => return self.vec_of(&value),
            (None, "contains") => vec_elem_ty(container),
            _ => return ret,
        };
        self.depends_on(ret, gets.first().into_iter().chain(&elem))
    }

    /// What `container[index]` is for an index of type `index`. A container with a label around it
    /// has no elements here, because they would lose the label.
    pub(crate) fn index_result(
        &self,
        container: &TypeExpr,
        index: Option<&TypeExpr>,
    ) -> Option<TypeExpr> {
        let mut container = container;
        while let TypeExpr::Named(name) = container {
            let Some(target) = self.aliases.declared(name) else {
                break;
            };
            container = target;
        }
        let elem = container_elem_ty(container)?;
        let key = match container {
            TypeExpr::Named(name) => parse_map_kv_tys(name).map(|(key, _)| key),
            _ => None,
        };
        let Some(key) = key else {
            return Some(elem);
        };
        Some(self.depends_on(elem, index.into_iter().chain([&key])))
    }

    /// What `method` of `table` returns for these `args`, which is a `ret` for clean values. The
    /// first argument can name a column.
    pub(crate) fn table_result(
        &self,
        ret: TypeExpr,
        table: &str,
        method: &str,
        args: &[CallArg],
    ) -> TypeExpr {
        let column = match args.first().map(|arg| &arg.expr) {
            Some(Expr::Var(name, _)) if matches!(method, "sum" | "map_reduce_sum_gpu") => {
                self.field(table, name)
            }
            _ => None,
        };
        self.depends_on(ret, column)
    }

    /// What a function returns whose type parameters stand for the types in `known`. The caller
    /// sees in `ret` what it gets of these, and nothing of the others.
    pub(crate) fn generic_result(
        &self,
        ret: &TypeExpr,
        known: &BTreeMap<String, TypeExpr>,
    ) -> TypeExpr {
        let result = subst_type_expr(ret, known);
        let as_written = subst_type_expr(ret, &BTreeMap::new());
        let hidden = known.iter().filter(|(param, _)| {
            let without = BTreeMap::from([(param.to_string(), TypeExpr::Unit)]);
            subst_type_expr(ret, &without) == as_written
        });
        self.depends_on(result, hidden.map(|(_, ty)| ty))
    }

    /// The type of what an operation on text makes of texts of the types `gets`. A test only says
    /// something about them.
    pub(crate) fn text_result(&self, ret: TypeExpr, gets: &[TypeExpr]) -> TypeExpr {
        if ret == TypeExpr::Bool || ret == TypeExpr::Unit {
            return ret;
        }
        let tainted = gets.iter().any(|ty| self.has_tainted(ty));
        if tainted {
            TypeExpr::Tainted(Box::new(ret))
        } else {
            ret
        }
    }

    /// The vector of the keys or the values of a map.
    fn vec_of(&self, elem: &TypeExpr) -> TypeExpr {
        let mut ty = elem;
        while let TypeExpr::Named(name) = ty {
            match self.aliases.target(name) {
                Some(target) => ty = target,
                None => break,
            }
        }
        match ty {
            TypeExpr::Secret(..) | TypeExpr::Tainted(_) => {
                TypeExpr::Named(format!("Vec<{}>", ty.display()))
            }
            _ => map_elem_vec_ty(elem),
        }
    }

    fn labels<'t>(&self, types: impl IntoIterator<Item = &'t TypeExpr>) -> Labels {
        let mut labels = Labels::default();
        let mut seen = BTreeSet::new();
        for ty in types {
            self.add_labels(ty, &mut labels, &mut seen);
        }
        labels
    }

    /// Adds the labels in `ty`. The arguments of a type count as parts of it, so its fields are
    /// looked at once, as they are declared.
    fn add_labels(&self, ty: &TypeExpr, labels: &mut Labels, seen: &mut BTreeSet<String>) {
        let name = match ty {
            TypeExpr::Secret(owner, inner) => {
                if !labels.owners.contains(owner) {
                    labels.owners.push(owner.clone());
                }
                return self.add_labels(inner, labels, seen);
            }
            TypeExpr::Tainted(inner) => {
                labels.tainted = true;
                return self.add_labels(inner, labels, seen);
            }
            TypeExpr::Union(alts) => {
                for alt in alts {
                    self.add_labels(alt, labels, seen);
                }
                return;
            }
            TypeExpr::Named(name) => name,
            TypeExpr::Typestate(name, arg) => {
                let is_variant = instance(&self.variants, name)
                    .is_some_and(|(variants, _)| variants.iter().any(|v| v.name == *arg));
                if !is_variant {
                    self.add_labels(&TypeExpr::parse(arg), labels, seen);
                }
                name
            }
            _ => return,
        };
        if let Some(target) = self.aliases.target(name) {
            return self.add_labels(target, labels, seen);
        }
        if let Some(elem) = name.strip_prefix(PIPELINE) {
            return self.add_labels(&TypeExpr::parse(elem), labels, seen);
        }
        let args = parse_generic_inst_str(name).map(|(_, args)| args);
        for arg in args.iter().flatten() {
            self.add_labels(arg, labels, seen);
        }
        let name = match self.fields.contains_key(name) || self.variants.contains_key(name) {
            true => name,
            false => base_name(name),
        };
        if !seen.insert(name.to_string()) {
            return;
        }
        let of_struct = self.fields.get(name).map(|(_, fields)| fields);
        let variants = self.variants.get(name).map(|(_, variants)| variants);
        let of_variants = variants.into_iter().flatten().map(|v| &v.fields);
        for field in of_struct.into_iter().chain(of_variants).flatten() {
            self.add_labels(&field.ty, labels, seen);
        }
    }
}
