//! Language frontend: AST, lexer, parser, canonical formatter, namespaces, and multi-file workspace loader.
pub mod ast;
pub mod fmt;
pub(crate) mod fn_key;
pub mod lexer;
pub mod manifest;
pub mod namespaces;
pub mod parser;
pub mod resolve;
pub mod workspace;
