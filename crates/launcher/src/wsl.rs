//! Runs wsl.exe without a console and understands what it says.

use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const NO_CONSOLE: u32 = 0x0800_0000;

#[derive(Clone)]
pub struct Wsl {
    pub exe: PathBuf,
    /// Whether that is Windows' own, and not one that a test put there.
    pub real: bool,
    pub distro: String,
}

pub struct Output {
    pub fine: bool,
    pub text: String,
}

impl Wsl {
    pub fn new(distro: String, instead: Option<PathBuf>) -> Wsl {
        let system = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
        Wsl {
            real: instead.is_none(),
            exe: instead.unwrap_or_else(|| PathBuf::from(system).join(r"System32\wsl.exe")),
            distro,
        }
    }

    pub fn command(&self) -> Command {
        let mut c = Command::new(&self.exe);
        c.env("WSL_UTF8", "1").creation_flags(NO_CONSOLE);
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    /// A command for the distro, as root.
    pub fn inside(&self) -> Command {
        let mut c = self.command();
        c.args(["-d", &self.distro, "-u", "root", "--exec"]);
        c
    }

    /// Runs a command to its end. Shows each line to `each` as it comes.
    pub fn run(command: &mut Command, input: &[u8], each: impl Fn(&str) + Sync) -> Result<Output> {
        let mut child = command.stdin(Stdio::piped()).spawn().context("starting WSL")?;
        let mut to = child.stdin.take().context("no input")?;
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let (each, mut text) = (&each, String::new());
        std::thread::scope(|s| {
            // It may end without reading all of it, and says why itself.
            s.spawn(move || _ = to.write_all(input));
            let err = s.spawn(move || err.map(|e| lines(e, each)).unwrap_or_default());
            text = out.map(|o| lines(o, each)).unwrap_or_default();
            text += &err.join().unwrap_or_default();
        });
        let fine = child.wait()?.success();
        Ok(Output { fine, text })
    }

    pub fn ask(&self, args: &[&str]) -> Result<Output> {
        Wsl::run(self.command().args(args), b"", |_| {})
    }

    /// Runs a script in the distro, as root.
    pub fn script(&self, script: &str, each: impl Fn(&str) + Sync) -> Result<String> {
        let out = Wsl::run(self.inside().args(["/bin/sh", "-s"]), script.as_bytes(), each)?;
        if !out.fine {
            bail!("{}", explain(&out.text));
        }
        Ok(out.text)
    }
}

/// Reads until the end. Progress that overwrites itself counts as lines too.
fn lines(mut from: impl Read, each: &impl Fn(&str)) -> String {
    let (mut all, mut line, mut buffer) = (String::new(), Vec::new(), [0; 4096]);
    let mut finish = |line: &mut Vec<u8>| {
        // Older ones ignore WSL_UTF8 and write two bytes for each letter.
        line.retain(|b| *b != 0);
        let text = String::from_utf8_lossy(line).trim().to_owned();
        line.clear();
        if !text.is_empty() {
            each(&text);
            all += &text;
            all.push('\n');
        }
    };
    while let Ok(n @ 1..) = from.read(&mut buffer) {
        for &b in &buffer[..n] {
            if b == b'\n' || b == b'\r' {
                finish(&mut line)
            } else {
                line.push(b)
            }
        }
    }
    finish(&mut line);
    all
}

/// Whether Windows can't run Linux yet. wsl.exe says it in the system's
/// language, but these names are always there.
pub fn cannot_run_linux(text: &str) -> bool {
    [
        "HCS_E_HYPERV_NOT_INSTALLED",
        "VIRTUAL_MACHINE_PLATFORM_REQUIRED",
        "OPTIONAL_COMPONENT_REQUIRED",
        "HCS_E_SERVICE_NOT_AVAILABLE",
        "0x80370102",
        "0x80370114",
    ]
    .iter()
    .any(|code| text.contains(code))
}

pub const RESTART: &str = "Windows has to restart before it can run Linux. Restart it, then open this again. \
     If this message comes back, turn on virtualization in the PC's firmware (BIOS) settings.";

/// What went wrong, for people.
pub fn explain(text: &str) -> String {
    if cannot_run_linux(text) {
        return RESTART.into();
    }
    let lines: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let error = lines.iter().find(|l| l.to_lowercase().contains("error"));
    error
        .or(lines.last())
        .map_or("WSL failed without saying why".into(), |l| l.trim().to_owned())
}

/// The first thing in a text that looks like 2.7.14.
pub fn version(text: &str) -> Option<(u32, u32, u32)> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.').find_map(|word| {
        let mut n = word.split('.').map(str::parse);
        match (n.next(), n.next(), n.next()) {
            (Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) => Some((a, b, c)),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_found_in_any_language() {
        assert_eq!(
            version("WSL version: 2.7.14.0\nKernel version: 6.18.33.2-2"),
            Some((2, 7, 14))
        );
        assert_eq!(version("WSL-Version: 2.10.1.0"), Some((2, 10, 1)));
        assert_eq!(version("Das Windows-Subsystem fehlt. 10.0"), None);
    }

    #[test]
    fn failures_are_explained() {
        let text = "Etwas fehlt.\nFehlercode: Wsl/Service/CreateInstance/CreateVm/HCS/HCS_E_HYPERV_NOT_INSTALLED\n";
        assert_eq!(explain(text), RESTART);
        assert_eq!(explain("a\nerror: no space\nb\n"), "error: no space");
        assert_eq!(explain("a\nb\n"), "b");
    }

    #[test]
    fn both_encodings_and_progress_are_read() {
        let seen = std::sync::Mutex::new(Vec::new());
        let each = |l: &str| seen.lock().unwrap().push(l.to_owned());
        assert_eq!(lines(&b"a\0b\0\r\0\n\0c\0"[..], &each), "ab\nc\n");
        assert_eq!(lines(&b"1%\r2%\rdone\n"[..], &each), "1%\n2%\ndone\n");
        assert_eq!(seen.lock().unwrap().len(), 5);
    }
}
