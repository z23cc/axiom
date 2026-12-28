fn main() {
    if std::path::Path::new("/opt/homebrew/opt/sqlite/lib/libsqlite3.dylib").exists() {
        println!("cargo:rustc-link-search=native=/opt/homebrew/opt/sqlite/lib");
    }
    println!("cargo:rustc-link-lib=sqlite3");
}
