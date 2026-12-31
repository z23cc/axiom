//! Execution engines: deterministic virtual world interpreter, Tier 2 simulator,
//! distributed cluster chaos simulator, ACID SQLite store, and HTTP/RPC server.
pub mod cluster_sim;
mod coverage;
pub mod durable_sqlite;
pub(crate) mod inputs;
pub mod interpreter;
pub mod server;
pub mod sim;
pub(crate) mod sweep;

pub use coverage::Coverage;
pub use interpreter::{
    Interpreter, NetMessage, Outcome, RuntimeFault, Text, TraceEvent, Value, VirtualWorld,
};
