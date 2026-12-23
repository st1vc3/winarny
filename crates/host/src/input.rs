//! Mouse and keyboard for the desktop. While the window is in front it gets
//! every key, also those Windows would act on, such as the Windows key.
//!
//! Ctrl+Alt+Home goes back to Windows and Win+Shift+Q closes the window.

use crate::keys::linux_code;
use std::cell::RefCell;
use std::collections::BTreeSet;
use winarny_proto::{Message, layouts};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayoutNameW, ReleaseCapture, SetCapture, VK_Q};
use windows::Win32::UI::WindowsAndMessaging::*;

struct Input {
    window: HWND,
    stream: (u32, u32),
    view: (u32, u32),
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u8>,
    /// The keyboard layout that Linux was told of.
    layout: u32,
    out: Vec<Message>,
}

thread_local! {
    // Windows calls the two procedures below with no data of ours, always on
    // the window's own thread.
    static INPUT: RefCell<Option<Input>> = const { RefCell::new(None) };
}

const LEFT_CTRL: u16 = 29;
const RIGHT_CTRL: u16 = 97;
const LEFT_ALT: u16 = 56;
const RIGHT_ALT: u16 = 100;
const HOME: u16 = 102;
const LEFT_SHIFT: u16 = 42;
const RIGHT_SHIFT: u16 = 54;
const LEFT_WIN: u16 = 125;
const RIGHT_WIN: u16 = 126;
/// Keys that do nothing more when they repeat: the above, and the locks.
const NEVER_REPEAT: [u16; 11] = [
    LEFT_CTRL,
    RIGHT_CTRL,
    LEFT_ALT,
    RIGHT_ALT,
    LEFT_SHIFT,
    RIGHT_SHIFT,
    LEFT_WIN,
    RIGHT_WIN,
    58,
    69,
    70,
];

/// Starts collecting input for a picture of size `stream` shown at `view`.
pub fn start(window: HWND, stream: (u32, u32), view: (u32, u32)) -> windows::core::Result<()> {
    let mut input = Input {
        window,
        stream,
        view,
        keys: BTreeSet::new(),
        buttons: BTreeSet::new(),
        layout: 0,
        out: Vec::new(),
    };
    input.follow_layout();
    INPUT.set(Some(input));
    // SAFETY: the procedure is a plain function; the hook lasts as long as
    // this thread, which is the one that handles the window's messages.
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0) }?;
    Ok(())
}

/// What has happened since the last call.
pub fn take() -> Vec<Message> {
    INPUT.with_borrow_mut(|i| i.as_mut().map(|i| std::mem::take(&mut i.out)).unwrap_or_default())
}

impl Input {
    /// Tells Linux the layout that Windows has for this window now.
    fn follow_layout(&mut self) {
        let mut name = [0; 9];
        // SAFETY: the buffer has the size that Windows wants.
        let found = unsafe { GetKeyboardLayoutNameW(&mut name) };
        if let (Ok(()), Some(layout)) = (found, layouts::number(&name)) {
            self.set_layout(layout);
        }
    }

    fn set_layout(&mut self, windows: u32) {
        if self.layout != windows {
            self.layout = windows;
            self.out.push(Message::Layout { windows });
        }
    }

    fn release_all(&mut self) {
        for code in std::mem::take(&mut self.keys) {
            self.out.push(Message::Key { code, down: false });
        }
        for button in std::mem::take(&mut self.buttons) {
            self.out.push(Message::Button { button, down: false });
        }
    }

    /// Whether the key is the desktop's, and not to be seen by Windows.
    /// `letter` is what Windows calls it, which depends on the layout.
    fn key(&mut self, scan: u32, extended: bool, letter: u32, down: bool) -> bool {
        let Some(code) = linux_code(scan, extended) else {
            return false;
        };
        if !down {
            // A key pressed before the window came to front is Windows' own.
            let ours = self.keys.remove(&code);
            if ours {
                self.out.push(Message::Key { code, down });
            }
            return ours;
        }
        let held = |a, b| self.keys.contains(&a) || self.keys.contains(&b);
        let leave = code == HOME && held(LEFT_CTRL, RIGHT_CTRL) && held(LEFT_ALT, RIGHT_ALT);
        let close = letter == u32::from(VK_Q.0) && held(LEFT_WIN, RIGHT_WIN) && held(LEFT_SHIFT, RIGHT_SHIFT);
        if leave || close {
            self.release_all();
            // SAFETY: posts to our own window, which acts on it later.
            unsafe {
                let _ = if leave {
                    PostMessageW(
                        Some(self.window),
                        WM_SYSCOMMAND,
                        WPARAM(SC_MINIMIZE as usize),
                        LPARAM(0),
                    )
                } else {
                    PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0))
                };
            }
            return true;
        }
        // The desktop repeats no key itself, only when Windows does: with remote
        // control the release can come late or never, and it would go on and
        // on. With the Windows key held, keys are commands, which happen once.
        let command = self.keys.contains(&LEFT_WIN) || self.keys.contains(&RIGHT_WIN);
        if self.keys.insert(code) || !(command || NEVER_REPEAT.contains(&code)) {
            self.out.push(Message::Key { code, down });
        }
        true
    }

    fn point(&mut self, l: LPARAM) {
        let scale = |at: i16, view: u32, stream: u32| {
            let at = u64::from(at.max(0) as u16).min(u64::from(view.saturating_sub(1)));
            (at * u64::from(stream) / u64::from(view.max(1))) as u32
        };
        let to = Message::Pointer {
            x: scale(l.0 as i16, self.view.0, self.stream.0),
            y: scale((l.0 >> 16) as i16, self.view.1, self.stream.1),
        };
        // Only the latest place matters until something else happens there.
        if let Some(last @ Message::Pointer { .. }) = self.out.last_mut() {
            *last = to;
        } else {
            self.out.push(to);
        }
    }

    fn button(&mut self, button: u8, down: bool) {
        let changed = if down {
            self.buttons.insert(button)
        } else {
            self.buttons.remove(&button)
        };
        if changed {
            self.out.push(Message::Button { button, down });
        }
    }
}

unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for this code Windows passes a live KBDLLHOOKSTRUCT.
        let key = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        let ours = INPUT.with_borrow_mut(|input| {
            let Some(input) = input else { return false };
            // SAFETY: takes nothing.
            if unsafe { GetForegroundWindow() } != input.window {
                input.release_all();
                return false;
            }
            input.key(
                key.scanCode,
                key.flags.contains(LLKHF_EXTENDED),
                key.vkCode,
                !key.flags.contains(LLKHF_UP),
            )
        });
        if ours {
            return LRESULT(1);
        }
    }
    // SAFETY: passes on what Windows gave us.
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// The window procedure's share. `None` leaves the message to Windows.
pub fn on_message(message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    let high = (w.0 >> 16) as i16;
    let pressed = |input: &mut Input, button, down| {
        input.point(l);
        input.button(button, down);
        // Keeps drags that leave the window. SAFETY: our own window.
        unsafe {
            if !input.buttons.is_empty() {
                SetCapture(input.window);
            }
        }
        input.buttons.is_empty()
    };
    let (answer, let_go) = INPUT.with_borrow_mut(|input| {
        let input = input.as_mut()?;
        let mut let_go = false;
        match message {
            WM_MOUSEMOVE => input.point(l),
            WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let_go = pressed(input, 0, message == WM_LBUTTONDOWN);
            }
            WM_RBUTTONDOWN | WM_RBUTTONUP => {
                let_go = pressed(input, 1, message == WM_RBUTTONDOWN);
            }
            WM_MBUTTONDOWN | WM_MBUTTONUP => {
                let_go = pressed(input, 2, message == WM_MBUTTONDOWN);
            }
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let button = if high == 1 { 3 } else { 4 };
                let_go = pressed(input, button, message == WM_XBUTTONDOWN);
            }
            // Windows counts up as positive, Wayland down.
            WM_MOUSEWHEEL => input.out.push(Message::Wheel {
                x: 0,
                y: -i32::from(high),
            }),
            WM_MOUSEHWHEEL => input.out.push(Message::Wheel {
                x: i32::from(high),
                y: 0,
            }),
            WM_KILLFOCUS => input.release_all(),
            // Windows has to see these too.
            WM_INPUTLANGCHANGE | WM_SETFOCUS => {
                input.follow_layout();
                return None;
            }
            // The desktop draws its own pointer. SAFETY: hides ours.
            WM_SETCURSOR if l.0 as u16 == HTCLIENT as u16 => unsafe {
                SetCursor(None);
                return Some((LRESULT(1), false));
            },
            _ => return None,
        }
        Some((LRESULT(0), let_go))
    })?;
    if let_go {
        // Outside the borrow, as Windows answers it with another message.
        // SAFETY: takes nothing.
        let _ = unsafe { ReleaseCapture() };
    }
    Some(answer)
}

/// Presses and lets go of keys as if typed here, for tests: `+` holds keys
/// together and `_` is a space. `click` and `wheel` are the mouse's, and
/// `layout=00000407` acts as if Windows had changed to that layout.
pub fn demo(keys: &str) {
    if let Some(id) = keys.strip_prefix("layout=") {
        let id = u32::from_str_radix(id, 16).expect("a layout has a hexadecimal number");
        return INPUT.with_borrow_mut(|input| input.as_mut().expect("input was started").set_layout(id));
    }
    let mouse: &[Message] = match keys {
        "click" => &[true, false].map(|down| Message::Button { button: 0, down }),
        "wheel" => &[Message::Wheel { x: 0, y: 120 }],
        "pause" => &[],
        _ => return demo_keys(keys),
    };
    INPUT.with_borrow_mut(|input| {
        let input = input.as_mut().expect("input was started");
        input.out.extend_from_slice(mouse);
    });
}

fn demo_keys(keys: &str) {
    const ROWS: [(u32, &str); 4] = [
        (0x02, "1234567890-="),
        (0x10, "qwertyuiop[]"),
        (0x1e, "asdfghjkl;'"),
        (0x2c, "zxcvbnm,./"),
    ];
    let find = |name: &str| match name {
        "super" => (0x5b, true),
        "shift" => (0x2a, false),
        "ctrl" => (0x1d, false),
        "altgr" => (0x38, true),
        "less" => (0x56, false), // by the left Shift, on ISO keyboards
        "hash" => (0x2b, false),
        "grave" => (0x29, false),
        "enter" => (0x1c, false),
        "_" => (0x39, false),
        _ => ROWS
            .iter()
            .find_map(|(first, row)| Some((first + row.find(name)? as u32, false)))
            .unwrap_or_else(|| panic!("no key {name}")),
    };
    let held: Vec<_> = keys.split('+').map(find).collect();
    INPUT.with_borrow_mut(|input| {
        let input = input.as_mut().expect("input was started");
        for &(scan, extended) in &held {
            input.key(scan, extended, 0, true);
        }
        for &(scan, extended) in held.iter().rev() {
            input.key(scan, extended, 0, false);
        }
    });
}
