//! Arch's servers, which can differ a hundredfold in speed, and the download
//! of Arch itself from the fastest. With Windows' own curl.exe.

use crate::progress::{Progress, Unit};
use crate::wsl::{NO_CONSOLE, Wsl, explain};
use anyhow::{Context, Result, ensure};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

/// Those that a new Arch has in its list.
const SERVERS: [&str; 2] = ["fastly.mirror.pkgbuild.com", "geo.mirror.pkgbuild.com"];
const IMAGE: &str = "wsl/latest/archlinux.wsl";

pub fn curl(args: &[&str]) -> Command {
    let system = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
    let mut c = Command::new(PathBuf::from(system).join(r"System32\curl.exe"));
    c.args([
        "--silent",
        "--location",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "5",
    ]);
    c.args(args);
    c.stdin(Stdio::null()).creation_flags(NO_CONSOLE);
    c
}

fn text(args: &[&str]) -> Result<String> {
    let out = curl(args).output().context("starting curl.exe")?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The code and the speed that curl gave, if the server had the file.
fn speed(said: &str) -> Option<f64> {
    let (code, speed) = said.trim().split_once(' ')?;
    matches!(code, "200" | "206").then(|| speed.parse().ok()).flatten()
}

/// Loads a little from each, for some seconds at most.
pub fn fastest() -> Option<&'static str> {
    let speeds = SERVERS.iter().filter_map(|server| {
        let url = format!("https://{server}/{IMAGE}");
        let said = text(&[
            "--max-time",
            "4",
            "--range",
            "0-24999999",
            "--output",
            "NUL",
            "--write-out",
            "%{http_code} %{speed_download}",
            &url,
        ]);
        let speed = speed(&said.ok()?)?;
        println!("{server}: {:.1} MB/s", speed / 1048576.0);
        Some((speed, *server))
    });
    speeds.max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, server)| server)
}

pub fn sha256(file: &Path) -> Result<String> {
    let (data, mut hash) = (std::fs::read(file)?, [0; 32]);
    // SAFETY: reads and fills the slices that it is given.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &data, &mut hash) }.ok()?;
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// The last length in the headers; those of redirects come first.
fn length(headers: &str) -> Option<u64> {
    let lines = headers.lines().rev();
    lines
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))?
        .1
        .trim()
        .parse()
        .ok()
}

/// Loads Arch from the server and gives it to WSL.
pub fn install_image(wsl: &Wsl, server: &str) -> Result<()> {
    let url = format!("https://{server}/{IMAGE}");
    // What it has to be comes from another one.
    let other = SERVERS.iter().find(|s| **s != server).context("no other server")?;
    let sum = text(&["--fail", "--max-time", "20", &format!("https://{other}/{IMAGE}.SHA256")])?;
    let sum = sum.split_whitespace().next().unwrap_or("").to_lowercase();
    ensure!(sum.len() == 64, "no checksum");
    let size = length(&text(&["--head", "--max-time", "20", &url])?).context("no size")?;
    let file = std::env::temp_dir().join("winarny-archlinux.wsl");
    let done = load(&url, &file, size).and_then(|()| {
        ensure!(sha256(&file)? == sum, "the checksum is another");
        println!("> Unpacking Arch Linux");
        let mut command = wsl.command();
        command.args(["--install", "--from-file"]).arg(&file);
        command.args(["--name", &wsl.distro, "--no-launch"]);
        let out = Wsl::run(&mut command, b"", |l| println!("{l}"))?;
        ensure!(out.fine, "{}", explain(&out.text));
        Ok(())
    });
    let _ = std::fs::remove_file(&file);
    done
}

/// Loads a file, and tells how far it is.
pub fn load(url: &str, file: &Path, size: u64) -> Result<()> {
    let _ = std::fs::remove_file(file);
    let slow = ["--fail", "--speed-limit", "10000", "--speed-time", "30", "--output"];
    let mut child = curl(&slow).arg(file).arg(url).stdout(Stdio::null()).spawn()?;
    loop {
        let ended = child.try_wait()?;
        let done = std::fs::metadata(file).map_or(0, |m| m.len());
        if let Some(progress) = Progress::new(Unit::Bytes, done, size) {
            progress.tell();
        }
        if let Some(status) = ended {
            ensure!(status.success() && done == size, "curl.exe: {status}");
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_curl_says_is_read() {
        assert_eq!(speed("206 34726297"), Some(34726297.0));
        assert_eq!(speed("404 5000"), None);
        assert_eq!(speed("000 0"), None);
        assert_eq!(speed(""), None);
        let headers = "HTTP/1.1 302 Found\r\nContent-Length: 5\r\n\r\nHTTP/1.1 200 OK\r\ncontent-length: 118\r\n\r\n";
        assert_eq!(length(headers), Some(118));
        assert_eq!(length("HTTP/1.1 200 OK\r\n"), None);
    }

    #[test]
    fn checksums_are_right() {
        let file = std::env::temp_dir().join(format!("winarny-sum-{}", std::process::id()));
        std::fs::write(&file, "abc").unwrap();
        let sum = sha256(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(sum, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
