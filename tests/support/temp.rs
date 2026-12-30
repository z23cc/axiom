use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A path in a new folder, or the folder itself. No other test and no other run has this folder.
/// It is deleted with this value.
pub struct TempPath {
    folder: PathBuf,
    path: PathBuf,
}

pub fn temp_folder() -> TempPath {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("axiom-test-{}-{id}", std::process::id()));
        match fs::create_dir(&folder) {
            Ok(()) => {
                let path = folder.clone();
                return TempPath { folder, path };
            }
            // A run that was killed can leave its folder, and its number can come again.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", folder.display()),
        }
    }
}

/// The path `name` in a new folder. Nothing is there yet.
pub fn temp_path(name: &str) -> TempPath {
    let mut temp = temp_folder();
    temp.path.push(name);
    temp
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Deref for TempPath {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TempPath {
    fn as_ref(&self) -> &Path {
        self
    }
}

impl AsRef<OsStr> for TempPath {
    fn as_ref(&self) -> &OsStr {
        self.as_os_str()
    }
}
