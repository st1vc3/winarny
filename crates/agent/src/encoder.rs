//! The encoder as a submitting half and a collecting half, for two threads,
//! with a few frames in flight between them.

pub use crate::nvenc::Source;
use crate::nvenc::{Encoder, SLOTS};
use anyhow::{Result, ensure};
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// The monotonic clock, in nanoseconds.
pub fn now() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}
/// A picture of the desktop in NV12, taken at a time on `now`'s clock.
pub struct Shot<'a> {
    pub pixels: &'a [u8],
    pub stride: usize,
    pub taken_ns: u64,
}

/// Takes pictures in. Stays on the thread that opened the encoder.
pub struct Submitter {
    encoder: Arc<Encoder>,
    next: u64,
    /// Time spent waiting for a slot, as the encoder was behind.
    pub held_up: std::time::Duration,
    size: (usize, usize),
    source: Source,
    free: Receiver<()>,
    /// To the collector, or for a desktop first to the uploading thread, so
    /// that one picture is copied in while the one before it is encoded.
    next_stage: Sender<(u64, u64)>,
    _here: PhantomData<*const ()>,
}
pub struct Collector {
    encoder: Arc<Encoder>,
    free: Sender<()>,
    submitted: Receiver<(u64, u64)>,
}

pub struct Frame<'a> {
    pub seq: u64,
    pub data: &'a [u8],
    pub key: bool,
    pub drawn_ns: u64,
    pub encoded_ns: u64,
}

pub fn open(
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    hevc: bool,
    source: Source,
) -> Result<(Submitter, Collector)> {
    let encoder =
        Encoder::open(width, height, fps, bitrate, hevc, source).map_err(|e| e.context("starting the encoder"))?;
    let encoder = Arc::new(encoder);
    let (free_in, free) = channel();
    for _ in 0..SLOTS {
        let _ = free_in.send(());
    }
    let (submitted, submitted_out) = channel();
    let mut next_stage = submitted;
    if source == Source::Desktop {
        let (loaded, loaded_out) = channel::<(u64, u64)>();
        let submitted = std::mem::replace(&mut next_stage, loaded);
        let encoder = encoder.clone();
        std::thread::spawn(move || {
            let work = || -> Result<()> {
                encoder.attach()?;
                // Leaving drops `submitted`, which ends the stream.
                while let Ok((seq, taken)) = loaded_out.recv() {
                    // SAFETY: only this thread submits; the slot was loaded
                    // and stays untouched until collected.
                    unsafe { encoder.submit(seq)? };
                    if submitted.send((seq, taken)).is_err() {
                        break;
                    }
                }
                Ok(())
            };
            if let Err(e) = work() {
                eprintln!("submitting to the encoder: {e:#}");
            }
        });
    }
    Ok((
        Submitter {
            encoder: encoder.clone(),
            next: 0,
            held_up: std::time::Duration::ZERO,
            size: (width as usize, height as usize),
            source,
            free,
            next_stage,
            _here: PhantomData,
        },
        Collector {
            encoder,
            free: free_in,
            submitted: submitted_out,
        },
    ))
}

impl Submitter {
    /// Submits the next picture, waiting while every slot is in use. It is
    /// the shot given, or drawn here for the two test sources. False once
    /// the collector has gone.
    pub fn submit(&mut self, shot: Option<Shot<'_>>) -> Result<bool> {
        let begun = std::time::Instant::now();
        let test = self.source != Source::Desktop;
        ensure!(shot.is_none() == test, "the wrong kind of picture");
        if let Some(s) = &shot {
            let (width, height) = self.size;
            ensure!(
                s.stride >= width && s.pixels.len() >= s.stride * height * 3 / 2,
                "the desktop's picture is too small"
            );
        }
        if self.free.recv().is_err() {
            return Ok(false);
        }
        self.held_up += begun.elapsed();
        let drawn = match shot {
            Some(s) => {
                // SAFETY: for a desktop, and the slot was just given back.
                unsafe { self.encoder.load(self.next, s.pixels, s.stride) };
                s.taken_ns
            }
            // SAFETY: only this thread submits test pictures, it opened the
            // encoder, and the slot was just given back.
            None => unsafe { self.encoder.submit(self.next)? }.unwrap_or_default(),
        };
        let sent = self.next_stage.send((self.next, drawn)).is_ok();
        self.next += 1;
        Ok(sent)
    }
}

impl Collector {
    /// Hands every encoded frame to `each`, in order, until the submitter
    /// has gone or `each` returns false.
    pub fn run(self, mut each: impl FnMut(Frame<'_>) -> bool) -> Result<()> {
        self.encoder.attach()?;
        let mut more = true;
        // Once told to stop, what is in flight is still taken out.
        while let Ok((seq, drawn_ns)) = if more {
            self.submitted.recv().map_err(|_| ())
        } else {
            self.submitted.try_recv().map_err(|_| ())
        } {
            let take = |f: crate::nvenc::Encoded<'_>| {
                more && each(Frame {
                    seq,
                    data: f.data,
                    key: f.key,
                    drawn_ns,
                    encoded_ns: now(),
                })
            };
            // SAFETY: only this thread collects, each frame once, in the order
            // in which they were submitted.
            more = unsafe { self.encoder.collect(seq, take)? };
            if more {
                let _ = self.free.send(());
            }
        }
        Ok(())
    }
}
