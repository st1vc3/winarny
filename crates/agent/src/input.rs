//! Plays the host's mouse and keyboard into the desktop, with the
//! virtual-pointer and virtual-keyboard protocols.

use crate::encoder::now;
use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;
use std::io::Write;
use std::os::fd::AsFd;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_keyboard::KeymapFormat,
    wl_pointer::{Axis, AxisSource, ButtonState},
    wl_registry::WlRegistry,
    wl_seat::WlSeat,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};
use winarny_proto::{Message, layouts};
use xkbcommon::xkb;

struct State;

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
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);

/// Linux's codes for the buttons, in the protocol's order.
const BUTTONS: [u32; 5] = [0x110, 0x111, 0x112, 0x113, 0x114];

/// Both Ctrl keys.
const CTRL: [u16; 2] = [29, 97];
/// What a notch of the wheel counts in Windows, and in Wayland's units.
const NOTCH: i32 = 120;
const NOTCH_UNITS: f64 = 15.0;

/// Collects small movements of the wheel until they make whole notches.
#[derive(Default)]
struct Notches(i32);

impl Notches {
    /// How many are full now. Turning back starts anew.
    fn add(&mut self, by: i32) -> i32 {
        if self.0.signum() != by.signum() {
            self.0 = 0;
        }
        self.0 += by;
        let full = self.0 / NOTCH;
        self.0 %= NOTCH;
        full
    }
}

pub struct Input {
    queue: EventQueue<State>,
    pointer: ZwlrVirtualPointerV1,
    keyboard: ZwpVirtualKeyboardV1,
    context: xkb::Context,
    keys: xkb::State,
    /// Whether to do as Windows does.
    follow: bool,
    size: (u32, u32),
    keys_down: BTreeSet<u16>,
    buttons_down: BTreeSet<u8>,
    zoom: Notches,
}

/// What `--layout` has to be to use the layout that Windows has.
pub const AS_WINDOWS: &str = "windows";

fn keymap(context: &xkb::Context, layout: &str, variant: &str) -> Result<xkb::Keymap> {
    xkb::Keymap::new_from_names(context, "", "", layout, variant, None, xkb::KEYMAP_COMPILE_NO_FLAGS)
        .with_context(|| format!("no keyboard layout called {layout} {variant}"))
}

/// The keymap for a layout of Windows, and which of the layouts in it to use.
fn windows_keymap(context: &xkb::Context, windows: u32) -> Result<(xkb::Keymap, u32)> {
    let l = layouts::closest(windows);
    Ok(if l.latin {
        (keymap(context, l.name, l.variant)?, 0)
    } else {
        // Programs look for their shortcuts in the first one.
        (
            keymap(context, &format!("us,{}", l.name), &format!(",{}", l.variant))?,
            1,
        )
    })
}

impl Input {
    /// `layout` is an xkb layout such as `us` or `de`, or several with
    /// commas between them, or `AS_WINDOWS`.
    pub fn new(width: u32, height: u32, layout: &str) -> Result<Input> {
        let conn = Connection::connect_to_env().context("connecting to the desktop")?;
        let (globals, queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let seat: WlSeat = globals.bind(&qh, 1..=1, ())?;
        let pointers: ZwlrVirtualPointerManagerV1 = globals.bind(&qh, 1..=1, ())?;
        let keyboards: ZwpVirtualKeyboardManagerV1 = globals.bind(&qh, 1..=1, ())?;
        let pointer = pointers.create_virtual_pointer(Some(&seat), &qh, ());
        let keyboard = keyboards.create_virtual_keyboard(&seat, &qh, ());

        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let follow = layout == AS_WINDOWS;
        let keymap = keymap(&context, if follow { "us" } else { layout }, "")?;
        let mut input = Input {
            queue,
            pointer,
            keyboard,
            keys: xkb::State::new(&keymap),
            context,
            follow,
            size: (width, height),
            keys_down: BTreeSet::new(),
            buttons_down: BTreeSet::new(),
            zoom: Notches::default(),
        };
        input.use_keymap(&keymap, 0)?;
        input
            .queue
            .roundtrip(&mut State)
            .context("the desktop refused a virtual mouse or keyboard")?;
        Ok(input)
    }

    fn use_keymap(&mut self, keymap: &xkb::Keymap, group: u32) -> Result<()> {
        let mut text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1).into_bytes();
        text.push(0);
        let mut file: std::fs::File =
            rustix::fs::memfd_create("winarny-keymap", rustix::fs::MemfdFlags::CLOEXEC)?.into();
        file.write_all(&text)?;
        self.keyboard
            .keymap(KeymapFormat::XkbV1.into(), file.as_fd(), text.len() as u32);
        // Caps Lock and Num Lock stay as they are.
        let locked = self.keys.serialize_mods(xkb::STATE_MODS_LOCKED);
        self.keys = xkb::State::new(keymap);
        self.keys.update_mask(0, 0, locked, 0, 0, group);
        self.tell_modifiers();
        Ok(())
    }

    fn tell_modifiers(&self) {
        self.keyboard.modifiers(
            self.keys.serialize_mods(xkb::STATE_MODS_DEPRESSED),
            self.keys.serialize_mods(xkb::STATE_MODS_LATCHED),
            self.keys.serialize_mods(xkb::STATE_MODS_LOCKED),
            self.keys.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE),
        );
    }

    /// Takes over a layout that Windows changed to.
    fn change_layout(&mut self, windows: u32) -> Result<()> {
        // What is held would be let go of as another key.
        for code in std::mem::take(&mut self.keys_down) {
            self.key(code, false);
        }
        match windows_keymap(&self.context, windows) {
            Ok((keymap, group)) => {
                self.use_keymap(&keymap, group)?;
                println!("keyboard layout {windows:08x}: {}", keymap.layout_get_name(group));
            }
            // The one before is better than none.
            Err(e) => eprintln!("{e:#}"),
        }
        Ok(())
    }

    fn key(&mut self, code: u16, down: bool) {
        let time = (now() / 1_000_000) as u32;
        self.keyboard.key(time, u32::from(code), u32::from(down));
        let direction = if down {
            xkb::KeyDirection::Down
        } else {
            xkb::KeyDirection::Up
        };
        // xkb counts from 8 where Linux counts from 0.
        self.keys.update_key(xkb::Keycode::new(u32::from(code) + 8), direction);
        self.tell_modifiers();
    }

    /// Plays one message; those that are not input are ignored.
    pub fn play(&mut self, message: &Message) -> Result<()> {
        let time = (now() / 1_000_000) as u32;
        match *message {
            Message::Pointer { x, y } => {
                let (w, h) = self.size;
                self.pointer.motion_absolute(time, x.min(w - 1), y.min(h - 1), w, h);
                self.pointer.frame();
            }
            Message::Button { button, down } => {
                let code = *BUTTONS.get(usize::from(button)).context("no such mouse button")?;
                let changed = if down {
                    self.buttons_down.insert(button)
                } else {
                    self.buttons_down.remove(&button)
                };
                if changed {
                    let state = if down {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    };
                    self.pointer.button(time, code, state);
                    self.pointer.frame();
                }
            }
            // With Ctrl held programs zoom. foot takes one step for the
            // distance and one for the notch, so the distance is next to none.
            // Small movements wait until they make a notch.
            Message::Wheel { x: 0, y } if CTRL.iter().any(|c| self.keys_down.contains(c)) => {
                let full = self.zoom.add(y.clamp(-12_000, 12_000));
                for _ in 0..full.abs() {
                    let way = full.signum();
                    self.pointer.axis_source(AxisSource::Wheel);
                    self.pointer
                        .axis_discrete(time, Axis::VerticalScroll, f64::from(way), way);
                    self.pointer.frame();
                }
            }
            Message::Wheel { x, y } => {
                self.pointer.axis_source(AxisSource::Wheel);
                for (axis, by) in [(Axis::HorizontalScroll, x), (Axis::VerticalScroll, y)] {
                    let by = by.clamp(-12_000, 12_000);
                    if by != 0 {
                        let units = f64::from(by) / f64::from(NOTCH) * NOTCH_UNITS;
                        self.pointer.axis_discrete(time, axis, units, by / NOTCH);
                    }
                }
                self.pointer.frame();
            }
            Message::Key { code, down } => {
                ensure!((1..=247).contains(&code), "no such key");
                if CTRL.contains(&code) {
                    self.zoom = Notches::default();
                }
                // Pressed while it is down means that it repeats, which Hyprland
                // is told not to do itself.
                let changed = if down {
                    self.keys_down.insert(code)
                } else {
                    self.keys_down.remove(&code)
                };
                if changed {
                    self.key(code, down);
                } else if down {
                    // It ignores a press of what is down already.
                    self.keyboard.key(time, u32::from(code), 0);
                    self.keyboard.key(time, u32::from(code), 1);
                }
            }
            Message::Layout { windows } if self.follow => self.change_layout(windows)?,
            _ => return Ok(()),
        }
        self.queue
            .dispatch_pending(&mut State)
            .context("sending input to the desktop")?;
        self.queue.flush().context("sending input to the desktop")
    }

    /// Lets go of everything the host left pressed.
    pub fn release(&mut self) {
        for code in self.keys_down.clone() {
            let _ = self.play(&Message::Key { code, down: false });
        }
        for button in self.buttons_down.clone() {
            let _ = self.play(&Message::Button { button, down: false });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_has_every_layout() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        for (id, l) in layouts::ALL {
            let (keymap, group) = windows_keymap(&context, *id).unwrap_or_else(|e| panic!("{id:x}: {e}"));
            assert!(group < keymap.num_layouts());
            // The key that has D on a US keyboard; it types a to z or not.
            let sym = keymap.key_get_syms_by_level(xkb::Keycode::new(40), group, 0)[0];
            let latin = char::from_u32(xkb::keysym_to_utf32(sym)).is_some_and(|c| c.is_ascii());
            assert_eq!(latin, l.latin, "{id:x} {l:?}");
        }
    }

    #[test]
    fn small_movements_make_whole_notches() {
        let mut n = Notches::default();
        assert_eq!((0..10).map(|_| n.add(12)).sum::<i32>(), 1);
        assert_eq!(n.add(-60), 0);
        assert_eq!(n.add(60), 0, "turning back starts anew");
        assert_eq!(n.add(60), 1);
        assert_eq!(n.add(-360), -3);
    }
}
