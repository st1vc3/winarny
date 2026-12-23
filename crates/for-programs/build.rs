fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Programs that open one of these get this library in its place, and find
    // the rest of what they look for in here through it.
    println!("cargo::rustc-cdylib-link-arg=-Wl,--no-as-needed,-ldrm,-lgbm,--as-needed");
}
