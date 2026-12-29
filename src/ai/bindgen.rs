//! Production Zero-Trust C Header Bindgen (`axiom bindgen` / MCP `axiom_bindgen`).
//!
//! Parses real-world C `.h` headers (SQLite, zlib, libcurl, llama.cpp, POSIX libs) into
//! compile-ready, Tier-0-verified Axiom modules:
//!   - `#define` integer constants & C `enum` values -> typed Axiom constant accessors
//!   - `typedef` aliases, opaque handles, and function-pointer callbacks -> resolved Axiom types
//!   - Compact numeric mapping (`uint8_t`->`u8`, `uint16_t`->`u16`, `uint32_t`->`u32`,
//!     `int32_t`->`i32`, `float`->`f32`, `double`->`f64`, `const char*`->`str`, `T*`->`Ptr`)
//!   - Plain C value `struct` definitions -> Axiom `struct` definitions
//!   - Auto-detected C create/destroy pairs (`*_open`/`*_close`, `*_new`/`*_free`,
//!     `*_create`/`*_destroy`, `gzopen`/`gzclose`, etc.) -> Zero-Leak `impl Drop` RAII wrappers
//!   - Optional `pkg-config` link-flag resolution (`--pkg-config <lib>`)
//!   - Every generated binding inherits Axiom's Zero-Trust FFI guarantees:
//!     `uses { Ffi }`, `Tainted<T>` returns, and `Secret<...>` non-leak enforcement!

use crate::check::check_module;
use crate::json;
use crate::parser::parse_module;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct BoundCConst {
    pub name: String,
    pub value: i128,
    pub ty: String,
}

#[derive(Debug, Clone)]
pub struct BoundCStruct {
    pub name: String,
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct BoundCFunction {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub raw_param_types: Vec<String>,
    pub ret_ty: String,
    pub raw_ret_type: String,
    pub c_signature: String,
}

#[derive(Debug, Clone)]
pub struct BoundCRaiiWrapper {
    pub struct_name: String,
    pub handle_c_type: String,
    pub ctor_fn: String,
    pub dtor_fn: String,
    pub methods: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BindgenReport {
    pub module_name: String,
    pub functions_bound: usize,
    pub constants_bound: usize,
    pub structs_bound: usize,
    pub raii_wrappers_generated: usize,
    pub link_flags: Vec<String>,
    pub tier0_verified: bool,
    pub constants: Vec<BoundCConst>,
    pub structs: Vec<BoundCStruct>,
    pub raii_wrappers: Vec<BoundCRaiiWrapper>,
    pub functions: Vec<BoundCFunction>,
    pub axiom_source: String,
}

fn strip_c_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn parse_c_int_literal(raw: &str) -> Option<i128> {
    let mut s = raw.trim();
    while s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        s = s[1..s.len() - 1].trim();
    }
    if s.is_empty() {
        return None;
    }
    let neg = s.starts_with('-');
    if neg || s.starts_with('+') {
        s = s[1..].trim();
    }
    // Strip integer suffixes (`U`, `L`, `UL`, `ULL`, `LL`)
    let s = s.trim_end_matches(['u', 'U', 'l', 'L']);
    if s.is_empty() {
        return None;
    }
    let mag = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u128::from_str_radix(hex, 16).ok()?
    } else if let Some(bin) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        u128::from_str_radix(bin, 2).ok()?
    } else {
        s.parse::<u128>().ok()?
    };
    if neg {
        let v = -(mag as i128);
        if v >= i64::MIN as i128 {
            Some(v)
        } else {
            None
        }
    } else if mag <= u64::MAX as u128 {
        Some(mag as i128)
    } else {
        None
    }
}

fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn sanitize_ident(name: &str, idx: usize) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if cleaned.is_empty()
        || !cleaned
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || matches!(
            cleaned.as_str(),
            "fn" | "let"
                | "mut"
                | "if"
                | "else"
                | "while"
                | "for"
                | "in"
                | "return"
                | "type"
                | "table"
                | "struct"
                | "enum"
                | "match"
                | "uses"
                | "fails"
                | "take"
                | "true"
                | "false"
                | "pub"
                | "priv"
                | "self"
                | "Self"
                | "impl"
                | "trait"
                | "extern"
                | "module"
                | "import"
                | "test"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "i32"
                | "i64"
                | "f32"
                | "f64"
                | "bool"
                | "str"
                | "unit"
                | "Ptr"
        )
    {
        format!("arg{}", idx)
    } else {
        cleaned
    }
}

fn to_pascal_case(raw: &str) -> String {
    let mut out = String::new();
    for seg in raw.split('_') {
        if seg.is_empty() {
            continue;
        }
        let mut chars = seg.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() {
        "CHandle".into()
    } else {
        out
    }
}

fn extract_define_constants(
    no_comments: &str,
    seen_consts: &mut BTreeSet<String>,
) -> Vec<BoundCConst> {
    let mut out = Vec::new();
    for line in no_comments.lines() {
        let tr = line.trim();
        let Some(rest) = tr
            .strip_prefix("#define")
            .or_else(|| tr.strip_prefix("# define"))
        else {
            continue;
        };
        let rest = rest.trim();
        let mut parts = rest.splitn(2, char::is_whitespace);
        let Some(name) = parts.next() else { continue };
        let Some(val_raw) = parts.next() else {
            continue;
        };
        // Skip function-like macros (`#define FOO(x) ...`)
        if name.contains('(') || !is_valid_ident(name) {
            continue;
        }
        if let Some(val) = parse_c_int_literal(val_raw) {
            let safe_name = sanitize_ident(name, 0);
            if safe_name == name && seen_consts.insert(safe_name.clone()) {
                let ty = if val < 0 { "i64" } else { "u64" };
                out.push(BoundCConst {
                    name: safe_name,
                    value: val,
                    ty: ty.into(),
                });
            }
        }
    }
    out
}

/// Split top-level C declarations separated by `;`, keeping `{ ... }` blocks attached to
/// their owning declaration (`struct`, `enum`, `typedef struct/enum`, skipping inline function bodies).
fn split_top_level_c_decls(no_comments: &str) -> Vec<String> {
    // Drop `#...` preprocessor lines (respecting trailing `\` continuations).
    let mut clean = String::with_capacity(no_comments.len());
    let mut skip_cont = false;
    for line in no_comments.lines() {
        let tr = line.trim();
        if skip_cont {
            skip_cont = tr.ends_with('\\');
            continue;
        }
        if tr.starts_with('#') {
            skip_cont = tr.ends_with('\\');
            continue;
        }
        clean.push_str(tr);
        clean.push(' ');
    }

    let mut decls = Vec::new();
    let mut cur = String::new();
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut in_str = false;
    let mut prev_esc = false;

    for ch in clean.chars() {
        if in_str {
            cur.push(ch);
            if prev_esc {
                prev_esc = false;
            } else if ch == '\\' {
                prev_esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_str = true;
                cur.push(ch);
            }
            '(' => {
                paren_depth += 1;
                cur.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                cur.push(ch);
            }
            '{' => {
                brace_depth += 1;
                cur.push(ch);
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
                cur.push(ch);
                // Inline function definition `int foo(int x) { ... }` terminates at `}` (no `;`)
                if brace_depth == 0 && paren_depth == 0 {
                    let tr = cur.trim();
                    let is_agg = tr.starts_with("struct ")
                        || tr.starts_with("enum ")
                        || tr.starts_with("union ")
                        || tr.starts_with("typedef ")
                        || tr.starts_with("extern \"C\"");
                    if !is_agg {
                        cur.clear();
                    }
                }
            }
            ';' if brace_depth == 0 && paren_depth == 0 => {
                let d = cur.trim().to_string();
                if !d.is_empty() {
                    decls.push(d);
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    decls
}

fn normalize_c_type_str(raw: &str) -> String {
    let mut s = raw
        .replace("const ", " ")
        .replace(" const", " ")
        .replace("volatile ", " ")
        .replace("restrict ", " ")
        .replace("__restrict ", " ")
        .replace("extern ", " ")
        .replace("static ", " ")
        .replace("inline ", " ")
        .replace("SQLITE_API ", " ")
        .replace("ZEXTERN ", " ")
        .replace("ZEXPORT ", " ")
        .replace("CURL_EXTERN ", " ")
        .replace("LLAMA_API ", " ");
    // Collapse whitespace
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.trim().to_string()
}

fn map_c_type_to_axiom(
    raw: &str,
    typedefs: &BTreeMap<String, String>,
    value_structs: &BTreeSet<String>,
) -> String {
    let t = normalize_c_type_str(raw);
    if t.is_empty() || t == "void" {
        return "unit".into();
    }
    // Function pointer parameter/return (`int (*cb)(...)`) -> opaque `Ptr`
    if t.contains("(*") {
        return "Ptr".into();
    }
    // Resolve typedef alias chain (bounded)
    let mut cur = t.clone();
    for _ in 0..8 {
        if let Some(target) = typedefs.get(&cur) {
            cur = target.clone();
        } else {
            break;
        }
    }
    if cur.contains('*') {
        let base = cur.replace('*', "").trim().to_string();
        if base == "char" && cur.matches('*').count() == 1 {
            return "str".into();
        }
        // Raw untyped `void*` / `void**` stays `u64` unless wrapped in a named handle typedef
        // (e.g., `typedef void* gzFile;` or `typedef struct sqlite3 sqlite3; sqlite3*`).
        if base == "void" && (t.contains('*') || t == "void") {
            return "u64".into();
        }
        return "Ptr".into();
    }
    let clean = cur.strip_prefix("struct ").unwrap_or(&cur).trim();
    if value_structs.contains(clean) {
        return clean.to_string();
    }
    match clean {
        "void" | "" => "unit".into(),
        "bool" | "_Bool" => "bool".into(),
        "float" => "f32".into(),
        "double" | "long double" => "f64".into(),
        "uint8_t" => "u8".into(),
        "uint16_t" => "u16".into(),
        "uint32_t" => "u32".into(),
        "int32_t" => "i32".into(),
        "uint64_t" | "size_t" | "uintptr_t" | "unsigned" | "unsigned int" | "unsigned long"
        | "unsigned long long" | "unsigned short" | "unsigned char" => "u64".into(),
        "int64_t" | "ssize_t" | "ptrdiff_t" | "intptr_t" | "int" | "signed int" | "signed"
        | "long" | "long long" | "short" | "int16_t" | "int8_t" | "char" | "signed char"
        | "sqlite3_int64" => "i64".into(),
        _ => {
            if clean.contains("uint64") || clean.contains("size_t") {
                "u64".into()
            } else if clean.contains("int64") {
                "i64".into()
            } else if clean.contains("uint32") || clean.contains("unsigned") {
                "u32".into()
            } else if clean.contains("uint16") {
                "u16".into()
            } else if clean.contains("uint8") {
                "u8".into()
            } else if clean.contains("double") {
                "f64".into()
            } else if clean.contains("float") {
                "f32".into()
            } else if clean.contains("int") || clean.contains("short") {
                "i32".into()
            } else {
                "u64".into()
            }
        }
    }
}

fn split_c_params_top_level(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_string());
    }
    parts
}

fn parse_c_param(
    raw: &str,
    idx: usize,
    typedefs: &BTreeMap<String, String>,
    value_structs: &BTreeSet<String>,
) -> Option<(String, String, String)> {
    let tr = raw.trim();
    if tr.is_empty() || tr == "void" || tr == "..." {
        return None;
    }
    // Function pointer param: `int (*callback)(void*, int)`
    if let Some(star_pos) = tr.find("(*") {
        let rest = &tr[star_pos + 2..];
        let name = rest
            .split(')')
            .next()
            .map(str::trim)
            .filter(|n| is_valid_ident(n))
            .map(|n| sanitize_ident(n, idx))
            .unwrap_or_else(|| format!("cb{}", idx));
        return Some((name, "Ptr".into(), "fn_ptr".into()));
    }
    // Strip array brackets `char buf[64]` -> pointer
    let tr_clean = if let Some(lb) = tr.find('[') {
        format!("{}*", tr[..lb].trim())
    } else {
        tr.to_string()
    };
    let mut split_at = tr_clean.len();
    let bytes = tr_clean.as_bytes();
    while split_at > 0
        && (bytes[split_at - 1].is_ascii_alphanumeric() || bytes[split_at - 1] == b'_')
    {
        split_at -= 1;
    }
    let tail = tr_clean[split_at..].trim();
    let head = tr_clean[..split_at].trim();
    let tail_is_type = head.is_empty()
        || typedefs.contains_key(tail)
        || value_structs.contains(tail)
        || matches!(
            tail,
            "int"
                | "long"
                | "short"
                | "char"
                | "void"
                | "float"
                | "double"
                | "size_t"
                | "ssize_t"
                | "uint64_t"
                | "int64_t"
                | "uint32_t"
                | "int32_t"
                | "uint16_t"
                | "int16_t"
                | "uint8_t"
                | "int8_t"
                | "bool"
                | "_Bool"
                | "unsigned"
                | "signed"
        );
    if tail_is_type {
        let norm_raw = normalize_c_type_str(&tr_clean);
        Some((
            format!("arg{}", idx),
            map_c_type_to_axiom(&tr_clean, typedefs, value_structs),
            norm_raw,
        ))
    } else {
        let norm_raw = normalize_c_type_str(head);
        Some((
            sanitize_ident(tail, idx),
            map_c_type_to_axiom(head, typedefs, value_structs),
            norm_raw,
        ))
    }
}

fn parse_c_enum_body(
    body: &str,
    seen_consts: &mut BTreeSet<String>,
    out_consts: &mut Vec<BoundCConst>,
) {
    let mut next_val: i128 = 0;
    for entry in body.split(',') {
        let tr = entry.trim();
        if tr.is_empty() {
            continue;
        }
        let (name_raw, val) = if let Some((lhs, rhs)) = tr.split_once('=') {
            let v = parse_c_int_literal(rhs).unwrap_or(next_val);
            (lhs.trim(), v)
        } else {
            (tr, next_val)
        };
        if is_valid_ident(name_raw) {
            let safe = sanitize_ident(name_raw, 0);
            if safe == name_raw && seen_consts.insert(safe.clone()) {
                out_consts.push(BoundCConst {
                    name: safe,
                    value: val,
                    ty: if val < 0 { "i64" } else { "u64" }.into(),
                });
            }
        }
        next_val = val + 1;
    }
}

fn canonical_handle_key(raw_c_type: &str, typedefs: &BTreeMap<String, String>) -> Option<String> {
    let mut cur = normalize_c_type_str(raw_c_type);
    if cur.is_empty() {
        return None;
    }
    let original = cur.clone();
    for _ in 0..8 {
        if let Some(target) = typedefs.get(&cur) {
            cur = target.clone();
        } else {
            break;
        }
    }
    if !cur.contains('*') {
        return None;
    }
    let base = cur.replace('*', "").trim().to_string();
    if base == "char" && cur.matches('*').count() == 1 {
        return None;
    }
    if base == "void" {
        // Use the original typedef name (e.g. `gzFile`) if it was a named opaque pointer!
        if !original.contains('*') && is_valid_ident(&original) {
            return Some(original);
        }
        return Some("void*".into());
    }
    Some(base.strip_prefix("struct ").unwrap_or(&base).trim().into())
}

/// Resolve compiler/linker flags via `pkg-config --libs <pkg>` (gracefully falling back to `-l<pkg>`).
pub fn resolve_pkg_config(pkg: &str) -> Vec<String> {
    if let Ok(out) = Command::new("pkg-config").args(["--libs", pkg]).output() {
        if out.status.success() {
            let flags: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .map(|s| s.to_string())
                .collect();
            if !flags.is_empty() {
                return flags;
            }
        }
    }
    vec![format!("-l{pkg}")]
}

pub fn bindgen_c_header(header_src: &str, module_name: &str) -> BindgenReport {
    bindgen_c_header_with_opts(header_src, module_name, None)
}

pub fn bindgen_c_header_with_opts(
    header_src: &str,
    module_name: &str,
    pkg_config: Option<&str>,
) -> BindgenReport {
    let no_comments = strip_c_comments(header_src);
    let mut seen_consts = BTreeSet::new();
    let mut constants = extract_define_constants(&no_comments, &mut seen_consts);

    let decls = split_top_level_c_decls(&no_comments);

    // Pass 1: Collect `typedef`, `enum`, and value `struct` definitions!
    let mut typedefs: BTreeMap<String, String> = BTreeMap::new();
    let mut structs: Vec<BoundCStruct> = Vec::new();
    let mut value_structs: BTreeSet<String> = BTreeSet::new();
    let mut func_decls: Vec<String> = Vec::new();

    for d in &decls {
        let tr = d.trim();
        // `enum Name { ... }` or `typedef enum [Name] { ... } Alias`
        if (tr.starts_with("enum ") || tr.starts_with("typedef enum"))
            && tr.contains('{')
            && tr.contains('}')
        {
            if let (Some(lb), Some(rb)) = (tr.find('{'), tr.rfind('}')) {
                parse_c_enum_body(&tr[lb + 1..rb], &mut seen_consts, &mut constants);
                let after = tr[rb + 1..].trim();
                if tr.starts_with("typedef ") && is_valid_ident(after) {
                    typedefs.insert(after.to_string(), "int32_t".into());
                }
            }
            continue;
        }

        // `struct Name { ... }` or `typedef struct [Name] { ... } Alias`
        if (tr.starts_with("struct ") || tr.starts_with("typedef struct"))
            && tr.contains('{')
            && tr.contains('}')
        {
            if let (Some(lb), Some(rb)) = (tr.find('{'), tr.rfind('}')) {
                let before = tr[..lb].trim();
                let body = &tr[lb + 1..rb];
                let after = tr[rb + 1..].trim();
                let sname = if tr.starts_with("typedef ") && is_valid_ident(after) {
                    after.to_string()
                } else {
                    before
                        .strip_prefix("typedef ")
                        .unwrap_or(before)
                        .strip_prefix("struct ")
                        .unwrap_or("")
                        .trim()
                        .to_string()
                };
                if is_valid_ident(&sname) && !value_structs.contains(&sname) {
                    let mut fields = Vec::new();
                    let mut all_ok = true;
                    for (fidx, fdecl) in body.split(';').enumerate() {
                        let fd = fdecl.trim();
                        if fd.is_empty() {
                            continue;
                        }
                        if fd.contains('{') || fd.contains('[') || fd.contains("(*") {
                            all_ok = false;
                            break;
                        }
                        if let Some((fname, fty, _)) =
                            parse_c_param(fd, fidx, &typedefs, &value_structs)
                        {
                            if fty == "unit" {
                                all_ok = false;
                                break;
                            }
                            fields.push((fname, fty));
                        } else {
                            all_ok = false;
                            break;
                        }
                    }
                    if all_ok && !fields.is_empty() {
                        value_structs.insert(sname.clone());
                        structs.push(BoundCStruct {
                            name: sname,
                            fields,
                        });
                    }
                }
            }
            continue;
        }

        // Plain `typedef ...;` (including `typedef struct foo foo;`, `typedef void* gzFile;`,
        // `typedef uint32_t my_u32;`, and function pointer `typedef int (*cb_t)(...);`)
        if let Some(rest) = tr.strip_prefix("typedef ") {
            let rest = rest.trim();
            if let Some(star_pos) = rest.find("(*") {
                if let Some(name) = rest[star_pos + 2..]
                    .split(')')
                    .next()
                    .map(str::trim)
                    .filter(|n| is_valid_ident(n))
                {
                    typedefs.insert(name.to_string(), "void*".into());
                }
            } else {
                let bytes = rest.as_bytes();
                let mut end = bytes.len();
                while end > 0 && (bytes[end - 1].is_ascii_alphanumeric() || bytes[end - 1] == b'_')
                {
                    end -= 1;
                }
                let alias = rest[end..].trim();
                let target = normalize_c_type_str(&rest[..end]);
                if is_valid_ident(alias) && !target.is_empty() {
                    typedefs.insert(alias.to_string(), target);
                }
            }
            continue;
        }

        if tr.starts_with("struct ") || tr.starts_with("enum ") || tr.starts_with("union ") {
            continue;
        }
        func_decls.push(tr.to_string());
    }

    // Pass 2: Extract C function prototypes using resolved typedefs & value structs!
    let mut bound = Vec::new();
    let mut seen_fns = BTreeSet::new();
    for d in &func_decls {
        let Some(lp) = d.find('(') else { continue };
        let Some(rp) = d.rfind(')') else { continue };
        if rp < lp {
            continue;
        }
        let before = d[..lp].trim();
        let params_raw = d[lp + 1..rp].trim();
        if before.contains('(') || before.contains('=') {
            continue;
        }
        let bytes = before.as_bytes();
        let mut name_start = bytes.len();
        while name_start > 0
            && (bytes[name_start - 1].is_ascii_alphanumeric() || bytes[name_start - 1] == b'_')
        {
            name_start -= 1;
        }
        let fname = before[name_start..].trim();
        let ret_raw = before[..name_start].trim();
        if fname.is_empty() || ret_raw.is_empty() || !seen_fns.insert(fname.to_string()) {
            continue;
        }
        let ret_ty = map_c_type_to_axiom(ret_raw, &typedefs, &value_structs);
        let raw_ret_type = normalize_c_type_str(ret_raw);
        let mut params = Vec::new();
        let mut raw_param_types = Vec::new();
        if !params_raw.is_empty() && params_raw != "void" {
            for (idx, p) in split_c_params_top_level(params_raw).iter().enumerate() {
                if let Some((pname, pty, praw)) = parse_c_param(p, idx, &typedefs, &value_structs) {
                    params.push((pname, pty));
                    raw_param_types.push(praw);
                }
            }
        }
        bound.push(BoundCFunction {
            name: fname.to_string(),
            params,
            raw_param_types,
            ret_ty,
            raw_ret_type,
            c_signature: format!("{};", d),
        });
    }

    // Pass 3: Auto-detect C create/destroy handle pairs for Zero-Leak RAII `impl Drop` wrappers!
    let ctor_suffixes = ["_open", "_new", "_create", "_init", "_alloc", "open"];
    let dtor_suffixes = ["_close", "_free", "_destroy", "_release", "_drop", "close"];

    let mut raii_wrappers: Vec<BoundCRaiiWrapper> = Vec::new();
    let mut used_wrapper_names: BTreeSet<String> = value_structs.clone();
    let mut used_ctors: BTreeSet<String> = BTreeSet::new();

    for ctor in &bound {
        if ctor.ret_ty != "Ptr" {
            continue;
        }
        let Some(handle_key) = canonical_handle_key(&ctor.raw_ret_type, &typedefs) else {
            continue;
        };
        let ctor_prefix = ctor_suffixes
            .iter()
            .find_map(|suf| ctor.name.strip_suffix(suf))
            .filter(|p| !p.is_empty());

        // Find matching destructor: takes `Ptr` (matching handle_key) as first param and has a dtor suffix.
        let matching_dtor = bound.iter().find(|cand| {
            if cand.name == ctor.name || cand.params.len() != 1 || cand.params[0].1 != "Ptr" {
                return false;
            }
            let cand_key = cand
                .raw_param_types
                .first()
                .and_then(|t| canonical_handle_key(t, &typedefs));
            if cand_key.as_deref() != Some(handle_key.as_str()) {
                return false;
            }
            let dtor_prefix = dtor_suffixes
                .iter()
                .find_map(|suf| cand.name.strip_suffix(suf))
                .filter(|p| !p.is_empty());
            match (ctor_prefix, dtor_prefix) {
                (Some(cp), Some(dp)) if cp == dp => true,
                (_, Some(_)) if handle_key != "void*" => true,
                _ => false,
            }
        });

        let Some(dtor) = matching_dtor else { continue };
        if !used_ctors.insert(ctor.name.clone()) {
            continue;
        }

        let base_label = if handle_key != "void*" {
            to_pascal_case(&handle_key)
        } else if let Some(p) = ctor_prefix {
            format!("{}Handle", to_pascal_case(p))
        } else {
            format!("{}Handle", to_pascal_case(&ctor.name))
        };
        let mut struct_name = base_label.clone();
        let mut n = 2usize;
        while !used_wrapper_names.insert(struct_name.clone()) {
            struct_name = format!("{base_label}{n}");
            n += 1;
        }

        // Collect all associated methods whose first param is this opaque handle type!
        let mut methods = Vec::new();
        for f in &bound {
            if f.name == ctor.name || f.name == dtor.name {
                continue;
            }
            if f.params.first().is_some_and(|(_, t)| t == "Ptr")
                && f.raw_param_types
                    .first()
                    .and_then(|t| canonical_handle_key(t, &typedefs))
                    .as_deref()
                    == Some(handle_key.as_str())
            {
                // Keep only methods with clean prefix match when handle_key is generic `void*`
                if handle_key == "void*" {
                    if let Some(cp) = ctor_prefix {
                        if !f.name.starts_with(&format!("{cp}_")) {
                            continue;
                        }
                    } else {
                        continue;
                    }
                }
                methods.push(f.name.clone());
            }
        }

        raii_wrappers.push(BoundCRaiiWrapper {
            struct_name,
            handle_c_type: handle_key,
            ctor_fn: ctor.name.clone(),
            dtor_fn: dtor.name.clone(),
            methods,
        });
    }

    let link_flags = pkg_config.map(resolve_pkg_config).unwrap_or_default();

    // Pass 4: Emit valid, Tier-0-verified Axiom module source!
    let mut ax = String::new();
    ax.push_str(&format!("module {}\n\n", module_name));
    ax.push_str("// Auto-generated by `axiom bindgen` (Production Zero-Trust Safe FFI)\n");
    ax.push_str(
        "// Callers MUST declare `uses { Ffi }`; all non-unit C returns are `Tainted<T>`.\n",
    );
    if !link_flags.is_empty() {
        ax.push_str(&format!(
            "// Link flags (pkg-config): {}\n",
            link_flags.join(" ")
        ));
    }
    ax.push('\n');

    // Emit constants
    if !constants.is_empty() {
        ax.push_str("// --- C Constants (#define & enum) ---\n");
        for c in &constants {
            ax.push_str(&format!(
                "pub fn {}() -> {} {{ {} }}\n",
                c.name, c.ty, c.value
            ));
        }
        ax.push('\n');
    }

    // Emit plain value structs
    if !structs.is_empty() {
        ax.push_str("// --- C Value Structs ---\n");
        for s in &structs {
            ax.push_str(&format!("pub struct {} {{\n", s.name));
            for (fname, fty) in &s.fields {
                ax.push_str(&format!("    {}: {},\n", fname, fty));
            }
            ax.push_str("}\n\n");
        }
    }

    // Emit raw `extern fn` bindings
    let fn_by_name: BTreeMap<&str, &BoundCFunction> =
        bound.iter().map(|f| (f.name.as_str(), f)).collect();
    for bf in &bound {
        let pstr: Vec<String> = bf
            .params
            .iter()
            .map(|(n, t)| format!("{}: {}", n, t))
            .collect();
        if bf.ret_ty == "unit" {
            ax.push_str(&format!("extern fn {}({})\n", bf.name, pstr.join(", ")));
        } else {
            ax.push_str(&format!(
                "extern fn {}({}) -> {}\n",
                bf.name,
                pstr.join(", "),
                bf.ret_ty
            ));
        }
    }

    // Emit Zero-Leak RAII `impl Drop` wrappers!
    if !raii_wrappers.is_empty() {
        ax.push_str("\n// --- Auto-Synthesized Zero-Leak RAII Handle Wrappers (`impl Drop`) ---\n");
        for w in &raii_wrappers {
            let ctor = fn_by_name[w.ctor_fn.as_str()];
            let dtor = fn_by_name[w.dtor_fn.as_str()];
            ax.push_str(&format!(
                "pub struct {} {{\n    priv raw: Ptr,\n}}\n\n",
                w.struct_name
            ));
            ax.push_str(&format!("impl Drop for {} {{\n", w.struct_name));
            ax.push_str("    fn drop(self) uses { Ffi } {\n");
            if dtor.ret_ty == "unit" {
                ax.push_str(&format!("        {}(self.raw);\n", dtor.name));
            } else {
                ax.push_str(&format!("        let _rc = {}(self.raw);\n", dtor.name));
            }
            ax.push_str("    }\n}\n\n");

            ax.push_str(&format!("impl {} {{\n", w.struct_name));
            let c_params: Vec<String> = ctor
                .params
                .iter()
                .map(|(n, t)| format!("{}: {}", n, t))
                .collect();
            let c_args: Vec<String> = ctor.params.iter().map(|(n, _)| n.clone()).collect();
            ax.push_str(&format!(
                "    pub fn open({}) -> {} uses {{ Ffi }} {{\n        {} {{ raw: sanitize({}({})) }}\n    }}\n",
                c_params.join(", "),
                w.struct_name,
                w.struct_name,
                ctor.name,
                c_args.join(", ")
            ));

            let mut used_mnames: BTreeSet<String> =
                ["open", "drop"].into_iter().map(String::from).collect();
            let prefix_hint = w.handle_c_type.to_ascii_lowercase();
            for m_c_name in &w.methods {
                let mf = fn_by_name[m_c_name.as_str()];
                let short_raw = mf
                    .name
                    .strip_prefix(&format!("{}_", prefix_hint))
                    .or_else(|| {
                        w.ctor_fn
                            .rsplit_once('_')
                            .and_then(|(p, _)| mf.name.strip_prefix(&format!("{p}_")))
                    })
                    .unwrap_or(&mf.name);
                let mut mname = sanitize_ident(short_raw, 0);
                if !used_mnames.insert(mname.clone()) {
                    mname = sanitize_ident(&mf.name, 0);
                    if !used_mnames.insert(mname.clone()) {
                        continue;
                    }
                }
                let mut mp = vec!["self".to_string()];
                let mut ma = vec!["self.raw".to_string()];
                for (pn, pt) in mf.params.iter().skip(1) {
                    mp.push(format!("{}: {}", pn, pt));
                    ma.push(pn.clone());
                }
                if mf.ret_ty == "unit" {
                    ax.push_str(&format!(
                        "    pub fn {}({}) -> unit uses {{ Ffi }} {{\n        {}({});\n    }}\n",
                        mname,
                        mp.join(", "),
                        mf.name,
                        ma.join(", ")
                    ));
                } else {
                    ax.push_str(&format!(
                        "    pub fn {}({}) -> Tainted<{}> uses {{ Ffi }} {{\n        {}({})\n    }}\n",
                        mname,
                        mp.join(", "),
                        mf.ret_ty,
                        mf.name,
                        ma.join(", ")
                    ));
                }
            }
            ax.push_str("}\n\n");
        }
    }

    let tier0_verified = parse_module(&ax)
        .map(|m| !check_module(&m).has_errors())
        .unwrap_or(false);

    BindgenReport {
        module_name: module_name.to_string(),
        functions_bound: bound.len(),
        constants_bound: constants.len(),
        structs_bound: structs.len(),
        raii_wrappers_generated: raii_wrappers.len(),
        link_flags,
        tier0_verified,
        constants,
        structs,
        raii_wrappers,
        functions: bound,
        axiom_source: ax,
    }
}

pub fn render_bindgen_json(rep: &BindgenReport) -> String {
    let fns: Vec<String> = rep
        .functions
        .iter()
        .map(|f| {
            let ps: Vec<String> = f
                .params
                .iter()
                .map(|(n, t)| format!("{{\"name\": {}, \"type\": {}}}", json::esc(n), json::esc(t)))
                .collect();
            format!(
                "{{\"name\": {}, \"params\": {}, \"ret_ty\": {}, \"c_signature\": {}}}",
                json::esc(&f.name),
                json::raw_array(&ps),
                json::esc(&f.ret_ty),
                json::esc(&f.c_signature)
            )
        })
        .collect();
    let consts: Vec<String> = rep
        .constants
        .iter()
        .map(|c| {
            format!(
                "{{\"name\": {}, \"value\": {}, \"ty\": {}}}",
                json::esc(&c.name),
                c.value,
                json::esc(&c.ty)
            )
        })
        .collect();
    let wrappers: Vec<String> = rep
        .raii_wrappers
        .iter()
        .map(|w| {
            format!(
                "{{\"struct\": {}, \"handle_c_type\": {}, \"ctor\": {}, \"dtor\": {}, \"methods\": {}}}",
                json::esc(&w.struct_name),
                json::esc(&w.handle_c_type),
                json::esc(&w.ctor_fn),
                json::esc(&w.dtor_fn),
                json::str_array(&w.methods)
            )
        })
        .collect();
    format!(
        "{{\n  \"module\": {},\n  \"functions_bound\": {},\n  \"constants_bound\": {},\n  \"structs_bound\": {},\n  \"raii_wrappers_generated\": {},\n  \"link_flags\": {},\n  \"tier0_verified\": {},\n  \"constants\": {},\n  \"raii_wrappers\": {},\n  \"functions\": {},\n  \"axiom_source\": {}\n}}",
        json::esc(&rep.module_name),
        rep.functions_bound,
        rep.constants_bound,
        rep.structs_bound,
        rep.raii_wrappers_generated,
        json::str_array(&rep.link_flags),
        rep.tier0_verified,
        json::raw_array(&consts),
        json::raw_array(&wrappers),
        json::raw_array(&fns),
        json::esc(&rep.axiom_source)
    )
}
