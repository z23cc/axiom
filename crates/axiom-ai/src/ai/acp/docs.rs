//! Read-only documentation over the embedded library or one virtual source file.
use crate::doc::{Index, query::Query};
use crate::json;
use crate::workspace::Sources;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::LazyLock;

pub(super) const PREFIX: &str = "axiom_doc_";
static STDLIB: LazyLock<Result<Index, String>> = LazyLock::new(Index::standard_library);

#[derive(Default)]
pub(super) struct Cache {
    inline: Option<(String, bool, Index)>,
}

impl Cache {
    pub(super) fn query(&mut self, action: &str, args: &json::Value) -> Result<String, String> {
        // Only the operation-specific fields reach Query. MCP has checked their types.
        let mut fields: serde_json::Map<String, Value> = match args {
            json::Value::Null => Default::default(),
            _ => serde_json::from_str(&args.to_string()).map_err(|e| e.to_string())?,
        };
        let source = fields.remove("source");
        let public = fields.remove("public_only").and_then(|v| v.as_bool());
        fields.insert("action".into(), json!(action));
        let query: Query =
            serde_json::from_value(Value::Object(fields)).map_err(|e| e.to_string())?;
        let index = match source {
            Some(Value::String(text)) => self.inline(text, public.unwrap_or(false))?,
            _ if public.is_some() => return Err("public_only requires source".into()),
            _ => STDLIB.as_ref().map_err(Clone::clone)?,
        };
        Ok(query.execute(index)?.to_string())
    }

    fn inline(&mut self, source: String, public_only: bool) -> Result<&Index, String> {
        if !self
            .inline
            .as_ref()
            .is_some_and(|(text, public, _)| *text == source && *public == public_only)
        {
            let files = BTreeMap::from([("main.ax".to_owned(), &source)]);
            let ws = Sources::load_virtual("main.ax", &files)?;
            self.inline = Some((source, public_only, Index::project(&ws, public_only)?));
        }
        Ok(&self.inline.as_ref().unwrap().2)
    }
}

pub(super) fn tools() -> impl Iterator<Item = Value> {
    [
        ("search", "Search documentation by text and filters. Omit text to list matches."),
        ("show", "Show a complete symbol record by id, path or unique name."),
        ("contracts", "Read declared contracts and verification status without proving them."),
        ("examples", "Read documentation examples without running them."),
        ("context", "Get budgeted context for a symbol, then related records. Budget counts UTF-8 JSON bytes including a final newline."),
        ("related", "Look up related symbols by id, path or unique name."),
    ].into_iter().map(|(action, description)| {
        let mut properties = json!({
            "text":{"type":"string"},
            "source":{"type":"string","description":"Inline Axiom file. Omit for the embedded standard library."},
            "public_only":{"type":"boolean","description":"Only for inline source. Defaults to false."}
        });
        let mut required = vec!["text"];
        if action == "search" {
            required.clear();
            for key in ["kind", "module", "effect", "input", "returns"] {
                properties[key] = json!({"type":"string"});
            }
            properties["pure"] = json!({"type":"boolean"});
            properties["limit"] = json!({"type":"integer","minimum":1,"default":20});
        } else if action == "context" {
            properties["level"] = json!({"type":"string","enum":["summary","usage","detail","deep"],"default":"usage"});
            properties["budget"] = json!({"type":"integer","minimum":1,"default":2000});
        }
        json!({
            "name": format!("{PREFIX}{action}"),
            "description": description,
            "annotations": {"readOnlyHint":true,"openWorldHint":false},
            "inputSchema": {"type":"object","properties":properties,"required":required,
                "additionalProperties":false,"dependentRequired":{"public_only":["source"]}}
        })
    })
}
