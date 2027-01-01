use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

fn hash_tree(dir: &Path, hasher: &mut DefaultHasher) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .expect("read source directory")
        .map(|entry| entry.expect("read directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            hash_tree(&path, hasher);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            println!("cargo:rerun-if-changed={}", path.display());
            path.to_string_lossy().hash(hasher);
            fs::read(&path).expect("read source file").hash(hasher);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let crates_dir = manifest_dir.parent().expect("crates parent dir");
    let mut hasher = DefaultHasher::new();
    for name in ["axiom-core", "axiom-ssa", "axiom-direct"] {
        hash_tree(&crates_dir.join(name).join("src"), &mut hasher);
    }
    let build_id = format!("{:016x}", hasher.finish());

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let path = out_dir.join("direct_build_id.txt");
    if fs::read_to_string(&path).ok().as_deref() != Some(build_id.as_str()) {
        fs::write(&path, &build_id).expect("write direct_build_id.txt");
    }
}
