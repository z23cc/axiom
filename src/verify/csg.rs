use crate::ast::*;
use crate::fmt;
use crate::frontend::fn_key::{item_keys, module_digest};
use crate::util::sha256::{sha256_bytes, to_hex};
use std::collections::{BTreeMap, BTreeSet};

/// Content-Addressed Semantic Graph (CSG)
#[derive(Debug, Clone)]
pub struct SymbolNode {
    pub name: String,
    pub kind: String,
    /// Changes with the symbol and with every symbol that it can reach, not with whitespace
    /// or comments.
    pub hash: String,
    /// The other symbols that this one names.
    pub deps: Vec<String>,
    pub signature: String,
    pub full_canonical: String,
}

#[derive(Debug, Clone)]
pub struct SemanticGraph {
    pub module_name: String,
    pub nodes: BTreeMap<String, SymbolNode>,
}

#[derive(Debug, Clone)]
pub struct ContextSlice {
    pub target: String,
    pub target_hash: String,
    pub estimated_tokens: usize,
    pub budget_tokens: usize,
    pub included_symbols: Vec<(String, String, String)>, // (name, hash, role)
    pub slice_source: String,
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn semantic_hash(canonical: &str, dep_hashes: &[String]) -> String {
    let mut combined = String::from(canonical);
    for dh in dep_hashes {
        combined.push('|');
        combined.push_str(dh);
    }
    let h1 = fnv1a_64(combined.as_bytes());
    let h2 = fnv1a_64(
        combined
            .as_bytes()
            .iter()
            .rev()
            .copied()
            .collect::<Vec<_>>()
            .as_slice(),
    );
    format!("#{:08x}{:04x}", (h1 >> 32) as u32, (h2 & 0xffff) as u16)
}

fn node_kind_and_name(item: &Item) -> (&'static str, String) {
    match item {
        Item::Struct(s) => ("struct", s.name.clone()),
        Item::Table(t) => ("table", t.name.clone()),
        Item::Typestate(ts) if ts.is_linear => ("typestate", ts.name.clone()),
        Item::Typestate(ts) => ("enum", ts.name.clone()),
        Item::Effect(ef) => ("effect", ef.name.clone()),
        Item::Fn(f) => ("fn", f.name.clone()),
        Item::ExternFn(ef) => ("extern_fn", ef.name.clone()),
        Item::Test(t) => ("test", format!("test::{}", t.name)),
        Item::TypeAlias(td) => ("type", td.name.clone()),
        Item::Trait(tr) => ("trait", tr.name.clone()),
        Item::Impl(im) => ("impl", format!("impl::{}", im.target_ty)),
    }
}

/// What a module says outside of its items. It is a symbol of its own, so that a new import does
/// not change the hash of each item. Every field is named, so a new one cannot be left out.
fn module_node(m: &Module) -> SymbolNode {
    let Module {
        name,
        imports,
        items: _,
        public_symbols,
        private_symbols,
        pure_modules,
        // Found when modules are merged. No text says it.
        visibility_violations: _,
    } = m;
    // The order of imports means nothing.
    let imports: BTreeSet<_> = imports.iter().cloned().collect();
    let head = Module {
        name: name.clone(),
        imports: imports.into_iter().collect(),
        items: Vec::new(),
        public_symbols: public_symbols.clone(),
        private_symbols: private_symbols.clone(),
        pure_modules: pure_modules.clone(),
        visibility_violations: Vec::new(),
    };
    let text = fmt::format_module(&head).trim_end().to_string();
    SymbolNode {
        name: format!("module::{name}"),
        kind: "module".into(),
        hash: format!("#{}", &to_hex(&module_digest(&head))[..12]),
        deps: Vec::new(),
        signature: text.clone(),
        full_canonical: text,
    }
}

impl SemanticGraph {
    pub fn build(m: &Module) -> Self {
        let keys = item_keys(m);
        let names: Vec<_> = m.items.iter().map(node_kind_and_name).collect();
        // Items with one name, such as the impls of a type, are one symbol.
        let mut symbols: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (idx, (_, name)) in names.iter().enumerate() {
            symbols.entry(name).or_default().push(idx);
        }
        let node = |(name, items): (&str, Vec<usize>)| {
            let print = |text: fn(&Item) -> String| {
                let texts: Vec<_> = items.iter().map(|&i| text(&m.items[i])).collect();
                texts.join("\n\n")
            };
            let digests: Vec<u8> = items.iter().flat_map(|&i| keys[i].digest).collect();
            let mentions = items.iter().flat_map(|&i| &keys[i].mentions);
            let deps: BTreeSet<&str> = mentions.map(|&i| names[i].1.as_str()).collect();
            let node = SymbolNode {
                name: name.to_string(),
                kind: names[items[0]].0.to_string(),
                hash: format!("#{}", &to_hex(&sha256_bytes(&digests))[..12]),
                deps: deps
                    .into_iter()
                    .filter(|&d| d != name)
                    .map(String::from)
                    .collect(),
                signature: print(|item| match item {
                    Item::Fn(f) => fmt::format_fn_signature(f),
                    other => fmt::format_item(other),
                }),
                full_canonical: print(fmt::format_item),
            };
            (name.to_string(), node)
        };
        let mut nodes: BTreeMap<_, _> = symbols.into_iter().map(node).collect();
        let head = module_node(m);
        nodes.insert(head.name.clone(), head);
        SemanticGraph {
            module_name: m.name.clone(),
            nodes,
        }
    }

    /// How many symbols the module declares, without the one for the module itself.
    pub fn symbol_count(&self) -> usize {
        self.nodes.values().filter(|n| n.kind != "module").count()
    }

    /// Minimal context slice for an AI agent targeting a specific function/symbol.
    /// Includes full target + transitive type/table/typestate defs + ONLY signatures/contracts of callees!
    pub fn slice(&self, target: &str, budget_tokens: usize) -> Option<ContextSlice> {
        let root = self.nodes.get(target)?;
        let mut visited = BTreeSet::new();
        let mut stack = root.deps.clone();
        let mut included = Vec::new();
        let mut buf = format!("module {}\n\n", self.module_name);

        // Always include dependencies first (types in full, callee functions as signature+contract only!)
        while let Some(dep_name) = stack.pop() {
            if !visited.insert(dep_name.clone()) || dep_name == target {
                continue;
            }
            if let Some(node) = self.nodes.get(&dep_name) {
                let snippet = if node.kind == "fn" {
                    format!("// {} {}\n{};\n\n", node.name, node.hash, node.signature)
                } else {
                    format!(
                        "// {} {}\n{}\n\n",
                        node.name, node.hash, node.full_canonical
                    )
                };
                let est = estimate_tokens(&buf)
                    + estimate_tokens(&snippet)
                    + estimate_tokens(&root.full_canonical);
                if est <= budget_tokens {
                    buf.push_str(&snippet);
                    let role = if node.kind == "fn" {
                        "callee_contract"
                    } else {
                        "type_definition"
                    };
                    included.push((node.name.clone(), node.hash.clone(), role.into()));
                    if node.kind != "fn" {
                        for sub in &node.deps {
                            stack.push(sub.clone());
                        }
                    }
                }
            }
        }

        buf.push_str(&format!(
            "// TARGET {} {}\n{}\n",
            root.name, root.hash, root.full_canonical
        ));
        included.push((root.name.clone(), root.hash.clone(), "target".into()));

        Some(ContextSlice {
            target: root.name.clone(),
            target_hash: root.hash.clone(),
            estimated_tokens: estimate_tokens(&buf),
            budget_tokens,
            included_symbols: included,
            slice_source: buf,
        })
    }
}

fn estimate_tokens(s: &str) -> usize {
    // Practical approximation: ~1 token per 3.5 chars
    (s.len() * 10).div_ceil(35)
}
