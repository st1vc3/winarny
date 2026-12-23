//! The viewer on its own, for run-test.ps1. `winarny.exe show` is the same.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    winarny_host::run(std::env::args_os())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("winarny-host runs on Windows");
    std::process::exit(1);
}
