//! The declarations of a C header, as `clang` understands them.

use super::{BoundCConst, BoundCFunction, BoundCStruct};
use crate::ai::evidence::is_valid_ident;
use crate::json::{parse_nested, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// The name that `clang` gives to a text from its standard input.
const MAIN_FILE: &str = "<stdin>";
const PROBE: &str = "__axiom_constant_";

#[derive(Default)]
pub(super) struct Header {
    pub(super) constants: Vec<BoundCConst>,
    pub(super) structs: Vec<BoundCStruct>,
    pub(super) functions: Vec<BoundCFunction>,
    pub(super) skipped: Vec<(String, String)>,
    /// Every type name, also of the included files, with the type it stands for.
    pub(super) typedefs: BTreeMap<String, String>,
}

pub(super) fn read(
    src: &str,
    folder: Option<&Path>,
    pkg_config: Option<&str>,
    clang_flags: &[String],
) -> Result<Header, String> {
    let mut clang = Clang::new(folder, pkg_config);
    clang.add_flags(clang_flags)?;
    // The tree of a long expression is deep.
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(256 << 20);
        let reader = thread.spawn_scoped(scope, || read_tree(src, &clang));
        let reader = reader.map_err(|e| e.to_string())?;
        reader.join().map_err(|_| "the header was not read")?
    })
}

fn read_tree(src: &str, clang: &Clang) -> Result<Header, String> {
    let (tree, errors, ok) = clang.tree(src)?;
    if !ok {
        return Err(format!("the header is not valid C:\n{}", errors.trim_end()));
    }
    let mut reader = Reader::default();
    for node in inner(&tree) {
        reader.types(node);
    }
    for node in inner(&tree).iter().filter(|n| in_main_file(n)) {
        match kind(node) {
            "EnumDecl" => reader.enumeration(node),
            "RecordDecl" => reader.record(node),
            "FunctionDecl" => reader.function(node),
            _ => {}
        }
    }
    for (name, value) in clang.macro_values(src)? {
        match value {
            Some(value) => reader.constant(&name, value),
            None => reader.skip(&name, "its value is not an integer constant"),
        }
    }
    Ok(reader.header)
}

struct Clang {
    args: Vec<String>,
}

impl Clang {
    fn new(folder: Option<&Path>, pkg_config: Option<&str>) -> Self {
        let mut args: Vec<String> = ["-x", "c", "-std=gnu17", "-w", "-ferror-limit=0"]
            .map(String::from)
            .into();
        if let Some(folder) = folder {
            let folder = match folder.as_os_str().is_empty() {
                true => Path::new("."),
                false => folder,
            };
            args.extend(["-iquote".into(), folder.display().to_string()]);
        }
        if let Some(package) = pkg_config {
            let flags = Command::new("pkg-config")
                .args(["--cflags", package])
                .output();
            if let Ok(flags) = flags {
                if flags.status.success() {
                    let flags = String::from_utf8_lossy(&flags.stdout).into_owned();
                    let mut flags = flags.split_whitespace().map(String::from);
                    // Any other flag can write a file or run a program.
                    while let Some(flag) = flags.next() {
                        if ["-I", "-D", "-U"].iter().any(|f| flag.starts_with(f)) {
                            args.push(flag);
                        } else if flag == "-isystem" {
                            args.extend([flag, flags.next().unwrap_or_default()]);
                        }
                    }
                }
            }
        }
        Clang { args }
    }

    // Bindgen owns the input, output, action and ABI across all Clang invocations.
    fn add_flags(&mut self, flags: &[String]) -> Result<(), String> {
        let mut words = flags.iter();
        while let Some(flag) = words.next() {
            if matches!(flag.as_str(), "-nostdinc" | "-pthread")
                || flag.starts_with("-std=")
                || flag.starts_with("--sysroot=")
            {
                self.args.push(flag.clone());
                continue;
            }

            // Split joined options so e.g. -isystem-after cannot consume -fsyntax-only.
            let joined = ["-I", "-D", "-U", "-F", "-iquote", "-isystem", "-isysroot"];
            let option = match flag.as_str() {
                "-include" | "-imacros" => flag.as_str(),
                _ => joined
                    .into_iter()
                    .find(|s| flag.starts_with(s))
                    .ok_or_else(|| format!("unsupported Clang flag `{flag}` for bindgen"))?,
            };
            let value = if flag == option {
                words.next().map(String::as_str).unwrap_or_default()
            } else {
                &flag[option.len()..]
            };
            if value.is_empty() || value.starts_with(['-', '@']) {
                return Err(format!("Clang flag `{flag}` needs a value"));
            }
            self.args.extend([option.into(), value.into()]);
        }
        Ok(())
    }

    /// The declarations, the messages, and whether `src` has no errors.
    fn tree(&self, src: &str) -> Result<(Value, String, bool), String> {
        let args = ["-fsyntax-only", "-Xclang", "-ast-dump=json"];
        let (tree, errors, ok) = self.run(&args, src)?;
        let tree = parse_nested(&tree, 20_000).ok_or_else(|| {
            format!(
                "clang did not produce an AST in JSON: {}",
                errors.trim_end()
            )
        })?;
        Ok((tree, errors, ok))
    }

    /// The output, the messages, and whether `src` has no errors.
    fn run(&self, args: &[&str], src: &str) -> Result<(String, String, bool), String> {
        let homebrew = Path::new("/opt/homebrew/opt/llvm/bin/clang");
        let program = match homebrew.exists() {
            true => homebrew,
            false => Path::new("clang"),
        };
        let failed = |e: std::io::Error| format!("bindgen needs clang: {e}");
        let mut child = Command::new(program)
            .args(&self.args)
            .args(args)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let mut stdin = child.stdin.take().expect("the input is a pipe");
        // Clang reads all of its input before it writes.
        let written = stdin.write_all(src.as_bytes());
        drop(stdin);
        let out = child.wait_with_output().map_err(failed)?;
        // Clang can reject a flag before it reads stdin. Keep its diagnostic in that case.
        if out.status.success() {
            written.map_err(failed)?;
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Ok((text(&out.stdout), text(&out.stderr), out.status.success()))
    }

    /// Every macro of the header that stands for a value, with this value if it is an integer.
    fn macro_values(&self, src: &str) -> Result<Vec<(String, Option<i128>)>, String> {
        let (text, errors, ok) = self.run(&["-E", "-dD"], src)?;
        if !ok {
            return Err(errors);
        }
        let mut names: Vec<String> = Vec::new();
        let mut in_header = false;
        for line in text.lines() {
            if let Some(marker) = line.strip_prefix("# ") {
                in_header = marker.contains(&format!("\"{MAIN_FILE}\""));
            } else if let Some(name) = line.strip_prefix("#undef ") {
                names.retain(|n| n != name.trim());
            } else if let Some(define) = line.strip_prefix("#define ").filter(|_| in_header) {
                let (name, body) = define.split_once(' ').unwrap_or((define, ""));
                if !name.contains('(') && !body.trim().is_empty() {
                    names.push(name.to_string());
                }
            }
        }
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut expansions = format!("{src}\n");
        for (nth, name) in names.iter().enumerate() {
            expansions.push_str(&format!("{PROBE}{nth} {name}\n{PROBE}\n"));
        }
        let (expansions, _, _) = self.run(&["-E", "-P"], &expansions)?;
        let mut probe = format!("{src}\n");
        for (nth, name) in names.iter().enumerate() {
            let text = expansions.split_once(&format!("{PROBE}{nth} "));
            let text = text.and_then(|(_, rest)| rest.split_once(PROBE));
            if text.is_some_and(|(text, _)| is_closed(text)) {
                probe.push_str(&format!("enum {{ {PROBE}{nth} = ({name}) }};\n"));
            }
        }
        // A macro that is no value is an error here, and the tree has no value for it.
        let (tree, _, _) = self.tree(&probe)?;
        let mut values = BTreeMap::new();
        for constant in inner(&tree).iter().flat_map(inner) {
            if let Some(nth) = name(constant).strip_prefix(PROBE) {
                values.insert(nth.to_string(), explicit_value(constant));
            }
        }
        let value = |nth: usize| values.get(&nth.to_string()).copied().flatten();
        Ok(names
            .into_iter()
            .enumerate()
            .map(|(nth, name)| (name, value(nth)))
            .collect())
    }
}

/// Whether `text` ends nothing and leaves nothing open that is not its own.
fn is_closed(text: &str) -> bool {
    let mut open = Vec::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' | '\'' => loop {
                match chars.next() {
                    Some('\\') => drop(chars.next()),
                    Some(end) if end == ch => break,
                    Some(_) => {}
                    None => return false,
                }
            },
            '(' => open.push(')'),
            '[' => open.push(']'),
            '{' => open.push('}'),
            ')' | ']' | '}' if open.pop() != Some(ch) => return false,
            ';' if open.is_empty() => return false,
            _ => {}
        }
    }
    open.is_empty()
}

fn inner(node: &Value) -> &[Value] {
    node.get("inner").and_then(Value::as_array).unwrap_or(&[])
}

fn text<'a>(node: &'a Value, key: &str) -> &'a str {
    node.get(key).and_then(Value::as_str).unwrap_or("")
}

fn kind(node: &Value) -> &str {
    text(node, "kind")
}

fn name(node: &Value) -> &str {
    text(node, "name")
}

fn holds(node: &Value, key: &str) -> bool {
    node.get(key) == Some(&Value::Bool(true))
}

fn has(node: &Value, part: &str) -> bool {
    inner(node).iter().any(|n| kind(n) == part)
}

/// The type as the header writes it.
fn spelled(node: &Value) -> &str {
    node.get("type").map_or("", |ty| text(ty, "qualType"))
}

fn in_main_file(node: &Value) -> bool {
    let Some(place) = node.get("loc") else {
        return false;
    };
    let place = place.get("expansionLoc").unwrap_or(place);
    place.get("offset").is_some()
        && place.get("includedFrom").is_none()
        && !holds(node, "isImplicit")
}

/// The value after `=` of an enum constant.
fn explicit_value(constant: &Value) -> Option<i128> {
    let mut node = initializer(constant)?;
    loop {
        if kind(node) == "ConstantExpr" {
            return text(node, "value").parse().ok();
        }
        node = inner(node).first()?;
    }
}

fn initializer(constant: &Value) -> Option<&Value> {
    let mut parts = inner(constant).iter();
    parts.find(|n| !kind(n).ends_with("Comment") && !kind(n).ends_with("Attr"))
}

/// The struct or enum that a type name stands for.
fn declared<'a>(node: &'a Value, wanted: &str) -> Option<&'a str> {
    if let Some(decl) = node.get("decl").filter(|d| kind(d) == wanted) {
        return Some(text(decl, "id"));
    }
    inner(node).iter().find_map(|n| declared(n, wanted))
}

const QUALIFIERS: [&str; 9] = [
    "const",
    "volatile",
    "restrict",
    "__restrict",
    "_Nonnull",
    "_Nullable",
    "_Null_unspecified",
    "struct",
    "union",
];

/// The words of a type without the ones that do not change which value it is.
fn plain(ty: &str) -> String {
    let spaced = ty.replace('*', " * ");
    let words = spaced
        .split_whitespace()
        .filter(|w| !QUALIFIERS.contains(w));
    words.collect::<Vec<_>>().join(" ")
}

/// The type behind a type name, with the spelling `const char *` if it is one.
fn resolve(ty: &str, typedefs: &BTreeMap<String, String>) -> String {
    let mut ty = ty.trim().to_string();
    for _ in 0..32 {
        if ty.contains(['*', '[', '(']) {
            break;
        }
        match typedefs.get(&plain(&ty)) {
            Some(target) if *target != ty => ty = target.clone(),
            _ => break,
        }
    }
    ty
}

/// What an opaque pointer points to, or the name of the pointer type for `typedef void *name`.
pub(super) fn handle_key(ty: &str, typedefs: &BTreeMap<String, String>) -> Option<String> {
    let target = resolve(ty, typedefs);
    if target.contains(['[', '(']) {
        return None;
    }
    let target = plain(&target);
    let base = target.strip_suffix(" *")?.trim();
    match base {
        "char" => None,
        "void" if ty.contains('*') => Some("void*".into()),
        "void" => Some(plain(ty)),
        base => Some(base.replace(" *", "")),
    }
}

#[derive(Default)]
struct Reader {
    header: Header,
    /// The integer type of each enum, by the id of its declaration.
    enums: BTreeMap<String, Result<&'static str, String>>,
    /// The declaration of `enum name`.
    enum_names: BTreeMap<String, String>,
    /// The type name of each struct without a tag, by the id of its declaration.
    record_names: BTreeMap<String, String>,
    names: BTreeSet<String>,
}

impl Reader {
    fn skip(&mut self, name: &str, reason: impl Into<String>) {
        if !self.names.contains(name) {
            self.header.skipped.push((name.into(), reason.into()));
        }
    }

    /// Whether the module can have `name`, which it does not have yet.
    fn takes(&mut self, name: &str) -> bool {
        if self.names.contains(name) {
            return false;
        }
        if !is_valid_ident(name) {
            self.skip(name, "its name is a word of the language");
            return false;
        }
        self.names.insert(name.into())
    }

    fn types(&mut self, node: &Value) {
        match kind(node) {
            "TypedefDecl" => {
                let alias = name(node).to_string();
                if let Some(id) = declared(node, "EnumDecl") {
                    if !spelled(node).contains('*') {
                        self.enum_names.insert(alias.clone(), id.into());
                    }
                }
                if let Some(id) = declared(node, "RecordDecl") {
                    if !spelled(node).contains('*') {
                        self.record_names.entry(id.into()).or_insert(alias.clone());
                    }
                }
                self.header.typedefs.insert(alias, spelled(node).into());
            }
            "EnumDecl" => {
                let id = text(node, "id").to_string();
                if !has(node, "EnumConstantDecl") {
                    return;
                }
                if !name(node).is_empty() {
                    self.enum_names.insert(name(node).into(), id.clone());
                }
                self.enums.insert(id, enum_type(node));
            }
            _ => {}
        }
    }

    fn constant(&mut self, name: &str, value: i128) {
        if !(i64::MIN as i128..=u64::MAX as i128).contains(&value) {
            self.skip(name, "its value has more than 64 bits");
        } else if self.takes(name) {
            self.header.constants.push(BoundCConst {
                name: name.into(),
                value,
                ty: if value < 0 { "i64" } else { "u64" }.into(),
            });
        }
    }

    fn enumeration(&mut self, node: &Value) {
        for (name, value) in enum_values(node) {
            match value {
                Some(value) => self.constant(&name, value),
                None => self.skip(&name, "clang shows no value for it"),
            }
        }
    }

    fn record(&mut self, node: &Value) {
        if !holds(node, "completeDefinition") {
            return;
        }
        let tag = name(node);
        let alias = self.record_names.get(text(node, "id"));
        let name = match alias {
            Some(alias) => alias.clone(),
            None if tag.is_empty() => return,
            None => tag.to_string(),
        };
        match self.fields(node) {
            Ok(fields) => {
                if self.takes(&name) {
                    self.header.structs.push(BoundCStruct { name, fields });
                }
            }
            Err(reason) => self.skip(&name, reason),
        }
    }

    fn fields(&self, node: &Value) -> Result<Vec<(String, String)>, String> {
        if text(node, "tagUsed") != "struct" {
            return Err("Axiom has no unions".into());
        }
        let mut fields = Vec::new();
        for field in inner(node) {
            match kind(field) {
                "FieldDecl" => {}
                "RecordDecl" | "IndirectFieldDecl" => {
                    return Err("it has a struct or union inside".into());
                }
                _ => continue,
            }
            let field_name = name(field);
            if holds(field, "isBitfield") {
                return Err(format!("`{field_name}` is a bit field"));
            }
            if !is_valid_ident(field_name) {
                return Err(format!("`{field_name}` is a word of the language"));
            }
            let ty = self.value_type(spelled(field));
            let ty = ty.map_err(|reason| format!("`{field_name}`: {reason}"))?;
            fields.push((field_name.to_string(), ty));
        }
        if fields.is_empty() {
            return Err("it has no fields".into());
        }
        Ok(fields)
    }

    fn function(&mut self, node: &Value) {
        let name = name(node);
        if self.names.contains(name) {
            return;
        }
        match self.signature(node) {
            Ok(function) => {
                if self.takes(name) {
                    self.header.functions.push(function);
                }
            }
            Err(reason) => self.skip(name, reason),
        }
    }

    fn signature(&self, node: &Value) -> Result<BoundCFunction, String> {
        let name = name(node).to_string();
        if text(node, "storageClass") == "static" || holds(node, "inline") {
            return Err("it is inline, so no library has it".into());
        }
        if has(node, "AsmLabelAttr") {
            return Err("the library has it under another name".into());
        }
        if holds(node, "variadic") {
            return Err("it takes any number of arguments".into());
        }
        let ty = spelled(node);
        let ty = ty.split(" __attribute__").next().unwrap_or(ty).trim();
        let open = opening(ty).ok_or("clang shows no type for it")?;
        let returned = ty[..open].trim();
        if returned.contains('(') {
            return Err("it returns a function".into());
        }
        let mut params = Vec::new();
        let mut raw_param_types = Vec::new();
        let declared = inner(node).iter().filter(|n| kind(n) == "ParmVarDecl");
        for (nth, param) in declared.enumerate() {
            let taken = |name: &str| params.iter().any(|(n, _)| n == name);
            let mut param_name = self::name(param).to_string();
            if !is_valid_ident(&param_name) {
                param_name = format!("arg{nth}");
            }
            while taken(&param_name) {
                param_name.push('_');
            }
            let ty = self.value_type(spelled(param));
            let ty = ty.map_err(|reason| format!("parameter {}: {reason}", nth + 1))?;
            params.push((param_name, ty));
            raw_param_types.push(spelled(param).to_string());
        }
        if params.is_empty() && &ty[open..] == "()" {
            return Err("it is declared without a list of its parameters".into());
        }
        let ret_ty = match resolve(returned, &self.header.typedefs).as_str() {
            "void" => "unit".into(),
            _ => self
                .value_type(returned)
                .map_err(|reason| format!("result: {reason}"))?,
        };
        Ok(BoundCFunction {
            c_signature: format!("{returned} {name}{};", &ty[open..]),
            name,
            params,
            raw_param_types,
            ret_ty,
            raw_ret_type: returned.into(),
        })
    }

    /// The Axiom type with the same size and the same values.
    fn value_type(&self, spelled: &str) -> Result<String, String> {
        if spelled.contains("va_list") {
            return Err("it is a list of any number of arguments".into());
        }
        let ty = resolve(spelled, &self.header.typedefs);
        if ty.contains('[') {
            return Err("it is an array".into());
        }
        if ty.contains('(') {
            let other = ["_Atomic", "__attribute__", "typeof"];
            if !ty.contains("(*") || other.iter().any(|word| ty.contains(word)) {
                return Err(format!("Axiom has no type like `{ty}`"));
            }
            return Ok("Ptr".into());
        }
        let words = plain(&ty);
        if let Some(base) = words.strip_suffix(" *") {
            let target = ty.rsplit_once('*').map_or("", |(target, _)| target);
            let writes = !target.split(['*', ' ']).any(|word| word == "const");
            return Ok(match base {
                "char" if !writes => "str",
                // `typedef void *name` is a handle, and any other `void *` is an address.
                "void" | "void *" if spelled.contains('*') => "u64",
                _ => "Ptr",
            }
            .into());
        }
        if ty
            .split(' ')
            .any(|word| word == "struct" || word == "union")
        {
            return Err(format!("`{ty}` is passed by value"));
        }
        if let Some(name) = words.strip_prefix("enum ") {
            let id = self.enum_names.get(name);
            return match id.and_then(|id| self.enums.get(id)) {
                Some(ty) => ty.clone().map(String::from),
                None => Err(format!("`{ty}` has no values")),
            };
        }
        Ok(match words.as_str() {
            "_Bool" | "bool" => "bool",
            "float" => "f32",
            "double" => "f64",
            "unsigned char" => "u8",
            "unsigned short" => "u16",
            "unsigned int" => "u32",
            "int" => "i32",
            "long" if cfg!(windows) => "i32",
            "unsigned long" if cfg!(windows) => "u32",
            "long" | "long long" => "i64",
            "unsigned long" | "unsigned long long" => "u64",
            _ => return Err(format!("Axiom has no type like `{ty}`")),
        }
        .into())
    }
}

/// The bracket in front of the parameters in the type of a function.
fn opening(ty: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (at, ch) in ty.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

fn enum_values(node: &Value) -> Vec<(String, Option<i128>)> {
    let mut next = Some(0);
    let constants = inner(node).iter().filter(|n| kind(n) == "EnumConstantDecl");
    constants
        .map(|constant| {
            let value = match initializer(constant) {
                Some(_) => explicit_value(constant),
                None => next,
            };
            next = value.map(|v| v + 1);
            (name(constant).to_string(), value)
        })
        .collect()
}

fn enum_type(node: &Value) -> Result<&'static str, String> {
    if has(node, "PackedAttr") || node.get("fixedUnderlyingType").is_some() {
        return Err("the enum has its own size".into());
    }
    let values: Option<Vec<i128>> = enum_values(node).into_iter().map(|(_, v)| v).collect();
    let values = values.ok_or("clang shows no values for the enum")?;
    if values.iter().all(|v| u32::try_from(*v).is_ok()) {
        Ok("u32")
    } else if values.iter().all(|v| i32::try_from(*v).is_ok()) {
        Ok("i32")
    } else {
        Err("the enum has values with more than 32 bits".into())
    }
}
