//! The desktop's clipboard, by the data-control protocol, which works without
//! having a window. Text, images and files are shared.

use crate::forms::{self, FILES, Here, IMAGE, TEXT};
use anyhow::{Context, Result};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_callback::WlCallback, wl_registry::WlRegistry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use winarny_proto::paths::drives;
use winarny_proto::{Clip, MAX_IMAGE, MAX_TEXT};

/// Marks what came from the host, which must not go back there.
const OURS: &str = "application/x-winarny";
/// Password managers offer this along with a password.
const SECRET: &str = "x-kde-passwordManagerHint";

type Copied = Arc<dyn Fn(Clip) + Send + Sync>;
/// What a source of ours has: the names of each form, and its bytes.
type Offered = Vec<(Vec<&'static str>, Vec<u8>)>;

/// Drives come and go, so this is found out each time.
fn here() -> Here {
    Here {
        drives: drives(&std::fs::read_to_string("/proc/mounts").unwrap_or_default()),
        distro: std::env::var("WSL_DISTRO_NAME").unwrap_or_default(),
    }
}

struct State {
    copied: Copied,
    current: Option<ExtDataControlOfferV1>,
    /// Counts what was copied, so that a slow program's text can't arrive
    /// after, and replace, something newer.
    count: Arc<AtomicU64>,
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore WlCallback);
delegate_noop!(State: ExtDataControlManagerV1);

/// Each offer carries the names of the forms it comes in.
type Forms = Mutex<Vec<String>>;

impl Dispatch<ExtDataControlOfferV1, Forms> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        forms: &Forms,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            forms.lock().unwrap().push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_data_control_device_v1::Event;
        match event {
            Event::Selection { id } => {
                state.count.fetch_add(1, Ordering::Relaxed);
                if let Some(old) = state.current.take() {
                    old.destroy();
                }
                if let Some(offer) = &id
                    && let Err(e) = state.fetch(offer)
                {
                    eprintln!("reading the clipboard: {e:#}");
                }
                state.current = id;
            }
            // What is merely selected with the mouse isn't shared.
            Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
            _ => {}
        }
    }

    event_created_child!(State, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Forms::default()),
    ]);
}

impl State {
    /// Asks the program that copied for the best form it has, and passes that
    /// on once there.
    fn fetch(&self, offer: &ExtDataControlOfferV1) -> Result<()> {
        let forms = offer.data::<Forms>().context("not our offer")?;
        let forms = forms.lock().unwrap();
        let has = |name: &&str| forms.iter().any(|f| f == name);
        if has(&OURS) || has(&SECRET) {
            return Ok(());
        }
        // Programs that copy tables offer a picture of them too, and file
        // managers the names as text.
        let mut asked = Vec::new();
        let text = TEXT.iter().find(|name| has(name));
        let files = has(&FILES).then_some(&FILES);
        let image = has(&IMAGE).then_some(&IMAGE);
        for &form in [files, text, image].into_iter().flatten() {
            let (from, to) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
            offer.receive(form.to_owned(), to.as_fd());
            asked.push((form, from));
            // A list of addresses may turn out to have no files in it.
            if form != FILES {
                break;
            }
        }
        if asked.is_empty() {
            return Ok(());
        }
        let (copied, count) = (self.copied.clone(), self.count.clone());
        let mine = count.load(Ordering::Relaxed);
        std::thread::spawn(move || match read(asked) {
            Ok(Some(clip)) if count.load(Ordering::Relaxed) == mine => copied(clip),
            Ok(_) => {}
            Err(e) => eprintln!("reading the clipboard: {e:#}"),
        });
        Ok(())
    }
}

/// The first form that has something to share.
fn read(asked: Vec<(&str, OwnedFd)>) -> Result<Option<Clip>> {
    for (form, from) in asked {
        let most = if form == IMAGE { MAX_IMAGE } else { MAX_TEXT };
        let data = read_all(from, most)?;
        if form == IMAGE {
            return Ok(Some(Clip::Image(data)));
        }
        let text = String::from_utf8(data).context("the text is not UTF-8")?;
        if form != FILES {
            return Ok(Some(Clip::Text(text)));
        }
        if let Some(files) = forms::read_files(&text, &here()) {
            return Ok(Some(files));
        }
    }
    Ok(None)
}

/// Reads all there is, but not forever and not without limit, as the program
/// at the other end can be any.
fn read_all(from: OwnedFd, most: usize) -> Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut from = File::from(from);
    let (mut data, mut part) = (Vec::new(), [0u8; 64 << 10]);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ready = poll(
            &mut [PollFd::new(&from, PollFlags::IN)],
            Some(&Timespec::try_from(left)?),
        )?;
        anyhow::ensure!(ready > 0, "the program that copied is not answering");
        let n = from.read(&mut part)?;
        if n == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&part[..n]);
        anyhow::ensure!(data.len() <= most, "too large to share");
    }
}
impl Dispatch<ExtDataControlSourceV1, Arc<Offered>> for State {
    fn event(
        _: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        offered: &Arc<Offered>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                let offered = offered.clone();
                // A program may take its time, or leave without reading.
                std::thread::spawn(move || {
                    let form = offered.iter().find(|(names, _)| names.contains(&&*mime_type));
                    form.map(|(_, data)| File::from(fd).write_all(data))
                });
            }
            ext_data_control_source_v1::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

pub struct Clipboard {
    conn: Connection,
    qh: QueueHandle<State>,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    gone: Arc<AtomicBool>,
}

impl Clipboard {
    /// `copied` gets what programs in the desktop copy.
    pub fn open(copied: impl Fn(Clip) + Send + Sync + 'static) -> Result<Clipboard> {
        let conn = Connection::connect_to_env().context("connecting to the desktop")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let seat: WlSeat = globals.bind(&qh, 1..=1, ())?;
        let manager: ExtDataControlManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .context("the desktop does not share its clipboard")?;
        let device = manager.get_data_device(&seat, &qh, ());
        let mut state = State {
            copied: Arc::new(copied),
            current: None,
            count: Arc::default(),
        };
        let gone = Arc::new(AtomicBool::new(false));
        let leaving = gone.clone();
        std::thread::spawn(move || {
            while !leaving.load(Ordering::Relaxed) {
                if let Err(e) = queue.blocking_dispatch(&mut state) {
                    if !leaving.load(Ordering::Relaxed) {
                        eprintln!("the clipboard is no longer shared: {e}");
                    }
                    break;
                }
            }
        });
        Ok(Clipboard {
            conn,
            qh,
            manager,
            device,
            gone,
        })
    }

    /// Makes `clip` what the desktop pastes.
    pub fn set(&self, clip: &Clip) -> Result<()> {
        let offered = forms::write(clip, &here(), |path| std::fs::metadata(path).is_ok());
        if offered.is_empty() {
            eprintln!("the copied files can't be reached from Linux");
            return Ok(());
        }
        let names: Vec<_> = offered.iter().flat_map(|(names, _)| names.clone()).collect();
        let source = self.manager.create_data_source(&self.qh, Arc::new(offered));
        for name in names {
            source.offer(name.to_owned());
        }
        source.offer(OURS.to_owned());
        self.device.set_selection(Some(&source));
        self.conn.flush().context("setting the clipboard")
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::Relaxed);
        // The answer to this wakes the thread, which then ends.
        self.conn.display().sync(&self.qh, ());
        let _ = self.conn.flush();
    }
}
