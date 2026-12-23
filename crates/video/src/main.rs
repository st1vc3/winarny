//! See decoder.rs. winarny-session starts this.

#[cfg(target_os = "linux")]
fn main() {
    if let Err(e) = winarny_video::decoder::main() {
        eprintln!("winarny-video: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("winarny-video runs on Linux");
    std::process::exit(1);
}
