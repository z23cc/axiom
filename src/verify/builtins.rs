//! Language operations implemented directly by the engines. Linked libraries use their own declarations.
use super::check::{parse_channel_elem_ty, parse_map_kv_tys};
use super::expr_ty::{map_elem_vec_ty, vec_elem_ty, word_vec_elem};
use crate::ast::{Item, Module, OPTION_READS, TypeExpr};
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

/// Internal receiver and effect placeholder. No source identifier can spell it.
pub const TABLE: &str = "<table>";

/// The module of the text methods that have no function in `Str`. `opt::shorthand` writes a call
/// of them as `$str.byte_at(text, index)`, which no source can.
pub const TEXT: &str = "$str";

/// Whether the functions of the module `owner` are operations on texts.
pub(crate) fn is_text_module(owner: &str) -> bool {
    matches!(owner, "Str" | TEXT)
}

pub struct Op {
    pub module: bool,
    pub owner: &'static str,
    pub name: &'static str,
    pub params: &'static [&'static str],
    pub ret: &'static str,
    pub effect: &'static str,
    pub mutates: bool,
    pub doc: &'static str,
}

impl Op {
    pub(crate) fn display_owner(&self) -> &'static str {
        match self.owner {
            TABLE => "Table",
            TEXT => "str",
            owner => owner,
        }
    }

    /// What a call in a source returns. `get` and `pop` are also operations of the compiler, which
    /// give the element itself: see `OPTION_READS`.
    pub(crate) fn source_result(&self, receiver: &str) -> TypeExpr {
        let result = self.result(receiver);
        let gives_option = !self.module
            && self.owner != "Tensor"
            && OPTION_READS.iter().any(|read| read.plain == self.name);
        if gives_option {
            TypeExpr::Named(format!("Option<{}>", result.display()))
        } else {
            result
        }
    }

    pub fn result(&self, receiver: &str) -> TypeExpr {
        if self.module && receiver.contains('<') {
            return match receiver {
                "Vec<u64>" | "Channel<u64>" | "Map<u64,u64>" => TypeExpr::Named(self.owner.into()),
                _ => TypeExpr::Named(receiver.into()),
            };
        }
        match self.ret {
            "Vec<T>" => TypeExpr::Named(receiver.into()),
            "Key<Row>" => TypeExpr::Key(receiver.into()),
            "T" => vec_elem_ty(receiver)
                .or_else(|| parse_channel_elem_ty(receiver))
                .unwrap_or(TypeExpr::Unit),
            "V" | "Vec<K>" | "Vec<V>" => {
                let Some((k, v)) = parse_map_kv_tys(receiver) else {
                    return TypeExpr::Unit;
                };
                match self.ret {
                    "Vec<K>" => map_elem_vec_ty(&k),
                    "Vec<V>" => map_elem_vec_ty(&v),
                    _ => v,
                }
            }
            other => TypeExpr::parse(other),
        }
    }

    /// Whether an element of the receiver can end. An operation that only adds elements keeps the
    /// others, and a callback can do anything.
    fn can_end_element(&self) -> bool {
        self.mutates && !matches!(self.name, "push" | "reserve") || self.params.contains(&"Fn")
    }

    /// The type of the argument `nth`, if it is the same for each receiver.
    pub(crate) fn param_ty(&self, nth: usize) -> Option<TypeExpr> {
        let name = self.params.get(nth)?.trim_end_matches('?');
        let depends = matches!(name, "K" | "V" | "T" | "A" | "Fn" | "Column" | "GpuFn");
        (!depends && !name.ends_with("...")).then(|| TypeExpr::parse(name))
    }

    pub(crate) fn accepts(&self, count: usize, columns: usize) -> bool {
        match self.params.last() {
            Some(&"...") => count >= self.params.len() - 1,
            Some(&"Row...") => count == columns,
            Some(last) if last.ends_with('?') => {
                count == self.params.len() || count + 1 == self.params.len()
            }
            _ => count == self.params.len(),
        }
    }
}

fn family(owner: &str, module: bool) -> &str {
    if !module && owner == "StrMap" {
        return "Map";
    }
    if owner.ends_with('>')
        && let Some((base, _)) = owner.split_once('<')
    {
        match base {
            "Vec" if module || word_vec_elem(owner).is_some() => return "Vec",
            "Vec" if !matches!(owner, "Vec<u8>" | "Vec<f32>" | "Vec<f64>" | "Vec<str>") => {
                return "Vec<T>";
            }
            "Map" | "Channel" => return base,
            _ => {}
        }
    }
    owner
}

/// The operations by kind, receiver and name. The typer needs one for each call of a method, so it
/// must not go through all of them.
static BY_NAME: LazyLock<HashMap<(bool, &str, &str), &Op>> = LazyLock::new(|| {
    let key = |op: &'static Op| ((op.module, op.owner, op.name), op);
    OPS.iter().map(key).collect()
});

/// Whether a program can call `op`, an operation of `family`, on `owner`.
fn is_offered(op: &Op, owner: &str, family: &str) -> bool {
    if op.module && op.owner == "Vec" && op.name == "zeroed" {
        return matches!(owner, "Vec" | "Vec<u64>" | "Vec<u8>");
    }
    if !op.module && family == "Vec" && op.name == "wrapping_sum" {
        return word_vec_elem(owner).is_some_and(|ty| ty.is_numeric());
    }
    let of_the_library = op.name.starts_with("__") && !op.module;
    !of_the_library && (!op.module || owner == family || op.ret == family)
}

pub fn methods(owner: &str, module: bool) -> impl Iterator<Item = &'static Op> + '_ {
    let family = family(owner, module);
    OPS.iter().filter(move |op| {
        op.module == module
            && op.owner == family
            && !op.name.starts_with("__")
            && is_offered(op, owner, family)
    })
}

pub fn lookup(owner: &str, name: &str, module: bool) -> Option<&'static Op> {
    let family = family(owner, module);
    let op = BY_NAME.get(&(module, family, name)).copied();
    op.filter(|op| is_offered(op, owner, family))
}

/// Whether `method` of an element, whose type is not known, can change it. An element has no methods
/// of the program with `mut self`.
pub(crate) fn can_change_element(method: &str) -> bool {
    let mut known = OPS.iter().filter(|op| !op.module && op.name == method);
    let first = known.next();
    first.is_none_or(|op| op.mutates || known.any(|op| op.mutates))
}

/// Whether `method` is known to keep every element of a container of the type `owner`. The passes
/// also call vector operations that a program cannot call on each type of vector.
pub(crate) fn keeps_elements(owner: &str, method: &str) -> bool {
    let method = method.strip_suffix("_unchecked").unwrap_or(method);
    let of_vectors = || vec_elem_ty(owner).and_then(|_| lookup("Vec", method, false));
    let op = lookup(owner, method, false).or_else(of_vectors);
    op.is_some_and(|op| !op.can_end_element())
}

pub fn is_module(owner: &str) -> bool {
    methods(owner, true).next().is_some()
}

/// The effects that the language defines.
pub(crate) fn builtin_effects() -> BTreeSet<&'static str> {
    let of_ops = OPS.iter().map(|op| op.effect);
    of_ops
        .filter(|effect| !matches!(*effect, "" | TABLE))
        .chain(["Ffi"])
        .collect()
}

pub(crate) fn all_effects(m: &Module) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = builtin_effects().into_iter().map(String::from).collect();
    names.extend(m.items.iter().filter_map(|item| match item {
        Item::Table(t) => Some(t.name.clone()),
        Item::Effect(e) => Some(e.name.clone()),
        _ => None,
    }));
    names
}

macro_rules! op {
    ($kind:ident $owner:expr_2021, $name:literal, $params:expr_2021, $ret:literal, $effect:expr_2021, $mutates:literal, $doc:literal) => {
        Op {
            module: op!($kind),
            owner: $owner,
            name: $name,
            params: &$params,
            ret: $ret,
            effect: $effect,
            mutates: $mutates,
            doc: $doc,
        }
    };
    (module) => {
        true
    };
    (instance) => {
        false
    };
}

// Receiver, operation, parameter types (? optional, ... variadic), result, effect, mutation, documentation.
#[rustfmt::skip]
pub const OPS: &[Op] = &[
    op!(module "Arena", "freed_bytes", [], "u64", "Mem", false, "Return the number of bytes released by arenas."),
    op!(module "AuditLog", "record", ["..."], "u64", "AuditLog", false, "Record an audit entry and return its sequence number."),
    op!(module "Channel", "new", [], "Channel", "Task", false, "Create a channel. It grows as it needs."),
    op!(module "Clock", "unix_seconds", [], "u64", "Clock", false, "Read the seconds since 1970-01-01 in UTC."),
    op!(module "Clock", "monotonic_us", [], "u64", "Clock", false, "Read microseconds since an unspecified start. They never go back."),
    op!(module "Console", "print", ["..."], "unit", "Console", false, "Print a line of space-separated values."),
    op!(module "Fs", "read_text", ["str"], "Option<Tainted<str>>", "Fs", false, "Read a text file as untrusted input, or return `None` if it cannot be read."),
    op!(module "Fs", "__read_text", ["str"], "Vec<str>", "Fs", false, "The text of a file, if it can be read, for `__axiom_fs_read_text`."),
    op!(module "Fs", "write_text", ["str", "str"], "bool", "Fs", false, "Write text to a file and report success."),
    op!(module "Gpu", "matmul_f32", ["u64"], "f64", "Gpu", false, "Return the checksum of a square FP32 matrix product."),
    op!(module "Gpu", "matmul_f16", ["u64"], "f64", "Gpu", false, "Return the checksum of a square FP16 matrix product."),
    op!(module "Gpu", "matmul_f16_relu", ["u64"], "f64", "Gpu", false, "Return the checksum of FP16 matrix multiplication with ReLU."),
    op!(module "Gpu", "matmul_f16_gelu", ["u64"], "f64", "Gpu", false, "Return the checksum of FP16 matrix multiplication with GELU."),
    op!(module "Gpu", "rmsnorm", ["u64"], "f64", "Gpu", false, "Return the checksum of an RMS normalization pass."),
    op!(module "Gpu", "mlp_f16", ["u64"], "f64", "Gpu", false, "Return the checksum of an FP16 feed-forward pass."),
    op!(module "Gpu", "softmax", ["u64"], "f64", "Gpu", false, "Return the sum of softmax probabilities."),
    op!(module "Gpu", "flash_attention_f16", ["u64"], "f64", "Gpu", false, "Return the checksum of an FP16 flash attention pass."),
    op!(module "Gpu", "transformer_block_f16", ["u64"], "f64", "Gpu", false, "Return the checksum of an FP16 transformer block."),
    op!(module "Gpu", "gemv_q4_f16", ["u64", "u64"], "f64", "Gpu", false, "Return the checksum of a Q4 matrix times an FP16 vector."),
    op!(module "I64", "from_bits", ["u64"], "i64", "", false, "Reinterpret unsigned bits as a signed integer."),
    op!(module "Io", "argc", [], "u64", "Io", false, "Count command-line arguments."),
    op!(module "Io", "arg", ["u64"], "Option<str>", "Io", false, "Read a command-line argument by index, or return `None` if there are not that many."),
    op!(module "Io", "__arg", ["u64"], "Vec<str>", "Io", false, "An argument, if there are that many, for `__axiom_io_arg`."),
    op!(module "Io", "env", ["str"], "Option<str>", "Io", false, "Read an environment variable by name, or return `None` if it is not set."),
    op!(module "Io", "__env", ["str"], "Vec<str>", "Io", false, "The value of a variable, if it is set, for `__axiom_io_env`."),
    op!(module "Io", "exit", ["u64"], "unit", "Io", false, "Request process exit with a status code."),
    op!(module "Io", "read_file", ["str"], "Option<str>", "Io", false, "Read a file into a string, or return `None` if it cannot be read."),
    op!(module "Io", "__read_file", ["str"], "Vec<str>", "Io", false, "The text of a file, if it can be read, for `__axiom_io_read_file`."),
    op!(module "Io", "read_sibling", ["str", "str", "u64", "u64"], "str", "Io", false, "Read a sibling .ax file named by a source offset and length."),
    op!(module "Io", "check_z3_buf", [], "u64", "Io", false, "Check the output buffer with Z3. Return 0 for unsat, 1 for sat or 2 for unknown."),
    op!(module "Map", "new", [], "Map", "", false, "Create an empty map with integer keys."),
    op!(module "Map", "with_capacity", ["u64"], "Map", "", false, "Create an integer-keyed map with room for the given number of entries."),
    op!(module "Map", "new_str", [], "Map<str,u64>", "", false, "Create an empty map from strings to unsigned integers."),
    op!(module "Map", "with_capacity_str", ["u64"], "Map<str,u64>", "", false, "Create a string-keyed map with room for the given number of entries."),
    op!(module "Mem", "live_allocs", [], "u64", "Mem", false, "Count live allocations."),
    op!(module "Mem", "freed_allocs", [], "u64", "Mem", false, "Count released allocations."),
    op!(module "Net", "node_id", [], "u64", "Net", false, "Return the current simulated node ID."),
    op!(module "Net", "send", ["u64", "u64", "u64", "u64?"], "unit", "Net", false, "Send a simulated message with destination, kind, payload and optional ID."),
    op!(module "Net", "http_serve", ["u64", "str"], "u64", "Net", false, "Serve a fixed HTTP response body and return the bound port."),
    op!(module "Net", "http_get", ["str", "u64", "str"], "Tainted<str>", "Net", false, "Send an HTTP GET to a host, port and path."),
    op!(module "Net", "http_post", ["str", "u64", "str", "str"], "Tainted<str>", "Net", false, "Send an HTTP POST with a body to a host, port and path."),
    op!(module "Out", "reset", [], "unit", "Out", false, "Clear the output buffer."),
    op!(module "Out", "str", ["str"], "unit", "Out", false, "Append a string to the output buffer."),
    op!(module "Out", "u64", ["u64"], "unit", "Out", false, "Append an unsigned integer in decimal."),
    op!(module "Out", "byte", ["u64"], "unit", "Out", false, "Append a byte to the output buffer."),
    op!(module "Out", "snapshot", [], "str", "Out", false, "Copy the output buffer into a string."),
    op!(module "Out", "sign_macho", ["u64"], "unit", "Out", false, "Sign the buffered Mach-O image up to the given code limit."),
    op!(module "Out", "append_cert", ["str", "u64"], "unit", "Out", false, "Append a certificate for the target and proof status."),
    op!(module "Out", "slice", ["str", "u64", "u64"], "unit", "Out", false, "Append a string slice by byte offset and length."),
    op!(module "Out", "len", [], "u64", "Out", false, "Return the output buffer length in bytes."),
    op!(module "Out", "write_file", ["str"], "bool", "Out", false, "Write the output buffer to a file and report success."),
    op!(module "Out", "write_exec_file", ["str"], "bool", "Out", false, "Write the output buffer as an executable and report success."),
    op!(module "Rand", "next_u64", [], "u64", "Rand", false, "Draw an unsigned 64-bit integer."),
    op!(module "Rand", "range", ["u64", "u64"], "u64", "Rand", false, "Draw an integer from a half-open range."),
    op!(module "Range", "new", ["u64", "u64"], "Vec", "", false, "Create a half-open integer range for a pipeline."),
    op!(module "Str", "len", ["str"], "u64", "", false, "Return the string length in bytes."),
    op!(module "Str", "eq", ["str", "str"], "bool", "", false, "Test two strings for equality."),
    op!(module "Str", "contains", ["str", "str"], "bool", "", false, "Test whether a string contains a substring."),
    op!(module "Str", "concat", ["str", "str"], "str", "", false, "Concatenate two strings."),
    op!(module "Str", "to_u64", ["str"], "u64", "", false, "Parse an unsigned integer from a string."),
    op!(module "Str", "slice", ["str", "u64", "u64"], "str", "", false, "Extract text between a start byte offset and an exclusive end offset, which can cut a character in two."),
    op!(module "Str", "trim", ["str"], "str", "", false, "Remove leading and trailing whitespace."),
    op!(module "Str", "starts_with", ["str", "str"], "bool", "", false, "Test whether a string starts with a prefix."),
    op!(module "Str", "ends_with", ["str", "str"], "bool", "", false, "Test whether a string ends with a suffix."),
    op!(module "Str", "replace", ["str", "str", "str"], "str", "", false, "Replace occurrences of a substring, which is not empty."),
    op!(module "Str", "split", ["str", "str"], "Vec<str>", "", false, "Split a string at each occurrence of a delimiter, which is not empty."),
    op!(module "Str", "join", ["Vec<str>", "str"], "str", "", false, "Join strings with a separator."),
    op!(module "Str", "to_lower", ["str"], "str", "", false, "Convert ASCII letters to lowercase."),
    op!(module "Str", "to_upper", ["str"], "str", "", false, "Convert ASCII letters to uppercase."),
    op!(module "Str", "byte_at", ["str", "u64"], "u64", "", false, "Read a byte at an offset."),
    op!(module "Str", "find_byte", ["str", "u64", "u64"], "i64", "", false, "Find a byte of 0 to 255 from a starting offset or return -1."),
    op!(module "Str", "count_byte", ["str", "u64"], "u64", "", false, "Count occurrences of a byte."),
    op!(module "Str", "parse_u64_at", ["str", "u64"], "u64", "", false, "Parse decimal digits at a byte offset."),
    op!(module "Str", "eq_slice", ["str", "u64", "u64", "str"], "bool", "", false, "Compare a slice specified by offset and length with a string."),
    op!(module "Str", "slice_eq", ["str", "u64", "u64", "u64", "u64"], "bool", "", false, "Compare two slices of one string by offset and length."),
    op!(module TEXT, "byte_at", ["str", "u64"], "u64", "", false, "Read the byte at an offset, which must be before the end."),
    op!(module TEXT, "byte_at_or", ["str", "u64", "u64"], "u64", "", false, "Read the byte at an offset, or return the supplied default behind the end."),
    op!(module TEXT, "slice_eq", ["str", "u64", "u64", "str"], "bool", "", false, "Compare the bytes from the start offset up to the exclusive end with a text, without a copy."),
    op!(module TEXT, "slices_eq", ["str", "u64", "u64", "u64", "u64"], "bool", "", false, "Compare two byte ranges, each a start offset and an exclusive end."),
    op!(module "StrBuf", "new", [],"StrBuf", "", false, "Create an empty string buffer."),
    op!(module "StrBuf", "with_capacity", ["u64"], "StrBuf", "", false, "Create a string buffer with the given byte capacity."),
    op!(module "StrMap", "new", [], "Map<str,u64>", "", false, "Create an empty map from strings to unsigned integers."),
    op!(module "StrMap", "with_capacity", ["u64"], "Map<str,u64>", "", false, "Create a string-keyed map with room for the given number of entries."),
    op!(module "Task", "join_all", [], "unit", "Task", false, "Wait for all spawned tasks to finish."),
    op!(module "Tensor", "zeros", ["u64", "u64"], "Tensor", "", false, "Create a zero tensor with the given rows and columns."),
    op!(module "Tensor", "fill", ["u64", "u64", "f64"], "Tensor", "", false, "Fill a tensor of the given shape with a constant."),
    op!(module "Tensor", "arange", ["u64", "u64"], "Tensor", "", false, "Fill a tensor of the given shape with consecutive values from zero."),
    op!(module "Tensor", "load_gguf", ["str"], "Tensor", "Fs", false, "Load a tensor from a GGUF file."),
    op!(module "Clock", "monotonic_ms", [], "u64", "Clock", false, "Read milliseconds since an unspecified start. They never go back."),
    op!(module "Clock", "monotonic_ns", [], "u64", "Clock", false, "Read nanoseconds since an unspecified start. They never go back."),
    op!(module "U64", "from_bits", ["i64"], "u64", "", false, "Reinterpret signed bits as an unsigned integer."),
    op!(module "Vec", "new", [], "Vec", "", false, "Create an empty vector of unsigned integers."),
    op!(module "Vec", "zeroed", ["u64"], "Vec", "", false, "Create a Vec with the given length and all elements set to zero."),
    op!(module "Vec", "with_capacity", ["u64"], "Vec", "", false, "Create an unsigned integer vector with the given capacity."),
    op!(module "Vec", "new_f64", [], "Vec<f64>", "", false, "Create an empty vector of double-precision values."),
    op!(module "Vec", "with_capacity_f64", ["u64"], "Vec<f64>", "", false, "Create a double-precision vector with the given capacity."),
    op!(module "Vec", "new_str", [], "Vec<str>", "", false, "Create an empty vector of strings."),
    op!(module "Vec", "with_capacity_str", ["u64"], "Vec<str>", "", false, "Create a string vector with the given capacity."),
    op!(module "Vec", "new_u8", [], "Vec<u8>", "", false, "Create an empty byte vector."),
    op!(module "Vec", "zeroed_u8", ["u64"], "Vec<u8>", "", false, "Create a Vec<u8> with the given length and all elements set to zero."),
    op!(module "Vec", "with_capacity_u8", ["u64"], "Vec<u8>", "", false, "Create a byte vector with the given capacity."),
    op!(module "Vec", "new_f32", [], "Vec<f32>", "", false, "Create an empty vector of single-precision values."),
    op!(module "Vec", "with_capacity_f32", ["u64"], "Vec<f32>", "", false, "Create a single-precision vector with the given capacity."),
    op!(instance "Vec", "push", ["T"], "unit", "", true, "Append one element."),
    op!(instance "Vec", "get", ["u64"], "T", "", false, "Return the element at an index, or `None` after the end."),
    op!(instance "Vec", "set", ["u64", "T"], "unit", "", true, "Replace the element at an index."),
    op!(instance "Vec", "len", [], "u64", "", false, "Return the number of elements."),
    op!(instance "Vec", "reserve", ["u64"], "unit", "", true, "Reserve storage for elements."),
    op!(instance "Vec", "pop", [], "T", "", true, "Remove the last element and return it, or `None` if there is none."),
    op!(instance "Vec", "sort", [], "unit", "", true, "Sort the elements in ascending order."),
    op!(instance "Vec", "reverse", [], "unit", "", true, "Reverse the elements in place."),
    op!(instance "Vec", "clear", [], "unit", "", true, "Remove all elements."),
    op!(instance "Vec", "contains", ["T"], "bool", "", false, "Check whether the vector contains the given value."),
    op!(instance "Vec", "slice", ["u64", "u64"], "Vec<T>", "", false, "Copy elements from the start index up to the exclusive end."),
    op!(instance "Vec", "wrapping_sum", [], "T", "", false, "Sum the elements modulo 2^64."),
    op!(instance "Vec", "byte_size", [], "u64", "", false, "Return the byte size of the stored elements."),
    op!(instance "Vec", "map", ["Fn"], "Vec<U>", "", false, "Apply a function to each element and collect the results."),
    op!(instance "Vec", "filter", ["Fn"], "Vec<T>", "", false, "Keep the elements that satisfy a predicate."),
    op!(instance "Vec", "fold", ["A", "Fn"], "A", "", false, "Combine the elements with an initial accumulator."),
    op!(instance "Vec", "count", [], "u64", "", false, "Count the elements in the sequence."),
    op!(instance "Vec", "collect", [], "Vec<T>", "", false, "Collect the sequence into a new vector."),
    op!(instance "Vec", "any", ["Fn"], "bool", "", false, "Check whether any element satisfies a predicate."),
    op!(instance "Vec", "all", ["Fn"], "bool", "", false, "Check whether every element satisfies a predicate."),
    op!(instance "Vec", "find", ["Fn"], "T", "", false, "Return the first element that satisfies a predicate, or `None` if none does."),
    op!(instance "Vec<f32>", "push", ["f64"], "unit", "", true, "Append one element."),
    op!(instance "Vec<f32>", "get", ["u64"], "f64", "", false, "Return the element at an index, or `None` after the end."),
    op!(instance "Vec<f32>", "set", ["u64", "f64"], "unit", "", true, "Replace the element at an index."),
    op!(instance "Vec<f32>", "len", [], "u64", "", false, "Return the number of elements."),
    op!(instance "Vec<f32>", "reserve", ["u64"], "unit", "", true, "Reserve storage for elements."),
    op!(instance "Vec<f32>", "pop", [], "f64", "", true, "Remove the last element and return it, or `None` if there is none."),
    op!(instance "Vec<f32>", "find", ["Fn"], "f64", "", false, "Return the first element that satisfies a predicate, or `None` if none does."),
    op!(instance "Vec<f32>", "sum", [], "f64", "", false, "Return the sum of all elements."),
    op!(instance "Vec<f32>", "byte_size", [], "u64", "", false, "Return the byte size of the stored elements."),
    op!(instance "Vec<u8>", "push", ["u64"], "unit", "", true, "Append one element."),
    op!(instance "Vec<u8>", "get", ["u64"], "u64", "", false, "Return the element at an index, or `None` after the end."),
    op!(instance "Vec<u8>", "set", ["u64", "u64"], "unit", "", true, "Replace the element at an index."),
    op!(instance "Vec<u8>", "len", [], "u64", "", false, "Return the number of elements."),
    op!(instance "Vec<u8>", "reserve", ["u64"], "unit", "", true, "Reserve storage for elements."),
    op!(instance "Vec<u8>", "pop", [], "u64", "", true, "Remove the last element and return it, or `None` if there is none."),
    op!(instance "Vec<u8>", "find", ["Fn"], "u64", "", false, "Return the first element that satisfies a predicate, or `None` if none does."),
    op!(instance "Vec<u8>", "wrapping_sum", [], "u64", "", false, "Sum the elements modulo 2^64."),
    op!(instance "Vec<u8>", "byte_size", [], "u64", "", false, "Return the byte size of the stored elements."),
    op!(instance "Vec<u8>", "__freeze_utf8", [], "str", "", true, "Consume validated UTF-8 bytes as a string for std_bytes."),
    op!(instance "Vec<u8>", "__copy_utf8", [], "str", "", false, "Copy validated UTF-8 bytes into a string for std_bytes."),
    op!(instance "Vec<str>", "push", ["str"], "unit", "", true, "Append one element."),
    op!(instance "Vec<str>", "get", ["u64"], "str", "", false, "Return the element at an index, or `None` after the end."),
    op!(instance "Vec<str>", "set", ["u64", "str"], "unit", "", true, "Replace the element at an index."),
    op!(instance "Vec<str>", "len", [], "u64", "", false, "Return the number of elements."),
    op!(instance "Vec<str>", "reserve", ["u64"], "unit", "", true, "Reserve storage for elements."),
    op!(instance "Vec<str>", "pop", [], "str", "", true, "Remove the last element and return it, or `None` if there is none."),
    op!(instance "Vec<str>", "find", ["Fn"], "str", "", false, "Return the first element that satisfies a predicate, or `None` if none does."),
    op!(instance "Vec<str>", "sort", [], "unit", "", true, "Sort the elements in ascending order."),
    op!(instance "Vec<str>", "reverse", [], "unit", "", true, "Reverse the elements in place."),
    op!(instance "Vec<str>", "clear", [], "unit", "", true, "Remove all elements."),
    op!(instance "Vec<str>", "contains", ["str"], "bool", "", false, "Check whether the vector contains the given value."),
    op!(instance "Vec<str>", "slice", ["u64", "u64"], "Vec<str>", "", false, "Copy elements from the start index up to the exclusive end."),
    op!(instance "Vec<str>", "join", ["str"], "str", "", false, "Join the texts with a separator."),
    op!(instance "Vec<f64>", "push", ["f64"], "unit", "", true, "Append one element."),
    op!(instance "Vec<f64>", "get", ["u64"], "f64", "", false, "Return the element at an index, or `None` after the end."),
    op!(instance "Vec<f64>", "set", ["u64", "f64"], "unit", "", true, "Replace the element at an index."),
    op!(instance "Vec<f64>", "len", [], "u64", "", false, "Return the number of elements."),
    op!(instance "Vec<f64>", "reserve", ["u64"], "unit", "", true, "Reserve storage for elements."),
    op!(instance "Vec<f64>", "pop", [], "f64", "", true, "Remove the last element and return it, or `None` if there is none."),
    op!(instance "Vec<f64>", "find", ["Fn"], "f64", "", false, "Return the first element that satisfies a predicate, or `None` if none does."),
    op!(instance "Vec<f64>", "sort", [], "unit", "", true, "Sort the elements in ascending order."),
    op!(instance "Vec<f64>", "reverse", [], "unit", "", true, "Reverse the elements in place."),
    op!(instance "Vec<f64>", "clear", [], "unit", "", true, "Remove all elements."),
    op!(instance "Vec<f64>", "contains", ["f64"], "bool", "", false, "Check whether the vector contains the given value."),
    op!(instance "Vec<f64>", "slice", ["u64", "u64"], "Vec<f64>", "", false, "Copy elements from the start index up to the exclusive end."),
    op!(instance "Vec<f64>", "sum", [], "f64", "", false, "Return the sum of all elements."),
    op!(instance "Vec<f64>", "byte_size", [], "u64", "", false, "Return the byte size of the stored elements."),
    op!(instance "Vec<T>", "push", ["T"], "unit", "", true, "Append one element."),
    op!(instance "Vec<T>", "get", ["u64"], "T", "", false, "Return the element at an index, or `None` after the end."),
    op!(instance "Vec<T>", "set", ["u64", "T"], "unit", "", true, "Replace the element at an index."),
    op!(instance "Vec<T>", "len", [], "u64", "", false, "Return the number of elements."),
    op!(instance "Vec<T>", "reserve", ["u64"], "unit", "", true, "Reserve storage for elements."),
    op!(instance "Vec<T>", "pop", [], "T", "", true, "Remove the last element and return it, or `None` if there is none."),
    op!(instance "Vec<T>", "find", ["Fn"], "T", "", false, "Return the first element that satisfies a predicate, or `None` if none does."),
    op!(instance "Map", "set", ["K", "V"], "unit", "", true, "Insert a key and value or replace the existing value."),
    op!(instance "Map", "get", ["K"], "V", "", false, "Return the value for a key, or `None` if it is missing."),
    op!(instance "Map", "get_or", ["K", "V"], "V", "", false, "Return the value for a key or the supplied default."),
    op!(instance "Map", "has", ["K"], "bool", "", false, "Check whether the key is present."),
    op!(instance "Map", "remove", ["K"], "bool", "", true, "Remove a key and report whether it was present."),
    op!(instance "Map", "len", [], "u64", "", false, "Return the number of entries."),
    op!(instance "Map", "reserve", ["u64"], "unit", "", true, "Reserve storage for entries."),
    op!(instance "Map", "clear", [], "unit", "", true, "Remove all entries."),
    op!(instance "Map", "keys", [], "Vec<K>", "", false, "Collect the keys into a vector."),
    op!(instance "Map", "values", [], "Vec<V>", "", false, "Collect the values into a vector."),
    op!(instance "Channel", "send", ["T"], "unit", "Task", false, "Send a value through the channel."),
    op!(instance "Channel", "recv", [], "T", "Task", false, "Wait for and receive the next value."),
    op!(instance "Channel", "len", [], "u64", "Task", false, "Return the number of queued values."),
    op!(instance "Tensor", "rows", [], "u64", "", false, "Return the number of rows."),
    op!(instance "Tensor", "cols", [], "u64", "", false, "Return the number of columns."),
    op!(instance "Tensor", "get", ["u64", "u64"], "f64", "", false, "Read a value by row and column."),
    op!(instance "Tensor", "set", ["u64", "u64", "f64"], "unit", "", true, "Write a value by row and column."),
    op!(instance "Tensor", "sum", [], "f64", "", false, "Return the sum of all tensor elements."),
    op!(instance "Tensor", "add", ["Tensor"], "Tensor", "", false, "Add two tensors element by element."),
    op!(instance "Tensor", "matmul", ["Tensor"], "Tensor", "", false, "Compute the matrix product with another tensor."),
    op!(instance "Tensor", "gelu", [], "Tensor", "", false, "Apply the GELU activation."),
    op!(instance "Tensor", "softmax", [], "Tensor", "", false, "Apply softmax normalization."),
    op!(instance "Tensor", "rmsnorm", [], "Tensor", "", false, "Apply root mean square normalization."),
    op!(instance "Tensor", "mse_loss", ["Tensor"], "f64", "", false, "Compute mean squared error against a target."),
    op!(instance "Tensor", "backward_mse", ["Tensor"], "Tensor", "", false, "Compute the gradient of mean squared error against a target."),
    op!(instance "Tensor", "linear_backward_w", ["Tensor"], "Tensor", "", false, "Compute linear layer weight gradients from output gradients."),
    op!(instance "Tensor", "sgd_step", ["Tensor", "f64"], "unit", "", true, "Update weights using a gradient and learning rate."),
    op!(instance "Tensor", "save_gguf", ["str"], "bool", "Fs", false, "Save the tensor to a GGUF file and report success."),
    op!(instance "Tensor", "quantize_q4", [], "Tensor", "", false, "Quantize the tensor to four bits per weight."),
    op!(instance "Tensor", "matmul_q4", ["Tensor"], "Tensor", "", false, "Multiply using four-bit quantized weights."),
    op!(instance "Tensor", "transpose", [], "Tensor", "", false, "Swap the rows and columns."),
    op!(instance "Tensor", "silu", [], "Tensor", "", false, "Apply the SiLU activation."),
    op!(instance "Tensor", "rope", ["u64"], "Tensor", "", false, "Apply rotary position encoding at the given position."),
    op!(instance "Tensor", "argmax", [], "u64", "", false, "Return the index of a maximum element."),
    op!(instance "StrBuf", "push_str", ["str"], "unit", "", true, "Append a string."),
    op!(instance "StrBuf", "push_slice", ["str", "u64", "u64"], "unit", "", true, "Append a string byte range up to the exclusive end."),
    op!(instance "StrBuf", "push_byte", ["u64"], "unit", "", true, "Append a byte."),
    op!(instance "StrBuf", "push_u64", ["u64"], "unit", "", true, "Append the decimal digits of an unsigned integer."),
    op!(instance "StrBuf", "len", [], "u64", "", false, "Return the buffer length in bytes."),
    op!(instance "StrBuf", "clear", [], "unit", "", true, "Remove all text from the buffer."),
    op!(instance "StrBuf", "as_str", [], "str", "", false, "Return the buffer contents as a string."),
    op!(instance "str", "len", [], "u64", "", false, "Return the UTF-8 length in bytes."),
    op!(instance "str", "byte_at", ["u64"], "u64", "", false, "Read the byte at an offset, which must be before the end."),
    op!(instance "str", "byte_at_or", ["u64", "u64"], "u64", "", false, "Read the byte at an offset, or return the supplied default behind the end."),
    op!(instance "str", "slice", ["u64", "u64"], "str", "", false, "Copy the bytes from the start offset up to the exclusive end, as far as the text has them. It can cut a character in two."),
    op!(instance "str", "slice_eq", ["u64", "u64", "str"], "bool", "", false, "Compare the bytes from the start offset up to the exclusive end with a text, without a copy."),
    op!(instance "str", "slices_eq", ["u64", "u64", "u64", "u64"], "bool", "", false, "Compare two byte ranges, each a start offset and an exclusive end."),
    op!(instance "str", "contains", ["str"], "bool", "", false, "Test whether the text contains a substring."),
    op!(instance "str", "starts_with", ["str"], "bool", "", false, "Test whether the text starts with a prefix."),
    op!(instance "str", "ends_with", ["str"], "bool", "", false, "Test whether the text ends with a suffix."),
    op!(instance "str", "replace", ["str", "str"], "str", "", false, "Replace each occurrence of a substring, which is not empty."),
    op!(instance "str", "split", ["str"], "Vec<str>", "", false, "Split the text at each occurrence of a delimiter, which is not empty."),
    op!(instance "str", "count_byte", ["u64"], "u64", "", false, "Count the occurrences of a byte."),
    op!(instance "str", "find_byte", ["u64", "u64"], "Option<u64>", "", false, "Find the first offset of a byte of 0 to 255, from a start offset on."),
    op!(instance "str", "parse_u64", [], "Option<u64>", "", false, "Read the text as an unsigned decimal number."),
    op!(instance "str", "parse_u64_at", ["u64"], "Option<u64>", "", false, "Read the decimal digits at an offset."),
    op!(instance "str", "trim_ascii", [], "str", "", false, "Remove ASCII whitespace from both ends."),
    op!(instance "str", "to_ascii_lowercase", [], "str", "", false, "Convert ASCII letters to lowercase."),
    op!(instance "str", "to_ascii_uppercase", [], "str", "", false, "Convert ASCII letters to uppercase."),
    op!(instance TABLE, "insert", ["Row..."], "Key<Row>", TABLE, true, "Insert values in column order and return the new row key."),
    op!(instance TABLE, "len", [], "u64", TABLE, false, "Return the number of rows."),
    op!(instance TABLE, "clear", [], "unit", TABLE, true, "Remove every row."),
    op!(instance TABLE, "reserve", ["u64"], "unit", TABLE, true, "Reserve storage for rows."),
    op!(instance TABLE, "fill_seq", ["u64", "u64"], "unit", TABLE, true, "Append a given number of rows starting at a specified value."),
    op!(instance TABLE, "sum", ["Column"], "u64", TABLE, false, "Sum the values in a column."),
    op!(instance TABLE, "add_all", ["Column", "u64"], "unit", TABLE, true, "Add a value to each entry in a column."),
    op!(instance TABLE, "map_gpu", ["Column", "u64", "u64"], "unit", TABLE, true, "Multiply each column value by a factor and add an offset."),
    op!(instance TABLE, "map_reduce_sum_gpu", ["Column", "u64", "u64"], "u64", TABLE, true, "Scale and offset a column in place and return its new sum."),
    op!(instance TABLE, "gpu_apply", ["Column", "GpuFn", "Any?"], "unit", TABLE, true, "Apply a GPU function to a column with an optional argument."),
    op!(instance TABLE, "gpu_apply2", ["Column", "Column", "GpuFn", "Any?"], "unit", TABLE, true, "Apply a GPU function to two columns and update the first."),
];

/// The method of `owner` that `method` means or is a misspelling of, if there is one.
pub(crate) fn suggest(owner: &str, method: &str, module: bool) -> Vec<String> {
    fn distance(a: &str, b: &str) -> usize {
        let mut row: Vec<_> = (0..=b.len()).collect();
        for (i, x) in a.bytes().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, y) in b.bytes().enumerate() {
                let prior = row[j + 1];
                row[j + 1] = (diagonal + usize::from(x != y)).min(row[j].min(prior) + 1);
                diagonal = prior;
            }
        }
        row[b.len()]
    }
    if !module && method == "sum" && lookup(owner, "wrapping_sum", false).is_some() {
        return vec!["use `wrapping_sum()` to add modulo 2^64".into()];
    }
    if let Some(advice) = super::habits::method(owner, method) {
        return vec![advice.into()];
    }
    methods(owner, module)
        .map(|op| (distance(method, op.name), op.name))
        .min_by_key(|(distance, _)| *distance)
        .filter(|(distance, name)| distance * 2 < method.len().max(name.len()))
        .map(|(_, name)| format!("did you mean '{name}'?"))
        .into_iter()
        .collect()
}
