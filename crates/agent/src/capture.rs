//! Takes pictures of a Wayland desktop as it changes, with the
//! wlr-screencopy protocol, on a thread of its own. They stay on the GPU.

use crate::convert::Converter;
use crate::encoder::now;
use anyhow::{Context, Result, bail, ensure};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_output::{self, WlOutput},
    wl_registry::WlRegistry,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{Flags, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self as frame, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

#[derive(Clone, Copy)]
struct Layout {
    /// A DRM fourcc.
    format: u32,
    width: u32,
    height: u32,
}

#[derive(Default)]
struct State {
    output: Option<WlOutput>,
    layout: Option<Layout>,
    described: bool,
    ready: bool,
    failed: bool,
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_output::Event::Name { name } if name == "winarny") {
            state.output = Some(output.clone());
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            frame::Event::LinuxDmabuf { format, width, height } => {
                state.layout = Some(Layout { format, width, height });
            }
            frame::Event::BufferDone => state.described = true,
            frame::Event::Ready { .. } => state.ready = true,
            frame::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore ZwpLinuxDmabufV1);
delegate_noop!(State: ignore ZwpLinuxBufferParamsV1);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ZwlrScreencopyManagerV1);

/// A finished picture, by its number among the converter's. The compositor
/// may draw into it again once this is dropped.
pub struct Picture {
    pub number: usize,
    pub taken_ns: u64,
    back: Sender<usize>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        let _ = self.back.send(self.number);
    }
}

pub struct Capture {
    pub width: u32,
    pub height: u32,
    pictures: Receiver<Picture>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Capture {
    /// Starts taking pictures of the output session.sh made, and makes the
    /// converter whose GPU memory they are drawn into. The first comes at
    /// once and the others whenever something has changed.
    pub fn start() -> Result<(Capture, Converter<Picture>)> {
        let conn = Connection::connect_to_env().context("connecting to the desktop")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let dmabuf: ZwpLinuxDmabufV1 = globals
            .bind(&qh, 3..=3, ())
            .context("the desktop cannot share GPU memory")?;
        let manager: ZwlrScreencopyManagerV1 = globals
            .bind(&qh, 3..=3, ())
            .context("the desktop has no wlr-screencopy")?;
        for global in globals.contents().clone_list() {
            if global.interface == "wl_output" && global.version >= 4 {
                let _: WlOutput = globals.registry().bind(global.name, 4, &qh, ());
            }
        }
        let mut state = State::default();
        queue.roundtrip(&mut state)?;
        let output = state
            .output
            .clone()
            .context("the desktop has no output called winarny")?;

        let shot = manager.capture_output(1, &output, &qh, ());
        while !state.described && !state.failed {
            queue.blocking_dispatch(&mut state)?;
        }
        let Layout { format, width, height } = state.layout.context("the desktop offers no picture on the GPU")?;
        let converter = Converter::open(width, height, format)?;
        let (back, free) = channel();
        let mut buffers = Vec::new();
        for (i, (fd, stride)) in converter.share()?.into_iter().enumerate() {
            let about = dmabuf.create_params(&qh, ());
            // The last two say the layout is the driver's own business
            // (DRM_FORMAT_MOD_INVALID); both sides use the same driver.
            about.add(fd.as_fd(), 0, 0, stride, 0x00ff_ffff, 0xffff_ffff);
            buffers.push(about.create_immed(width as i32, height as i32, format, Flags::empty(), &qh, ()));
            back.send(i).expect("receiver is here");
        }
        let (done, pictures) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || -> Result<()> {
            let mut shot = shot;
            let mut first = true;
            loop {
                let Some(i) = until(&stopping, || free.recv_timeout(TICK))? else {
                    return Ok(());
                };
                while !state.described && !state.failed {
                    if stopping.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    pump(&conn, &mut queue, &mut state)?;
                }
                if std::mem::take(&mut first) {
                    shot.copy(&buffers[i]);
                } else {
                    shot.copy_with_damage(&buffers[i]);
                }
                while !state.ready && !state.failed {
                    if stopping.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    pump(&conn, &mut queue, &mut state)?;
                }
                ensure!(!state.failed, "the desktop could not be captured");
                let picture = Picture {
                    number: i,
                    taken_ns: now(),
                    back: back.clone(),
                };
                shot.destroy();
                (state.described, state.ready) = (false, false);
                shot = manager.capture_output(1, &output, &qh, ());
                conn.flush()?;
                if done.send(picture).is_err() {
                    return Ok(());
                }
            }
        });
        let capture = Capture {
            width,
            height,
            pictures,
            stop,
            thread: Some(thread),
        };
        Ok((capture, converter))
    }

    /// The next picture, or `None` when there is none yet, or with `wait`,
    /// when nothing has changed for a while.
    pub fn next(&mut self, wait: bool) -> Result<Option<Picture>> {
        let tick = if wait { TICK } else { Duration::ZERO };
        match self.pictures.recv_timeout(tick) {
            Ok(picture) => Ok(Some(picture)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(thread) = self.thread.take() {
                    thread.join().expect("capture thread")?;
                }
                bail!("capturing the desktop stopped")
            }
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How often waits look up to see whether they should end.
const TICK: Duration = Duration::from_millis(100);

fn until<T>(stop: &AtomicBool, mut wait: impl FnMut() -> Result<T, RecvTimeoutError>) -> Result<Option<T>> {
    loop {
        match wait() {
            Ok(v) => return Ok(Some(v)),
            Err(RecvTimeoutError::Timeout) if !stop.load(Ordering::Relaxed) => {}
            Err(_) => return Ok(None),
        }
    }
}

/// Handles the desktop's events, waiting for some for at most a tick.
fn pump(conn: &Connection, queue: &mut EventQueue<State>, state: &mut State) -> Result<()> {
    if queue.dispatch_pending(state)? > 0 {
        return Ok(());
    }
    conn.flush()?;
    if let Some(guard) = conn.prepare_read() {
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        let tick = Timespec {
            tv_sec: 0,
            tv_nsec: TICK.as_nanos() as i64,
        };
        match poll(&mut fds, Some(&tick)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => return Ok(()),
            Ok(_) => {}
            Err(e) => return Err(e.into()),
        }
        guard.read()?;
    }
    queue.dispatch_pending(state)?;
    Ok(())
}
