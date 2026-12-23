//! The window with the button.

mod account;

use crate::progress::{Pace, Progress, read};
use crate::setup::{Account, Check, Need, check, suggested_name};
use crate::start::{NEEDS_SETUP, reason};
use crate::upgrade::{Release, Releases, clean_up};
use crate::wsl::{NO_CONSOLE, Wsl};
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::fs::File;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FLAGS, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const CLASS: PCWSTR = w!("winarny-launcher");
/// The desktop's own window.
const DESKTOP: PCWSTR = w!("winarny");

const START: usize = 1; // also what Enter presses
const FULLSCREEN: usize = 10;
const FIREFOX: usize = 11;
const MICROPHONE: usize = 12;
const LICENSES: usize = 20;
const ACCOUNT: usize = 21;
const UPDATE: usize = 22;
const UPGRADE: usize = 23;
/// How much the window grows for that button.
const MORE: i32 = 52;
/// Where it says what goes on.
const STATUS: [i32; 4] = [28, 60, 404, 58];

/// Red, green and blue as Windows wants them.
const fn color(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16)
}
const BACK: COLORREF = color(0x15171d);
const RAISED: COLORREF = color(0x252932);
const ACCENT: COLORREF = color(0x2f6fed);
const ACCENT_DOWN: COLORREF = color(0x2459c4);
const BRIGHT: COLORREF = color(0xf4f6fa);
const DIM: COLORREF = color(0xaab1c0);
const WRONG: COLORREF = color(0xff9b8f);

enum State {
    Idle,
    /// Something has to be installed first.
    Lacking(Vec<Need>),
    /// Or updating.
    Installing(Child),
    Starting(Child),
    Running(Child),
    Failed(String),
}
struct Launcher {
    window: HWND,
    start: HWND,
    fullscreen: HWND,
    firefox: HWND,
    microphone: HWND,
    account: HWND,
    update: HWND,
    /// Only there once a newer Winarny is found.
    upgrade: HWND,
    releases: Releases,
    /// What a look for a newer one will find.
    newer: Option<Receiver<Release>>,
    /// Whether what runs replaces this program, and whether it has.
    upgrading: bool,
    upgraded: bool,
    wsl: Wsl,
    /// The name in the Start menu; empty for none.
    entry: String,
    folder: PathBuf,
    /// What a look at what is installed will find.
    checked: Option<Receiver<Check>>,
    state: State,
    note: String,
    /// What to say once the setup that runs is through; None for its last step.
    done: Option<&'static str>,
    /// What it does, for the button.
    doing: &'static str,
    step: String,
    progress: Option<Progress>,
    pace: Pace,
    full: bool,
    fox: bool,
    mic: bool,
    /// Whether to look for a newer one.
    seek: bool,
    fonts: [HFONT; 3], // title, button, text
}

thread_local! {
    static LAUNCHER: RefCell<Option<Launcher>> = const { RefCell::new(None) };
}

pub fn complain(what: &str) {
    // SAFETY: the texts live across the call.
    unsafe { MessageBoxW(None, &HSTRING::from(what), w!("Winarny"), MB_ICONERROR) };
}

impl Launcher {
    fn log(&self) -> PathBuf {
        self.folder.join("log.txt")
    }
    fn settings(&self) -> PathBuf {
        self.folder.join("settings.txt")
    }

    /// Runs this program again to do something, with a log. What it should
    /// read goes through a pipe, where nobody else sees it.
    fn spawn(&self, args: &[&str], input: Option<String>) -> Result<Child> {
        std::fs::create_dir_all(&self.folder)?;
        let out = File::create(self.log())?;
        let mut command = Command::new(std::env::current_exe()?);
        command.args(args).args(["--distro", &self.wsl.distro]);
        if !self.wsl.real {
            command.arg("--wsl").arg(&self.wsl.exe);
        }
        command
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stderr(out.try_clone()?)
            .stdout(out)
            .creation_flags(NO_CONSOLE);
        let mut child = command.spawn().context("starting winarny.exe again")?;
        if let (Some(input), Some(mut to)) = (input, child.stdin.take()) {
            to.write_all(input.as_bytes())?;
        }
        Ok(child)
    }

    /// Whether the user has to be asked for a name and a password first, and
    /// the name to suggest for a new one.
    fn question(&self, button: usize) -> Option<Option<String>> {
        match &self.state {
            State::Lacking(all) if all.contains(&Need::Arch) || all.contains(&Need::User) => {
                Some(Some(suggested_name()))
            }
            _ if button == ACCOUNT => Some(None),
            _ => None,
        }
    }

    fn begin(&mut self, account: Option<Account>) -> Result<State> {
        let lacking = matches!(self.state, State::Lacking(_));
        if !self.entry.is_empty() && (lacking || account.is_none()) {
            // The desktop works without. It fails while a desktop runs from
            // the older copy, and is tried again at the next start.
            let _ = crate::install::add(&self.entry);
        }
        if lacking || account.is_some() {
            self.step.clear();
            self.progress = None;
            self.doing = "Installing";
            self.done = Some(if lacking {
                "Everything is installed. Press the button to start."
            } else {
                "The password is set. It works with sudo in the Linux terminal."
            });
            let child = match account {
                Some(account) => self.spawn(&["setup", "--account"], Some(account.to_lines()))?,
                None => self.spawn(&["setup"], None)?,
            };
            return Ok(State::Installing(child));
        }
        let mut args = vec!["start"];
        if self.full {
            args.push("--fullscreen");
        }
        if self.fox {
            args.extend(["--run", "firefox"]);
        }
        if !self.mic {
            args.push("--no-microphone");
        }
        Ok(State::Starting(self.spawn(&args, None)?))
    }

    /// Opens the licenses in the editor.
    fn show_licenses(&self) {
        let file = self.folder.join("licenses.txt");
        let shown = std::fs::create_dir_all(&self.folder)
            .and_then(|()| std::fs::write(&file, crate::app::LICENSES))
            .and_then(|()| Command::new("notepad.exe").arg(&file).spawn());
        if let Err(e) = shown {
            complain(&format!("The licenses can't be shown: {e}"));
        }
    }

    /// Looks what is installed, which takes a moment.
    fn check(&mut self) {
        let (wsl, (tell, checked)) = (self.wsl.clone(), channel());
        std::thread::spawn(move || tell.send(check(&wsl)));
        self.checked = Some(checked);
    }

    fn busy(&self) -> bool {
        matches!(
            self.state,
            State::Installing(_) | State::Starting(_) | State::Running(_)
        )
    }

    fn read_log(&self) -> String {
        String::from_utf8_lossy(&std::fs::read(self.log()).unwrap_or_default()).into_owned()
    }
    fn press_start(&mut self, account: Option<Account>) {
        if self.busy() {
            return;
        }
        self.state = self.begin(account).unwrap_or_else(|e| State::Failed(format!("{e:#}")));
        self.refresh();
    }

    /// Looks for a newer Winarny. Without the internet there is just none.
    fn seek(&mut self) {
        let (releases, (tell, newer)) = (self.releases.clone(), channel());
        std::thread::spawn(move || {
            if let Ok(Some(release)) = releases.newer() {
                let _ = tell.send(release);
            }
        });
        self.newer = Some(newer);
    }

    /// Makes room for the button that gets it.
    fn offer(&self, release: &Release) {
        let text = format!("Winarny {} is available. Update now", release.name());
        // SAFETY: our own windows.
        unsafe {
            let _ = SetWindowTextW(self.upgrade, &HSTRING::from(text));
            let mut area = RECT::default();
            if GetWindowRect(self.window, &mut area).is_ok() {
                let (width, height) = (area.right - area.left, area.bottom - area.top + self.scale(MORE));
                let keep = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = SetWindowPos(self.window, None, 0, 0, width, height, keep);
            }
            let _ = ShowWindow(self.upgrade, SW_SHOWNA);
        }
    }

    fn press_upgrade(&mut self) {
        if self.busy() {
            return;
        }
        self.step.clear();
        self.progress = None;
        (self.doing, self.done, self.upgrading) = ("Updating", None, true);
        let mut args = vec!["upgrade".to_owned()];
        args.extend(self.releases.args(true));
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        self.state = match self.spawn(&args, None) {
            Ok(child) => State::Installing(child),
            Err(e) => State::Failed(format!("{e:#}")),
        };
        self.refresh();
    }

    fn press_update(&mut self) {
        if self.busy() {
            return;
        }
        // One that an earlier launcher started. SAFETY: looks for a window.
        if unsafe { FindWindowW(DESKTOP, None) }.is_ok() {
            self.state = State::Idle;
            self.note = "Close the desktop first. Its programs would be replaced while they run.".into();
            return self.refresh();
        }
        self.step.clear();
        self.progress = None;
        (self.doing, self.done) = ("Updating", None);
        self.state = match self.spawn(&["update"], None) {
            Ok(child) => State::Installing(child),
            Err(e) => State::Failed(format!("{e:#}")),
        };
        self.refresh();
    }

    fn toggle(&mut self, which: usize) {
        let choice = match which {
            FULLSCREEN => &mut self.full,
            FIREFOX => &mut self.fox,
            _ => &mut self.mic,
        };
        *choice = !*choice;
        // Not worth a message if it can't be kept.
        let _ = std::fs::create_dir_all(&self.folder);
        let kept = format!(
            "fullscreen={}\nfirefox={}\nmicrophone={}\nupdates={}\n",
            self.full, self.fox, self.mic, self.seek
        );
        let _ = std::fs::write(self.settings(), kept);
        self.refresh();
    }

    /// Looks how far the desktop is. Gives what to do with our window.
    fn look(&mut self) -> Option<SHOW_WINDOW_CMD> {
        if let Some(found) = self.checked.as_ref().and_then(|c| c.try_recv().ok()) {
            self.checked = None;
            if !self.busy() {
                self.state = match found {
                    Check::Ready(_) => {
                        self.refresh();
                        return None;
                    }
                    Check::Needs(all) => State::Lacking(all),
                    Check::Cannot(why) => State::Failed(why),
                };
                self.refresh();
            }
        }
        if let Some(release) = self.newer.as_ref().and_then(|n| n.try_recv().ok()) {
            self.newer = None;
            self.offer(&release);
        }
        let installing = matches!(self.state, State::Installing(_));
        let (State::Installing(child) | State::Starting(child) | State::Running(child)) = &mut self.state else {
            return None;
        };
        if let Some(status) = child.try_wait().ok().flatten() {
            if std::mem::take(&mut self.upgrading) && status.success() {
                self.upgraded = true;
                // The new one opens when this is closed.
                // SAFETY: our own window.
                let _ = unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            self.state = if status.success() {
                self.note = match (installing, self.done) {
                    (true, Some(done)) => done.into(),
                    (true, None) => read(&self.read_log()).0.into(),
                    (false, _) => "The desktop was closed.".into(),
                };
                State::Idle
            } else if status.code() == Some(NEEDS_SETUP) {
                self.check();
                State::Idle
            } else {
                State::Failed(reason(&self.read_log()))
            };
            self.refresh();
            return Some(SW_RESTORE);
        }
        if installing {
            self.show_progress();
            return None;
        } // SAFETY: looks for a window by its class.
        let desktop = unsafe { FindWindowW(DESKTOP, None) }.ok()?;
        if !matches!(self.state, State::Starting(_)) {
            return None;
        }
        if let State::Starting(child) = std::mem::replace(&mut self.state, State::Idle) {
            self.state = State::Running(child);
        }
        self.refresh();
        // Ours was in front if the button was just pressed, so it may
        // pass that on. SAFETY: any window handle will do.
        let _ = unsafe { SetForegroundWindow(desktop) };
        Some(SW_SHOWMINNOACTIVE)
    }

    /// Shows the newest step in the log, and how far it is.
    fn show_progress(&mut self) {
        let log = self.read_log();
        let (step, progress) = read(&log);
        self.pace.see(Instant::now(), progress);
        if step == self.step && progress == self.progress {
            return;
        }
        self.step = step.to_owned();
        self.progress = progress;
        // SAFETY: our own windows.
        unsafe {
            let _ = SetWindowTextW(self.start, &HSTRING::from(self.start_text()));
            let _ = InvalidateRect(Some(self.start), None, false);
            let _ = InvalidateRect(Some(self.window), Some(&self.area(STATUS)), true);
        }
    }

    fn start_text(&self) -> String {
        match (&self.state, self.progress) {
            (State::Lacking(_), _) => "Install".into(),
            (State::Installing(_), Some(p)) => format!("{}… {:.0} %", self.doing, (p.share() * 100.0).floor()),
            (State::Installing(_), None) => format!("{}…", self.doing),
            (State::Starting(_), _) => "Starting…".into(),
            (State::Running(_), _) => "Running".into(),
            _ => "Start desktop".into(),
        }
    }

    fn refresh(&self) {
        let on = |on| if on { "on" } else { "off" };
        // SAFETY: our own windows, on their own thread.
        unsafe {
            let _ = SetWindowTextW(self.start, &HSTRING::from(self.start_text()));
            let text = format!("Full screen: {}", on(self.full));
            let _ = SetWindowTextW(self.fullscreen, &HSTRING::from(text));
            let text = format!("Open Firefox: {}", on(self.fox));
            let _ = SetWindowTextW(self.firefox, &HSTRING::from(text));
            let text = format!("Microphone: {}", on(self.mic));
            let _ = SetWindowTextW(self.microphone, &HSTRING::from(text));
            let free = !self.busy();
            for button in [self.start, self.fullscreen, self.microphone, self.firefox, self.upgrade] {
                let _ = EnableWindow(button, free);
                let _ = InvalidateRect(Some(button), None, true);
            }
            // Only once it is known whether there is a user already.
            let _ = EnableWindow(self.account, free && self.checked.is_none());
            let _ = InvalidateRect(Some(self.account), None, true);
            let there = free && self.checked.is_none() && !matches!(self.state, State::Lacking(_));
            let _ = EnableWindow(self.update, there);
            let _ = InvalidateRect(Some(self.update), None, true);
            if free && GetForegroundWindow() == self.window {
                let _ = SetFocus(Some(self.start));
            }
            let _ = InvalidateRect(Some(self.window), None, true);
        }
    }

    fn status(&self) -> (String, COLORREF) {
        match &self.state {
            State::Idle => (self.note.clone(), DIM),
            State::Lacking(all) => {
                let all: Vec<_> = all.iter().map(Need::describe).collect();
                (
                    format!("Before the first start this has to {}.", all.join(", and ")),
                    BRIGHT,
                )
            }
            State::Installing(_) => {
                let far = self.progress.map(|p| p.describe(self.pace.speed()) + "\n");
                let far = far.unwrap_or_default();
                (format!("{}\n{far}You can go on working meanwhile.", self.step), DIM)
            }
            State::Starting(_) => ("Starting Linux. This takes a few seconds.".into(), DIM),
            State::Running(_) => ("The desktop is running.".into(), DIM),
            State::Failed(why) => (format!("{why}\nMore in {}", self.log().display()), WRONG),
        }
    }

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

    fn paint(&self) {
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: between Begin and End the drawing context is valid, and
        // the fonts last as long as the window.
        unsafe {
            let dc = BeginPaint(self.window, &mut paint);
            SetBkMode(dc, TRANSPARENT);
            let (status, tone) = self.status();
            let hint = "Win+Shift+Q closes the desktop and everything open in it.\nCtrl+Alt+Home goes back to Windows and leaves it running.";
            for (text, font, color, area, format) in [
                ("Winarny", 0, BRIGHT, [28, 20, 220, 36], DT_SINGLELINE),
                (&*status, 2, tone, STATUS, DT_WORDBREAK | DT_END_ELLIPSIS),
                (hint, 2, DIM, [28, 250, 404, 42], DT_WORDBREAK),
            ] {
                SelectObject(dc, self.fonts[font].into());
                SetTextColor(dc, color);
                let mut text: Vec<u16> = text.encode_utf16().collect();
                DrawTextW(dc, &mut text, &mut self.area(area), format | DT_NOPREFIX);
            }
            let _ = EndPaint(self.window, &paint);
        }
    }

    fn draw_button(&self, item: &DRAWITEMSTRUCT) {
        let id = item.CtlID as usize;
        let has = |flag: ODS_FLAGS| item.itemState.0 & flag.0 != 0;
        let (off, down) = (has(ODS_DISABLED), has(ODS_SELECTED));
        let lit = match id {
            FULLSCREEN => self.full,
            FIREFOX => self.fox,
            MICROPHONE => self.mic,
            UPGRADE => true,
            _ => false,
        };
        let fill = match (id, off, down) {
            (START, false, false) => ACCENT,
            (START, false, true) => ACCENT_DOWN,
            _ => RAISED,
        };
        let edge = if has(ODS_FOCUS) && !off {
            BRIGHT
        } else if lit && !off {
            ACCENT
        } else {
            fill
        };
        let tone = if off { DIM } else { BRIGHT };
        let font = self.fonts[if id == START { 1 } else { 2 }];
        let draw = |fill, edge, tone| draw_box(item, fill, edge, tone, font, self.scale(12), self.scale(2));
        draw(fill, edge, tone);
        let Some(done) = self
            .progress
            .filter(|_| id == START && matches!(self.state, State::Installing(_)))
        else {
            return;
        };
        // The part that is done is the same button in another color.
        let (dc, area) = (item.hDC, item.rcItem);
        let end = area.left + (f64::from(area.right - area.left) * done.share()) as i32;
        // SAFETY: Windows gave the drawing context, which is left as it was.
        unsafe {
            let before = SaveDC(dc);
            IntersectClipRect(dc, area.left, area.top, end, area.bottom);
            draw(ACCENT_DOWN, ACCENT_DOWN, BRIGHT);
            let _ = RestoreDC(dc, before);
        }
    }
}

/// Draws a button with its text.
fn draw_box(item: &DRAWITEMSTRUCT, fill: COLORREF, edge: COLORREF, tone: COLORREF, font: HFONT, round: i32, line: i32) {
    let (dc, mut area) = (item.hDC, item.rcItem);
    // SAFETY: Windows gave the drawing context for this; what is made here is
    // deselected before it is deleted.
    unsafe {
        let back = CreateSolidBrush(BACK);
        FillRect(dc, &area, back);
        let _ = DeleteObject(back.into());
        let (brush, pen) = (CreateSolidBrush(fill), CreatePen(PS_INSIDEFRAME, line, edge));
        let old = (SelectObject(dc, brush.into()), SelectObject(dc, pen.into()));
        let _ = RoundRect(dc, area.left, area.top, area.right, area.bottom, round, round);
        SelectObject(dc, old.0);
        SelectObject(dc, old.1);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
        let mut text = [0; 64];
        let n = GetWindowTextW(item.hwndItem, &mut text) as usize;
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, tone);
        let old = SelectObject(dc, font.into());
        DrawTextW(dc, &mut text[..n], &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(dc, old);
    }
}

/// Does what the two buttons do that may ask for a name and a password. The
/// launcher isn't borrowed while it asks, as its window goes on living.
fn press(window: HWND, button: usize) {
    let Some((question, fonts)) = with(|l| (l.question(button), l.fonts)) else {
        return;
    };
    let account = match question.map(|name| account::ask(window, fonts, name)) {
        None => None,
        Some(Ok(Some(account))) => Some(account),
        Some(Ok(None)) => return,
        Some(Err(e)) => return complain(&format!("{e:#}")),
    };
    with(|l| l.press_start(account));
}

fn with<T>(f: impl FnOnce(&mut Launcher) -> T) -> Option<T> {
    // Windows may call back in the middle of a call of ours; what it then
    // asks for comes again, or is Windows' to answer.
    LAUNCHER.with(|l| l.try_borrow_mut().ok()?.as_mut().map(f))
}

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COMMAND => {
            match w.0 & 0xffff {
                button @ (START | ACCOUNT) => press(window, button),
                UPGRADE => _ = with(Launcher::press_upgrade),
                UPDATE => _ = with(Launcher::press_update),
                LICENSES => _ = with(|l| l.show_licenses()),
                which @ (FULLSCREEN | FIREFOX | MICROPHONE) => _ = with(|l| l.toggle(which)),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if let Some(Some(show)) = with(Launcher::look) {
                // SAFETY: our own window.
                let _ = unsafe { ShowWindow(window, show) };
            }
            return LRESULT(0);
        }
        WM_PAINT => {
            if LAUNCHER.with(|l| l.try_borrow().is_ok_and(|l| l.as_ref().map(Launcher::paint).is_some())) {
                return LRESULT(0);
            }
        }
        WM_DRAWITEM => {
            // SAFETY: for this message Windows passes a live DRAWITEMSTRUCT.
            let item = unsafe { &*(l.0 as *const DRAWITEMSTRUCT) };
            // Skipped in the middle of `refresh`, which asks for it again.
            with(|l| l.draw_button(item));
            return LRESULT(1);
        }
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: passes on what Windows gave us.
    unsafe { DefWindowProcW(window, message, w, l) }
}

pub fn main(wsl: Wsl, entry: String, releases: Releases, upgraded: bool) -> Result<()> {
    // Its path from before an upgrade, which gives the old one another.
    let own = std::env::current_exe()?;
    // SAFETY: Win32 calls whose arguments live across them; the window
    // procedure is a plain function.
    unsafe {
        // A second start shows the first one's window.
        if let Ok(first) = FindWindowW(CLASS, None) {
            let _ = ShowWindow(first, SW_RESTORE);
            let _ = SetForegroundWindow(first);
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        clean_up();
        let local = std::env::var_os("LOCALAPPDATA").context("no folder for settings")?;
        let module: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: CLASS,
            hIcon: LoadIconW(Some(module), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: CreateSolidBrush(BACK),
            ..Default::default()
        };
        anyhow::ensure!(RegisterClassW(&class) != 0, "no window class");
        let dpi = GetDpiForSystem();
        let scale = |v: i32| v * dpi as i32 / 96;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let mut size = RECT {
            right: scale(460),
            bottom: scale(308),
            ..Default::default()
        };
        AdjustWindowRectExForDpi(&mut size, style, false, WS_EX_CONTROLPARENT, dpi)?;
        let (width, height) = (size.right - size.left, size.bottom - size.top);
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            CLASS,
            w!("Winarny"),
            style,
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
            width,
            height,
            None,
            None,
            Some(module),
            None,
        )?;
        let dark = 1i32;
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let font = |size: i32, weight: i32| {
            CreateFontW(
                -scale(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            )
        };
        let button = |id: usize, [x, y, width, height]: [i32; 4]| {
            CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                None,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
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
        let mut launcher = Launcher {
            window,
            start: button(START, [28, 124, 404, 60])?,
            fullscreen: button(FULLSCREEN, [28, 196, 128, 40])?,
            microphone: button(MICROPHONE, [166, 196, 128, 40])?,
            firefox: button(FIREFOX, [304, 196, 128, 40])?,
            update: button(UPDATE, [156, 24, 100, 28])?,
            account: button(ACCOUNT, [264, 24, 80, 28])?,
            upgrade: button(UPGRADE, [28, 304, 404, 40])?,
            releases,
            newer: None,
            upgrading: false,
            upgraded: false,
            wsl,
            entry,
            folder: PathBuf::from(local).join("winarny"),
            checked: None,
            step: String::new(),
            progress: None,
            pace: Pace::default(),
            done: None,
            doing: "",
            state: State::Idle,
            note: if upgraded {
                format!("Winarny was updated. This is {}.", env!("CARGO_PKG_VERSION"))
            } else {
                "Arch Linux with Hyprland, in a window of its own.".into()
            },
            full: true,
            fox: false,
            mic: true,
            seek: true,
            fonts: [font(24, 600), font(18, 600), font(14, 400)],
        };
        SetWindowTextW(launcher.account, w!("Account"))?;
        SetWindowTextW(launcher.update, w!("Update Linux"))?;
        SetWindowTextW(button(LICENSES, [352, 24, 80, 28])?, w!("Licenses"))?;
        if let Ok(kept) = std::fs::read_to_string(launcher.settings()) {
            launcher.full = !kept.contains("fullscreen=false");
            launcher.fox = kept.contains("firefox=true");
            launcher.mic = !kept.contains("microphone=false");
            launcher.seek = !kept.contains("updates=false");
        }
        let _ = ShowWindow(launcher.upgrade, SW_HIDE);
        if launcher.seek {
            launcher.seek();
        }
        launcher.check();
        launcher.refresh();
        let start = launcher.start;
        LAUNCHER.set(Some(launcher));
        SetTimer(Some(window), 1, 150, None);
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        if upgraded {
            // Windows went on to another program when the old one closed, and
            // would leave this behind it. Topmost for a moment puts it in front.
            for place in [HWND_TOPMOST, HWND_NOTOPMOST] {
                let _ = SetWindowPos(window, Some(place), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            }
            let _ = SetForegroundWindow(window);
        }
        let _ = SetFocus(Some(start));
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    // Only now, as a second launcher would show this one's window instead.
    if let Some(l) = LAUNCHER.take().filter(|l| l.upgraded) {
        let mut new = Command::new(own);
        new.args(["--upgraded", "--distro", &l.wsl.distro, &format!("--entry={}", l.entry)]);
        new.args(l.releases.args(false));
        if !l.wsl.real {
            new.arg("--wsl").arg(&l.wsl.exe);
        }
        new.spawn().context("starting the new Winarny")?;
    }
    Ok(())
}
