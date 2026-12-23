//! The desktop's microphone, which is the host's. session.sh makes a source
//! that reads from a pipe; this fills the pipe, and tells the host when a
//! program is recording from it, so that it listens at no other time.

use anyhow::{Context, Result};
use rustix::fs::{Mode, OFlags};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};

const SOURCE: &str = "winarny-mic";
/// How much sound may wait in the pipe: a page is 43 ms, and the least.
const ROOM: usize = 4096;

/// Where the host's sound goes in.
pub struct Voice(std::fs::File);

impl Voice {
    pub fn open() -> Result<Voice> {
        let dir = std::env::var("XDG_RUNTIME_DIR")?;
        // Also for reading, as opening would otherwise fail while no one reads.
        let flags = OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let pipe = rustix::fs::open(format!("{dir}/{SOURCE}"), flags, Mode::empty())
            .context("opening the microphone's pipe")?;
        rustix::pipe::fcntl_setpipe_size(&pipe, ROOM)?;
        Ok(Voice(pipe.into()))
    }

    /// Sound that finds no room is dropped: waiting would only add delay.
    pub fn write(&mut self, data: &[u8]) {
        for part in data.chunks(ROOM / 4) {
            let _ = self.0.write(part);
        }
    }
}

/// Watches who records. Stops when this is dropped.
pub struct Watch(Child);

impl Watch {
    /// `used` is told each time that use begins or ends, until it returns false.
    pub fn start(mut used: impl FnMut(bool) -> bool + Send + 'static) -> Result<Watch> {
        anyhow::ensure!(number()?.is_some(), "the desktop has no source {SOURCE}");
        let mut child = Command::new("pactl")
            .arg("subscribe")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .context("starting pactl")?;
        let events = BufReader::new(child.stdout.take().expect("asked for above"));
        std::thread::spawn(move || {
            let mut was = false;
            let mut look = move || {
                // If this can't be found out, the microphone is better off.
                let is = in_use().unwrap_or(false);
                is == std::mem::replace(&mut was, is) || used(is)
            };
            if !look() {
                return;
            }
            for event in events.lines() {
                let Ok(event) = event else { break };
                if event.contains("source-output") && !look() {
                    break;
                }
            }
        });
        Ok(Watch(child))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn list(what: &str) -> Result<String> {
    let out = Command::new("pactl")
        .args(["list", "short", what])
        .env("LC_ALL", "C")
        .output()?;
    anyhow::ensure!(out.status.success(), "pactl failed");
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The source's number, by which those who record from it name it.
fn number() -> Result<Option<String>> {
    Ok(field(&list("sources")?, 1, SOURCE, 0))
}

fn in_use() -> Result<bool> {
    let number = number()?.context("the source is gone")?;
    Ok(field(&list("source-outputs")?, 1, &number, 0).is_some())
}

/// In the first line whose field `at` is `value`, the field `wanted`.
fn field(list: &str, at: usize, value: &str, wanted: usize) -> Option<String> {
    list.lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .find(|fields| fields.get(at) == Some(&value))
        .and_then(|fields| Some((*fields.get(wanted)?).to_owned()))
}

#[cfg(test)]
mod tests {
    use super::field;

    #[test]
    fn the_right_line_is_found() {
        let list = "58\twinarny.monitor\tPipeWire\ts16le 2ch\tRUNNING\n7\twinarny-mic\tPipeWire\n";
        assert_eq!(field(list, 1, "winarny-mic", 0).as_deref(), Some("7"));
        assert_eq!(field(list, 1, "winarny", 0), None);
        assert_eq!(field("", 1, "7", 0), None);
    }
}
