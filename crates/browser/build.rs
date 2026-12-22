//! Incrusta el manifiesto de Windows en el ejecutable.
#![forbid(unsafe_code)]

fn main() {
    println!("cargo:rerun-if-changed=rsmium.manifest");
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") == "windows" && var("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}\\rsmium.manifest", var("CARGO_MANIFEST_DIR"));
    }
}
