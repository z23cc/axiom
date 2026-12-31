//! Files of this user in the folder for temporary files. That folder can be open to every user of
//! the machine, and each of them could put a program or a link where a name can be guessed.

use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn own_user() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: only returns the user of this process.
    unsafe { geteuid() }
}

/// A folder that no other user can read or change. It stays there for the next run.
pub(crate) fn own_folder() -> Result<PathBuf, String> {
    let shared = std::env::temp_dir();
    let place = shared.display();
    let unusable = |e| format!("no temporary files in '{place}': {e}");
    // A link in the path could get another target later.
    let shared = shared.canonicalize().map_err(unusable)?;
    let found = fs::metadata(&shared).map_err(unusable)?;
    let sticky = found.mode() & 0o1000 != 0;
    if ![0, own_user()].contains(&found.uid()) || (found.mode() & 0o022 != 0 && !sticky) {
        return Err(format!(
            "no temporary files in '{place}': other users can replace what is in it; set TMPDIR to another folder"
        ));
    }
    let dir = shared.join(format!("axiom-{}", own_user()));
    let fault = |e| format!("no private folder at {}: {e}", dir.display());
    match create(&dir) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        created => created.map_err(fault)?,
    }
    let found = fs::symlink_metadata(&dir).map_err(fault)?;
    if !found.is_dir() || found.uid() != own_user() || found.mode() & 0o077 != 0 {
        return Err(format!(
            "{} is not a private folder of this user",
            dir.display()
        ));
    }
    Ok(dir)
}

fn create(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new().mode(0o700).create(dir)
}

/// A new folder for one piece of work. It is removed at the end with all that is in it.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new() -> Result<Self, String> {
        let own = match crate::backend::worker::files() {
            Some(files) => files.to_path_buf(),
            None => own_folder()?,
        };
        Self::under(own)
    }

    // Worker startup verifies a direct child of own_folder, even for nested test workers.
    pub(crate) fn for_worker() -> Result<Self, String> {
        Self::under(own_folder()?)
    }

    pub(crate) fn under(own: PathBuf) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let next = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = own.join(format!("{}-{next}", std::process::id()));
            match create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                // Left there by a process that was stopped.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
