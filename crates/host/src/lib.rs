//! The Windows side: receives the agent's stream, decodes it on the GPU and
//! shows it, measuring how long each frame took to reach the screen. Plays the
//! desktop's sound and shares the clipboard with it.

#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod decode;
#[cfg(any(windows, test))]
mod image;
#[cfg(windows)]
mod input;
#[cfg(any(windows, test))]
mod keys;
#[cfg(windows)]
mod microphone;
#[cfg(any(windows, test))]
mod playout;
#[cfg(windows)]
mod screen;
#[cfg(windows)]
mod sound;
mod stats;

#[cfg(windows)]
pub use app::run;

#[cfg(windows)]
mod app {
    use crate::decode::{Decoder, Picture};
    use crate::screen::Screen;
    use crate::stats::{Clock, Stats};
    use crate::{clipboard, input, microphone, sound};
    use anyhow::{Context, Result, bail};
    use clap::Parser;
    use std::net::TcpStream;
    use std::sync::mpsc::{self, TryRecvError};
    use std::time::Duration;
    use winarny_proto::secure::{self, Key};
    use winarny_proto::{Message, VERSION};
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    use windows::Win32::UI::WindowsAndMessaging::{MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT};

    /// Shows the desktop of the agent that has the same key, which is read from
    /// the first line of the input so that it appears in no list of programs.
    #[derive(Parser)]
    struct Args {
        /// The agent's address, as IP:PORT.
        #[arg(long)]
        connect: String,
        /// Cover the whole screen. Escape closes a test picture; for a desktop
        /// that is Win+Shift+Q, and Ctrl+Alt+Home goes back to Windows.
        #[arg(long)]
        fullscreen: bool,
        /// Let the desktop's programs use Windows' microphone.
        #[arg(long)]
        microphone: bool,
        /// For tests: a tone in place of the microphone, from a clock that
        /// runs at this speed.
        #[arg(long)]
        tone: Option<f64>,
        /// The WSL distro the agent runs in, to find files copied there.
        #[arg(long)]
        distro: Option<String>,
        /// Stop after this many seconds and print the results; 0 runs on.
        #[arg(long, default_value_t = 0)]
        seconds: u64,
        /// Write every frame's times to this file, as CSV.
        #[arg(long)]
        trace: Option<std::path::PathBuf>,
        /// Keep the encoded video in this file.
        #[arg(long)]
        save: Option<std::path::PathBuf>,
        /// Keep the sound that was played in this file, as raw 32-bit floats.
        #[arg(long)]
        save_sound: Option<std::path::PathBuf>,
        /// Read the frame number back from every Nth picture; 0 for never.
        #[arg(long, default_value_t = 30)]
        check_every: u64,
        /// Pictures the GPU may be finishing for the screen at once. With 1
        /// each has to be decoded and drawn within one refresh, which saves
        /// up to a refresh of delay but drops frames when the picture is hard.
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u32).range(1..=3))]
        ahead: u32,
        /// For tests: moves the mouse in circles and types these keys, one
        /// after another, such as `super+enter l s enter`.
        #[arg(long)]
        demo: Option<String>,
    }

    /// Lives as long as the process.
    #[derive(Clone, Copy)]
    struct Event(HANDLE);
    // SAFETY: an event handle may be used from any thread.
    unsafe impl Send for Event {}

    impl Event {
        fn set(&self) {
            // SAFETY: the event is never closed.
            let _ = unsafe { SetEvent(self.0) };
        }
    }

    /// A performance counter value in nanoseconds.
    pub fn qpc_ns(ticks: i64) -> u64 {
        static HZ: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
        let hz = *HZ.get_or_init(|| {
            let mut f = 0;
            // SAFETY: writes one integer.
            unsafe { QueryPerformanceFrequency(&mut f) }.expect("performance counter");
            f
        });
        (ticks as i128 * 1_000_000_000 / hz as i128) as u64
    }

    pub fn now() -> u64 {
        let mut t = 0;
        // SAFETY: writes one integer.
        unsafe { QueryPerformanceCounter(&mut t) }.expect("performance counter");
        qpc_ns(t)
    }

    /// Shows a desktop until it is closed. The first of the arguments is the
    /// program's name.
    pub fn run(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<()> {
        let args = Args::parse_from(args);
        let mut key = String::new();
        std::io::stdin().read_line(&mut key)?;
        let key = Key::parse(&key).context("reading the key from the input")?;
        let conn = TcpStream::connect(&args.connect).with_context(|| format!("connecting to {}", args.connect))?;
        let (mut input, mut output) =
            secure::connect(&conn, &key).with_context(|| format!("securing the connection to {}", args.connect))?;
        conn.set_read_timeout(Some(Duration::from_secs(10)))?;
        let Some(Message::Hello {
            version,
            codec,
            width,
            height,
            fps,
            desktop,
        }) = Message::read(&mut input)?
        else {
            bail!("the agent did not say hello");
        };
        anyhow::ensure!(
            version == VERSION,
            "the agent speaks version {version}, this host {VERSION}"
        );
        println!("stream: {width}x{height} at {fps} fps, {codec:?}");

        let mut screen = Screen::new(width, height, args.fullscreen, args.ahead, desktop)?;
        println!(
            "showing on {}, window {}x{}",
            screen.adapter, screen.width, screen.height
        );
        let mut decoder = Decoder::new(&screen.device, codec, width, height, fps)?;

        // Bounded, so a host that falls behind slows the agent instead of
        // filling memory. The event wakes the loop below for each message.
        let (tx, rx) = mpsc::sync_channel(8);
        // SAFETY: an unnamed event, set to reset itself after each wake.
        let arrived = Event(unsafe { CreateEventW(None, false, false, None) }?);
        let (copied, copied_here) = mpsc::channel();
        let (copied_there, set) = mpsc::channel();
        let listener =
            (desktop && (args.microphone || args.tone.is_some())).then(|| microphone::start(copied.clone(), args.tone));
        let speaker = desktop.then(|| {
            clipboard::start(copied, set, args.distro.clone());
            sound::start(args.save_sound.is_some())
        });
        let heard = speaker.clone();
        std::thread::spawn(move || {
            loop {
                // Neither of these two has to wait for the pictures' turn.
                let message = match (Message::read(&mut input), &heard) {
                    (Ok(Some(Message::Sound { data })), Some(speaker)) => {
                        speaker.lock().unwrap().push(&data);
                        continue;
                    }
                    (Ok(Some(Message::Clipboard(clip))), Some(_)) => {
                        let _ = copied_there.send(clip);
                        continue;
                    }
                    (Ok(Some(Message::Listen { on })), _) => {
                        if let Some(listener) = &listener {
                            listener.set(on);
                        }
                        continue;
                    }
                    (message, _) => message,
                };
                let end = !matches!(message, Ok(Some(_)));
                let sent = tx.send((message, now())).is_ok();
                arrived.set();
                if !sent || end {
                    break;
                }
            }
        });

        let mut saved = Vec::new();
        let mut clock = Clock::default();
        let mut stats = Stats::default();
        let begin = now();
        let mut next_ping = begin;
        let mut newest: Option<Picture> = None;
        let mut slot_free = false;
        let mut demo = args.demo.iter().flat_map(|d| d.split_whitespace());
        let mut next_key = begin + 1_500_000_000;
        'run: while screen.pump() {
            let t = now();
            if args.seconds > 0 && t - begin > args.seconds * 1_000_000_000 {
                break;
            }
            if t >= next_ping {
                Message::Ping { host_ns: t }.write(&mut output)?;
                next_ping = t + 100_000_000;
            }
            if args.demo.is_some() && desktop {
                let turn = (t - begin) as f64 / 1e9 * std::f64::consts::TAU / 2.0;
                let at = |size: u32, by: f64| (f64::from(size) * (0.5 + 0.3 * by)) as u32;
                Message::Pointer {
                    x: at(width, turn.cos()),
                    y: at(height, turn.sin()),
                }
                .write(&mut output)?;
                if t >= next_key {
                    let key = demo.next();
                    key.into_iter().for_each(input::demo);
                    // A new window needs a moment before it takes keys.
                    let wait = if key.is_some_and(|k| k.contains('+') || k == "pause") {
                        1500
                    } else {
                        40
                    };
                    next_key = t + wait * 1_000_000;
                }
            }
            for message in copied_here.try_iter().chain(input::take()) {
                message.write(&mut output)?;
            }
            // Whichever comes first: a message, room on the screen, or input.
            let on = [arrived.0, screen.slot];
            let on = if slot_free { &on[..1] } else { &on[..] };
            // SAFETY: both handles stay open for as long as this loop runs.
            let woke = unsafe { MsgWaitForMultipleObjectsEx(Some(on), 5, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
            if woke.0 == WAIT_OBJECT_0.0 + 1 {
                slot_free = true;
            }
            // Every frame has to be decoded, as each builds on the last, but
            // only the newest is worth showing.
            loop {
                match rx.try_recv() {
                    Ok((
                        Ok(Some(Message::Video {
                            seq,
                            drawn_ns,
                            encoded_ns,
                            data,
                            ..
                        })),
                        received,
                    )) => {
                        stats.received(seq, drawn_ns, encoded_ns, received, data.len());
                        if args.save.is_some() {
                            saved.extend_from_slice(&data);
                        }
                        stats.begun(seq, now());
                        for picture in decoder.decode(seq, &data)? {
                            stats.decoded(picture.seq, now());
                            if newest.replace(picture).is_some() {
                                stats.skipped += 1;
                            }
                        }
                    }
                    Ok((Ok(Some(Message::Pong { host_ns, agent_ns })), received)) => {
                        clock.sample(host_ns, agent_ns, received);
                    }
                    Ok((Ok(Some(_)), _)) => bail!("unexpected message from the agent"),
                    Ok((Ok(None), _)) | Err(TryRecvError::Disconnected) => break 'run,
                    Ok((Err(e), _)) => return Err(e).context("reading the stream"),
                    Err(TryRecvError::Empty) => break,
                }
            }
            if slot_free && let Some(picture) = newest.take() {
                if !desktop && args.check_every > 0 && picture.seq.is_multiple_of(args.check_every) {
                    screen.start_check(&picture);
                }
                let id = screen.present(&picture)?;
                stats.presented(picture.seq, id, now());
                slot_free = false;
            }
            if let Some((expected, shown)) = screen.finish_check()? {
                stats.checked(expected, shown);
            }
            match screen.on_screen() {
                Ok((id, vsync)) => stats.displayed(id, vsync),
                Err(e) => stats.no_answer(e.code().0),
            }
        }
        if let Some(path) = &args.trace {
            std::fs::write(path, stats.trace(&clock))?;
        }
        if let Some(path) = &args.save {
            std::fs::write(path, saved)?;
        }
        stats.report(&clock, fps, (now() - begin) as f64 / 1e9);
        if let Some(speaker) = speaker {
            let mut s = speaker.lock().unwrap();
            println!(
                "sound: {:.1} s played, cut off {} times, {:.0} ms dropped",
                s.played as f64 / 48e3,
                s.gaps,
                s.dropped as f64 / 48.0
            );
            if let (Some(path), Some(record)) = (&args.save_sound, s.record.take()) {
                let bytes: Vec<u8> = record.iter().flatten().flat_map(|s| s.to_le_bytes()).collect();
                std::fs::write(path, bytes)?;
            }
        }
        Ok(())
    }
}
