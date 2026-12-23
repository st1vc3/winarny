//! Asks for the name and the password of the Linux user.

use super::*;
use crate::setup::Account;
use winarny_proto::layouts;
use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyboardLayoutNameW};

const CLASS: PCWSTR = w!("winarny-account");
const OK: usize = 1; // what Enter sends
const CANCEL: usize = 2; // what Escape sends
const NAME: usize = 10;
const PASSWORD: usize = 11;
const AGAIN: usize = 12;

const WIDTH: i32 = 404;
/// The first field's box; the others follow below it.
const FIRST: i32 = 128;
const STEP: i32 = 64;

struct Dialog {
    window: HWND,
    /// The fields, with what stands above them.
    fields: Vec<(&'static str, HWND)>,
    /// Whether the first one is the name.
    new: bool,
    wrong: &'static str,
    fonts: [HFONT; 3],
    raised: HBRUSH,
    /// Set when it is over.
    answer: Option<Option<Account>>,
}

thread_local! {
    static DIALOG: RefCell<Option<Dialog>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut Dialog) -> T) -> Option<T> {
    DIALOG.with(|d| d.try_borrow_mut().ok()?.as_mut().map(f))
}

fn text(field: HWND) -> String {
    let mut text = [0; 256];
    // SAFETY: a field of ours and a buffer that outlives the call.
    let n = unsafe { GetWindowTextW(field, &mut text) } as usize;
    String::from_utf16_lossy(&text[..n])
}

impl Dialog {
    fn scale(&self, at: i32) -> i32 {
        // SAFETY: our own window.
        at * unsafe { GetDpiForWindow(self.window) } as i32 / 96
    }

    fn area(&self, [x, y, width, height]: [i32; 4]) -> RECT {
        RECT {
            left: self.scale(x),
            top: self.scale(y),
            right: self.scale(x + width),
            bottom: self.scale(y + height),
        }
    }

    fn accept(&mut self) {
        let mut said: Vec<_> = self.fields.iter().map(|f| text(f.1)).collect();
        let again = said.pop().unwrap_or_default();
        let password = said.pop().unwrap_or_default();
        let account = Account {
            name: said.pop(),
            password,
        };
        let (wrong, field) = match account.problem() {
            Some(why) => (why, usize::from(self.new && account.name_problem().is_none())),
            None if account.password != again => ("The two passwords aren't the same.", self.fields.len() - 1),
            None => {
                self.answer = Some(Some(account));
                return;
            }
        };
        self.wrong = wrong;
        // SAFETY: our own windows.
        unsafe {
            let field = self.fields[field].1;
            let _ = SetFocus(Some(field));
            SendMessageW(field, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            let _ = InvalidateRect(Some(self.window), None, true);
        }
    }

    fn paint(&self) {
        let mut paint = PAINTSTRUCT::default();
        let below = FIRST + STEP * self.fields.len() as i32 - 20;
        // SAFETY: between Begin and End the drawing context is valid, and
        // the fonts last as long as the launcher.
        unsafe {
            let dc = BeginPaint(self.window, &mut paint);
            SetBkMode(dc, TRANSPARENT);
            let write = |text: &str, font: usize, color, area, format| {
                SelectObject(dc, self.fonts[font].into());
                SetTextColor(dc, color);
                let mut text: Vec<u16> = text.encode_utf16().collect();
                DrawTextW(dc, &mut text, &mut self.area(area), format | DT_NOPREFIX);
            };
            let (title, why) = if self.new {
                (
                    "Your Linux user",
                    "Linux asks for this password when you install programs there with sudo. The desktop starts without it.",
                )
            } else {
                (
                    "Linux password",
                    "Sets a new password for your Linux user, who may then use sudo. The desktop starts without it.",
                )
            };
            write(title, 0, BRIGHT, [28, 16, WIDTH, 36], DT_SINGLELINE);
            write(why, 2, DIM, [28, 54, WIDTH, 44], DT_WORDBREAK);
            for (i, (label, _)) in self.fields.iter().enumerate() {
                let y = FIRST + STEP * i as i32;
                write(label, 2, BRIGHT, [28, y - 22, WIDTH, 20], DT_SINGLELINE);
                FillRect(dc, &self.area([28, y, WIDTH, 34]), self.raised);
            }
            let mut layout = [0; 9];
            let _ = GetKeyboardLayoutNameW(&mut layout);
            let foreign = layouts::number(&layout).and_then(layouts::known).is_none();
            if !self.wrong.is_empty() {
                write(self.wrong, 2, WRONG, [28, below, WIDTH, 42], DT_WORDBREAK);
            } else if foreign {
                let keys = "Linux doesn't have this keyboard layout and uses a similar one, where signs may be on other keys. Letters and digits are safest.";
                write(keys, 2, DIM, [28, below, WIDTH, 42], DT_WORDBREAK);
            }
            let _ = EndPaint(self.window, &paint);
        }
    }

    fn draw_button(&self, item: &DRAWITEMSTRUCT) {
        let has = |flag: ODS_FLAGS| item.itemState.0 & flag.0 != 0;
        let fill = match (item.CtlID as usize, has(ODS_SELECTED)) {
            (OK, false) => ACCENT,
            (OK, true) => ACCENT_DOWN,
            _ => RAISED,
        };
        let edge = if has(ODS_FOCUS) { BRIGHT } else { fill };
        draw_box(item, fill, edge, BRIGHT, self.fonts[2], self.scale(12), self.scale(2));
    }
}

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COMMAND => {
            // Enter comes as OK, also on the other button.
            // SAFETY: plain calls about our own window.
            let on_cancel = unsafe { GetFocus() == GetDlgItem(Some(window), CANCEL as i32).unwrap_or_default() };
            match w.0 & 0xffff {
                OK if !on_cancel => _ = with(Dialog::accept),
                OK | CANCEL => _ = with(|d| d.answer = Some(None)),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            with(|d| d.answer = Some(None));
            return LRESULT(0);
        }
        WM_CTLCOLOREDIT => {
            if let Some(brush) = with(|d| d.raised) {
                // SAFETY: Windows gave the drawing context for this.
                unsafe {
                    SetTextColor(HDC(w.0 as _), BRIGHT);
                    SetBkColor(HDC(w.0 as _), RAISED);
                }
                return LRESULT(brush.0 as isize);
            }
        }
        WM_INPUTLANGCHANGE => {
            // What is said about the keyboard may be different now.
            // SAFETY: our own window.
            let _ = unsafe { InvalidateRect(Some(window), None, true) };
        }
        WM_PAINT => {
            if with(|d| d.paint()).is_some() {
                return LRESULT(0);
            }
        }
        WM_DRAWITEM => {
            // SAFETY: for this message Windows passes a live DRAWITEMSTRUCT.
            let item = unsafe { &*(l.0 as *const DRAWITEMSTRUCT) };
            with(|d| d.draw_button(item));
            return LRESULT(1);
        }
        _ => {}
    }
    // SAFETY: passes on what Windows gave us.
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Shows the questions until they are answered; `None` if the user would
/// rather not. For a new user, `name` is what to suggest.
pub fn ask(owner: HWND, fonts: [HFONT; 3], name: Option<String>) -> Result<Option<Account>> {
    // SAFETY: Win32 calls whose arguments live across them; the window
    // procedure is a plain function, and all this is on the owner's thread.
    unsafe {
        let module: HINSTANCE = GetModuleHandleW(None)?.into();
        static CLASS_MADE: std::sync::Once = std::sync::Once::new();
        CLASS_MADE.call_once(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: module,
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: CreateSolidBrush(BACK),
                ..Default::default()
            };
            RegisterClassW(&class);
        });
        let dpi = GetDpiForWindow(owner);
        let scale = |v: i32| v * dpi as i32 / 96;
        let count = if name.is_some() { 3 } else { 2 };
        let buttons = FIRST + STEP * count + 32;
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut size = RECT {
            right: scale(WIDTH + 56),
            bottom: scale(buttons + 60),
            ..Default::default()
        };
        AdjustWindowRectExForDpi(&mut size, style, false, WS_EX_CONTROLPARENT, dpi)?;
        let mut over = RECT::default();
        GetWindowRect(owner, &mut over)?;
        let (width, height) = (size.right - size.left, size.bottom - size.top);
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            CLASS,
            w!("Winarny"),
            style,
            (over.left + over.right - width) / 2,
            ((over.top + over.bottom - height) / 2).max(0),
            width,
            height,
            Some(owner),
            None,
            Some(module),
            None,
        )?;
        let dark = 1i32;
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let child = |class: PCWSTR, id: usize, style: i32, [x, y, width, height]: [i32; 4]| {
            CreateWindowExW(
                Default::default(),
                class,
                None,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style as u32),
                scale(x),
                scale(y),
                scale(width),
                scale(height),
                Some(window),
                Some(HMENU(id as _)),
                Some(module),
                None,
            )
        };
        let mut fields = Vec::new();
        for (label, id) in [("User name", NAME), ("Password", PASSWORD), ("Password again", AGAIN)] {
            if id == NAME && name.is_none() {
                continue;
            }
            let hidden = if id == NAME { 0 } else { ES_PASSWORD };
            let y = FIRST + STEP * fields.len() as i32;
            let field = child(w!("EDIT"), id, ES_AUTOHSCROLL | hidden, [38, y + 7, WIDTH - 20, 20])?;
            SendMessageW(field, WM_SETFONT, Some(WPARAM(fonts[2].0 as usize)), None);
            SendMessageW(field, EM_SETLIMITTEXT, Some(WPARAM(128)), None);
            fields.push((label, field));
        }
        let ok = child(w!("BUTTON"), OK, BS_OWNERDRAW, [28, buttons, 256, 40])?;
        SetWindowTextW(
            ok,
            if name.is_some() {
                w!("Install")
            } else {
                w!("Set password")
            },
        )?;
        SetWindowTextW(
            child(w!("BUTTON"), CANCEL, BS_OWNERDRAW, [294, buttons, 138, 40])?,
            w!("Cancel"),
        )?;
        if let Some(name) = &name {
            SetWindowTextW(fields[0].1, &HSTRING::from(name.as_str()))?;
        }
        let first = fields[0].1;
        let raised = CreateSolidBrush(RAISED);
        DIALOG.set(Some(Dialog {
            window,
            fields,
            new: name.is_some(),
            wrong: "",
            fonts,
            raised,
            answer: None,
        }));
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetFocus(Some(first));
        SendMessageW(first, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        let mut message = MSG::default();
        let answer = loop {
            if let Some(answer) = with(|d| d.answer.take()).flatten() {
                break answer;
            }
            if GetMessageW(&mut message, None, 0, 0).0 <= 0 {
                PostQuitMessage(0); // for the launcher's own loop
                break None;
            }
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        };
        // First, or another program would come to the front.
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(window);
        DIALOG.set(None);
        let _ = DeleteObject(raised.into());
        Ok(answer)
    }
}
