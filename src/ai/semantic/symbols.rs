use super::Transaction;
use crate::ast::Item;
use crate::lexer::{TokenKind, tokenize};
use crate::patch::parse_source;
use crate::rewrite::Edits;
use serde_json::{Value, json};

pub(super) fn declaration<'a>(source: &'a str, name: &str) -> Result<&'a str, String> {
    let module = parse_source(source)?;
    let function = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Fn(f) if f.name == name => Some(f),
            _ => None,
        })
        .ok_or_else(|| format!("unknown function '{name}'"))?;

    // FnDef starts at the fn keyword. Include modifiers and explicit visibility.
    let mut start = function.span.start;
    let prefix = tokenize(&source[..start]).map_err(|e| e.message)?;
    for token in prefix.iter().rev() {
        match token.kind {
            TokenKind::Eof => continue,
            TokenKind::AtIdent(_) | TokenKind::Reactive => start = token.span.start,
            TokenKind::Ident(ref word)
                if word == "priv" && function.is_priv
                    || word == "pub" && module.public_symbols.contains(name) =>
            {
                start = token.span.start;
                break;
            }
            _ => break,
        }
    }
    let end = Edits::of(source)?.block_range(&function.body)?.end;
    Ok(&source[start..end])
}

impl Transaction {
    /// List canonical workspace function names without observing their implementations.
    pub fn symbols(&self) -> Vec<String> {
        let mut names = self.base.snapshot.canonical_versions();
        if self.adds_function() {
            for key in &self.writes {
                names.insert(key.clone(), 0);
            }
        }
        for key in self
            .declarations
            .keys()
            .filter(|key| !key.starts_with("test:") && !key.starts_with("type:"))
        {
            if names.remove(key).is_none() {
                names.insert(key.clone(), 0);
            }
        }
        names.into_keys().collect()
    }

    /// Read the exact draft declaration and pin its version in the base snapshot.
    pub fn symbol(&mut self, name: &str) -> Result<Value, String> {
        let (key, path) = self.require_function(name)?;
        let local = key.rsplit_once("::").map_or(key, |(_, local)| local);
        let source = self.files().get(path).ok_or("missing symbol source")?;
        let code = declaration(source, local)?;
        let value = json!({
            "name": key,
            "path": path,
            "version": self.base.snapshot.version(key),
            "symbol_id": self.base.snapshot.symbol_id(key),
            "code": code,
            "base_revision": self.base_revision(),
        });
        self.observe(name)?;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Workspace;
    use crate::patch::PatchOp;
    use serde_json::json;

    #[test]
    fn symbols_use_declared_names_and_preserve_the_exact_declaration() {
        let code = "pub /* note */ @memo fn  fee(x: u64) -> u64 {\r\n  // } café\r\n  x\r\n}";
        let files = [
            (
                "main.ax".into(),
                "module app\nimport prices as p;\nfn total() -> u64 { p::fee(1) }".into(),
            ),
            (
                "prices.ax".into(),
                format!("module rates\n// before\n{code} // after\n"),
            ),
        ];
        let workspace = Workspace::from_files("main.ax".into(), files.into()).unwrap();
        let mut tx = workspace.begin();
        assert_eq!(tx.symbols(), ["rates::fee", "total"]);
        assert!(tx.symbol("p::fee").is_err());
        assert!(tx.reads.is_empty());
        assert_eq!(
            tx.symbol("rates::fee").unwrap(),
            json!({"name":"rates::fee", "symbol_id":workspace.snapshot().symbol_id("rates::fee"), "path":"prices.ax", "version":0, "code":code, "base_revision":0})
        );
        assert_eq!(tx.reads, ["rates::fee".to_owned()].into());
        assert_eq!(tx.symbol("app::total").unwrap()["name"], "total");
        assert_eq!(
            tx.symbol("total").unwrap(),
            tx.symbol("app::total").unwrap()
        );
    }

    #[test]
    fn symbol_reads_draft_text_with_base_versions() {
        let workspace =
            Workspace::new("module app\nfn f() -> u64 { 1 }\nfn g() -> u64 { 2 }".into()).unwrap();
        let mut first = workspace.begin();
        first
            .patch(PatchOp::ReplaceBody {
                fn_name: "g".into(),
                body_src: "{ 3 }".into(),
            })
            .unwrap();
        workspace.commit(first).unwrap();

        let mut tx = workspace.begin();
        tx.patch(PatchOp::ReplaceBody {
            fn_name: "f".into(),
            body_src: "{  4  }".into(),
        })
        .unwrap();
        assert_eq!(tx.symbol("g").unwrap()["version"], 1);
        assert_eq!(
            tx.symbol("app::f").unwrap(),
            json!({"name":"f", "symbol_id":workspace.snapshot().symbol_id("f"), "path":"main.ax", "version":0, "code":"fn f() -> u64 {  4  }", "base_revision":1})
        );
    }
}
