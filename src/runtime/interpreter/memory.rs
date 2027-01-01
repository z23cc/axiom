//! The vectors, maps and channels of a program, and who owns them.
//!
//! The drop pass says where a value is freed, as it does for the native backends. The data stays
//! here until the program ends, but `Mem.live_allocs()` counts as in a native program.

use super::*;
use crate::backend::jit_rt::{
    ax_mem_track_alloc, ax_mem_track_free, axiom_arena_freed_bytes, axiom_mem_freed_allocs,
    axiom_mem_live_allocs, axiom_tensor_drop, axiom_tensor_retain, checked_call,
};
use std::alloc::{Layout, alloc, dealloc};
use std::hint::black_box;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Container {
    Vec(usize),
    Map(usize),
    Chan(usize),
    StrBuf(usize),
}

impl Value {
    pub(super) fn container(&self) -> Option<Container> {
        Some(match self {
            Value::VecHandle(id) => Container::Vec(*id),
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

/// Calls `f`, a function of the C runtime. Its fault ends the program and not the process. It jumps
/// over the frame of `f`, which must not own anything that has to be dropped.
pub(crate) fn checked<R: Copy>(f: impl Fn() -> R) -> Result<R, RuntimeFault> {
    checked_call(f).map_err(|fault| RuntimeFault::RuntimeError(fault.to_string()))
}

/// Asks the system for the memory that a native program gets for `count` elements of `size` bytes.
/// The interpreter itself takes memory only for the elements that are there.
pub(super) fn reserve(count: u64, size: u64, refused: &str) -> Result<(), RuntimeFault> {
    let bytes = count.saturating_mul(size).max(1);
    let given = Layout::from_size_align(bytes as usize, 16).is_ok_and(|layout| {
        // SAFETY: the size is not 0, and the memory is given back with the same layout.
        unsafe {
            let memory = black_box(alloc(layout));
            if !memory.is_null() {
                dealloc(memory, layout);
            }
            !memory.is_null()
        }
    });
    match given {
        true => Ok(()),
        false => Err(RuntimeFault::RuntimeError(refused.into())),
    }
}

#[derive(Debug)]
struct Owned {
    owners: usize,
    /// Whether the runtime counts it as live. It does not do so for what an arena frees.
    live: bool,
}

#[derive(Debug)]
pub(super) struct Owners {
    /// The owners of each container.
    count: BTreeMap<Container, Owned>,
    /// The number of owners of each tensor. The runtime counts and frees them itself.
    tensors: BTreeMap<usize, usize>,
    /// Whether a new container gets an owner.
    counting: bool,
    /// The counters when the program started. Other programs ran in this thread before.
    start: Counters,
}

impl Default for Owners {
    fn default() -> Self {
        Owners {
            count: BTreeMap::new(),
            tensors: BTreeMap::new(),
            counting: true,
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
        for _ in self.count.values().filter(|owned| owned.live) {
            unsafe { ax_mem_track_free() };
        }
        for (&tensor, &owners) in &self.tensors {
            for _ in 0..owners {
                unsafe { axiom_tensor_drop(tensor as *mut c_void) };
            }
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

    /// Runs `exit`, the end of an arena that the program does not have.
    pub(super) fn exit_own_arena(&mut self, exit: impl FnOnce()) {
        let before = Counters::now().freed_bytes;
        exit();
        self.owners.start.freed_bytes += Counters::now().freed_bytes - before;
    }

    /// From here on nobody owns the new containers. Returns whether they had an owner before.
    pub(super) fn stop_counting(&mut self) -> bool {
        std::mem::replace(&mut self.owners.counting, false)
    }

    pub(super) fn count_again(&mut self, counting: bool) {
        self.owners.counting = counting;
    }

    pub(super) fn new_vec(&mut self, vec: Vector) -> Value {
        let vec = self.new_stage(vec);
        self.own(vec)
    }

    /// A vector that nobody owns, because a native program does not make it.
    pub(super) fn new_stage(&mut self, vec: Vector) -> Value {
        self.vecs.push(vec);
        Value::VecHandle(self.vecs.len() - 1)
    }

    pub(super) fn new_map(&mut self) -> Value {
        self.maps.push(OrderedMap::default());
        self.own(Value::MapHandle(self.maps.len() - 1))
    }

    pub(super) fn new_chan(&mut self) -> Value {
        self.chans.push(VecDeque::new());
        self.own(Value::ChanHandle(self.chans.len() - 1))
    }

    pub(super) fn new_strbuf(&mut self) -> Value {
        self.strbufs.push(Vec::new());
        self.own(Value::StrBufHandle(self.strbufs.len() - 1))
    }

    /// Pays for `count` elements before a builtin makes them.
    pub(super) fn spend(&mut self, count: usize) -> Result<(), RuntimeFault> {
        self.steps = self.steps.saturating_add(count);
        match self.steps > self.max_steps {
            true => Err(RuntimeFault::StepLimitExceeded),
            false => Ok(()),
        }
    }

    /// Pays for the elements of a tensor before the runtime makes or reads it. A size that no tensor
    /// can have is a fault of the runtime.
    pub(crate) fn spend_table(&mut self, rows: u64, cols: u64) -> Result<(), RuntimeFault> {
        match rows.checked_mul(cols).and_then(|n| n.checked_mul(4)) {
            Some(bytes) => self.spend(bytes as usize / 4),
            None => Ok(()),
        }
    }

    /// Pays for as many elements as `tensor` has, which can be null.
    pub(crate) fn spend_like(&mut self, tensor: *mut c_void) -> Result<(), RuntimeFault> {
        use crate::backend::jit_rt::{axiom_tensor_cols, axiom_tensor_rows};
        // SAFETY: the drop pass drops a tensor after its last use.
        let (rows, cols) = unsafe { (axiom_tensor_rows(tensor), axiom_tensor_cols(tensor)) };
        self.spend_table(rows, cols)
    }

    /// The tensor that `f`, a function of the C runtime, makes. It has one owner, unless an arena
    /// frees it.
    pub(crate) fn new_tensor(
        &mut self,
        f: impl Fn() -> *mut c_void,
    ) -> Result<Value, RuntimeFault> {
        checked(f).map(|tensor| self.own_tensor(tensor))
    }

    pub(super) fn own_tensor(&mut self, tensor: *mut c_void) -> Value {
        let tensor = tensor as usize;
        if !tasks::in_arena() {
            *self.owners.tensors.entry(tensor).or_insert(0) += 1;
        }
        Value::TensorPtr(tensor)
    }

    /// `v` with its own copy of every container in it. Nobody owns the copies.
    pub(super) fn copy_of(&mut self, v: &Value) -> Value {
        match v {
            Value::VecHandle(id) => {
                let mut vec = self.vecs[*id].clone();
                vec.for_each_mut(|item| *item = self.copy_of(item));
                let copy = self.new_stage(vec);
                self.reassign(Some(v), copy)
                    .expect("a copy has the elements of its original")
            }
            Value::ChanHandle(id) => {
                let sent = self.chans[*id].clone();
                let copy = sent.iter().map(|item| self.copy_of(item)).collect();
                self.chans.push(copy);
                let copy = Value::ChanHandle(self.chans.len() - 1);
                self.reassign(Some(v), copy)
                    .expect("a copy has the elements of its original")
            }
            Value::MapHandle(id) => {
                let map = self.maps[*id].clone();
                let copy = map.iter().map(|(key, v)| (key.clone(), self.copy_of(v)));
                let copy = copy.collect();
                self.maps.push(copy);
                let copy = Value::MapHandle(self.maps.len() - 1);
                self.reassign(Some(v), copy)
                    .expect("a copy has the elements of its original")
            }
            Value::StrBufHandle(id) => {
                self.strbufs.push(self.strbufs[*id].clone());
                Value::StrBufHandle(self.strbufs.len() - 1)
            }
            Value::Struct(name, fields) => {
                let fields = fields
                    .iter()
                    .map(|(name, v)| (name.clone(), self.copy_of(v)));
                Value::Struct(name.clone(), fields.collect())
            }
            Value::Variant(name, variant, fields) => {
                let fields = fields
                    .iter()
                    .map(|(name, v)| (name.clone(), self.copy_of(v)));
                Value::Variant(name.clone(), variant.clone(), fields.collect())
            }
            v => v.clone(),
        }
    }

    /// Counts the new container `v`, which has one owner. An arena frees its vectors and maps itself.
    fn own(&mut self, v: Value) -> Value {
        let live = matches!(v, Value::ChanHandle(_)) || !tasks::in_arena();
        if let Some(container) = v.container().filter(|_| self.owners.counting) {
            let owned = Owned { owners: 1, live };
            self.owners.count.insert(container, owned);
            if live {
                unsafe { ax_mem_track_alloc() };
            }
        }
        v
    }

    /// One more variable or task owns `v`.
    pub(super) fn retain(&mut self, v: &Value) {
        if let Value::TensorPtr(p) = v
            && let Some(owners) = self.owners.tensors.get_mut(p)
        {
            *owners += 1;
            unsafe { axiom_tensor_retain(*p as *mut c_void) };
        }
        if let Some(owned) = v.container().and_then(|c| self.owners.count.get_mut(&c)) {
            owned.owners += 1;
        }
    }

    /// Whether `v` has one owner. If it has more, one of them drops it.
    pub(super) fn release_unless_last(&mut self, v: &Value) -> bool {
        let owned = v.container().and_then(|c| self.owners.count.get(&c));
        let last = owned.is_some_and(|owned| owned.owners == 1);
        if !last {
            self.release(v);
        }
        last
    }

    /// An owner of `v` drops it.
    pub(crate) fn release(&mut self, v: &Value) {
        if let Value::TensorPtr(p) = v
            && let Some(owners) = self.owners.tensors.get_mut(p)
        {
            *owners -= 1;
            if *owners == 0 {
                self.owners.tensors.remove(p);
            }
            unsafe { axiom_tensor_drop(*p as *mut c_void) };
        }
        let Some(container) = v.container() else {
            return;
        };
        if let Some(owned) = self.owners.count.get_mut(&container) {
            owned.owners -= 1;
            if owned.owners == 0 {
                if owned.live {
                    unsafe { ax_mem_track_free() };
                }
                self.owners.count.remove(&container);
            }
        }
    }
}
