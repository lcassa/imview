//! Integração com o Wayland: handlers do smithay-client-toolkit e protocolos extras
//! (fractional-scale, viewporter, pointer-gestures, data-device).

use std::io::{Read, Write};
use std::os::fd::OwnedFd;

use smithay_client_toolkit::compositor::CompositorHandler;
use smithay_client_toolkit::data_device_manager::data_device::DataDeviceHandler;
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::DataSourceHandler;
use smithay_client_toolkit::data_device_manager::WritePipe;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::PostAction;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler, ThemeSpec};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::xdg::window::{DecorationMode, Window, WindowConfigure, WindowHandler};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_pinch_v1::{self, ZwpPointerGesturePinchV1},
    zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

use crate::app::App;
use crate::library::path_from_arg;

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, factor: i32) {
        if self.scale120.is_none() && factor != self.int_scale {
            self.int_scale = factor.max(1);
            self.on_resize();
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        if let (Some(w), Some(h)) = c.new_size {
            self.logical = (w.get(), h.get());
        }
        self.csd = c.decoration_mode == DecorationMode::Client;
        let was_fullscreen = self.fullscreen;
        self.fullscreen = c.is_fullscreen();
        self.tiled = c.is_maximized() || c.is_tiled();
        if was_fullscreen && !self.fullscreen {
            if let Some(s) = &self.slideshow {
                if s.entered_fullscreen {
                    self.slideshow = None;
                }
            }
        }
        if !self.configured {
            self.configured = true;
            self.tracef("janela configurada");
        }
        self.on_resize();
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if self.seat.is_none() {
            self.seat = Some(seat.clone());
            if let Some(ddm) = &self.ddm {
                self.data_device = Some(ddm.get_data_device(qh, &seat));
            }
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            let kb = self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|app: &mut App, _: &wl_keyboard::WlKeyboard, ev: KeyEvent| {
                    // só repetem navegação, zoom e pan
                    if matches!(
                        ev.keysym,
                        Keysym::Left
                            | Keysym::Right
                            | Keysym::Up
                            | Keysym::Down
                            | Keysym::Page_Up
                            | Keysym::Page_Down
                            | Keysym::plus
                            | Keysym::equal
                            | Keysym::minus
                            | Keysym::KP_Add
                            | Keysym::KP_Subtract
                            | Keysym::BackSpace
                    ) {
                        app.on_key(&ev);
                    }
                }),
            );
            self.keyboard = kb.ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            let surface = self.compositor.create_surface(qh);
            if let Ok(p) = self.seat_state.get_pointer_with_theme::<App, ()>(
                qh,
                &seat,
                self.shm.wl_shm(),
                surface,
                ThemeSpec::default(),
            ) {
                if let Some(g) = &self.gestures {
                    self.pinch = Some(g.get_pinch_gesture(p.pointer(), qh, ()));
                }
                self.pointer = Some(p);
            }
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
        if cap == Capability::Pointer {
            if let Some(p) = self.pinch.take() {
                p.destroy();
            }
            self.pointer = None;
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        serial: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.last_serial = serial;
        self.focused = true;
        // a pasta pode ter mudado enquanto o app estava em segundo plano
        if self.lib.refresh_if_changed() {
            if self.current.is_none() || self.lib.current().is_none() {
                self.on_navigate();
            } else {
                self.request_decodes();
                self.redraw();
            }
        }
        if self.frame_due.is_some() {
            self.redraw();
        }
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.focused = false;
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        ev: KeyEvent,
    ) {
        self.last_serial = serial;
        self.on_key(&ev);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        m: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.mods = m;
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let s = self.scale() as f64;
        for ev in events {
            if &ev.surface != self.window.wl_surface() {
                continue;
            }
            let pos = (ev.position.0 * s, ev.position.1 * s);
            match ev.kind {
                PointerEventKind::Enter { serial } => {
                    self.pointer_serial = serial;
                    self.ui.cursor_hidden = true; // força reaplicar o cursor
                    self.on_motion(pos);
                }
                PointerEventKind::Leave { .. } => self.on_leave(),
                PointerEventKind::Motion { .. } => self.on_motion(pos),
                PointerEventKind::Press { button, serial, .. } => {
                    self.ui.pointer = pos;
                    self.on_button(button, true, serial)
                }
                PointerEventKind::Release { button, serial, .. } => self.on_button(button, false, serial),
                PointerEventKind::Axis { horizontal, vertical, source, .. } => {
                    let wheel =
                        matches!(source, Some(wl_pointer::AxisSource::Wheel | wl_pointer::AxisSource::WheelTilt))
                            || vertical.value120 != 0
                            || vertical.discrete != 0;
                    if wheel {
                        let dy = if vertical.value120 != 0 {
                            vertical.value120 as f64 / 120.0
                        } else if vertical.discrete != 0 {
                            vertical.discrete as f64
                        } else {
                            vertical.absolute / 10.0
                        };
                        if dy != 0.0 {
                            self.on_scroll(0.0, dy, true);
                        }
                    } else {
                        if horizontal.absolute != 0.0 || vertical.absolute != 0.0 {
                            self.on_scroll(horizontal.absolute * s, vertical.absolute * s, false);
                        }
                        if horizontal.stop || vertical.stop {
                            self.on_scroll_end();
                        }
                    }
                }
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

// ---------- área de transferência e arrastar-e-soltar ----------

impl DataDeviceHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataDevice,
        _: f64,
        _: f64,
        _: &wl_surface::WlSurface,
    ) {
        let Some(offer) = self.data_device.as_ref().and_then(|d| d.data().drag_offer()) else { return };
        let ok = offer.with_mime_types(|m| m.iter().any(|t| t == "text/uri-list"));
        offer.accept_mime_type(offer.serial, ok.then(|| "text/uri-list".to_string()));
        offer.set_actions(DndAction::Copy, DndAction::Copy);
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(offer) = self.data_device.as_ref().and_then(|d| d.data().drag_offer()) else { return };
        let Ok(pipe) = offer.receive("text/uri-list".to_string()) else {
            offer.finish();
            return;
        };
        let mut buf = Vec::new();
        let offer2 = offer.clone();
        let res = self.loop_handle.insert_source(pipe, move |_, f, app: &mut App| {
            let file: &mut std::fs::File = unsafe { f.get_mut() };
            let mut chunk = [0u8; 8192];
            match file.read(&mut chunk) {
                Ok(0) => {
                    offer2.finish();
                    offer2.destroy();
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let paths = text
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty() && !l.starts_with('#'))
                        .map(path_from_arg)
                        .collect();
                    app.open_paths(paths);
                    PostAction::Remove
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    PostAction::Continue
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted || e.kind() == std::io::ErrorKind::WouldBlock => {
                    PostAction::Continue
                }
                Err(_) => {
                    offer2.finish();
                    PostAction::Remove
                }
            }
        });
        if res.is_err() {
            offer.finish();
        }
    }
}

impl DataOfferHandler for App {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, offer: &mut DragOffer, _: DndAction) {
        offer.set_actions(DndAction::Copy, DndAction::Copy);
    }
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl DataSourceHandler for App {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}

    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, mime: String, pipe: WritePipe) {
        let Some(clip) = self.clip.clone() else { return };
        let fd = OwnedFd::from(pipe);
        // codificar o PNG pode levar tempo: nunca na thread da interface
        std::thread::spawn(move || {
            let mut f = std::fs::File::from(fd);
            match mime.as_str() {
                "image/png" => {
                    let bytes = clip.png.get_or_init(|| crate::edit::encode_png(&clip.pixels).unwrap_or_default());
                    write_all_blocking(&mut f, bytes);
                }
                "text/uri-list" => {
                    if let Some(p) = &clip.path {
                        write_all_blocking(&mut f, format!("{}\r\n", file_uri(p)).as_bytes());
                    }
                }
                _ => {}
            }
        });
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self.copy_source.as_ref().map(|s| s.inner() == source).unwrap_or(false) {
            self.copy_source = None;
            self.clip = None;
        }
        source.destroy();
    }
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

/// O pipe do data-device é não bloqueante: espera o leitor em vez de desistir.
fn write_all_blocking(f: &mut std::fs::File, mut buf: &[u8]) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !buf.is_empty() {
        match f.write(buf) {
            Ok(0) => return,
            Ok(n) => buf = &buf[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => {
                if std::time::Instant::now() > deadline {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => return,
        }
    }
}

fn file_uri(p: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            s.push(b as char);
        } else {
            s += &format!("%{b:02X}");
        }
    }
    s
}

// ---------- protocolos extras ----------

impl Dispatch<WpFractionalScaleV1, ()> for App {
    fn event(
        app: &mut App,
        _: &WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            if app.scale120 != Some(scale) {
                app.scale120 = Some(scale);
                app.on_resize();
            }
        }
    }
}

impl Dispatch<ZwpPointerGesturePinchV1, ()> for App {
    fn event(
        app: &mut App,
        _: &ZwpPointerGesturePinchV1,
        ev: zwp_pointer_gesture_pinch_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        match ev {
            zwp_pointer_gesture_pinch_v1::Event::Begin { .. } => app.on_pinch(0, 1.0),
            zwp_pointer_gesture_pinch_v1::Event::Update { scale, .. } => app.on_pinch(1, scale),
            zwp_pointer_gesture_pinch_v1::Event::End { .. } => app.on_pinch(2, 1.0),
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(App: ignore WpViewporter);
wayland_client::delegate_noop!(App: ignore WpViewport);
wayland_client::delegate_noop!(App: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(App: ignore ZwpPointerGesturesV1);

delegate_registry!(App);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(App);
