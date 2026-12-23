//! The Linux side: takes pictures of the desktop, or draws a moving test
//! picture, encodes them on the GPU and streams them to the Windows host.
//! Plays the host's mouse and keyboard into the desktop, sends what the desktop
//! plays and shares its clipboard. One host at a time.

#[cfg(target_os = "linux")]
mod capture;
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(target_os = "linux")]
mod convert;
#[cfg(target_os = "linux")]
mod encoder;
#[cfg(any(target_os = "linux", test))]
mod forms;
#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod microphone;
#[cfg(target_os = "linux")]
mod nvenc;
#[cfg(target_os = "linux")]
mod sound;

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("winarny-agent runs on Linux");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::main()
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::capture::{Capture, Picture};
    use crate::clipboard::Clipboard;
    use crate::convert::Converter;
    use crate::encoder::{self, Shot, Source, Submitter, now};
    use crate::input::Input;
    use crate::microphone::{Voice, Watch};
    use crate::sound::Recorder;
    use anyhow::{Context, Result};
    use clap::Parser;
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};
    use winarny_proto::secure::{self, Halves, Key};
    use winarny_proto::{Codec, DEFAULT_PORT, Message, VERSION};

    #[derive(Parser)]
    struct Args {
        /// Address to listen on. Only a host with the key gets in, but there
        /// is no reason to give a network's address and not WSL's own.
        #[arg(long, default_value_t = format!("127.0.0.1:{DEFAULT_PORT}"))]
        listen: String,
        /// The key a host needs, as 64 hexadecimal digits in a file that only
        /// this user can read. It is deleted as soon as it was read.
        #[arg(long)]
        key_file: PathBuf,
        /// Stream the desktop this runs in, at its own size, and let the host
        /// control it. Without this, a test picture.
        #[arg(long, conflicts_with_all = ["width", "height", "noise", "skew"])]
        desktop: bool,
        /// Offer the host's microphone to the desktop's programs.
        #[arg(long, requires = "desktop")]
        microphone: bool,
        /// The keyboard's xkb layout, or `windows` for the one the host has.
        #[arg(long, default_value = "windows")]
        layout: String,
        #[arg(long, default_value_t = 3840, value_parser = clap::value_parser!(u32).range(256..=4096))]
        width: u32,
        #[arg(long, default_value_t = 2160, value_parser = clap::value_parser!(u32).range(144..=4096))]
        height: u32,
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u32).range(1..=500))]
        fps: u32,
        /// Megabits per second.
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=800))]
        bitrate: u32,
        /// H.264 in place of HEVC, for hosts without an HEVC decoder. Graphics
        /// cards may decode it at half the speed.
        #[arg(long)]
        h264: bool,
        /// Send fresh noise every frame, the hardest picture there is.
        #[arg(long)]
        noise: bool,
        /// Run this many millionths fast, for tests: frames then meet the
        /// screen's refresh at every possible moment within seconds.
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=10_000))]
        skew: u32,
        /// Serve one host, then exit.
        #[arg(long)]
        once: bool,
    }

    pub fn main() -> Result<()> {
        let args = Args::parse();
        anyhow::ensure!(
            args.width % 2 == 0 && args.height % 2 == 0,
            "width and height must be even"
        );
        let key =
            take_key(&args.key_file).with_context(|| format!("reading the key from {}", args.key_file.display()))?;
        let listener = TcpListener::bind(&args.listen).with_context(|| format!("listening on {}", args.listen))?;
        println!("listening on {}", args.listen);
        let (let_in, hosts) = mpsc::channel();
        std::thread::spawn(move || welcome(&listener, &key, &let_in));
        loop {
            let (conn, halves) = hosts.recv().context("no longer listening")?;
            if let Err(e) = serve(&args, conn, halves) {
                println!("stream ended: {e:#}");
            }
            if args.once {
                return Ok(());
            }
        }
    }

    fn take_key(file: &Path) -> Result<Key> {
        let mode = std::fs::metadata(file)?.permissions().mode();
        let text = std::fs::read_to_string(file)?;
        std::fs::remove_file(file)?;
        anyhow::ensure!(mode & 0o077 == 0, "other users could read it");
        Ok(Key::parse(&text)?)
    }

    /// Lets in those who have the key. Each is asked on a thread of its own,
    /// so that one who says nothing doesn't keep the real host waiting.
    fn welcome(listener: &TcpListener, key: &Key, let_in: &mpsc::Sender<(TcpStream, Halves)>) {
        const MOST_AT_ONCE: usize = 64;
        let asking = Arc::new(AtomicUsize::new(0));
        for conn in listener.incoming() {
            let Ok(conn) = conn else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            if asking.fetch_add(1, Ordering::Relaxed) >= MOST_AT_ONCE {
                asking.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let (key, let_in, asking) = (key.clone(), let_in.clone(), asking.clone());
            std::thread::spawn(move || {
                let from = conn.peer_addr().map_or("?".into(), |a| a.to_string());
                match secure::accept(&conn, &key) {
                    Ok(halves) => {
                        println!("host connected from {from}");
                        let _ = let_in.send((conn, halves));
                    }
                    Err(e) => println!("turned away {from}: {e}"),
                }
                asking.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    fn serve(args: &Args, conn: TcpStream, (mut input, output): Halves) -> Result<()> {
        conn.set_read_timeout(None)?;
        conn.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut capture = args.desktop.then(Capture::start).transpose()?;
        let (width, height, source) = match &capture {
            Some((c, _)) => (c.width, c.height, Source::Desktop),
            None if args.noise => (args.width, args.height, Source::Noise),
            None => (args.width, args.height, Source::Test),
        };
        let (mut submitter, collector) =
            encoder::open(width, height, args.fps, args.bitrate * 1_000_000, !args.h264, source)?;
        let out = Arc::new(Mutex::new(output));
        Message::Hello {
            version: VERSION,
            codec: if args.h264 { Codec::H264 } else { Codec::Hevc },
            width,
            height,
            fps: args.fps,
            desktop: args.desktop,
        }
        .write(&mut *out.lock().unwrap())?;

        // A desktop without a clipboard or sound is still worth having.
        let to_host = out.clone();
        let copied = move |clip| {
            let _ = Message::Clipboard(clip).write(&mut *to_host.lock().unwrap());
        };
        let clipboard = if args.desktop {
            Clipboard::open(copied)
                .inspect_err(|e| eprintln!("no shared clipboard: {e:#}"))
                .ok()
        } else {
            None
        };

        // Plays input and answers the host's clock questions while frames are
        // being encoded. The first one also says the host is ready.
        let gone = Arc::new(AtomicBool::new(false));
        let leaving = gone.clone();
        let layout = args.desktop.then(|| args.layout.clone());
        let (ready, host_ready) = mpsc::channel();
        let hang_up = conn.try_clone()?;
        let answers = out.clone();
        let mut voice = if args.microphone {
            Voice::open().inspect_err(|e| eprintln!("no microphone: {e:#}")).ok()
        } else {
            None
        };
        let pings = std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut desk = layout.map(|l| Input::new(width, height, &l)).transpose()?;
                while let Ok(Some(message)) = Message::read(&mut input) {
                    if let Message::Ping { host_ns } = message {
                        let pong = Message::Pong {
                            host_ns,
                            agent_ns: now(),
                        };
                        if pong.write(&mut *answers.lock().unwrap()).is_err() {
                            break;
                        }
                        let _ = ready.send(());
                    } else if let Message::Clipboard(clip) = &message {
                        if let Some(clipboard) = &clipboard {
                            clipboard.set(clip)?;
                        }
                    } else if let Message::Voice { data } = &message {
                        if let Some(voice) = &mut voice {
                            voice.write(data);
                        }
                    } else if let Some(desk) = &mut desk {
                        desk.play(&message)?;
                    }
                }
                if let Some(desk) = &mut desk {
                    desk.release();
                }
                Ok(())
            })();
            leaving.store(true, Ordering::Relaxed);
            let _ = hang_up.shutdown(Shutdown::Both);
            result
        });

        let to_host = out.clone();
        let asks = out.clone();

        // Takes finished frames from the encoder and sends them.
        let sender = std::thread::spawn(move || {
            let mut bytes = 0u64;
            let result = collector.run(|f| {
                bytes += f.data.len() as u64;
                let message = Message::Video {
                    seq: f.seq,
                    drawn_ns: f.drawn_ns,
                    encoded_ns: f.encoded_ns,
                    key: f.key,
                    data: f.data.to_vec(),
                };
                // The host closing the connection is how a stream normally ends.
                message.write(&mut *out.lock().unwrap()).is_ok()
            });
            (bytes, result)
        });

        // Frames sent before the host can take them would only queue up there.
        if host_ready.recv_timeout(Duration::from_secs(10)).is_err() {
            let _ = conn.shutdown(Shutdown::Both);
            pings.join().expect("input thread")?;
            anyhow::bail!("the host never said it was ready");
        }
        let heard = move |data| {
            let message = Message::Sound { data };
            message.write(&mut *to_host.lock().unwrap()).is_ok()
        };
        let recorder = if args.desktop {
            Recorder::start(heard)
                .inspect_err(|e| eprintln!("no sound: {e:#}"))
                .ok()
        } else {
            None
        };
        let used = move |on| Message::Listen { on }.write(&mut *asks.lock().unwrap()).is_ok();
        let watch = if args.microphone {
            Watch::start(used)
                .inspect_err(|e| eprintln!("no microphone: {e:#}"))
                .ok()
        } else {
            None
        };
        let start = Instant::now();
        let streamed = match &mut capture {
            Some((capture, converter)) => stream_desktop(capture, converter, &mut submitter, &gone),
            None => stream_test(args, &mut submitter),
        };
        drop(submitter);
        drop(recorder);
        drop(watch);
        let secs = start.elapsed().as_secs_f64();
        let (bytes, collected) = sender.join().expect("sender thread");
        let _ = conn.shutdown(Shutdown::Both);
        let played = pings.join().expect("input thread");
        let (seq, summary) = streamed?;
        println!(
            "{seq} frames in {secs:.1} s ({:.1} fps), {:.0} Mbit/s, {summary}",
            seq as f64 / secs,
            bytes as f64 * 8.0 / secs / 1e6,
        );
        played.and(collected)
    }

    /// Sends the desktop's pictures until the host has gone.
    fn stream_desktop(
        capture: &mut Capture,
        converter: &mut Converter<Picture>,
        submitter: &mut Submitter,
        gone: &AtomicBool,
    ) -> Result<(u64, String)> {
        let (mut seq, mut waiting, mut submitting) = (0u64, Duration::ZERO, Duration::ZERO);
        let mut skipped = 0u64;
        while !gone.load(Ordering::Relaxed) {
            // Start on every picture there is before waiting for the oldest,
            // so that the GPU's work on them overlaps.
            while converter.has_room()
                && let Some(mut picture) = capture.next(converter.is_idle())?
            {
                // Older ones waiting behind it would only add delay, and at
                // the full rate a queue never empties by itself.
                while let Some(newer) = capture.next(false)? {
                    picture = newer;
                    skipped += 1;
                }
                converter.start(picture.number, picture)?;
            }
            let begun = Instant::now();
            let submitted = converter
                .finish(|converted, picture| {
                    waiting += begun.elapsed();
                    let begun = Instant::now();
                    let more = submitter.submit(Some(Shot {
                        pixels: converted.pixels,
                        stride: converted.stride,
                        taken_ns: picture.taken_ns,
                    }));
                    submitting += begun.elapsed();
                    more
                })?
                .transpose()?;
            match submitted {
                Some(false) => break,
                Some(true) => seq += 1,
                None => {}
            }
        }
        let summary = format!(
            "{:.2} ms to wait for the GPU, {:.2} ms to copy to the encoder, {:.2} ms of it held up by the encoder, {skipped} skipped",
            per(waiting, seq),
            per(submitting, seq),
            per(submitter.held_up, seq)
        );
        Ok((seq, summary))
    }
    fn per(total: Duration, count: u64) -> f64 {
        total.as_secs_f64() * 1000.0 / count.max(1) as f64
    }

    /// Sends the test picture at an even rate until the host has gone.
    fn stream_test(args: &Args, submitter: &mut Submitter) -> Result<(u64, String)> {
        let every =
            Duration::from_nanos(1_000_000_000_000_000 / (u64::from(args.fps) * (1_000_000 + u64::from(args.skew))));
        let mut due = Instant::now();
        let (mut seq, mut late, mut drawing) = (0u64, 0u64, Duration::ZERO);
        loop {
            wait_until(due);
            let begun = Instant::now();
            if begun - due > every {
                late += 1;
                // Carry on from here: hurrying to catch up would pile frames
                // up at the host, which shows only one per refresh.
                due = begun;
            }
            due += every;
            if !submitter.submit(None)? {
                break;
            }
            drawing += begun.elapsed();
            seq += 1;
        }
        Ok((
            seq,
            format!(
                "{late} started over a frame late, {:.2} ms to draw and submit",
                per(drawing, seq)
            ),
        ))
    }

    /// Sleeps most of the way and spins the rest, for an even cadence.
    fn wait_until(due: Instant) {
        const SPIN: Duration = Duration::from_micros(300);
        if let Some(left) = due
            .checked_duration_since(Instant::now())
            .and_then(|d| d.checked_sub(SPIN))
        {
            std::thread::sleep(left);
        }
        while Instant::now() < due {
            std::hint::spin_loop();
        }
    }
}
