//! Zero-dependency utility helpers.
pub mod http;
pub mod json;
pub(crate) mod own_folder;
pub mod rpc;
pub mod sha256;

#[cfg(test)]
mod json_tests;
