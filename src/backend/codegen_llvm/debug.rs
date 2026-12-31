//! DWARF emission for unpromoted full SSA. The release pipeline never builds these tables.
use super::*;
use crate::ssa::{BasicBlock, SsaDebug, SsaInst, SsaOp};
use std::fmt::Write;

pub(super) const FRAME_ATTRS: &str = r#" "frame-pointer"="all" "disable-tail-calls"="true""#;

pub(in crate::backend) struct DebugInfo<'a> {
    pub(super) metadata: String,
    next: usize,
    sources: &'a BTreeMap<String, PathBuf>,
    files: BTreeMap<PathBuf, usize>,
    types: HashMap<TypeExpr, (usize, usize, usize)>,
}

fn file_node(path: &Path) -> String {
    let filename = path.file_name().unwrap_or_else(|| "main.ax".as_ref());
    let dir = path.parent().unwrap_or(Path::new("."));
    format!(
        "!DIFile(filename: \"{}\", directory: \"{}\")",
        llvm_escape_bytes(filename.as_encoded_bytes()),
        llvm_escape_bytes(dir.as_os_str().as_encoded_bytes())
    )
}

impl<'a> DebugInfo<'a> {
    pub(super) fn new(source: &Path, sources: &'a BTreeMap<String, PathBuf>) -> Self {
        let path = std::path::absolute(source).unwrap_or_else(|_| source.to_owned());
        Self {
            metadata: format!(
                "\ndeclare void @llvm.dbg.declare(metadata, metadata, metadata)\n\
                !llvm.dbg.cu = !{{!0}}\n\
                !llvm.module.flags = !{{!1, !2}}\n\
                !0 = distinct !DICompileUnit(language: DW_LANG_C99, file: !3, producer: \"Axiom Compiler {}\", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)\n\
                !1 = !{{i32 2, !\"Dwarf Version\", i32 5}}\n\
                !2 = !{{i32 2, !\"Debug Info Version\", i32 3}}\n\
                !3 = {}\n", env!("CARGO_PKG_VERSION"), file_node(&path)),
            next: 14, // !6 through !13 are reserved for alias analysis and loop hints.
            sources,
            files: BTreeMap::from([(path, 3)]),
            types: HashMap::new(),
        }
    }

    fn node(&mut self, content: String) -> usize {
        let id = self.next;
        self.next += 1;
        writeln!(self.metadata, "!{id} = {content}").unwrap();
        id
    }

    // LLVM's unpacked structs pad each field to its ABI alignment. In particular
    // adjacent i1 fields each occupy one byte, not a full Axiom runtime word.
    fn ty(&mut self, cg: &LlvmCodegen, ty: &TypeExpr) -> (usize, usize, usize) {
        if let Some(&layout) = self.types.get(ty) {
            return layout;
        }
        let name = llvm_escape_bytes(ty.display().as_bytes());
        let llvm = cg.llvm_ty(ty);
        let layout = match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.ty(cg, inner),
            TypeExpr::Named(n) if llvm.starts_with("%struct.") => {
                let mut members = Vec::new();
                let mut size = 0usize;
                let mut align = 8;
                for field in &cg.structs[n.as_str()].fields {
                    let (base, bits, alignment) = self.ty(cg, &field.ty);
                    align = align.max(alignment);
                    size = size.next_multiple_of(alignment);
                    let member = self.node(format!("!DIDerivedType(tag: DW_TAG_member, name: \"{}\", baseType: !{base}, size: {bits}, offset: {size})", llvm_escape_bytes(field.name.as_bytes())));
                    members.push(format!("!{member}"));
                    size += bits;
                }
                size = size.next_multiple_of(align);
                let id = self.node(format!("!DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\", size: {size}, elements: !{{{}}})", members.join(", ")));
                (id, size, align)
            }
            _ if llvm.starts_with("%ts.") => {
                let bits = 64 * (1 + cg.layout.typestate_payload_words(&llvm[4..]).max(1));
                let mut members = Vec::new();
                if let TypeExpr::Typestate(owner, state) = ty {
                    let variant = cg.typestates[owner.as_str()].variants.iter().find(|v| &v.name == state);
                    if let Some(variant) = variant {
                        // Variant storage starts with the tag and packs scalars into full words.
                        // Nested aggregates do not necessarily have their native struct layout.
                        let mut offset = 64;
                        for field in &variant.fields {
                            if matches!(cg.llvm_ty(&field.ty).as_str(), "i64" | "i1" | "double" | "ptr") {
                                let (base, size, _) = self.ty(cg, &field.ty);
                                let member = self.node(format!("!DIDerivedType(tag: DW_TAG_member, name: \"{}\", baseType: !{base}, size: {size}, offset: {offset})", llvm_escape_bytes(field.name.as_bytes())));
                                members.push(format!("!{member}"));
                            }
                            offset += 64 * cg.layout.type_expr_word_width(&field.ty);
                        }
                    }
                }
                (self.node(format!("!DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\", size: {bits}, elements: !{{{}}})", members.join(", "))), bits, 64)
            }
            _ if llvm == "ptr" => (self.node(format!("!DIDerivedType(tag: DW_TAG_pointer_type, name: \"{name}\", baseType: null, size: 64)")), 64, 64),
            _ => {
                let (bits, encoding) = match ty {
                    TypeExpr::I64 => (64, "signed"),
                    TypeExpr::F64 => (64, "float"),
                    TypeExpr::Bool => (8, "boolean"),
                    _ => (64, "unsigned"),
                };
                (self.node(format!("!DIBasicType(name: \"{name}\", size: {bits}, encoding: DW_ATE_{encoding})")), bits, bits)
            }
        };
        self.types.insert(ty.clone(), layout);
        layout
    }

    pub(super) fn function<'b>(
        &'b mut self,
        cg: &LlvmCodegen,
        f: &'b FnDef,
        symbol: &str,
        bindings: SsaDebug,
    ) -> Function<'b, 'a> {
        let file = if let Some(path) = f
            .origin_module
            .as_ref()
            .and_then(|key| self.sources.get(key))
        {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
            if let Some(&file) = self.files.get(&path) {
                file
            } else {
                let file = self.node(file_node(&path));
                self.files.insert(path, file);
                file
            }
        } else {
            3
        };
        let mut types = vec![format!("!{}", self.ty(cg, &f.ret_ty).0)];
        for p in &f.params {
            types.push(format!("!{}", self.ty(cg, &p.ty).0));
        }
        let signature = self.node(format!(
            "!DISubroutineType(types: !{{{}}})",
            types.join(", ")
        ));
        let line = f.span.line.max(1);
        let subprogram = self.node(format!("distinct !DISubprogram(name: \"{}\", linkageName: \"{}\", scope: !{file}, file: !{file}, line: {line}, type: !{signature}, scopeLine: {line}, spFlags: DISPFlagDefinition, unit: !0)", llvm_escape_bytes(f.name.as_bytes()), llvm_escape_bytes(symbol.as_bytes())));
        let mut scopes = vec![subprogram];
        for &(parent, span) in &bindings.scopes {
            scopes.push(self.node(format!(
                "distinct !DILexicalBlock(scope: !{}, file: !{file}, line: {}, column: {})",
                scopes[parent],
                span.line.max(1),
                column(span)
            )));
        }
        Function {
            module: self,
            f,
            file,
            subprogram,
            scopes,
            bindings,
            locations: BTreeMap::new(),
        }
    }
}

fn column(span: Span) -> usize {
    span.col.min(u16::MAX as usize)
}

pub(super) struct Function<'b, 'a> {
    module: &'b mut DebugInfo<'a>,
    f: &'b FnDef,
    file: usize,
    pub(super) subprogram: usize,
    scopes: Vec<usize>,
    bindings: SsaDebug,
    locations: BTreeMap<(usize, usize, usize), usize>,
}

impl Function<'_, '_> {
    fn location(&mut self, scope: usize, span: Span) -> usize {
        let span = if span.line == 0 { self.f.span } else { span };
        let (line, col) = (span.line.max(1), column(span));
        *self.locations.entry((scope, line, col)).or_insert_with(|| {
            self.module.node(format!(
                "!DILocation(line: {line}, column: {col}, scope: !{scope})"
            ))
        })
    }

    // Parameter stores belong to the prologue, before the first lexical scope.
    pub(super) fn in_prologue(&self, inst: &SsaInst) -> bool {
        self.bindings
            .scope_at
            .first_key_value()
            .is_some_and(|(&first, _)| inst.id < first)
    }

    pub(super) fn entry(&mut self) -> usize {
        self.location(self.subprogram, self.f.span)
    }

    fn scope(&self, inst: &SsaInst) -> usize {
        self.bindings
            .scope_at
            .range(..=inst.id)
            .next_back()
            .map_or(self.subprogram, |(_, &id)| self.scopes[id])
    }

    pub(super) fn instruction(&mut self, inst: &SsaInst) -> usize {
        self.location(self.scope(inst), inst.span)
    }

    pub(super) fn terminator(&mut self, bb: &BasicBlock) -> usize {
        if let Some(&(scope, span)) = self.bindings.exits.get(&bb.id) {
            self.location(self.scopes[scope], span)
        } else if let Some(inst) = bb.insts.last() {
            self.instruction(inst)
        } else {
            self.entry()
        }
    }

    pub(super) fn declare(&mut self, cg: &LlvmCodegen, inst: &SsaInst, ptr: &str, ir: &mut String) {
        let (name, arg, ty, expr) = match &inst.op {
            SsaOp::Alloca(ty) => {
                let Some((name, arg)) = self.bindings.slots.get(&inst.id) else {
                    return;
                };
                (name, *arg, ty, "")
            }
            SsaOp::ParamPtr(index, name) => (
                name,
                Some(index + 1),
                &self.f.params[*index].ty,
                "DW_OP_deref",
            ),
            _ => return,
        };
        let name = llvm_escape_bytes(crate::opt::unique_names::source_name(name).as_bytes());
        let ty = self.module.ty(cg, ty).0;
        let arg = arg.map_or_else(String::new, |index| format!("arg: {index}, "));
        let scope = self.scope(inst);
        let line = inst.span.line.max(1);
        let file = self.file;
        let variable = self.module.node(format!("distinct !DILocalVariable(name: \"{name}\", {arg}scope: !{scope}, file: !{file}, line: {line}, type: !{ty})"));
        let loc = self.instruction(inst);
        writeln!(ir, "  call void @llvm.dbg.declare(metadata ptr {ptr}, metadata !{variable}, metadata !DIExpression({expr})), !dbg !{loc}").unwrap();
    }
}

// A single SSA operation may emit several LLVM instructions, including
// labelled cold blocks for runtime faults. Only instructions carry locations.
pub(super) fn annotate(ir: &mut String, start: usize, loc: usize) {
    if start == ir.len() {
        return;
    }
    let emitted = ir.split_off(start);
    for line in emitted.lines() {
        ir.push_str(line);
        let text = line.trim();
        if !text.is_empty() && !text.starts_with(';') && !text.ends_with(':') {
            write!(ir, ", !dbg !{loc}").unwrap();
        }
        ir.push('\n');
    }
}
