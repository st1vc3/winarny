//! Shares text, images and files with the desktop's clipboard, and only while our window is in
//! front: until then Linux isn't told what is copied here, and what is copied
//! there can't replace what is on this clipboard.

use crate::image::{Image, MAX_PIXELS};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use winarny_proto::paths::to_windows;
use winarny_proto::{Clip, MAX_FILES, MAX_IMAGE, MAX_TEXT, Message};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

const BITMAP_FORMAT: u32 = 2; // CF_BITMAP
const TEXT: u32 = 13; // CF_UNICODETEXT
const FILES: u32 = 15; // CF_HDROP
const DIB: u32 = 17; // CF_DIBV5
/// Copying in Linux and going back to Windows at once should still work.
const GRACE: Duration = Duration::from_secs(1);

/// `copied` gets what was copied here; what comes out of `set` goes on our
/// clipboard. `distro` is where Linux paths are; without it they aren't shared.
pub fn start(copied: Sender<Message>, set: Receiver<Clip>, distro: Option<String>) {
    std::thread::spawn(move || {
        if let Err(e) = run(&copied, &set, distro.as_deref()) {
            eprintln!("the clipboard is not shared: {e}");
        }
    });
}

fn in_front() -> bool {
    let mut process = 0;
    // SAFETY: writes one integer; any window will do, also none.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process));
        process == GetCurrentProcessId()
    }
}

/// Formats that go by a name.
struct Named {
    /// Password managers put one of these beside a password.
    private: [u32; 2],
    png: u32,
    /// Whether files are to be copied or moved.
    effect: u32,
}

/// What was found here, or read from the agent, before the slow part.
enum Found {
    Clip(Clip),
    Pixels(Image),
}

/// What goes on the clipboard: the bytes of each format.
type Formats = Vec<(u32, Vec<u8>)>;

fn wide(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|u| u.to_le_bytes()).collect()
}

/// `None` if there is nothing in it to share.
fn formats(clip: &Clip, named: &Named, distro: Option<&str>) -> Option<Formats> {
    match clip {
        Clip::Text(text) => {
            let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
            // A zero ends the text for Windows.
            let units: Vec<u16> = text.encode_utf16().take_while(|&c| c != 0).chain([0]).collect();
            Some(vec![(TEXT, wide(&units))])
        }
        Clip::Image(png) => {
            // Made anew, so that no program here has to read what Linux sent.
            let made = Image::from_png(png).and_then(|i| Ok((i.to_png()?, i.to_dib())));
            let (png, dib) = made
                .inspect_err(|e| eprintln!("an image from Linux was not usable: {e:#}"))
                .ok()?;
            Some(vec![(named.png, png), (DIB, dib)])
        }
        Clip::Files(paths) => {
            let paths: Vec<_> = paths.iter().filter_map(|p| to_windows(p, distro?)).collect();
            if paths.is_empty() {
                return None;
            }
            // Where the names begin, a place that isn't used, and that they are wide.
            let mut drop: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
            for path in &paths {
                drop.extend(wide(&path.encode_utf16().chain([0]).collect::<Vec<_>>()));
            }
            drop.extend([0, 0]);
            Some(vec![(FILES, drop), (named.effect, 1u32.to_le_bytes().to_vec())])
        }
    }
}

fn run(copied: &Sender<Message>, set: &Receiver<Clip>, distro: Option<&str>) -> Result<()> {
    // SAFETY: a window that is never shown, to own what we put on the
    // clipboard, and the names of well-known formats.
    let (window, named) = unsafe {
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?;
        let named = Named {
            private: [
                RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
                RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
            ],
            png: RegisterClipboardFormatW(w!("PNG")),
            effect: RegisterClipboardFormatW(w!("Preferred DropEffect")),
        };
        (window, named)
    };
    let mut seen = 0;
    let mut front: Option<Instant> = None;
    loop {
        // SAFETY: handles this thread's messages. Windows sends some to the
        // clipboard's owner, and the sender waits for the answer.
        unsafe {
            MsgWaitForMultipleObjectsEx(None, 20, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
        }
        let here = in_front();
        if here {
            front = Some(Instant::now());
        }
        // SAFETY: takes nothing.
        let now = unsafe { GetClipboardSequenceNumber() };
        if here && now != seen {
            // Another program may have it open just now; then try again.
            if let Some(open) = Open::new(window) {
                seen = now;
                let found = open.read(&named);
                drop(open);
                let clip = match found {
                    Some(Found::Clip(clip)) => Some(clip),
                    Some(Found::Pixels(image)) => image.to_png().ok().map(Clip::Image),
                    None => None,
                };
                if matches!(&clip, Some(Clip::Image(png)) if png.len() > MAX_IMAGE) {
                    eprintln!("an image is too large to share");
                } else if let Some(clip) = clip
                    && copied.send(Message::Clipboard(clip)).is_err()
                {
                    return Ok(());
                }
            }
        }
        if let Some(clip) = set.try_iter().last()
            && front.is_some_and(|f| f.elapsed() < GRACE)
            && let Some(formats) = formats(&clip, &named, distro)
        {
            for _ in 0..20 {
                if let Some(open) = Open::new(window) {
                    open.write(&formats)?;
                    drop(open);
                    // Not to be sent back. SAFETY: takes nothing.
                    seen = unsafe { GetClipboardSequenceNumber() };
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// The clipboard, closed again when this is dropped.
struct Open;

impl Open {
    fn new(window: HWND) -> Option<Open> {
        // SAFETY: our own window, on its own thread.
        unsafe { OpenClipboard(Some(window)) }.ok().map(|()| Open)
    }

    /// The best form of what is there. Programs that copy tables also put a
    /// picture of them here, so text goes before images.
    fn read(&self, named: &Named) -> Option<Found> {
        // SAFETY: takes a number.
        let has = |format| unsafe { IsClipboardFormatAvailable(format) }.is_ok();
        if named.private.iter().any(|&f| has(f)) {
            return None;
        }
        if has(FILES) {
            self.files().map(Clip::Files).map(Found::Clip)
        } else if has(TEXT) {
            self.text().map(Clip::Text).map(Found::Clip)
        } else if let Some(png) = has(named.png)
            .then(|| self.bytes(named.png, MAX_IMAGE))
            .flatten()
            .filter(|png| png.starts_with(b"\x89PNG\r\n\x1a\n"))
        {
            Some(Found::Clip(Clip::Image(png)))
        } else if has(BITMAP_FORMAT) {
            self.pixels().map(Found::Pixels)
        } else {
            None
        }
    }

    /// A format's bytes, unless there are more than `most`.
    fn bytes(&self, format: u32, most: usize) -> Option<Vec<u8>> {
        // SAFETY: the clipboard is open, so its memory stays; at most its size
        // is read, and only while it is locked.
        unsafe {
            let memory = HGLOBAL(GetClipboardData(format).ok()?.0);
            let size = GlobalSize(memory);
            let at = GlobalLock(memory).cast::<u8>();
            if at.is_null() {
                return None;
            }
            let data = (size <= most).then(|| std::slice::from_raw_parts(at, size).to_vec());
            let _ = GlobalUnlock(memory);
            data
        }
    }

    fn text(&self) -> Option<String> {
        // Every unit becomes at least one byte. Windows may round sizes up.
        let data = self.bytes(TEXT, MAX_TEXT * 2 + 4096)?;
        let (units, _) = data.as_chunks::<2>();
        let units: Vec<u16> = units
            .iter()
            .map(|&u| u16::from_le_bytes(u))
            .take_while(|&u| u != 0)
            .collect();
        let text = String::from_utf16_lossy(&units).replace("\r\n", "\n");
        (text.len() <= MAX_TEXT).then_some(text)
    }

    fn files(&self) -> Option<Vec<String>> {
        // SAFETY: the clipboard is open, so the list stays; each name gets the
        // room that Windows said it needs.
        let paths: Vec<_> = unsafe {
            let list = HDROP(GetClipboardData(FILES).ok()?.0);
            let count = DragQueryFileW(list, u32::MAX, None);
            if count as usize > MAX_FILES {
                eprintln!("more than {MAX_FILES} files are not shared");
                return None;
            }
            (0..count)
                .filter_map(|i| {
                    let mut name = vec![0; DragQueryFileW(list, i, None) as usize + 1];
                    let n = DragQueryFileW(list, i, Some(&mut name)) as usize;
                    String::from_utf16(&name[..n]).ok()
                })
                .filter(|name| !name.is_empty())
                .collect()
        };
        let size: usize = paths.iter().map(|p| p.len() + 1).sum();
        (!paths.is_empty() && size <= MAX_TEXT).then_some(paths)
    }

    /// Windows turns every other kind of picture into this one.
    fn pixels(&self) -> Option<Image> {
        // SAFETY: the clipboard is open, so the bitmap stays; the buffer has
        // room for all rows at 32 bits, and the header says that.
        unsafe {
            let bitmap = GetClipboardData(BITMAP_FORMAT).ok()?.0;
            let mut about = BITMAP::default();
            let size = size_of::<BITMAP>() as i32;
            if GetObjectW(HGDIOBJ(bitmap), size, Some((&raw mut about).cast())) == 0 {
                return None;
            }
            let (width, height) = (about.bmWidth.unsigned_abs(), about.bmHeight.unsigned_abs());
            let count = u64::from(width) * u64::from(height);
            if count == 0 || count > MAX_PIXELS {
                eprintln!("an image of {width}x{height} is not shared");
                return None;
            }
            let mut rgba = vec![0u8; count as usize * 4];
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // from the top
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let screen = GetDC(None);
            let rows = GetDIBits(
                screen,
                HBITMAP(bitmap),
                0,
                height,
                Some(rgba.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, screen);
            if rows as u32 != height {
                return None;
            }
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            Some(Image { width, height, rgba })
        }
    }

    /// Replaces what is there.
    fn write(&self, formats: &Formats) -> Result<()> {
        // SAFETY: the memory is made to fit, and is Windows' own once the
        // clipboard has taken it.
        unsafe {
            EmptyClipboard()?;
            for (format, data) in formats {
                let memory = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
                let at = GlobalLock(memory).cast::<u8>();
                if !at.is_null() {
                    at.copy_from_nonoverlapping(data.as_ptr(), data.len());
                    let _ = GlobalUnlock(memory);
                }
                if let Err(e) = SetClipboardData(*format, Some(HANDLE(memory.0))) {
                    let _ = GlobalFree(Some(memory));
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: open since this was made.
        let _ = unsafe { CloseClipboard() };
    }
}
