//! Advice for names that a program brings from another language.

const TEXT_OF: &str = "write the text of a value as `f\"{x}\"`";
const PRINT: &str = "print a line with `Console.print(f\"{x}\")`, whose effect is `Console`";
const IO_READS: &str =
    "the effect `Io` covers `Io.arg(i)`, `Io.env(name)` and `Io.read_file(path)`";
pub(crate) const JOIN_TEXTS: &str =
    "join texts with `f\"{a}{b}\"`, and build a long one with `StrBuf`";

/// How to write the call of `method`, which the type or module `owner` does not have.
pub(crate) fn method(owner: &str, method: &str) -> Option<&'static str> {
    let owner = owner.split('<').next().unwrap_or(owner);
    Some(match (owner, method) {
        ("Map", "insert" | "put" | "add") => "write an entry with `m[key] = value;`",
        ("Map", "contains_key" | "contains" | "has_key" | "exists") => "use `m.has(key)`",
        ("Map", "iter" | "items" | "entries") => {
            "go through the entries with `for (key, value) in m { .. }`"
        }
        ("Vec", "iter" | "into_iter" | "iter_mut") => {
            "go through the elements with `for x in v { .. }`, or call `v.map(..)` directly"
        }
        ("Vec", "append" | "add" | "push_back") => "add one element with `v.push(x)`",
        ("Vec", "insert" | "put") => {
            "write an element with `v[i] = x;`, or add one with `v.push(x)`"
        }
        ("str", "trim" | "strip") => "use `s.trim_ascii()`",
        ("str", "lines") => "use `s.split(\"\\n\")`, whose last element can be empty",
        ("str", "chars" | "bytes" | "as_bytes" | "char_at" | "charAt") => {
            "read the byte at `i < s.len()` with `s.byte_at(i)`"
        }
        ("str", "substring" | "substr") => "use `s.slice(start, end)`",
        ("str", "parse" | "to_u64" | "to_int") => {
            "use `s.parse_u64()`, which gives an `Option<u64>`"
        }
        ("str", "find" | "index_of") => "look for a byte with `s.find_byte(byte, start)`",
        ("str", "to_lowercase" | "lower") => "use `s.to_ascii_lowercase()`",
        ("str", "to_uppercase" | "upper") => "use `s.to_ascii_uppercase()`",
        ("str", "to_string" | "to_str" | "as_str" | "to_owned" | "clone") => {
            "a `str` needs no conversion and no copy"
        }
        ("str", "push_str" | "push" | "concat" | "append") => JOIN_TEXTS,
        ("StrBuf", "push" | "append" | "add" | "write") => {
            "use `b.push_str(s)`, `b.push_u64(n)` or `b.push_byte(n)`"
        }
        ("StrBuf", "push_char") => "add the byte of a character with `b.push_byte(n)`",
        ("StrBuf", "to_string" | "to_str" | "finish" | "build") => "use `b.as_str()`",
        ("str" | "Vec" | "Map" | "StrBuf", "length" | "size" | "count") => "use `len()`",
        ("str" | "Vec" | "Map" | "StrBuf", "is_empty") => "compare `len()` with 0",
        ("u64" | "i64" | "f64" | "bool", "to_string" | "to_str") => TEXT_OF,
        ("Console" | "Io", "println" | "print" | "print_line" | "log" | "write" | "write_line") => {
            PRINT
        }
        ("Io", "args") => "read the argument `i` with `Io.arg(i)`",
        _ => return None,
    })
}

/// How to write the call of `name`, a function that the program does not declare.
pub(crate) fn function(name: &str) -> Option<&'static str> {
    Some(match name {
        "print" | "println" | "printf" | "eprintln" | "puts" | "echo" => PRINT,
        "format" | "sprintf" | "str" | "to_str" | "to_string" | "u64_to_str" => TEXT_OF,
        "len" | "size" | "length" => "use `x.len()`",
        "arg" | "args" | "env" | "read_file" => IO_READS,
        "panic" | "abort" => {
            "declare `fails { Name }` and write `fail Name;`, or show with `assert` that it cannot happen"
        }
        _ => return None,
    })
}

/// The effect that a program means by `name`, which is not an effect.
pub(crate) fn effect(name: &str) -> Option<&'static str> {
    Some(match name {
        "Env" | "Args" | "Process" | "FileSystem" | "File" | "IO" => IO_READS,
        "Print" | "Stdout" | "Output" => "the effect of `Console.print` is `Console`",
        _ => return None,
    })
}
