//! Core execution engines: deterministic virtual world interpreter,
//! distributed cluster chaos simulator, and ACID SQLite store.
pub mod cluster_sim;
pub(crate) mod coverage;
pub mod durable_sqlite;
pub mod inputs;
pub mod interpreter;

pub use coverage::Coverage;
pub use interpreter::{
    Interpreter, NetMessage, Outcome, RuntimeFault, Text, TraceEvent, Value, VirtualWorld,
};
