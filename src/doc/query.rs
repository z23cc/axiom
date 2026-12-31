//! Read-only queries over an already loaded index. Paths and I/O belong to the caller.
use super::{budget, search, Index};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const SCHEMA: &str = "axiom.doc.query.v1";

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub action: String,
    #[serde(default)]
    pub text: String,
    pub kind: Option<String>,
    pub module: Option<String>,
    pub effect: Option<String>,
    pub input: Option<String>,
    pub returns: Option<String>,
    #[serde(default)]
    pub pure: bool,
    pub level: Option<String>,
    pub budget: Option<usize>,
    pub limit: Option<usize>,
}

impl Query {
    pub fn execute(&self, index: &Index) -> Result<Value, String> {
        if self.action != "search"
            && (self.kind.is_some()
                || self.module.is_some()
                || self.effect.is_some()
                || self.input.is_some()
                || self.returns.is_some()
                || self.pure
                || self.limit.is_some())
        {
            return Err("filters and limit require search".into());
        }
        if self.action != "context" && (self.budget.is_some() || self.level.is_some()) {
            return Err("budget and level require context".into());
        }
        let symbols = &index.symbols;
        if self.action == "search" {
            let filter = search::Filter {
                kind: self.kind.clone(),
                module: self.module.clone(),
                effect: self.effect.clone(),
                input: self.input.clone(),
                returns: self.returns.clone(),
                pure: self.pure,
            };
            let mut rows = search::search(symbols, &self.text, &filter);
            let total = rows.len();
            let limit = self.limit.unwrap_or(20);
            if limit == 0 {
                return Err("limit must be positive".into());
            }
            rows.truncate(limit);
            return Ok(
                json!({"schema":SCHEMA,"results":rows,"total":total,"truncated":total>limit}),
            );
        }
        let symbol = search::resolve(symbols, &self.text)?;
        let m = &symbol.metadata;
        let related = || symbols.iter().filter(|s| symbol.related.contains(&s.id));
        let results = match self.action.as_str() {
            "show" => json!([symbol]),
            "examples" => json!(symbol.examples),
            "contracts" => {
                json!([{"id":symbol.id,"path":symbol.path,"requires":m.requires,"ensures":m.ensures,"decreases":m.decreases,"fails":m.fails,"verification":symbol.verification}])
            }
            "related" => json!(related().collect::<Vec<_>>()),
            "context" => {
                let mut rows = vec![symbol];
                rows.extend(related());
                return budget::context(
                    &rows,
                    self.level.as_deref().unwrap_or("usage"),
                    self.budget.unwrap_or(2000),
                );
            }
            _ => return Err(format!("unknown doc operation: {}", self.action)),
        };
        Ok(json!({"schema":SCHEMA,"id":symbol.id,"results":results}))
    }
}
