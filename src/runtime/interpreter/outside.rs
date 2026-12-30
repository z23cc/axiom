//! What a program reaches outside of itself: files, the time, the network and the environment.

use super::text::read_file;
use super::*;
use crate::backend::jit_rt::*;
use std::ffi::{c_char, CString};
use std::sync::atomic::{AtomicU64, Ordering};

/// A world has an empty disk and a network of its own, as the virtual HAL of the C runtime. Only
/// `VirtualWorld::use_real_outside` gives it those of the user.
#[derive(Debug, Clone)]
pub(crate) enum Outside {
    Virtual(Simulated),
    Real,
}

#[derive(Debug, Clone)]
pub(crate) struct Simulated {
    time_ns: u64,
    files: BTreeMap<Text, Text>,
    /// What each port answers.
    servers: BTreeMap<u64, Text>,
    next_port: u64,
}

impl Outside {
    pub(super) fn simulated(seed: u64) -> Self {
        Outside::Virtual(Simulated {
            time_ns: (1_700_000_000 + seed % 100_000) * 1_000_000_000,
            files: BTreeMap::new(),
            servers: BTreeMap::new(),
            next_port: 18080,
        })
    }

    pub(crate) fn is_real(&self) -> bool {
        matches!(self, Outside::Real)
    }

    pub(super) fn now_ns(&mut self) -> u64 {
        match self {
            Outside::Virtual(sim) => {
                sim.time_ns += 1000;
                sim.time_ns
            }
            Outside::Real => unsafe { axiom_time_now_ns() },
        }
    }

    /// The bytes of a file, or nothing if it cannot be read.
    pub(super) fn read(&self, path: &Text) -> Text {
        match self {
            Outside::Virtual(sim) => sim.files.get(path).cloned().unwrap_or_default(),
            Outside::Real => read_file(path.path()),
        }
    }

    pub(super) fn write(&mut self, path: &Text, bytes: &[u8]) -> bool {
        match self {
            Outside::Virtual(sim) => {
                sim.files.insert(path.clone(), Text::new(bytes));
                true
            }
            Outside::Real => std::fs::write(path.path(), bytes).is_ok(),
        }
    }

    /// Runs `f`, a function of the C runtime that reads or writes the whole file at `path`.
    pub(crate) fn with_path<R>(&mut self, path: &Text, f: impl FnOnce(*const c_char) -> R) -> R {
        let Outside::Virtual(sim) = self else {
            return f(path.as_ptr());
        };
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nth = NEXT.fetch_add(1, Ordering::Relaxed);
        let copy = std::env::temp_dir().join(format!("axiom-sim-{}-{nth}", std::process::id()));
        if let Some(file) = sim.files.get(path) {
            let _ = std::fs::write(&copy, file.bytes());
        }
        let name = CString::new(copy.as_os_str().as_encoded_bytes()).unwrap_or_default();
        let result = f(name.as_ptr());
        if let Ok(bytes) = std::fs::read(&copy) {
            sim.files.insert(path.clone(), Text::new(&bytes));
            let _ = std::fs::remove_file(&copy);
        }
        result
    }

    pub(super) fn env(&self, name: &Text) -> Text {
        match self {
            Outside::Virtual(_) => Text::default(),
            Outside::Real => {
                let value = std::env::var_os(name.path()).unwrap_or_default();
                Text::new(value.as_encoded_bytes())
            }
        }
    }

    /// Answers every request to `port` with `body`. Port 0 is any free port.
    pub(super) fn serve(&mut self, port: u64, body: &Text) -> u64 {
        match self {
            Outside::Virtual(sim) => {
                let bound = match port {
                    0 => sim.next_port,
                    port => port,
                };
                sim.next_port += u64::from(port == 0);
                sim.servers.insert(bound, body.clone());
                bound
            }
            Outside::Real => unsafe { axiom_net_http_serve_bg(port, body.as_ptr()) },
        }
    }

    pub(super) fn http(&self, host: &Text, port: u64, path: &Text, body: Option<&Text>) -> Text {
        match self {
            Outside::Virtual(sim) => sim.servers.get(&port).cloned().unwrap_or_default(),
            // SAFETY: the texts live until the end of the call, and it returns a string.
            Outside::Real => unsafe {
                let (host, path) = (host.as_ptr(), path.as_ptr());
                Text::copy_of(match body {
                    Some(body) => axiom_net_http_post(host, port, path, body.as_ptr()),
                    None => axiom_net_http_get(host, port, path),
                })
            },
        }
    }
}
