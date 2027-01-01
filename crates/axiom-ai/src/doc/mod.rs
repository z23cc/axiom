//! Public documentation data shared by CLI, editor and agent integrations.
use serde::{Deserialize, Serialize};

pub(crate) mod budget;
pub mod collect;
pub mod diagnostics;
pub mod examples;
pub(crate) mod metadata;
pub mod packages;
pub mod quality;
pub mod query;
pub mod relations;
pub(crate) mod search;
pub mod verification;

pub const SCHEMA: &str = "axiom.doc.v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Index {
    pub schema: String,
    pub compiler_version: String,
    pub symbols: Vec<Symbol>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Symbol {
    pub id: String,
    pub module: String,
    pub name: String,
    pub path: String,
    pub kind: String,
    pub visibility: String,
    // The v1 schema requires this key even when its value is null.
    #[serde(deserialize_with = "Option::deserialize")]
    pub parent: Option<String>,
    pub signature: String,
    pub docs: String,
    pub source: Source,
    pub examples: Vec<Example>,
    pub metadata: Metadata,
    pub verification: String,
    pub related: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub file: String,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Example {
    pub line: usize,
    pub language: String,
    pub code: String,
    #[serde(default)]
    pub mode: ExampleMode,
    pub expected: Option<String>,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExampleMode {
    #[default]
    Run,
    NoRun,
    Ignore,
    CompileFail,
    ShouldPanic,
    ProofPass,
    ProofFail,
    TypeFail,
    EffectFail,
    OwnershipFail,
    Counterexample,
}

impl ExampleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::NoRun => "no_run",
            Self::Ignore => "ignore",
            Self::CompileFail => "compile_fail",
            Self::ShouldPanic => "should_panic",
            Self::ProofPass => "proof_pass",
            Self::ProofFail => "proof_fail",
            Self::TypeFail => "type_fail",
            Self::EffectFail => "effect_fail",
            Self::OwnershipFail => "ownership_fail",
            Self::Counterexample => "counterexample",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metadata {
    pub parameters: Vec<Parameter>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub returns: Option<String>,
    pub effects: Vec<String>,
    pub type_parameters: Vec<String>,
    pub bounds: Vec<String>,
    pub requires: Vec<String>,
    pub ensures: Vec<String>,
    pub fails: Vec<String>,
    pub decreases: Vec<String>,
    pub fields: Vec<Parameter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Parameter {
    pub name: String,
    pub ty: String,
    pub mode: String,
}

impl Index {
    pub fn project(
        ws: &crate::workspace::LoadedWorkspace,
        public_only: bool,
    ) -> Result<Self, String> {
        Self::from_symbols(
            collect::workspace(ws, None, public_only)?,
            Some(&ws.names()),
        )
    }

    pub fn standard_library() -> Result<Self, String> {
        let mut symbols = Vec::new();
        for &(name, _) in crate::stdlib::MODULES {
            let ws =
                crate::workspace::Sources::link_text(&format!("module consumer\nimport {name};"))?;
            symbols.extend(collect::workspace(&ws, Some(name), true)?);
        }
        Self::from_symbols(symbols, None)
    }

    fn from_symbols(
        mut symbols: Vec<Symbol>,
        names: Option<&crate::frontend::namespaces::Names<'_>>,
    ) -> Result<Self, String> {
        symbols.sort_by(|a, b| a.id.cmp(&b.id));
        if let Some(pair) = symbols.windows(2).find(|p| p[0].id == p[1].id) {
            return Err(format!("duplicate documentation id: {}", pair[0].id));
        }
        relations::link(&mut symbols, names);
        Ok(Self {
            schema: SCHEMA.to_owned(),
            compiler_version: env!("CARGO_PKG_VERSION").to_owned(),
            symbols,
        })
    }
}
