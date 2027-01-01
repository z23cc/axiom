use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // `parser::STACK_SIZE`
        println!("cargo:rustc-link-arg-bins=-Wl,-stack_size,0x4000000");
    }
}
