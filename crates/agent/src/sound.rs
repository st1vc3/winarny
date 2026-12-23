//! What the desktop plays, recorded from the pretend sound card `winarny` that
//! session.sh sets up.

use anyhow::{Context, Result};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use winarny_proto::{SOUND_FRAME, SOUND_RATE};

/// 5 ms.
const PART: usize = SOUND_RATE as usize / 200 * SOUND_FRAME;
/// Silence is sent for this many parts, so that short pauses keep their
/// length, and then no more until there is sound again.
const PAUSE: u32 = 200;

/// Recording stops when this is dropped.
pub struct Recorder(Child);

impl Recorder {
    /// `heard` gets each piece of sound, until it returns false.
    pub fn start(mut heard: impl FnMut(Vec<u8>) -> bool + Send + 'static) -> Result<Recorder> {
        let mut child = Command::new("parec")
            .args(["--device=winarny.monitor", "--raw", "--format=s16le"])
            .args(["--channels=2", "--latency-msec=5", "--process-time-msec=5"])
            .arg(format!("--rate={SOUND_RATE}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .context("starting parec")?;
        let mut from = child.stdout.take().expect("asked for above");
        std::thread::spawn(move || {
            let mut quiet = PAUSE;
            let mut part = [0u8; PART];
            // An error is the recorder having been stopped.
            while from.read_exact(&mut part).is_ok() {
                quiet = if part.iter().any(|&b| b != 0) {
                    0
                } else {
                    quiet.saturating_add(1)
                };
                if quiet <= PAUSE && !heard(part.to_vec()) {
                    break;
                }
            }
        });
        Ok(Recorder(child))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
