//! Starts the desktop in Linux and the window that shows it, and stops both
//! together. This is a process of its own, so that closing the launcher leaves
//! the desktop alone.

use crate::setup::{Check, check};
use crate::wsl::{NO_CONSOLE, Wsl};
use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

/// The Linux programs, packed by check.sh, and a mark that says which they are.
const FILES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/linux.tar.gz"));
const MARK: &str = env!("WINARNY_FILES");

#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    fullscreen: bool,
    /// Don't let Linux programs use Windows' microphone.
    #[arg(long)]
    no_microphone: bool,
    /// A program to start with the desktop.
    #[arg(long, default_value = "")]
    run: String,
    /// The size and rate; the main screen's if not given.
    #[arg(long, default_value_t = 0)]
    width: u32,
    #[arg(long, default_value_t = 0)]
    height: u32,
    #[arg(long, default_value_t = 0)]
    fps: u32,
    /// Megabits per second.
    #[arg(long, default_value_t = 200)]
    bitrate: u32,
    /// Linux' own name for a keyboard layout, such as `de`. Follows Windows
    /// if not given.
    #[arg(long, default_value = "windows")]
    layout: String,
    /// Which GPU, by a part of its name.
    #[arg(long, default_value = "NVIDIA")]
    gpu: String,
    /// Stop after this many seconds; 0 runs on.
    #[arg(long, default_value_t = 0)]
    seconds: u64,
    /// More options, for the window; see `winarny show --help`.
    #[arg(last = true)]
    more: Vec<OsString>,
}

/// A new key for every start. It goes to both sides through their input, so
/// it is in no list of programs.
fn new_key() -> Result<String> {
    let mut bytes = [0; 32];
    // SAFETY: fills the array that it is given.
    unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The main screen's size and rate. Virtual ones, such as those for remote
/// control, may have an odd size, which video can't.
fn screen() -> Result<(u32, u32, u32)> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: fills in the struct, whose size it is told.
    let found = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) };
    ensure!(found.as_bool(), "Windows doesn't say how large the screen is");
    Ok((mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency))
}

/// Puts our Linux programs into the distro if others are there.
fn install_files(wsl: &Wsl, there: &str) -> Result<()> {
    if there == MARK {
        return Ok(());
    }
    ensure!(
        !FILES.is_empty(),
        "this winarny.exe was built without the Linux programs; use check.sh"
    );
    // The desktop works without it.
    if let Err(e) = crate::setup::set_language(wsl) {
        println!("{e:#}");
    }
    let script = "set -e; umask 022; new=/usr/lib/winarny.new; rm -rf $new; mkdir $new; tar -xz -C $new
        rm -rf /usr/lib/winarny /usr/lib/winlay # its earlier name
        mv $new /usr/lib/winarny; echo \"$0\" > /usr/lib/winarny/mark";
    let out = Wsl::run(wsl.inside().args(["/bin/sh", "-c", script, MARK]), FILES, |_| {})?;
    ensure!(
        out.fine,
        "installing the Linux programs: {}",
        crate::wsl::explain(&out.text)
    );
    Ok(())
}

/// What runs in Linux, and what it said.
struct Linux {
    child: Child,
    log: Arc<Mutex<String>>,
    address: Receiver<String>,
}

impl Linux {
    fn start(wsl: &Wsl, input: &str) -> Result<Linux> {
        let mut child = wsl
            .inside()
            .arg("/usr/lib/winarny/winarny-session")
            .stdin(Stdio::piped())
            .spawn()
            .context("starting WSL")?;
        let (log, (found, address)) = (Arc::new(Mutex::new(String::new())), channel());
        let streams: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|o| Box::new(o) as _),
            child.stderr.take().map(|e| Box::new(e) as _),
        ];
        for stream in streams.into_iter().flatten() {
            let (log, found) = (log.clone(), found.clone());
            std::thread::spawn(move || {
                let mut from = BufReader::new(stream);
                let mut line = Vec::new();
                while from.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    let text = String::from_utf8_lossy(&line).into_owned();
                    if let Some(at) = text.trim().strip_prefix("listening on ") {
                        let _ = found.send(at.to_owned());
                    }
                    log.lock().unwrap().push_str(&text);
                    line.clear();
                }
            });
        }
        // If it ended already, its log says why.
        let _ = child.stdin.as_mut().context("no input")?.write_all(input.as_bytes());
        Ok(Linux { child, log, address })
    }

    /// Waits until it can be connected to.
    fn wait(&mut self) -> Result<String> {
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            match self.address.recv_timeout(Duration::from_millis(50)) {
                Ok(address) => return Ok(address),
                // Both of its outputs were closed.
                Err(RecvTimeoutError::Disconnected) => bail!("Linux stopped early"),
                Err(RecvTimeoutError::Timeout) => {}
            }
            ensure!(self.child.try_wait()?.is_none(), "Linux stopped early");
            ensure!(Instant::now() < end, "Linux took too long");
        }
    }

    /// Asks it to end, which it does when its input closes.
    fn stop(mut self) -> String {
        drop(self.child.stdin.take());
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end && matches!(self.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

/// The exit code for when something has to be installed first.
pub const NEEDS_SETUP: i32 = 3;

pub fn run(wsl: &Wsl, o: &Options) -> Result<i32> {
    let there = match check(wsl) {
        Check::Ready(there) => there,
        Check::Cannot(why) => bail!(why),
        Check::Needs(_) => {
            println!("Error: Linux has to be set up first. Open winarny.exe, or run: winarny setup");
            return Ok(NEEDS_SETUP);
        }
    };
    install_files(wsl, &there)?;
    let main = screen()?;
    let or = |given: u32, own: u32| if given == 0 { own } else { given };
    let even = |n: u32| n & !1;
    let (width, height, fps) = (even(or(o.width, main.0)), even(or(o.height, main.1)), or(o.fps, main.2));
    let key = new_key()?;
    ensure!(
        !format!("{}{}{}", o.run, o.layout, o.gpu).contains(['\n', '\r']),
        "an option has more than one line"
    );
    let mut linux = Linux::start(
        wsl,
        &format!(
            "{key}\nwidth={width}\nheight={height}\nfps={fps}\nbitrate={}\nlayout={}\nmicrophone={}\ngpu={}\nrun={}\n\n",
            o.bitrate, o.layout, !o.no_microphone, o.gpu, o.run
        ),
    )?;
    let shown = linux.wait().and_then(|address| {
        let mut window = Command::new(std::env::current_exe()?);
        window.args([
            "show",
            "--connect",
            &address,
            "--distro",
            &wsl.distro,
            "--seconds",
            &o.seconds.to_string(),
        ]);
        if o.fullscreen {
            window.arg("--fullscreen");
        }
        if !o.no_microphone {
            window.arg("--microphone");
        }
        let mut window = window
            .args(&o.more)
            .creation_flags(NO_CONSOLE)
            .stdin(Stdio::piped())
            .spawn()?;
        writeln!(window.stdin.take().context("no input")?, "{key}")?;
        Ok(window.wait()?.code().unwrap_or(1))
    });
    let log = linux.stop();
    if let Err(e) = &shown {
        println!("Error: {e:#}");
    }
    println!("--- linux\n{log}");
    Ok(shown.unwrap_or(1))
}

/// What in a failed start's output says why.
pub fn reason(log: &str) -> String {
    let lines: Vec<_> = log
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("% "))
        .collect();
    // The cause is more telling than what it prevented.
    let telling = |l: &&&str| {
        let l = l.to_lowercase();
        ["error", "gave up", "could not", "not found", "failed"]
            .iter()
            .any(|w| l.contains(w))
    };
    let linux = lines.iter().position(|l| *l == "--- linux");
    let there = linux.and_then(|at| lines[at + 1..].iter().find(telling));
    let line = there.or_else(|| lines.iter().find(telling)).or(lines.last());
    line.map_or("It ended without saying why.".into(), |l| {
        l.trim_start_matches("Error: ").to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cause_is_found() {
        let log = "Error: connecting to 1.2.3.4\n\n--- linux\nno sound\ngave up waiting for x\n";
        assert_eq!(reason(log), "gave up waiting for x");
        assert_eq!(reason("Error: no driver\n--- linux\nready\n"), "no driver");
        assert_eq!(reason("something odd\n"), "something odd");
        assert_eq!(reason(""), "It ended without saying why.");
    }

    #[test]
    fn keys_are_long_and_never_the_same() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        assert!(a.len() == 64 && a != b);
    }
}
