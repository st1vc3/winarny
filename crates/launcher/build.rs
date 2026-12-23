//! Puts the icon and the Linux programs, which check.sh packs, into the program.

use std::hash::{DefaultHasher, Hasher};
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=winarny.ico");
    println!("cargo::rerun-if-changed=winarny.rc");
    println!("cargo::rerun-if-env-changed=WINARNY_FILES_FROM");
    let mut files = Vec::new();
    if let Ok(from) = std::env::var("WINARNY_FILES_FROM") {
        println!("cargo::rerun-if-changed={from}");
        files = std::fs::read(from).expect("the packed Linux programs");
    }
    let mut mark = DefaultHasher::new();
    mark.write(&files);
    println!("cargo::rustc-env=WINARNY_FILES={:016x}", mark.finish());
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(format!("{out}/linux.tar.gz"), files).unwrap();

    let target = std::env::var("TARGET").unwrap();
    if target != "x86_64-pc-windows-gnu" {
        return;
    }
    let out = out + "/icon.o";
    let made = Command::new("x86_64-w64-mingw32-windres")
        .args(["winarny.rc", "-O", "coff", "-o", &out])
        .status();
    assert!(made.is_ok_and(|s| s.success()), "windres failed");
    println!("cargo::rustc-link-arg-bins={out}");
}
