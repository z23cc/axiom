//! Who may write a cached proof. Cache files lie in project and temporary directories, where a
//! checkout or another user can put one, so only what this user's compiler sealed is a proof.

use crate::util::sha256::sha256_bytes;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A digest of `data` that needs the secret of this user and changes with the installed solvers.
/// `None` if there is no place for a secret. Then no proof outlives the process.
pub(in crate::verify) fn seal(data: &[u8]) -> Option<[u8; 32]> {
    static KEY: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    let key = KEY.get_or_init(|| Some(hmac(&secret()?, &installed_solvers())));
    Some(hmac(key.as_ref()?, data))
}

/// HMAC-SHA-256, RFC 2104.
fn hmac(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let keyed = |pad: u8, data: &[u8]| {
        let mut block = vec![pad; 64];
        block.iter_mut().zip(key).for_each(|(b, k)| *b ^= k);
        block.extend_from_slice(data);
        sha256_bytes(&block)
    };
    keyed(0x5c, &keyed(0x36, data))
}

fn secret() -> Option<[u8; 32]> {
    let absolute = |name| {
        let dir = std::env::var_os(name).map(PathBuf::from);
        dir.filter(|dir| dir.is_absolute())
    };
    let state = absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")));
    let dir = state?.join("axiom");
    let path = dir.join("proof.key");
    let read = || fs::read(&path).ok()?.try_into().ok();
    read().or_else(|| {
        create_secret(&dir, &path).ok()?;
        read()
    })
}

/// Several compilers can start at once. All of them use the secret that is there first.
fn create_secret(dir: &Path, path: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mut secret = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut secret)?;
    let own = dir.join(format!("proof.key.{}", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let written = options.open(&own)?.write_all(&secret);
    let _ = written.and_then(|()| fs::hard_link(&own, path));
    fs::remove_file(own)
}

/// The path, size and age of each solver.
fn installed_solvers() -> Vec<u8> {
    let mut found = String::new();
    for program in [crate::z3_pool::z3_program(), "bitwuzla"] {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let places = std::env::split_paths(&path).map(|dir| dir.join(program));
        let file = places
            .filter_map(|file| fs::canonicalize(file).ok())
            .find(|file| file.is_file());
        let changed = file.as_ref().and_then(|file| fs::metadata(file).ok());
        let changed = changed.map(|m| (m.len(), m.modified().ok()));
        found += &format!("{program} {file:?} {changed:?}\n");
    }
    found.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::hmac;
    use crate::util::sha256::to_hex;

    #[test]
    fn hmac_sha256_matches_expected_digest() {
        let key: [u8; 32] = std::array::from_fn(|i| (i + 1) as u8);
        assert_eq!(
            to_hex(&hmac(&key, b"axiom")),
            "c78e1bc84efa7392bb20938ac917268628dd38270fb1a7524b1549da42a17b81"
        );
    }
}
