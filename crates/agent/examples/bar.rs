//! Covers the desktop and moves a white bar across it, 8 units further every
//! frame, for testing capture: a picture taken before it was finished shows a
//! broken bar, and an old one a bar that jumps back. Prints its own rate.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::main()
}

#[cfg(target_os = "linux")]
mod linux {
    use std::time::Instant;
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_registry::WlRegistry,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    };
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
    use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
    use wayland_protocols::xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    };

    #[derive(Default)]
    struct State {
        size: (i32, i32),
        serial: Option<u32>,
        drawn: bool,
        closed: bool,
    }

    macro_rules! events {
        ($proxy:ty, $data:ty, $state:ident, $this:ident, $event:ident, $body:block) => {
            impl Dispatch<$proxy, $data> for State {
                fn event(
                    $state: &mut Self,
                    $this: &$proxy,
                    $event: <$proxy as Proxy>::Event,
                    _: &$data,
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    $body
                }
            }
        };
    }
    events!(WlRegistry, GlobalListContents, _state, _this, _event, {});
    events!(XdgWmBase, (), _state, this, event, {
        if let xdg_wm_base::Event::Ping { serial } = event {
            this.pong(serial);
        }
    });
    events!(XdgSurface, (), state, _this, event, {
        if let xdg_surface::Event::Configure { serial } = event {
            state.serial = Some(serial);
        }
    });
    events!(XdgToplevel, (), state, _this, event, {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } if width > 0 => {
                state.size = (width, height);
            }
            xdg_toplevel::Event::Close => state.closed = true,
            _ => {}
        }
    });
    events!(WlCallback, (), state, _this, event, {
        if let wl_callback::Event::Done { .. } = event {
            state.drawn = true;
        }
    });
    delegate_noop!(State: WlCompositor);
    delegate_noop!(State: WlSubcompositor);
    delegate_noop!(State: WlSubsurface);
    delegate_noop!(State: WpSinglePixelBufferManagerV1);
    delegate_noop!(State: WpViewporter);
    delegate_noop!(State: WpViewport);
    delegate_noop!(State: ignore WlSurface);
    delegate_noop!(State: ignore WlBuffer);

    pub fn main() -> anyhow::Result<()> {
        let seconds: f64 = std::env::args().nth(1).map_or(Ok(8.0), |s| s.parse())?;
        let conn = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let compositor: WlCompositor = globals.bind(&qh, 4..=4, ())?;
        let parts: WlSubcompositor = globals.bind(&qh, 1..=1, ())?;
        let pixels: WpSinglePixelBufferManagerV1 = globals.bind(&qh, 1..=1, ())?;
        let views: WpViewporter = globals.bind(&qh, 1..=1, ())?;
        let shell: XdgWmBase = globals.bind(&qh, 1..=1, ())?;

        let back = compositor.create_surface(&qh, ());
        let bar = compositor.create_surface(&qh, ());
        let place = parts.get_subsurface(&bar, &back, &qh, ());
        let grey = pixels.create_u32_rgba_buffer(0x2000_0000, 0x2000_0000, 0x2000_0000, u32::MAX, &qh, ());
        let white = pixels.create_u32_rgba_buffer(u32::MAX, u32::MAX, u32::MAX, u32::MAX, &qh, ());
        let (back_view, bar_view) = (views.get_viewport(&back, &qh, ()), views.get_viewport(&bar, &qh, ()));
        let window = shell.get_xdg_surface(&back, &qh, ());
        let top = window.get_toplevel(&qh, ());
        top.set_title("winarny bar".into());
        top.set_fullscreen(None);
        back.commit();

        let mut state = State {
            size: (1280, 720),
            ..State::default()
        };
        while state.serial.is_none() {
            queue.blocking_dispatch(&mut state)?;
        }
        back.attach(Some(&grey), 0, 0);
        bar.attach(Some(&white), 0, 0);
        bar_view.set_destination(40, state.size.1);
        bar.commit();
        let (start, mut frames) = (Instant::now(), 0);
        while start.elapsed().as_secs_f64() < seconds && !state.closed {
            if let Some(serial) = state.serial.take() {
                window.ack_configure(serial);
                back_view.set_destination(state.size.0, state.size.1);
                bar_view.set_destination(40, state.size.1);
                bar.commit();
            }
            place.set_position(frames * 8 % (state.size.0 - 40).max(8), 0);
            back.damage_buffer(0, 0, 1, 1);
            back.frame(&qh, ());
            back.commit();
            frames += 1;
            state.drawn = false;
            while !state.drawn && !state.closed {
                queue.blocking_dispatch(&mut state)?;
            }
        }
        println!("bar: {:.1} fps", f64::from(frames) / start.elapsed().as_secs_f64());
        Ok(())
    }
}
