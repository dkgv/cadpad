//! Windows gives the main thread 1 MB of stack, against 8 MB on macOS and Linux.
//! Deep models need the same room everywhere.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = |name: &str| std::env::var(format!("CARGO_CFG_TARGET_{name}")).unwrap_or_default();
    if target("OS") == "windows" {
        let argument = if target("ENV") == "msvc" {
            "/STACK:8388608"
        } else {
            "-Wl,--stack,8388608"
        };
        println!("cargo:rustc-link-arg-bins={argument}");
    }
}
