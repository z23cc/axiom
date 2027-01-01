use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

fn hash_tree(root: &Path, skip: &Path, hasher: &mut DefaultHasher) {
    if !root.exists() {
        return;
    }
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        if dir == skip {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    for file in files {
        // Editors leave dangling links in the tree, such as Emacs lock files.
        let Ok(text) = fs::read(&file) else { continue };
        text.hash(hasher);
        file.strip_prefix(root.parent().unwrap_or(root))
            .unwrap_or(&file)
            .hash(hasher);
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let src_dir = workspace_root.join("src");
    let crates_dir = workspace_root.join("crates");
    println!("cargo:rerun-if-changed={}", src_dir.display());
    println!("cargo:rerun-if-changed={}", crates_dir.display());

    let mut hasher = DefaultHasher::new();
    hash_tree(&src_dir, &manifest_dir, &mut hasher);
    hash_tree(&crates_dir, &manifest_dir, &mut hasher);
    let build_id = format!("{:016x}", hasher.finish());

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let build_id_path = out_dir.join("build_id.txt");
    if fs::read_to_string(&build_id_path).ok().as_deref() != Some(build_id.as_str()) {
        fs::write(&build_id_path, &build_id).expect("record the build id");
    }
}
