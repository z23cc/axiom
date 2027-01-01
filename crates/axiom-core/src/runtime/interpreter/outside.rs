//! What a program reaches outside of itself: files, the time, the network and the environment.

use super::text::read_file;
use super::*;
use crate::backend::jit_rt::*;
use crate::util::own_folder::Scratch;
use std::ffi::{CString, c_char};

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

/// A file costs as many steps as a tensor of the same size.
pub(super) const BYTES_OF_A_STEP: usize = 4;

impl VirtualWorld {
    pub(super) fn read_file(&mut self, path: &Text) -> Result<Text, RuntimeFault> {
        Ok(self.find_file(path)?.unwrap_or_default())
    }

    /// The bytes of a file, if it can be read.
    pub(super) fn find_file(&mut self, path: &Text) -> Result<Option<Text>, RuntimeFault> {
        self.spend(self.outside.file_size(path) / BYTES_OF_A_STEP)?;
        Ok(self.outside.read(path))
    }

    /// A list with `text`, if there is one.
    pub(super) fn found_text(&mut self, text: Option<Text>) -> Result<Value, RuntimeFault> {
        let texts: Vec<_> = text.into_iter().map(Value::Str).collect();
        Ok(self.new_vec(Vector::holding(Elem::Str, &texts)?))
    }

    pub(super) fn write_file(&mut self, path: &Text, bytes: &[u8]) -> Result<Value, RuntimeFault> {
        self.spend(bytes.len() / BYTES_OF_A_STEP)?;
        Ok(Value::Bool(self.outside.write(path, bytes)))
    }

    /// Runs `f`, a function of the C runtime that reads or writes the whole file at `path`.
    pub(crate) fn with_file<R>(
        &mut self,
        path: &Text,
        f: impl FnOnce(*const c_char) -> Result<R, RuntimeFault>,
    ) -> Result<R, RuntimeFault> {
        if self.sandbox.is_some() {
            return Err(RuntimeFault::RuntimeError(
                "sandbox denied native file access".into(),
            ));
        }
        let before = self.outside.file_size(path);
        self.spend(before / BYTES_OF_A_STEP)?;
        let result = self.outside.with_path(path, f)?;
        let after = self.outside.file_size(path);
        if after != before {
            self.spend(after / BYTES_OF_A_STEP)?;
        }
        Ok(result)
    }

    /// What `Clock.unix_seconds()` says: seconds.
    pub(super) fn now(&mut self) -> u64 {
        match self.outside {
            Outside::Virtual(_) => {
                self.clock += 1;
                self.clock
            }
            Outside::Real => unsafe { axiom_clock_now() },
        }
    }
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

    pub(super) fn elapsed_us(&mut self) -> u64 {
        match self {
            Outside::Virtual(_) => self.now_ns() / 1000,
            Outside::Real => unsafe { axiom_timer_us() },
        }
    }

    /// The bytes of a file, if it can be read.
    fn read(&self, path: &Text) -> Option<Text> {
        match self {
            Outside::Virtual(sim) => sim.files.get(path).cloned(),
            Outside::Real => read_file(path.path()),
        }
    }

    fn write(&mut self, path: &Text, bytes: &[u8]) -> bool {
        match self {
            Outside::Virtual(sim) => {
                sim.files.insert(path.clone(), Text::new(bytes));
                true
            }
            Outside::Real => std::fs::write(path.path(), bytes).is_ok(),
        }
    }

    fn file_size(&self, path: &Text) -> usize {
        match self {
            Outside::Virtual(sim) => sim.files.get(path).map_or(0, |file| file.bytes().len()),
            Outside::Real => std::fs::metadata(path.path()).map_or(0, |file| file.len() as usize),
        }
    }

    fn with_path<R>(
        &mut self,
        path: &Text,
        f: impl FnOnce(*const c_char) -> Result<R, RuntimeFault>,
    ) -> Result<R, RuntimeFault> {
        let Outside::Virtual(sim) = self else {
            return f(path.as_ptr());
        };
        let folder = Scratch::new().map_err(RuntimeFault::RuntimeError)?;
        let copy = folder.path().join("file");
        if let Some(file) = sim.files.get(path) {
            std::fs::write(&copy, file.bytes())
                .map_err(|e| RuntimeFault::RuntimeError(format!("{}: {e}", copy.display())))?;
        }
        let name = CString::new(copy.as_os_str().as_encoded_bytes()).unwrap_or_default();
        let result = f(name.as_ptr());
        if let Ok(bytes) = std::fs::read(&copy) {
            sim.files.insert(path.clone(), Text::new(&bytes));
        }
        result
    }

    pub(super) fn env(&self, name: &Text) -> Option<Text> {
        match self {
            Outside::Virtual(_) => None,
            Outside::Real => {
                let value = std::env::var_os(name.path())?;
                Some(Text::new(value.as_encoded_bytes()))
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
