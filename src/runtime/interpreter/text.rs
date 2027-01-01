//! The strings of a program. The functions of `Str` are those of the C runtime.

use super::vector::AxVec;
use super::*;
use crate::backend::jit_rt::*;
use crate::opt::shorthand::{Demand, demand};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::{OsStr, c_char};
use std::fmt::{self, Display, Formatter};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

unsafe extern "C" {
    fn ax_str_len_remember(s: *const c_char, len: usize);
    fn ax_str_len_forget(from: *const c_void, bytes: usize);
    fn ax_str_len_forget_all();
    fn ax_nul_text_add(s: *const c_char, len: usize);
    fn ax_str_size(s: *const c_char) -> usize;
    fn axiom_str_eq_slice(s: *const c_char, start: u64, len: u64, other: *const c_char) -> i8;
    fn axiom_str_slice_eq(s: *const c_char, s1: u64, l1: u64, s2: u64, l2: u64) -> i8;
}

/// A string as native code has it: bytes, which need not be UTF-8, with a NUL at their end. One of
/// the bytes can be a NUL, too.
#[derive(Clone)]
pub struct Text {
    bytes: Arc<[u8]>,
    _known: Option<Arc<NulText>>,
}

/// While it lives, the C runtime knows the length of this text, which has a NUL before its end.
struct NulText(Arc<[u8]>);

impl NulText {
    fn new(bytes: &Arc<[u8]>) -> Arc<Self> {
        // SAFETY: the bytes stay where they are until `drop` has forgotten them.
        unsafe { ax_nul_text_add(bytes.as_ptr().cast(), bytes.len() - 1) };
        Arc::new(NulText(bytes.clone()))
    }
}

impl Drop for NulText {
    fn drop(&mut self) {
        unsafe { ax_str_len_forget(self.0.as_ptr().cast(), self.0.len()) };
    }
}

impl Text {
    pub fn new(bytes: &[u8]) -> Self {
        let has_nul = bytes.contains(&0);
        let bytes: Arc<[u8]> = bytes.iter().copied().chain([0]).collect();
        let _known = has_nul.then(|| NulText::new(&bytes));
        Text { bytes, _known }
    }

    /// A copy of the string at `s`.
    ///
    /// # Safety
    /// `s` is null or points to a string with a NUL at its end.
    pub(crate) unsafe fn copy_of(s: *const c_char) -> Self {
        unsafe {
            match s.is_null() {
                true => Text::default(),
                false => Text::new(std::slice::from_raw_parts(s.cast(), ax_str_size(s))),
            }
        }
    }

    pub fn as_ptr(&self) -> *const c_char {
        self.bytes.as_ptr().cast()
    }

    /// All bytes without the NUL at the end.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.bytes.len() - 1]
    }

    /// The bytes before the first NUL, for what takes a C string: a path, or a message of HTTP.
    pub(crate) fn c_str(&self) -> &CStr {
        CStr::from_bytes_until_nul(&self.bytes).expect("a NUL is at the end")
    }

    pub(super) fn path(&self) -> &Path {
        Path::new(OsStr::from_bytes(self.c_str().to_bytes()))
    }

    pub fn as_utf8(&self) -> Option<&str> {
        std::str::from_utf8(self.bytes()).ok()
    }

    /// The text for people. Bytes that are not UTF-8 are replaced.
    pub fn to_str(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(self.bytes())
    }
}

impl Default for Text {
    fn default() -> Self {
        Text::new(&[])
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Text::new(s.as_bytes())
    }
}

impl From<String> for Text {
    fn from(s: String) -> Self {
        s.as_str().into()
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.bytes() == other.bytes()
    }
}

impl Eq for Text {}

impl PartialOrd for Text {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Text {
    fn cmp(&self, other: &Self) -> Ordering {
        self.bytes().cmp(other.bytes())
    }
}

impl Display for Text {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.to_str().fmt(f)
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_str(), f)
    }
}

impl Value {
    /// The text of the value in `f"{value}"` and in `Console.print(value)`.
    pub(super) fn text(&self) -> Text {
        match self {
            Value::Str(text) => text.clone(),
            other => other.display().into(),
        }
    }
}

/// The bytes of a file, or nothing if it cannot be read.
pub(super) fn read_file(path: &Path) -> Option<Text> {
    std::fs::read(path).ok().map(|bytes| Text::new(&bytes))
}

/// `bytes[start..end]`, as far as `bytes` has it.
pub(super) fn part_of(bytes: &[u8], start: u64, end: u64) -> &[u8] {
    let end = bytes.len().min(end as usize);
    &bytes[end.min(start as usize)..end]
}

pub(super) fn arg_text(args: &[Value], nth: usize) -> Text {
    match args.get(nth) {
        Some(Value::Str(text)) => text.clone(),
        _ => Text::default(),
    }
}

impl VirtualWorld {
    /// Runs `f`, which copies what it needs out of the memory that the runtime gives it.
    fn in_own_arena<R>(&mut self, f: impl FnOnce() -> R) -> R {
        // Native code uses the arena of the program, too, and counts these bytes when it ends.
        if tasks::in_arena() {
            return f();
        }
        unsafe { axiom_arena_enter() };
        let result = f();
        self.exit_own_arena(|| unsafe { axiom_arena_exit() });
        result
    }

    /// The string that `f`, a function of the C runtime, returns.
    fn new_str(&mut self, f: impl Fn() -> *const c_char) -> Result<Value, RuntimeFault> {
        let text = self.in_own_arena(|| {
            let text = memory::checked(f)?;
            // SAFETY: `f` returned a string, and the arena that has it did not end yet.
            Ok::<_, RuntimeFault>(unsafe { Text::copy_of(text) })
        })?;
        self.spend(text.bytes().len() / super::outside::BYTES_OF_A_STEP)?;
        Ok(Value::Str(text))
    }

    /// `Str.method(args)`, or nothing if `Str` has no such method.
    pub(super) fn call_str(
        &mut self,
        method: &str,
        args: &[Value],
    ) -> Result<Option<Value>, RuntimeFault> {
        let texts: [Text; 4] = std::array::from_fn(|nth| arg_text(args, nth));
        let wrong = match demand(method) {
            Some(Demand::Pattern(nth)) if texts[nth].bytes().is_empty() => {
                "a text that is not empty"
            }
            Some(Demand::Byte(nth)) if arg_u64(args, nth) > 255 => "a byte",
            _ => "",
        };
        if !wrong.is_empty() {
            let message = format!("`{method}` needs {wrong}");
            return Err(RuntimeFault::AssertionFailed(message));
        }
        // SAFETY: the memory of the texts is free only after the runtime forgot them.
        unsafe { ax_str_len_remember(texts[0].as_ptr(), texts[0].bytes().len()) };
        let value = self.call_str_with(method, args, &texts);
        unsafe { ax_str_len_forget_all() };
        value
    }

    /// An operation of `TEXT`.
    pub(super) fn call_text(
        &mut self,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeFault> {
        let text = arg_text(args, 0);
        let bytes = text.bytes();
        let range = |nth| bytes.get(arg_u64(args, nth) as usize..arg_u64(args, nth + 1) as usize);
        let byte = |at: u64| bytes.get(at as usize).map(|&byte| Value::U64(byte.into()));
        match method {
            "byte_at" => {
                let (at, len) = (arg_u64(args, 1), bytes.len());
                byte(at).ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("str index {at} out of bounds (len={len})"))
                })
            }
            "byte_at_or" => {
                Ok(byte(arg_u64(args, 1)).unwrap_or_else(|| Value::U64(arg_u64(args, 2))))
            }
            "slice_eq" => Ok(Value::Bool(range(1) == Some(arg_text(args, 3).bytes()))),
            "slices_eq" => Ok(Value::Bool(range(1).is_some() && range(1) == range(3))),
            _ => unreachable!("the checker knows the operations"),
        }
    }

    fn call_str_with(
        &mut self,
        method: &str,
        args: &[Value],
        texts: &[Text; 4],
    ) -> Result<Option<Value>, RuntimeFault> {
        let [a, b, c, d] = texts.each_ref().map(Text::as_ptr);
        let n = |nth| arg_u64(args, nth);
        // SAFETY: every pointer is a string of `texts` or of the list that `join` gets.
        let value = unsafe {
            match method {
                "len" => Value::U64(axiom_str_len(a)),
                "byte_at" => Value::U64(axiom_str_byte_at(a, n(1))),
                "eq" => Value::Bool(axiom_str_eq(a, b) != 0),
                "contains" => Value::Bool(axiom_str_contains(a, b) != 0),
                "starts_with" => Value::Bool(axiom_str_starts_with(a, b) != 0),
                "ends_with" => Value::Bool(axiom_str_ends_with(a, b) != 0),
                "eq_slice" => Value::Bool(axiom_str_eq_slice(a, n(1), n(2), d) != 0),
                "slice_eq" => Value::Bool(axiom_str_slice_eq(a, n(1), n(2), n(3), n(4)) != 0),
                "to_u64" => Value::U64(axiom_str_to_u64(a)),
                "find_byte" => Value::I64(axiom_str_find_byte(a, n(1), n(2))),
                "count_byte" => Value::U64(axiom_str_count_byte(a, n(1))),
                "parse_u64_at" => Value::U64(axiom_str_parse_u64_at(a, n(1))),
                "concat" => self.new_str(|| axiom_str_concat(a, b))?,
                "slice" => {
                    let (start, end) = (n(1), n(2));
                    self.new_str(|| axiom_str_slice(a, start, end))?
                }
                "trim" => self.new_str(|| axiom_str_trim(a))?,
                "replace" => self.new_str(|| axiom_str_replace(a, b, c))?,
                "to_lower" => self.new_str(|| axiom_str_to_lower(a))?,
                "to_upper" => self.new_str(|| axiom_str_to_upper(a))?,
                "join" => {
                    let parts = match args.first() {
                        Some(Value::VecHandle(id)) => self.vecs[*id].iter().collect(),
                        _ => Vec::new(),
                    };
                    let parts: Vec<_> = (0..parts.len()).map(|n| arg_text(&parts, n)).collect();
                    let mut words = parts.iter().map(|part| part.as_ptr() as u64).collect();
                    let mut list = AxVec::over(&mut words);
                    let list = std::ptr::from_mut(&mut list).cast();
                    self.new_str(|| axiom_str_join(list, b))?
                }
                "split" => {
                    let parts = self.in_own_arena(|| {
                        let parts = memory::checked(|| axiom_str_split(a, b))?;
                        let part = |n| Text::copy_of(axiom_vec_get(parts, n) as *const c_char);
                        let parts = (0..axiom_vec_len(parts)).map(part).map(Value::Str);
                        Ok::<_, RuntimeFault>(parts.collect::<Vec<_>>())
                    })?;
                    let parts = Vector::holding(Elem::Str, &parts)?;
                    self.new_vec(parts)
                }
                _ => return Ok(None),
            }
        };
        Ok(Some(value))
    }
}
