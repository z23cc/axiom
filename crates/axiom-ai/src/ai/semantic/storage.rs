use crate::util::own_folder::own_user;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(super) struct Store {
    dir: PathBuf,
    lock: File,
    uncertain: AtomicBool,
}

impl Drop for Store {
    fn drop(&mut self) {
        // A concurrent fork can keep the descriptor open until exec.
        let _ = self.lock.unlock();
    }
}

fn private_dir(dir: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !meta.is_dir() || meta.uid() != own_user() || meta.mode() & 0o7777 != 0o700 {
        return Err(format!(
            "{} must be a private directory owned by this user (0700)",
            dir.display()
        ));
    }
    Ok(meta)
}

impl Store {
    pub(super) fn open(dir: &Path) -> Result<(Self, Option<Value>), String> {
        // A trailing slash would make symlink_metadata follow the final link.
        let dir: PathBuf = dir.components().collect();
        private_dir(&dir)?;
        let lock = File::open(&dir).map_err(|e| format!("cannot open {}: {e}", dir.display()))?;
        lock.try_lock()
            .map_err(|e| format!("cannot lock {}: {e}", dir.display()))?;
        let store = Self {
            dir,
            lock,
            uncertain: AtomicBool::new(false),
        };
        let path = store.dir.join("checkpoint.json");
        let checkpoint = if store.check_target(&path)? {
            let bytes =
                fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            Some(
                serde_json::from_slice(&bytes)
                    .map_err(|e| format!("invalid checkpoint.json: {e}"))?,
            )
        } else {
            None
        };
        Ok((store, checkpoint))
    }

    fn check_target(&self, path: &Path) -> Result<bool, String> {
        let dir = private_dir(&self.dir)?;
        let locked = self.lock.metadata().map_err(|e| e.to_string())?;
        if (dir.dev(), dir.ino()) != (locked.dev(), locked.ino()) {
            return Err("checkpoint directory replaced".into());
        }
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => Ok(true),
            Ok(_) => Err(format!("{} must be a regular file", path.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("cannot inspect {}: {e}", path.display())),
        }
    }

    fn temporary(&self) -> io::Result<(PathBuf, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = self
                .dir
                .join(format!(".checkpoint-{}-{id}.tmp", std::process::id()));
            match File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(file) => return Ok((path, file)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub(super) fn save(&self, value: &Value) -> Result<(), String> {
        if self.uncertain.load(Ordering::Acquire) {
            return Err("checkpoint durability uncertain, restart required".into());
        }
        let path = self.dir.join("checkpoint.json");
        self.check_target(&path)?;
        let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        let (tmp, mut file) = self
            .temporary()
            .map_err(|e| format!("cannot create checkpoint: {e}"))?;
        let write = file
            .set_permissions(fs::Permissions::from_mode(0o600))
            .and_then(|_| file.write_all(&bytes))
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::rename(&tmp, &path));
        if let Err(e) = write {
            let _ = fs::remove_file(tmp);
            return Err(format!("cannot save {}: {e}", path.display()));
        }
        // The new checkpoint is visible, but might not survive a crash.
        self.lock.sync_all().map_err(|e| {
            self.uncertain.store(true, Ordering::Release);
            format!("cannot sync checkpoint directory, restart required: {e}")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::own_folder::Scratch;
    use std::os::unix::fs::symlink;

    #[test]
    fn exclusive_store_reopens_the_last_private_checkpoint() {
        let dir = Scratch::new().unwrap();
        let (store, checkpoint) = Store::open(dir.path()).unwrap();
        assert!(checkpoint.is_none());
        assert!(Store::open(dir.path()).is_err());
        let path = dir.path().join("checkpoint.json");
        store.save(&Value::from(1)).unwrap();
        let old = File::open(&path).unwrap();
        store.save(&Value::from(2)).unwrap();
        let meta = fs::metadata(path).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_ne!(old.metadata().unwrap().ino(), meta.ino());
        // Like a forked child before exec, keep the same open file description alive.
        let _inherited = store.lock.try_clone().unwrap();
        drop(store);
        assert_eq!(Store::open(dir.path()).unwrap().1, Some(Value::from(2)));
    }

    #[test]
    fn refuses_links_and_preserves_unrelated_files() {
        let dir = Scratch::new().unwrap();
        let link = dir.path().join("alias");
        symlink(dir.path(), &link).unwrap();
        assert!(Store::open(&link.join("")).is_err());
        let (store, _) = Store::open(dir.path()).unwrap();
        let unrelated = dir.path().join("unrelated");
        fs::write(&unrelated, "123").unwrap();
        symlink(&unrelated, dir.path().join("checkpoint.json")).unwrap();
        assert!(store.save(&Value::Null).is_err());
        drop(store);
        assert!(Store::open(dir.path()).is_err());
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "123");
    }
}
