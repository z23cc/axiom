//! Zero-Trust C Header Bindgen (`axiom bindgen` / MCP `axiom_bindgen`).
//!
//! Parses C `.h` function prototypes into valid Axiom `extern fn` declarations.
//! Every generated binding inherits Axiom's Zero-Trust FFI guarantees automatically:
//!   - Callers MUST explicitly declare `uses { Ffi }`
//!   - Non-unit return values are automatically typed `Tainted<T>` (must `sanitize(...)`)
//!   - `Secret<...>` values cannot leak across FFI boundaries without `audit declassify(...)`

use crate::check::check_module;
use crate::json;
use crate::parser::parse_module;

#[derive(Debug, Clone)]
pub struct BoundCFunction {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub ret_ty: String,
    pub c_signature: String,
}

#[derive(Debug, Clone)]
pub struct BindgenReport {
    pub module_name: String,
    pub functions_bound: usize,
    pub tier0_verified: bool,
    pub functions: Vec<BoundCFunction>,
    pub axiom_source: String,
}

fn strip_c_comments_and_preproc(src: &str) -> String {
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
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    // Filter out `#...` preprocessor lines and `{ ... }` struct/inline bodies
    let mut filtered = String::new();
    let mut brace_depth = 0usize;
    for line in out.lines() {
        let tr = line.trim();
        if tr.starts_with('#') || tr.is_empty() {
            continue;
        }
        for ch in tr.chars() {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth = brace_depth.saturating_sub(1);
            } else if brace_depth == 0 {
                filtered.push(ch);
            }
        }
        filtered.push(' ');
    }
    filtered
}

fn map_c_type_to_axiom(raw: &str) -> String {
    let t = raw
        .replace("const ", "")
        .replace("volatile ", "")
        .replace("restrict ", "")
        .replace("extern ", "")
        .replace("static ", "")
        .replace("inline ", "")
        .trim()
        .to_string();

    if t.contains('*') {
        let base = t.replace('*', "").trim().to_string();
        if base == "char" && t.matches('*').count() == 1 {
            return "str".into();
        }
        return "u64".into(); // opaque raw pointer handle
    }
    if t == "void" || t.is_empty() {
        return "unit".into();
    }
    if t == "bool" || t == "_Bool" {
        return "bool".into();
    }
    if t.contains("double") || t.contains("float") {
        return "f64".into();
    }
    if t.contains("uint") || t.contains("unsigned") || t == "size_t" || t == "uintptr_t" {
        return "u64".into();
    }
    if t.contains("int") || t.contains("long") || t.contains("short") || t == "ssize_t" {
        return "i64".into();
    }
    "u64".into()
}

fn sanitize_ident(name: &str, idx: usize) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if cleaned.is_empty()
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
        )
    {
        format!("arg{}", idx)
    } else {
        cleaned
    }
}

fn parse_c_param(raw: &str, idx: usize) -> Option<(String, String)> {
    let tr = raw.trim();
    if tr.is_empty() || tr == "void" || tr == "..." {
        return None;
    }
    // Split trailing parameter name if present (e.g. `const char *filename` or `size_t len`)
    let mut split_at = tr.len();
    let bytes = tr.as_bytes();
    while split_at > 0
        && (bytes[split_at - 1].is_ascii_alphanumeric() || bytes[split_at - 1] == b'_')
    {
        split_at -= 1;
    }
    let tail = tr[split_at..].trim();
    let head = tr[..split_at].trim();
    // If head is empty or tail is itself a C type keyword (nameless prototype `int, double`)
    if head.is_empty()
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
                | "uint64_t"
                | "int64_t"
                | "uint32_t"
                | "int32_t"
                | "bool"
                | "unsigned"
                | "signed"
        )
    {
        Some((format!("arg{}", idx), map_c_type_to_axiom(tr)))
    } else {
        Some((sanitize_ident(tail, idx), map_c_type_to_axiom(head)))
    }
}

pub fn bindgen_c_header(header_src: &str, module_name: &str) -> BindgenReport {
    let cleaned = strip_c_comments_and_preproc(header_src);
    let mut bound = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for decl in cleaned.split(';') {
        let d = decl.trim();
        if d.is_empty() || d.starts_with("typedef ") || d.starts_with("struct ") {
            continue;
        }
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
        // Extract function name at end of `before`
        let bytes = before.as_bytes();
        let mut name_start = bytes.len();
        while name_start > 0
            && (bytes[name_start - 1].is_ascii_alphanumeric() || bytes[name_start - 1] == b'_')
        {
            name_start -= 1;
        }
        let fname = before[name_start..].trim();
        let ret_raw = before[..name_start].trim();
        if fname.is_empty() || ret_raw.is_empty() || !seen.insert(fname.to_string()) {
            continue;
        }
        let ret_ty = map_c_type_to_axiom(ret_raw);
        let mut params = Vec::new();
        if !params_raw.is_empty() && params_raw != "void" {
            for (idx, p) in params_raw.split(',').enumerate() {
                if let Some(parsed) = parse_c_param(p, idx) {
                    params.push(parsed);
                }
            }
        }
        bound.push(BoundCFunction {
            name: fname.to_string(),
            params,
            ret_ty,
            c_signature: format!("{};", d),
        });
    }

    let mut ax = String::new();
    ax.push_str(&format!("module {}\n\n", module_name));
    ax.push_str("// Auto-generated by `axiom bindgen` (Zero-Trust Safe FFI)\n");
    ax.push_str(
        "// Callers MUST declare `uses { Ffi }`; all non-unit returns are `Tainted<T>`.\n\n",
    );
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

    let tier0_verified = parse_module(&ax)
        .map(|m| !check_module(&m).has_errors())
        .unwrap_or(false);

    BindgenReport {
        module_name: module_name.to_string(),
        functions_bound: bound.len(),
        tier0_verified,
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
    format!(
        "{{\n  \"module\": {},\n  \"functions_bound\": {},\n  \"tier0_verified\": {},\n  \"functions\": {},\n  \"axiom_source\": {}\n}}",
        json::esc(&rep.module_name),
        rep.functions_bound,
        rep.tier0_verified,
        json::raw_array(&fns),
        json::esc(&rep.axiom_source)
    )
}
