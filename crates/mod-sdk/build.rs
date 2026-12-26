//! A `no_std` guest has no `memcmp` of its own: wasm32-wasip2 expects the C
//! library's. Link the toolchain's self-contained one; only the memory
//! functions a mod uses end up in the component, with no WASI import.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is_wasm = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32");
    if is_wasm {
        println!("cargo:rustc-link-lib=c");
    }
}
