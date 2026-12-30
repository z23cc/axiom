//! The vectors, maps and channels of a program, and who owns them.
//!
//! The drop pass says where a value is freed, as it does for the native backends. The data stays
//! here until the program ends, but `Mem.live_allocs()` counts as in a native program.

use super::*;
use crate::backend::jit_rt::{
    ax_mem_track_alloc, ax_mem_track_free, axiom_arena_freed_bytes, axiom_mem_freed_allocs,
    axiom_mem_live_allocs, axiom_tensor_drop,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Container {
    Vec(usize),
    VecF64(usize),
    VecStr(usize),
    VecU8(usize),
    VecF32(usize),
    VecStruct(usize),
    Map(usize),
    Chan(usize),
    StrBuf(usize),
}

impl Value {
    pub(super) fn container(&self) -> Option<Container> {
        Some(match self {
            Value::VecHandle(id) => Container::Vec(*id),
            Value::VecF64Handle(id) => Container::VecF64(*id),
            Value::VecStrHandle(id) => Container::VecStr(*id),
            Value::VecU8Handle(id) => Container::VecU8(*id),
            Value::VecF32Handle(id) => Container::VecF32(*id),
            Value::VecStructHandle(id) => Container::VecStruct(*id),
            Value::MapHandle(id) => Container::Map(*id),
            Value::ChanHandle(id) => Container::Chan(*id),
            Value::StrBufHandle(id) => Container::StrBuf(*id),
            _ => return None,
        })
    }
}

/// What the runtime counts in a thread: `Mem.live_allocs()`, `Mem.freed_allocs()` and
/// `Arena.freed_bytes()`.
#[derive(Debug)]
pub(super) struct Counters {
    pub(super) live_allocs: u64,
    pub(super) freed_allocs: u64,
    pub(super) freed_bytes: u64,
}

impl Counters {
    fn now() -> Self {
        unsafe {
            Counters {
                live_allocs: axiom_mem_live_allocs(),
                freed_allocs: axiom_mem_freed_allocs(),
                freed_bytes: axiom_arena_freed_bytes(),
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct Owners {
    /// The number of owners of each container. The runtime counts the containers in here as live.
    count: BTreeMap<Container, usize>,
    /// The vector that a place holds instead of one it was given, see `retype_vec`. Whoever gave
    /// the old one may still have to drop it.
    retyped: BTreeMap<Container, Container>,
    /// The counters when the program started. Other programs ran in this thread before.
    start: Counters,
}

impl Default for Owners {
    fn default() -> Self {
        Owners {
            count: BTreeMap::new(),
            retyped: BTreeMap::new(),
            start: Counters::now(),
        }
    }
}

impl Clone for Owners {
    /// The runtime counts a container once, so the copy of a world owns nothing.
    fn clone(&self) -> Self {
        Owners::default()
    }
}

impl Drop for Owners {
    /// A program that ends with a fault, or returns a container, does not free all of them.
    fn drop(&mut self) {
        for _ in self.count.keys() {
            unsafe { ax_mem_track_free() };
        }
    }
}

impl VirtualWorld {
    /// What the runtime counted for this program.
    pub(super) fn counters(&self) -> Counters {
        let (start, now) = (&self.owners.start, Counters::now());
        Counters {
            live_allocs: now.live_allocs.saturating_sub(start.live_allocs),
            freed_allocs: now.freed_allocs.saturating_sub(start.freed_allocs),
            freed_bytes: now.freed_bytes.saturating_sub(start.freed_bytes),
        }
    }

    pub(super) fn new_vec(&mut self, ty: &str) -> Value {
        let vec = self.empty_vec(ty);
        self.own(vec)
    }

    /// What a `map` or `filter` returns. Nobody owns the vector of a `merged` one.
    pub(super) fn stage_vec(&mut self, items: Vec<u64>, merged: bool) -> Value {
        self.vecs.push(items);
        let vec = Value::VecHandle(self.vecs.len() - 1);
        if merged {
            return vec;
        }
        self.own(vec)
    }

    pub(super) fn new_map(&mut self) -> Value {
        self.maps.push(BTreeMap::new());
        self.own(Value::MapHandle(self.maps.len() - 1))
    }

    pub(super) fn new_chan(&mut self) -> Value {
        self.chans.push(VecDeque::new());
        self.own(Value::ChanHandle(self.chans.len() - 1))
    }

    pub(super) fn new_strbuf(&mut self, cap: usize) -> Value {
        self.strbufs
            .push(String::with_capacity(cap.min(16_777_216)));
        self.own(Value::StrBufHandle(self.strbufs.len() - 1))
    }

    fn empty_vec(&mut self, ty: &str) -> Value {
        match ty {
            "Vec" | "Vec<u64>" => {
                self.vecs.push(Vec::new());
                Value::VecHandle(self.vecs.len() - 1)
            }
            "Vec<f64>" => {
                self.vec_f64s.push(Vec::new());
                Value::VecF64Handle(self.vec_f64s.len() - 1)
            }
            "Vec<str>" => {
                self.vec_strs.push(Vec::new());
                Value::VecStrHandle(self.vec_strs.len() - 1)
            }
            "Vec<u8>" => {
                self.vec_u8s.push(Vec::new());
                Value::VecU8Handle(self.vec_u8s.len() - 1)
            }
            "Vec<f32>" => {
                self.vec_f32s.push(Vec::new());
                Value::VecF32Handle(self.vec_f32s.len() - 1)
            }
            _ => {
                self.vec_structs.push(Vec::new());
                Value::VecStructHandle(self.vec_structs.len() - 1)
            }
        }
    }

    /// Whether `v` is a vector that a place of type `ty` holds as another one: `Vec.new()` does
    /// not say what the vector is for, and `[1, 2]` is no `Vec<u8>` by itself.
    pub(super) fn is_untyped_vec(&self, v: &Value, ty: &str) -> bool {
        match v {
            Value::VecHandle(id) => ty == "Vec<u8>" || self.vecs[*id].is_empty(),
            Value::VecF64Handle(_) => ty == "Vec<f32>",
            _ => false,
        }
    }

    /// A vector of type `ty` in the place of `untyped`.
    pub(super) fn retype_vec(&mut self, untyped: &Value, ty: &str) -> Value {
        let vec = self.empty_vec(ty);
        match (untyped, &vec) {
            (Value::VecHandle(from), Value::VecU8Handle(to)) => {
                self.vec_u8s[*to] = self.vecs[*from].iter().map(|&n| n as u8).collect();
            }
            (Value::VecF64Handle(from), Value::VecF32Handle(to)) => {
                self.vec_f32s[*to] = self.vec_f64s[*from].iter().map(|&n| n as f32).collect();
            }
            _ => {}
        }
        if let (Some(old), Some(new)) = (untyped.container(), vec.container()) {
            if let Some(owners) = self.owners.count.remove(&old) {
                self.owners.count.insert(new, owners);
                self.owners.retyped.insert(old, new);
            }
        }
        vec
    }

    /// Counts the new container `v`, which has one owner. An arena frees its vectors and maps itself.
    pub(super) fn own(&mut self, v: Value) -> Value {
        let in_arena = matches!(
            v,
            Value::VecHandle(_)
                | Value::VecF64Handle(_)
                | Value::VecStrHandle(_)
                | Value::VecU8Handle(_)
                | Value::VecF32Handle(_)
                | Value::VecStructHandle(_)
                | Value::MapHandle(_)
                | Value::StrBufHandle(_)
        ) && tasks::in_arena();
        if let Some(container) = v.container().filter(|_| !in_arena) {
            self.owners.count.insert(container, 1);
            unsafe { ax_mem_track_alloc() };
        }
        v
    }

    /// One more task owns the channel `v`.
    pub(super) fn retain(&mut self, v: &Value) {
        if let Some(owners) = v.container().and_then(|c| self.owners.count.get_mut(&c)) {
            *owners += 1;
        }
    }

    /// An owner of `v` drops it.
    pub(super) fn release(&mut self, v: &Value) {
        if let Value::TensorPtr(p) = v {
            unsafe { axiom_tensor_drop(*p as *mut c_void) };
        }
        let Some(mut container) = v.container() else {
            return;
        };
        while let Some(new) = self.owners.retyped.get(&container) {
            container = *new;
        }
        if let Some(owners) = self.owners.count.get_mut(&container) {
            *owners -= 1;
            if *owners == 0 {
                self.owners.count.remove(&container);
                unsafe { ax_mem_track_free() };
            }
        }
    }
}
