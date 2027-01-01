//! The vectors of a program. All of them have one representation and one table of methods.

use super::text::arg_text;
use super::*;
use crate::verify::expr_ty::{DeclaredTypes, vec_elem_ty, wrong_elem_in_closure};

/// What a vector holds. Every element of a vector has this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elem {
    /// Also the type of a vector that the program did not declare, see `Vector::become_`.
    U64,
    I64,
    U8,
    F64,
    F32,
    Str,
    /// Structs, enums, containers and the other types, as they are.
    Other,
}

#[derive(Debug, Clone)]
enum Items {
    /// Iterators keep the entry snapshot while aliases mutate the live vector.
    List(Arc<Vec<Value>>),
    /// The numbers of a `Range`, which no program can change.
    Range(u64, u64),
}

#[derive(Debug, Clone)]
pub struct Vector {
    elem: Elem,
    items: Items,
}

/// `AxVec` of `runtime/axiom_core.c`.
#[repr(C)]
pub(super) struct AxVec {
    data: *mut u64,
    len: u64,
    cap: u64,
    arena: *mut c_void,
    jit_slot: u32,
}

impl AxVec {
    /// A vector whose elements are `words`.
    pub(super) fn over(words: &mut Vec<u64>) -> Self {
        AxVec {
            data: words.as_mut_ptr(),
            len: words.len() as u64,
            cap: words.len() as u64,
            arena: std::ptr::null_mut(),
            jit_slot: 0,
        }
    }
}

/// `value` as an integer element.
fn word(value: &Value) -> Option<u64> {
    let word = value.as_i128().or(value.as_bool().map(i128::from));
    word.map(|n| n as u64)
}

pub(super) fn arg_u64(args: &[Value], nth: usize) -> u64 {
    args.get(nth).and_then(Value::as_i128).unwrap_or(0) as u64
}

impl Elem {
    /// The elements of a vector of the type `name`.
    pub(super) fn of(types: &DeclaredTypes, name: &str) -> Option<Elem> {
        let elem = vec_elem_ty(name)?;
        Some(match name {
            "Vec<u8>" => Elem::U8,
            "Vec<f32>" => Elem::F32,
            _ => match types.resolve(&elem) {
                TypeExpr::U64 => Elem::U64,
                TypeExpr::I64 => Elem::I64,
                TypeExpr::F64 => Elem::F64,
                TypeExpr::Str => Elem::Str,
                _ => Elem::Other,
            },
        })
    }

    fn of_literal(items: &[Value]) -> Elem {
        match items.first() {
            Some(Value::F64(_)) => Elem::F64,
            Some(Value::Str(_)) => Elem::Str,
            Some(Value::Bool(_)) => Elem::Other,
            Some(first) if word(first).is_none() => Elem::Other,
            _ => Elem::U64,
        }
    }

    pub(super) fn vec_name(self) -> &'static str {
        match self {
            Elem::U64 => "Vec",
            Elem::I64 => "Vec<i64>",
            Elem::U8 => "Vec<u8>",
            Elem::F64 => "Vec<f64>",
            Elem::F32 => "Vec<f32>",
            Elem::Str => "Vec<str>",
            Elem::Other => "Vec<_>",
        }
    }

    /// `value` as an element.
    pub(super) fn hold(self, value: &Value) -> Result<Value, RuntimeFault> {
        let held = match self {
            Elem::U64 => word(value).map(Value::U64),
            Elem::I64 => word(value).map(|n| Value::I64(n as i64)),
            Elem::U8 => match word(value) {
                Some(n) if n > u8::MAX.into() => {
                    let text = value.display();
                    return Err(RuntimeFault::Overflow(format!("u8_overflow on {text}")));
                }
                byte => byte.map(Value::U64),
            },
            Elem::F64 => value.as_f64().map(Value::F64),
            Elem::F32 => value.as_f64().map(|n| Value::F64(n as f32 as f64)),
            Elem::Str => matches!(value, Value::Str(_)).then(|| value.clone()),
            Elem::Other => Some(value.clone()),
        };
        held.ok_or_else(|| {
            RuntimeFault::RuntimeError(wrong_elem_in_closure(self.vec_name(), &value.display()))
        })
    }

    /// The bytes of one element in a native program.
    fn size(self) -> u64 {
        match self {
            Elem::U8 => 1,
            Elem::F32 => 4,
            _ => 8,
        }
    }
}

impl Vector {
    pub(super) fn new(elem: Elem) -> Self {
        Vector {
            elem,
            items: Items::List(Arc::default()),
        }
    }

    pub(super) fn holding(elem: Elem, items: &[Value]) -> Result<Self, RuntimeFault> {
        let items: Result<_, _> = items.iter().map(|item| elem.hold(item)).collect();
        Ok(Vector {
            elem,
            items: Items::List(Arc::new(items?)),
        })
    }

    /// The vector of a literal that is in no place with a declared type. A program can only count
    /// the elements of one that mixes containers with numbers, as in `[1, [2, 3]]`.
    pub(super) fn literal(items: &[Value]) -> Result<Self, RuntimeFault> {
        let elem = match items.iter().any(|item| item.container().is_some()) {
            true => Elem::Other,
            false => Elem::of_literal(items),
        };
        Vector::holding(elem, items)
    }

    pub(super) fn range(lo: u64, hi: u64) -> Self {
        Vector {
            elem: Elem::U64,
            items: Items::Range(lo, hi.max(lo)),
        }
    }

    /// Calls `f` for each element that is stored. The numbers of a `Range` are not.
    pub(super) fn for_each_mut(&mut self, f: impl FnMut(&mut Value)) {
        if let Items::List(items) = &mut self.items {
            Arc::make_mut(items).iter_mut().for_each(f);
        }
    }

    pub fn elem(&self) -> Elem {
        self.elem
    }

    pub fn iter(&self) -> impl Iterator<Item = Value> + '_ {
        (0..self.len()).filter_map(|index| self.at(index))
    }

    fn contains(&self, value: &Value) -> bool {
        match &self.items {
            Items::List(items) => items.contains(value),
            Items::Range(lo, hi) => word(value).is_some_and(|n| (*lo..*hi).contains(&n)),
        }
    }

    pub fn len(&self) -> usize {
        match self.items {
            Items::List(ref items) => items.len(),
            Items::Range(lo, hi) => (hi - lo) as usize,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn at(&self, index: usize) -> Option<Value> {
        match &self.items {
            Items::List(items) => items.get(index).cloned(),
            Items::Range(..) if index >= self.len() => None,
            Items::Range(lo, _) => Some(Value::U64(lo + index as u64)),
        }
    }

    fn storage(&mut self) -> Result<&mut Arc<Vec<Value>>, RuntimeFault> {
        match &mut self.items {
            Items::List(items) => Ok(items),
            Items::Range(..) => Err(RuntimeFault::RuntimeError("cannot change a Range".into())),
        }
    }

    fn list(&mut self) -> Result<&mut Vec<Value>, RuntimeFault> {
        self.storage().map(Arc::make_mut)
    }

    fn clear(&mut self) -> Result<(), RuntimeFault> {
        let items = self.storage()?;
        if let Some(unique) = Arc::get_mut(items) {
            unique.clear();
        } else {
            *items = Arc::default();
        }
        Ok(())
    }

    /// The element type of the place that the vector is in: `Vec.new()` does not say what it is
    /// for, and `[1, 2]` is no `Vec<u8>` by itself.
    pub(super) fn become_(&mut self, elem: Elem) -> Result<(), RuntimeFault> {
        if self.elem == elem || elem == Elem::U64 {
            return Ok(());
        }
        if let Items::List(items) = &self.items {
            match Vector::holding(elem, items) {
                Ok(vec) => *self = vec,
                Err(fault @ RuntimeFault::Overflow(_)) => return Err(fault),
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// The fault of the runtime, with the names that it has for the vectors.
    fn out_of_bounds(&self, what: &str, index: u64) -> RuntimeFault {
        let name = match self.elem {
            Elem::U8 | Elem::F32 => self.elem.vec_name(),
            _ => "Vec",
        };
        let len = self.len();
        RuntimeFault::RuntimeError(format!(
            "{name}{what} index {index} out of bounds (len={len})"
        ))
    }

    pub(super) fn get(&self, index: u64) -> Result<Value, RuntimeFault> {
        self.at(index as usize)
            .ok_or_else(|| self.out_of_bounds("", index))
    }

    pub(super) fn set(&mut self, index: u64, value: &Value) -> Result<(), RuntimeFault> {
        let value = self.elem.hold(value)?;
        if index >= self.len() as u64 {
            return Err(self.out_of_bounds(" set", index));
        }
        self.list()?[index as usize] = value;
        Ok(())
    }

    pub(super) fn push(&mut self, value: &Value) -> Result<(), RuntimeFault> {
        let value = self.elem.hold(value)?;
        self.list()?.push(value);
        Ok(())
    }

    pub(super) fn reserve(&mut self, count: u64) -> Result<(), RuntimeFault> {
        if count > i64::MAX as u64 / self.elem.size() {
            return Err(RuntimeFault::RuntimeError("Vec capacity overflow".into()));
        }
        memory::reserve(count, self.elem.size(), "Vec allocation failed")
    }

    fn sort(&mut self) -> Result<(), RuntimeFault> {
        let elem = self.elem;
        let items = self.list()?;
        if elem == Elem::Other {
            // Keep the table of a key and the tag of a bool.
            items.sort_unstable_by_key(word);
            return Ok(());
        }
        if elem == Elem::Str {
            items.sort_by_key(|item| arg_text(std::slice::from_ref(item), 0));
            return Ok(());
        }
        let bits = items.iter().map(|item| match item {
            Value::F64(n) => n.to_bits(),
            item => word(item).unwrap_or(0),
        });
        let mut words: Vec<u64> = bits.collect();
        let mut view = AxVec::over(&mut words);
        let view = std::ptr::from_mut(&mut view).cast();
        // SAFETY: a sort only moves the words that `view` points to.
        unsafe {
            if elem == Elem::I64 {
                crate::backend::jit_rt::axiom_vec_sort_i64(view);
            } else if elem == Elem::F64 {
                crate::backend::jit_rt::axiom_vec_sort_f64(view);
            } else {
                crate::backend::jit_rt::axiom_vec_sort(view);
            }
        }
        for (item, bits) in items.iter_mut().zip(words) {
            *item = match item {
                Value::F64(_) => Value::F64(f64::from_bits(bits)),
                Value::I64(_) => Value::I64(bits as i64),
                _ => Value::U64(bits),
            };
        }
        Ok(())
    }

    fn sum(&self, wrapping: bool) -> Result<Value, RuntimeFault> {
        if matches!(self.elem, Elem::F64 | Elem::F32) {
            let floats = self.iter().filter_map(|item| item.as_f64());
            return Ok(Value::F64(floats.fold(0.0, |sum, n| sum + n)));
        }
        if self.elem == Elem::I64 {
            let mut sum = 0i64;
            for item in self.iter() {
                let (next, wrapped) = sum.overflowing_add(word(&item).unwrap_or(0) as i64);
                if wrapped && !wrapping {
                    return Err(RuntimeFault::Overflow("i64_overflow on sum".into()));
                }
                sum = next;
            }
            return Ok(Value::I64(sum));
        }
        let mut sum = 0u64;
        for item in self.iter() {
            let (next, wrapped) = sum.overflowing_add(word(&item).unwrap_or(0));
            // A pipeline adds with `+`.
            if wrapped && !wrapping {
                return Err(RuntimeFault::Overflow("u64_overflow on sum".into()));
            }
            sum = next;
        }
        Ok(Value::U64(sum))
    }

    fn bytes(&mut self, take: bool) -> Result<Value, RuntimeFault> {
        let items = self.storage()?;
        let bytes = items.iter().map(|item| word(item).unwrap_or(0) as u8);
        let text = Text::new(&bytes.collect::<Vec<_>>());
        if take {
            self.clear()?;
        }
        Ok(Value::Str(text))
    }
}

impl Interpreter<'_> {
    pub(super) fn call_vec(
        &mut self,
        id: usize,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeFault> {
        let vec = &mut self.world.vecs[id];
        let arg = |nth: usize| args.get(nth).unwrap_or(&Value::Unit);
        match method {
            "push" => vec.push(arg(0))?,
            "get" | "get_unchecked" => {
                let stored = vec.get(arg_u64(args, 0))?;
                return self.element(Container::Vec(id), Some(stored));
            }
            "set" | "set_unchecked" => vec.set(arg_u64(args, 0), arg(1))?,
            "len" => return Ok(Value::U64(vec.len() as u64)),
            "pop" | "__pop" => {
                let zero = match vec.elem {
                    Elem::F64 | Elem::F32 => Some(Value::F64(0.0)),
                    Elem::I64 => Some(Value::I64(0)),
                    Elem::Str => Some(Value::Str(Text::default())),
                    _ => None,
                };
                let last = vec.list()?.pop().or(zero);
                return self.element(Container::Vec(id), last);
            }
            "sort" => vec.sort()?,
            "reverse" => vec.list()?.reverse(),
            "clear" => vec.clear()?,
            "contains" => {
                let needle = vec.elem.hold(arg(0))?;
                return Ok(Value::Bool(vec.contains(&needle)));
            }
            "slice" => {
                let end = vec.len().min(arg_u64(args, 1) as usize);
                let start = end.min(arg_u64(args, 0) as usize);
                self.spend(end - start)?;
                let vec = &self.world.vecs[id];
                let slice = match &vec.items {
                    Items::List(items) => Vector::holding(vec.elem, &items[start..end])?,
                    // Slices are mutable even when the source is a lazy range.
                    Items::Range(lo, _) => Vector {
                        elem: vec.elem,
                        items: Items::List(Arc::new(
                            (start..end).map(|i| Value::U64(*lo + i as u64)).collect(),
                        )),
                    },
                };
                let slice = self.world.new_vec(slice);
                return self.world.reassign(Some(&Value::VecHandle(id)), slice);
            }
            "sum" | "wrapping_sum"
                if method == "sum" || matches!(vec.elem, Elem::U64 | Elem::I64 | Elem::U8) =>
            {
                let wrapping = method == "wrapping_sum";
                if let Items::Range(lo, hi) = vec.items {
                    return self.sum_range(lo, hi, wrapping);
                }
                return vec.sum(wrapping);
            }
            "byte_size" => return Ok(Value::U64(vec.len() as u64 * vec.elem.size())),
            "reserve" => vec.reserve(arg_u64(args, 0))?,
            "__freeze_utf8" | "__copy_utf8" => return vec.bytes(method == "__freeze_utf8"),
            _ => {
                let name = vec.elem.vec_name();
                let fault = format!("unknown {name} method '{method}'");
                return Err(RuntimeFault::RuntimeError(fault));
            }
        }
        Ok(Value::Unit)
    }

    pub(super) fn zeroed_vec(&mut self, elem: Elem, args: &[Value]) -> Result<Value, RuntimeFault> {
        let len = arg_u64(args, 0);
        let mut vec = Vector::new(elem);
        vec.reserve(len)?;
        let items = vec.list()?;
        items
            .try_reserve_exact(len as usize)
            .map_err(|_| RuntimeFault::RuntimeError("Vec allocation failed".into()))?;
        items.resize(len as usize, Value::U64(0));
        Ok(self.world.new_vec(vec))
    }

    /// `Vec.new()`, or `Vec.with_capacity(n)`.
    pub(super) fn make_vec(&mut self, elem: Elem, args: &[Value]) -> Result<Value, RuntimeFault> {
        let mut vec = Vector::new(elem);
        vec.reserve(arg_u64(args, 0))?;
        Ok(self.world.new_vec(vec))
    }

    fn sum_range(&mut self, lo: u64, hi: u64, wrapping: bool) -> Result<Value, RuntimeFault> {
        let mut sum = 0u64;
        for n in lo..hi {
            self.tick()?;
            let (next, wrapped) = sum.overflowing_add(n);
            if wrapped && !wrapping {
                return Err(RuntimeFault::Overflow("u64_overflow on sum".into()));
            }
            sum = next;
        }
        Ok(Value::U64(sum))
    }
}
