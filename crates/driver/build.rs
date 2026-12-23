fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // egl.rs stands in for this library, and passes most of it on.
    println!("cargo::rustc-link-lib=EGL");
}
