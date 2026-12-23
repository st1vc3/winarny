fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // The workspace is also checked for Windows, where only the host is built.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        for lib in ["EGL", "GLESv2", "gbm"] {
            println!("cargo::rustc-link-lib={lib}");
        }
    }
}
