//! Estado do aplicativo e lógica: navegação, zoom/pan, ações, teclado e mouse.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorState, FrameCallbackData};
use smithay_client_toolkit::data_device_manager::data_device::DataDevice;
use smithay_client_toolkit::data_device_manager::data_source::CopyPasteSource;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{CursorIcon, ThemedPointer};
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::xdg::window::Window;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::Shm;
use wayland_client::protocol::{wl_keyboard::WlKeyboard, wl_seat::WlSeat};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1, zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use crate::cache::{Cache, Want};
use crate::config::{Background, Config};
use crate::decode::{Decoded, Format, Frames, Pixels};
use crate::edit::{self, EditState, Tool};
use crate::egl::Egl;
use crate::library::{Library, Mode};
use crate::orient::Orient;
use crate::portal::{self, PortalResult};
use crate::render::{Batch, ImageDraw, Renderer};
use crate::text::Text;

pub const OSD_TIMEOUT: Duration = Duration::from_millis(1500);
const ZOOM_STEP: f32 = 1.25;
const MAX_ZOOM: f32 = 40.0;

/// Elementos clicáveis da interface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Prev,
    Next,
    RotCcw,
    RotCw,
    ZoomOut,
    ZoomIn,
    ZoomLabel,
    Info,
    Edit,
    More,
    Fullscreen,
    Close,
    Menu(MenuItem),
    MapLink,
    EditTab(Tool),
    EditCancel,
    EditSave,
    Aspect(usize),
    ResizePreset(usize),
    ResizeField,
    Quality(usize),
    Slider(usize),
    AdjAuto,
    AdjReset,
    SlidePause,
    SlideExit,
    /// Área de painel: absorve cliques sem ação.
    Panel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Open,
    OpenWith,
    Copy,
    SaveAs,
    SaveRotation,
    Wallpaper,
    Slideshow,
    Sort,
    Background,
    Fullscreen,
}

pub const QUALITIES: [u8; 6] = [60, 75, 85, 90, 95, 100];

#[derive(Clone, Copy, Debug)]
pub struct View {
    /// Pixels físicos por pixel da imagem.
    pub zoom: f32,
    /// Ponto da imagem exibida (orientada) que fica no centro da área.
    pub cx: f32,
    pub cy: f32,
    /// Ajustada à janela (acompanha redimensionamentos).
    pub fit: bool,
}

struct Anim {
    from: (f32, f32, f32),
    to: (f32, f32, f32),
    start: Instant,
    dur: Duration,
}

pub struct Fade {
    pub from: Arc<Decoded>,
    pub orient: Orient,
    pub start: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CropHandle {
    Move,
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

#[derive(Clone, Copy, Debug)]
pub enum Drag {
    None,
    Pan { start: (f64, f64), c0: (f32, f32) },
    Slider(usize),
    Crop { handle: CropHandle, start: (f64, f64), crop0: [f32; 4] },
    Widget(Hit),
}

pub struct Ui {
    pub pointer: (f64, f64),
    pub pointer_in: bool,
    pub osd_until: Instant,
    pub osd_alpha: f32,
    pub hover: Option<Hit>,
    pub hits: Vec<([f32; 4], Hit)>,
    pub info: bool,
    /// Menu aberto, ancorado neste ponto (px físicos).
    pub menu: Option<(f32, f32)>,
    pub toast: Option<(String, Instant)>,
    pub drag: Drag,
    pub last_click: Option<Instant>,
    pub swipe: f64,
    pub cursor: CursorIcon,
    pub cursor_hidden: bool,
    pub shown_at: Instant,
    pub last_frame: Instant,
    pub pinch0: Option<(f32, (f64, f64))>,
    /// Rolagem do painel de informações (px lógicos) e o máximo possível.
    pub info_scroll: f32,
    /// Item do menu destacado pelo teclado.
    pub menu_sel: Option<usize>,
    pub info_max_scroll: std::cell::Cell<f32>,
}

pub struct Slideshow {
    pub next_at: Instant,
    pub paused: bool,
    pub entered_fullscreen: bool,
}

/// Ação que espera a versão em resolução original da imagem atual.
#[derive(Clone, Debug)]
pub enum Pending {
    Copy,
    Save(PathBuf),
}

pub enum TaskMsg {
    Saved(Result<PathBuf, String>),
    Rotated(PathBuf, Result<&'static str, String>),
}

/// Dados oferecidos na área de transferência.
pub struct ClipData {
    pub pixels: Pixels,
    pub png: OnceLock<Vec<u8>>,
    pub path: Option<PathBuf>,
}

pub struct App {
    pub conn: Connection,
    pub qh: QueueHandle<App>,
    pub loop_handle: LoopHandle<'static, App>,
    pub registry_state: RegistryState,
    pub seat_state: SeatState,
    pub output_state: OutputState,
    pub compositor: CompositorState,
    pub shm: Shm,
    pub window: Window,
    pub viewport: Option<WpViewport>,
    /// Mantido vivo para continuar recebendo a escala preferida.
    pub _fractional: Option<WpFractionalScaleV1>,
    pub gestures: Option<ZwpPointerGesturesV1>,
    pub pinch: Option<ZwpPointerGesturePinchV1>,
    pub ddm: Option<DataDeviceManagerState>,
    pub data_device: Option<DataDevice>,
    pub copy_source: Option<CopyPasteSource>,
    pub clip: Option<Arc<ClipData>>,
    pub seat: Option<WlSeat>,
    pub keyboard: Option<WlKeyboard>,
    pub pointer: Option<ThemedPointer>,
    pub last_serial: u32,
    pub pointer_serial: u32,
    pub portal_tx: Sender<PortalResult>,
    pub task_tx: Sender<TaskMsg>,

    pub configured: bool,
    pub logical: (u32, u32),
    pub scale120: Option<u32>,
    pub int_scale: i32,
    pub csd: bool,
    pub fullscreen: bool,
    pub tiled: bool,
    pub focused: bool,
    pub egl: Option<Egl>,
    pub egl_init: Option<std::thread::JoinHandle<Result<Egl, String>>>,
    pub renderer: Option<Renderer>,
    pub text: Text,
    pub batch: Batch,
    pub dirty: bool,
    pub frame_pending: bool,
    pub exit: bool,

    pub lib: Library,
    pub cache: Cache,
    pub cfg: Config,
    pub current: Option<Arc<Decoded>>,
    /// Versão reduzida da atual (basta na tela ajustada e sobe rápido para a GPU).
    pub preview: Option<Arc<Decoded>>,
    pub user_orient: Orient,
    pub view: View,
    anim: Option<Anim>,
    pub frame: usize,
    pub frame_due: Option<Instant>,
    pub fade: Option<Fade>,
    pub ui: Ui,
    pub mods: Modifiers,
    pub edit: Option<EditState>,
    pub quality_idx: usize,
    pub slideshow: Option<Slideshow>,
    pub pending: Option<Pending>,
    pub busy: Option<String>,
    pub trace: Option<Instant>,
    traced_first: bool,
    /// Instante da última navegação (para medir o tempo até a imagem aparecer).
    nav_at: Option<Instant>,
}

pub struct Init {
    pub conn: Connection,
    pub qh: QueueHandle<App>,
    pub loop_handle: LoopHandle<'static, App>,
    pub registry_state: RegistryState,
    pub seat_state: SeatState,
    pub output_state: OutputState,
    pub compositor: CompositorState,
    pub shm: Shm,
    pub window: Window,
    pub viewport: Option<WpViewport>,
    pub fractional: Option<WpFractionalScaleV1>,
    pub gestures: Option<ZwpPointerGesturesV1>,
    pub ddm: Option<DataDeviceManagerState>,
    pub portal_tx: Sender<PortalResult>,
    pub task_tx: Sender<TaskMsg>,
    pub lib: Library,
    pub cache: Cache,
    pub cfg: Config,
    pub trace: Option<Instant>,
    pub text: Text,
    pub egl_init: Option<std::thread::JoinHandle<Result<Egl, String>>>,
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

impl App {
    pub fn new(i: Init) -> App {
        let now = Instant::now();
        let quality_idx = QUALITIES.iter().position(|&q| q >= i.cfg.jpeg_quality).unwrap_or(3);
        let mut app = App {
            conn: i.conn,
            qh: i.qh,
            loop_handle: i.loop_handle,
            registry_state: i.registry_state,
            seat_state: i.seat_state,
            output_state: i.output_state,
            compositor: i.compositor,
            shm: i.shm,
            window: i.window,
            viewport: i.viewport,
            _fractional: i.fractional,
            gestures: i.gestures,
            pinch: None,
            ddm: i.ddm,
            data_device: None,
            copy_source: None,
            clip: None,
            seat: None,
            keyboard: None,
            pointer: None,
            last_serial: 0,
            pointer_serial: 0,
            portal_tx: i.portal_tx,
            task_tx: i.task_tx,
            configured: false,
            logical: (1100, 760),
            scale120: None,
            int_scale: 1,
            csd: false,
            fullscreen: false,
            tiled: false,
            focused: true,
            egl: None,
            egl_init: i.egl_init,
            renderer: None,
            text: i.text,
            batch: Batch::default(),
            dirty: true,
            frame_pending: false,
            exit: false,
            lib: i.lib,
            cache: i.cache,
            cfg: i.cfg,
            current: None,
            preview: None,
            user_orient: Orient::IDENTITY,
            view: View { zoom: 1.0, cx: 0.0, cy: 0.0, fit: true },
            anim: None,
            frame: 0,
            frame_due: None,
            fade: None,
            ui: Ui {
                pointer: (0.0, 0.0),
                pointer_in: false,
                osd_until: now,
                osd_alpha: 0.0,
                hover: None,
                hits: Vec::new(),
                info: false,
                menu: None,
                toast: None,
                drag: Drag::None,
                last_click: None,
                swipe: 0.0,
                cursor: CursorIcon::Default,
                cursor_hidden: false,
                shown_at: now,
                last_frame: now,
                pinch0: None,
                info_scroll: 0.0,
                menu_sel: None,
                info_max_scroll: std::cell::Cell::new(0.0),
            },
            mods: Modifiers::default(),
            edit: None,
            quality_idx,
            slideshow: None,
            pending: None,
            busy: None,
            trace: i.trace,
            traced_first: false,
            nav_at: None,
        };
        app.on_navigate();
        app
    }

    // ---------- janela e escala ----------

    pub fn scale(&self) -> f32 {
        match self.scale120 {
            Some(s) => s as f32 / 120.0,
            None => self.int_scale as f32,
        }
    }

    pub fn phys(&self) -> (u32, u32) {
        let s = self.scale();
        (((self.logical.0 as f32 * s).round() as u32).max(1), ((self.logical.1 as f32 * s).round() as u32).max(1))
    }

    pub fn redraw(&mut self) {
        self.dirty = true;
    }

    pub fn tracef(&self, what: &str) {
        if let Some(t0) = self.trace {
            eprintln!("[{:7.1} ms] {what}", t0.elapsed().as_secs_f64() * 1000.0);
        }
    }

    // ---------- navegação ----------

    pub fn current_path(&self) -> Option<PathBuf> {
        self.lib.current().map(Path::to_path_buf)
    }

    /// Chamado sempre que o item atual muda (ou a lista é refeita).
    pub fn on_navigate(&mut self) {
        self.user_orient = Orient::IDENTITY;
        self.view.fit = true;
        self.anim = None;
        self.frame = 0;
        self.frame_due = None;
        self.edit = None;
        self.pending = None;
        self.ui.shown_at = Instant::now();
        self.nav_at = Some(Instant::now());
        self.ui.info_scroll = 0.0;
        self.current = self.current_path().and_then(|p| self.cache.get(&p));
        self.preview = self.current_path().and_then(|p| self.cache.get_preview(&p));
        self.start_animation();
        self.request_decodes();
        let title =
            if self.lib.is_empty() { "imview".to_string() } else { format!("{} — imview", self.lib.current_name()) };
        self.window.set_title(title);
        self.redraw();
    }

    pub fn request_decodes(&mut self) {
        let Some(cur) = self.current_path() else { return };
        let mut wants = vec![(cur, Want::Full)];
        if self.lib.len() > 1 {
            if let Some(n) = self.lib.neighbor(1) {
                wants.push((n.to_path_buf(), Want::Preview));
            }
            if self.lib.len() > 2 {
                if let Some(p) = self.lib.neighbor(-1) {
                    wants.push((p.to_path_buf(), Want::Preview));
                }
            }
            if self.slideshow.is_some() && self.lib.len() > 3 {
                if let Some(n) = self.lib.neighbor(2) {
                    wants.push((n.to_path_buf(), Want::Preview));
                }
            }
        }
        self.cache.want(&wants);
    }

    pub fn step(&mut self, delta: isize) {
        if self.lib.step(delta) {
            self.on_navigate();
        }
    }

    pub fn go_to(&mut self, idx: usize) {
        if self.lib.go(idx) {
            self.on_navigate();
        }
    }

    pub fn open_paths(&mut self, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
        if paths.is_empty() {
            return;
        }
        self.lib.open(paths);
        self.on_navigate();
        if self.lib.mode == Mode::Selection {
            self.toast(format!("{} imagens selecionadas", self.lib.len()));
        }
    }

    pub fn on_decoded(&mut self, done: crate::cache::Done) {
        if let Some(t0) = self.trace {
            let r = match &done.result {
                Ok(d) => format!(
                    "{}x{} ({})",
                    d.frames.first().width,
                    d.frames.first().height,
                    if d.full { "original" } else { "reduzida" }
                ),
                Err(e) => format!("erro: {e}"),
            };
            eprintln!(
                "[{:7.1} ms] decodificado em {:.1} ms: {} {r}",
                t0.elapsed().as_secs_f64() * 1000.0,
                done.elapsed_ms,
                done.path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
            );
        }
        self.cache.on_done(&done);
        if Some(done.path.as_path()) == self.lib.current() {
            let before = self.current.as_ref().map(|d| Arc::as_ptr(d) as usize);
            self.current = self.cache.get(&done.path);
            self.preview = self.cache.get_preview(&done.path);
            let after = self.current.as_ref().map(|d| Arc::as_ptr(d) as usize);
            if before.is_none() {
                self.start_animation();
            }
            if before != after {
                self.redraw();
            }
            if self.cache.has_full(&done.path) {
                if let Some(p) = self.pending.take() {
                    self.run_pending(p);
                }
            }
            if done.result.is_err() && self.current.is_none() {
                self.redraw();
            }
        }
    }

    fn start_animation(&mut self) {
        if let Some(d) = &self.current {
            if let Frames::Anim(v) = &d.frames {
                self.frame = 0;
                self.frame_due = Some(Instant::now() + v[0].1);
                return;
            }
        }
        self.frame_due = None;
    }

    // ---------- geometria da imagem ----------

    pub fn orient(&self) -> Orient {
        self.current.as_ref().map(|d| d.meta.orient.then(self.user_orient)).unwrap_or_default()
    }

    /// Tamanho da imagem exibida (orientada), em pixels originais.
    pub fn disp_size(&self) -> (f32, f32) {
        match &self.current {
            Some(d) => {
                let (w, h) = self.orient().display_size(d.meta.width, d.meta.height);
                (w as f32, h as f32)
            }
            None => (1.0, 1.0),
        }
    }

    /// Altura (px lógicos) da área de edição no rodapé.
    pub fn edit_panel_height(&self) -> f32 {
        match self.edit.as_ref().map(|e| e.tool) {
            Some(Tool::Adjust) => 128.0,
            Some(Tool::Resize) => 92.0,
            Some(Tool::Crop) => 52.0,
            None => 0.0,
        }
    }

    /// Área onde a imagem é desenhada (px físicos): x, y, w, h.
    pub fn image_area(&self) -> (f32, f32, f32, f32) {
        let (w, h) = self.phys();
        let (w, h) = (w as f32, h as f32);
        if self.edit.is_some() {
            let s = self.scale();
            let m = 24.0 * s;
            let bottom = (16.0 + 46.0 + 10.0 + self.edit_panel_height() + 24.0) * s;
            (m, m, (w - 2.0 * m).max(10.0), (h - m - bottom).max(10.0))
        } else {
            (0.0, 0.0, w, h)
        }
    }

    pub fn fit_zoom(&self) -> f32 {
        let (_, _, aw, ah) = self.image_area();
        let (dw, dh) = self.disp_size();
        let z = (aw / dw).min(ah / dh);
        // imagens pequenas ficam em 100% (pixels reais), como no Loupe
        if self.edit.is_some() {
            z
        } else {
            z.min(1.0)
        }
    }

    fn min_zoom(&self) -> f32 {
        self.fit_zoom().min(1.0) * 0.999
    }

    /// (zoom, cx, cy) efetivos agora, considerando a animação.
    pub fn effective(&self) -> (f32, f32, f32) {
        let target = self.target();
        match &self.anim {
            Some(a) => {
                let t = (a.start.elapsed().as_secs_f32() / a.dur.as_secs_f32()).min(1.0);
                let k = ease(t);
                let lerp = |x: f32, y: f32| x + (y - x) * k;
                // zoom interpolado em escala logarítmica
                let z = (a.from.0.ln() + (a.to.0.ln() - a.from.0.ln()) * k).exp();
                (z, lerp(a.from.1, a.to.1), lerp(a.from.2, a.to.2))
            }
            None => target,
        }
    }

    fn target(&self) -> (f32, f32, f32) {
        if self.view.fit {
            let (dw, dh) = self.disp_size();
            (self.fit_zoom(), dw / 2.0, dh / 2.0)
        } else {
            (self.view.zoom, self.view.cx, self.view.cy)
        }
    }

    /// Posição na tela do canto (0,0) da imagem exibida.
    pub fn origin(&self, zoom: f32, cx: f32, cy: f32) -> (f32, f32) {
        let (ax, ay, aw, ah) = self.image_area();
        let ox = ax + aw / 2.0 - cx * zoom;
        let oy = ay + ah / 2.0 - cy * zoom;
        // em 100% ou mais, alinhado ao pixel para ficar nítido
        if zoom >= 1.0 {
            (ox.round(), oy.round())
        } else {
            (ox, oy)
        }
    }

    fn clamp_center(&self, zoom: f32, cx: f32, cy: f32) -> (f32, f32) {
        let (_, _, aw, ah) = self.image_area();
        let (dw, dh) = self.disp_size();
        let fix = |c: f32, d: f32, a: f32| {
            if d * zoom <= a {
                d / 2.0
            } else {
                let half = a / 2.0 / zoom;
                c.clamp(half, d - half)
            }
        };
        (fix(cx, dw, aw), fix(cy, dh, ah))
    }

    pub fn pannable(&self) -> bool {
        let (z, _, _) = self.target();
        let (_, _, aw, ah) = self.image_area();
        let (dw, dh) = self.disp_size();
        dw * z > aw + 0.5 || dh * z > ah + 0.5
    }

    fn set_view(&mut self, zoom: f32, cx: f32, cy: f32, animate: bool) {
        let from = self.effective();
        let fit = self.fit_zoom();
        let zoom = zoom.clamp(self.min_zoom(), MAX_ZOOM);
        if zoom <= fit * 1.0001 && fit <= 1.0 {
            self.view = View { zoom: fit, cx: 0.0, cy: 0.0, fit: true };
        } else {
            let (cx, cy) = self.clamp_center(zoom, cx, cy);
            self.view = View { zoom, cx, cy, fit: false };
        }
        self.anim =
            animate.then(|| Anim { from, to: self.target(), start: Instant::now(), dur: Duration::from_millis(180) });
        self.redraw();
    }

    /// Zoom mantendo fixo o ponto da imagem sob `p` (px físicos).
    pub fn zoom_at(&mut self, p: (f64, f64), zoom: f32, animate: bool) {
        if self.current.is_none() {
            return;
        }
        let (z0, cx0, cy0) = self.effective();
        let (ax, ay, aw, ah) = self.image_area();
        let (mx, my) = (ax + aw / 2.0, ay + ah / 2.0);
        let (px, py) = (p.0 as f32, p.1 as f32);
        let (ix, iy) = (cx0 + (px - mx) / z0, cy0 + (py - my) / z0);
        let z1 = zoom.clamp(self.min_zoom(), MAX_ZOOM);
        self.set_view(z1, ix - (px - mx) / z1, iy - (py - my) / z1, animate);
    }

    fn area_center(&self) -> (f64, f64) {
        let (ax, ay, aw, ah) = self.image_area();
        ((ax + aw / 2.0) as f64, (ay + ah / 2.0) as f64)
    }

    pub fn zoom_step(&mut self, inc: bool) {
        let (z, _, _) = self.target();
        let nz = if inc { z * ZOOM_STEP } else { z / ZOOM_STEP };
        let c = self.area_center();
        self.zoom_at(c, nz, true);
    }

    pub fn zoom_fit(&mut self) {
        let (z, cx, cy) = self.effective();
        self.view.fit = true;
        self.anim =
            Some(Anim { from: (z, cx, cy), to: self.target(), start: Instant::now(), dur: Duration::from_millis(180) });
        self.redraw();
    }

    pub fn zoom_100(&mut self) {
        let c = self.area_center();
        self.zoom_at(c, 1.0, true);
    }

    pub fn zoom_toggle(&mut self) {
        if self.view.fit && self.fit_zoom() < 0.999 {
            self.zoom_100();
        } else {
            self.zoom_fit();
        }
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        let (z, cx, cy) = self.target();
        if !self.pannable() {
            return;
        }
        let (cx, cy) = self.clamp_center(z, cx - dx / z, cy - dy / z);
        self.view = View { zoom: z, cx, cy, fit: false };
        self.anim = None;
        self.redraw();
    }

    pub fn on_resize(&mut self) {
        if !self.view.fit {
            let (cx, cy) = self.clamp_center(self.view.zoom, self.view.cx, self.view.cy);
            self.view.cx = cx;
            self.view.cy = cy;
        }
        let (w, h) = self.phys();
        self.cache.fit = (w, h);
        self.redraw();
    }

    // ---------- transformações ----------

    pub fn rotate(&mut self, cw: bool) {
        if self.current.is_none() {
            return;
        }
        self.user_orient = self.user_orient.rotated(cw);
        self.after_orient_change();
    }

    pub fn flip(&mut self, horizontal: bool) {
        if self.current.is_none() {
            return;
        }
        self.user_orient = if horizontal { self.user_orient.flipped_h() } else { self.user_orient.flipped_v() };
        self.after_orient_change();
    }

    fn after_orient_change(&mut self) {
        self.view.fit = true;
        self.anim = None;
        if let Some(e) = &mut self.edit {
            let (dw, dh) = {
                let d = self.current.as_ref().unwrap();
                d.meta.orient.then(self.user_orient).display_size(d.meta.width, d.meta.height)
            };
            let quality = e.adjust;
            let tool = e.tool;
            *e = EditState::new(dw, dh);
            e.adjust = quality;
            e.tool = tool;
        }
        self.redraw();
    }

    // ---------- interface ----------

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.ui.toast = Some((msg.into(), Instant::now() + Duration::from_millis(2600)));
        self.redraw();
    }

    pub fn poke_osd(&mut self) {
        self.ui.osd_until = Instant::now() + OSD_TIMEOUT;
        self.redraw();
    }

    pub fn osd_wanted(&self) -> bool {
        let now = Instant::now();
        if std::env::var_os("IMVIEW_DEBUG_OSD").is_some() {
            return true;
        }
        if self.edit.is_some() || self.ui.menu.is_some() {
            return true;
        }
        if self.current.is_none() {
            return true;
        }
        if matches!(self.ui.drag, Drag::Widget(_) | Drag::Slider(_)) {
            return true;
        }
        if self.ui.pointer_in && self.ui.hover.is_some_and(|h| h != Hit::Panel) {
            return true;
        }
        self.ui.pointer_in && now < self.ui.osd_until
    }

    pub fn set_cursor(&mut self, icon: CursorIcon) {
        let hide =
            self.fullscreen && !self.osd_wanted() && self.ui.osd_alpha < 0.01 && matches!(self.ui.drag, Drag::None);
        if let Some(p) = &self.pointer {
            if hide {
                if !self.ui.cursor_hidden {
                    let _ = p.hide_cursor();
                    self.ui.cursor_hidden = true;
                }
                return;
            }
            if icon != self.ui.cursor || self.ui.cursor_hidden {
                let _ = p.set_cursor(&self.conn, icon);
                self.ui.cursor = icon;
                self.ui.cursor_hidden = false;
            }
        }
    }

    pub fn hit_at(&self, p: (f64, f64)) -> Option<Hit> {
        let (x, y) = (p.0 as f32, p.1 as f32);
        self.ui
            .hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3])
            .map(|(_, h)| *h)
    }

    /// Próximo instante em que algo precisa acontecer sem entrada do usuário.
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut d: Option<Instant> = None;
        let mut add = |t: Instant| d = Some(d.map_or(t, |x| x.min(t)));
        if self.ui.pointer_in && self.ui.osd_alpha > 0.0 {
            add(self.ui.osd_until);
        }
        if let Some((_, t)) = &self.ui.toast {
            add(*t);
        }
        if let Some(t) = self.frame_due {
            add(t);
        }
        if let Some(s) = &self.slideshow {
            if !s.paused {
                add(s.next_at);
            }
        }
        if self.current.is_none() {
            add(self.ui.shown_at + Duration::from_millis(250));
        }
        d
    }

    /// Timers: animação de GIF, slideshow, OSD e avisos.
    pub fn tick(&mut self) {
        let now = Instant::now();
        if let Some(due) = self.frame_due {
            if now >= due {
                if let Some(Frames::Anim(v)) = self.current.as_ref().map(|d| &d.frames) {
                    let n = v.len();
                    self.frame = (self.frame + 1) % n;
                    let delay = v[self.frame].1;
                    // não acumula atraso se o app ficou parado
                    let next = due + delay;
                    self.frame_due = Some(if next < now { now + delay } else { next });
                    self.redraw();
                }
            }
        }
        if let Some((_, t)) = &self.ui.toast {
            if now >= *t {
                self.ui.toast = None;
                self.redraw();
            }
        }
        if self.ui.pointer_in && now >= self.ui.osd_until && self.ui.osd_alpha > 0.0 {
            self.redraw();
        }
        if self.current.is_none() && now >= self.ui.shown_at + Duration::from_millis(250) {
            self.redraw();
        }
        let advance = self.slideshow.as_ref().map(|s| !s.paused && now >= s.next_at).unwrap_or(false);
        if advance {
            let interval = Duration::from_secs_f32(self.cfg.slideshow_interval);
            let ready = self.lib.neighbor(1).map(|p| p.to_path_buf()).and_then(|p| self.cache.get(&p)).is_some();
            if ready || now >= self.slideshow.as_ref().unwrap().next_at + Duration::from_secs(3) {
                if let Some(d) = self.current.clone() {
                    self.fade = Some(Fade { from: d, orient: self.orient(), start: now });
                }
                self.step(1);
                if let Some(s) = &mut self.slideshow {
                    s.next_at = now + interval;
                }
            } else if let Some(s) = &mut self.slideshow {
                s.next_at = now + Duration::from_millis(100);
            }
        }
    }

    /// Avança animações; retorna true se ainda há algo animando.
    pub fn animate(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.ui.last_frame).as_secs_f32().min(0.1);
        self.ui.last_frame = now;
        let mut active = false;
        if let Some(a) = &self.anim {
            if a.start.elapsed() >= a.dur {
                self.anim = None;
            } else {
                active = true;
            }
        }
        let target = if self.osd_wanted() && self.slideshow.as_ref().map(|_| self.ui.pointer_in).unwrap_or(true) {
            1.0
        } else {
            0.0
        };
        if (self.ui.osd_alpha - target).abs() > 0.001 {
            let step = dt / 0.16;
            self.ui.osd_alpha = if target > self.ui.osd_alpha {
                (self.ui.osd_alpha + step).min(1.0)
            } else {
                (self.ui.osd_alpha - step).max(0.0)
            };
            active = true;
        }
        if let Some(f) = &self.fade {
            if f.start.elapsed() >= Duration::from_millis(400) {
                self.fade = None;
            } else {
                active = true;
            }
        }
        if !active {
            self.set_cursor(self.ui.cursor);
        }
        active
    }

    // ---------- desenho ----------

    pub fn draw(&mut self) {
        if !self.configured {
            return;
        }
        let (pw, ph) = self.phys();
        let surface = self.window.wl_surface().clone();
        if self.egl.is_none() {
            match self.egl_init.take().map(|h| h.join()) {
                Some(Ok(Ok(e))) => self.egl = Some(e),
                Some(Ok(Err(e))) => {
                    eprintln!("imview: {e}");
                    self.exit = true;
                    return;
                }
                _ => {
                    self.exit = true;
                    return;
                }
            }
            self.tracef("EGL pronto");
        }
        let Some(egl) = self.egl.as_mut() else { return };
        match egl.attach(&surface, pw as i32, ph as i32) {
            Ok(true) => match Renderer::new(egl.gl()) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    eprintln!("imview: falha no OpenGL ES: {e}");
                    self.exit = true;
                    return;
                }
            },
            Ok(false) => {}
            Err(e) => {
                eprintln!("imview: {e}");
                self.exit = true;
                return;
            }
        }
        match &self.viewport {
            Some(vp) => vp.set_destination(self.logical.0 as i32, self.logical.1 as i32),
            None => surface.set_buffer_scale(self.int_scale),
        }
        let animating = self.animate();

        let bg = self.bg_color();
        let mut renderer = self.renderer.take().expect("renderer");
        renderer.begin(pw, ph, bg);
        let checker = 8.0 * self.scale();
        let bg_mode = if self.cfg.background == Background::Checker { 1 } else { 0 };

        let mut upload_full: Option<Arc<Decoded>> = None;
        if let Some(best) = self.current.clone() {
            let (z, cx, cy) = self.effective();
            let origin = self.origin(z, cx, cy);
            // a reduzida basta enquanto tiver pixels suficientes para o zoom atual
            let mut d = best.clone();
            if best.full {
                if let Some(p) = self.preview.clone().filter(|p| !p.full) {
                    let density = p.frames.first().width as f32 / p.meta.width as f32;
                    let complete = renderer.is_complete(&best);
                    if !complete {
                        upload_full = Some(best.clone());
                    }
                    if z <= density * 1.001 || !complete {
                        d = p;
                    }
                }
            }
            let fade_t = self.fade.as_ref().map(|f| (f.start.elapsed().as_secs_f32() / 0.4).min(1.0));
            let draw = ImageDraw {
                decoded: &d,
                frame: self.frame,
                orient: self.orient(),
                origin,
                zoom: z,
                opacity: 1.0,
                adjust: self.edit.as_ref().and_then(|e| e.adjust_uniform()),
                clip: None,
            };
            renderer.draw_image(&draw, bg_mode, bg, checker, false);
            if let (Some(f), Some(t)) = (&self.fade, fade_t) {
                // a imagem anterior some por cima da nova
                let (w, h) = f.orient.display_size(f.from.meta.width, f.from.meta.height);
                let (aw, ah) = (pw as f32, ph as f32);
                let fz = (aw / w as f32).min(ah / h as f32).min(1.0);
                let o = ((aw - w as f32 * fz) / 2.0, (ah - h as f32 * fz) / 2.0);
                let prev = ImageDraw {
                    decoded: &f.from,
                    frame: 0,
                    orient: f.orient,
                    origin: o,
                    zoom: fz,
                    opacity: 1.0 - ease(t),
                    adjust: None,
                    clip: None,
                };
                renderer.draw_image(&prev, bg_mode, bg, checker, false);
            }
            if let (Some(_), Some(t)) = (self.trace, self.nav_at) {
                if self.traced_first {
                    self.tracef(&format!(
                        "{} na tela {:.1} ms após navegar",
                        self.lib.current_name(),
                        t.elapsed().as_secs_f64() * 1000.0
                    ));
                }
                self.nav_at = None;
            }
            if self.trace.is_some() && !self.traced_first {
                self.traced_first = true;
                self.tracef(&format!(
                    "primeira imagem na tela ({}x{} na GPU)",
                    d.frames.first().width,
                    d.frames.first().height
                ));
            }
        }

        self.batch.clear();
        self.ui.hits.clear();
        crate::ui::build(self, &renderer);
        renderer.draw_ui(&self.batch);

        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        self.egl.as_ref().unwrap().swap();
        self.frame_pending = true;
        self.dirty = animating;

        // com a tela já entregue, sobe aos poucos a original (zoom instantâneo depois)
        if let Some(full) = upload_full {
            let done = renderer.upload_step(&full, Duration::from_millis(6));
            if done {
                self.tracef("original na GPU");
            }
            self.dirty = true;
        }
        // e as vizinhas: navegar vira só trocar textura
        if !animating && !self.dirty {
            for delta in [1isize, -1] {
                let Some(p) = self.lib.neighbor(delta).map(Path::to_path_buf) else { continue };
                if self.lib.len() < 2 {
                    break;
                }
                if let Some(nd) = self.cache.get(&p) {
                    if !renderer.has_texture(&nd) {
                        renderer.ensure(&nd, 0);
                        break;
                    }
                }
            }
        }
        self.renderer = Some(renderer);
    }

    pub fn bg_color(&self) -> [f32; 3] {
        match self.cfg.background {
            Background::Dark | Background::Checker => [0.075, 0.075, 0.08],
            Background::Light => [0.94, 0.94, 0.95],
        }
    }

    // ---------- ações ----------

    pub fn toggle_fullscreen(&mut self) {
        if self.fullscreen {
            self.window.unset_fullscreen();
        } else {
            self.window.set_fullscreen(None);
        }
    }

    pub fn toggle_info(&mut self) {
        self.ui.info = !self.ui.info;
        self.redraw();
    }

    pub fn cycle_background(&mut self) {
        self.cfg.background = self.cfg.background.next();
        self.cfg.save();
        self.toast(format!("Fundo: {}", self.cfg.background.label()));
    }

    pub fn cycle_sort(&mut self) {
        let s = self.lib.sort.next();
        self.lib.set_sort(s);
        self.cfg.sort = s;
        self.cfg.save();
        self.request_decodes();
        self.toast(format!("Ordenar por {}", s.label()));
    }

    pub fn start_edit(&mut self) {
        if self.edit.is_some() {
            self.edit = None;
            self.view.fit = true;
            self.redraw();
            return;
        }
        let Some(d) = &self.current else { return };
        let (dw, dh) = self.orient().display_size(d.meta.width, d.meta.height);
        self.edit = Some(EditState::new(dw, dh));
        self.ui.menu = None;
        self.slideshow = None;
        self.view.fit = true;
        self.anim = None;
        self.redraw();
    }

    pub fn toggle_slideshow(&mut self) {
        if let Some(s) = self.slideshow.take() {
            if s.entered_fullscreen && self.fullscreen {
                self.window.unset_fullscreen();
            }
            self.toast("Slideshow encerrado");
        } else {
            if self.lib.len() < 2 {
                self.toast("Só há uma imagem");
                return;
            }
            self.edit = None;
            self.ui.menu = None;
            self.ui.info = false;
            let entered = !self.fullscreen;
            if entered {
                self.window.set_fullscreen(None);
            }
            self.slideshow = Some(Slideshow {
                next_at: Instant::now() + Duration::from_secs_f32(self.cfg.slideshow_interval),
                paused: false,
                entered_fullscreen: entered,
            });
            self.view.fit = true;
            self.request_decodes();
            self.toast(format!(
                "Slideshow: {} s por imagem  ·  [ ] muda  ·  espaço pausa",
                self.cfg.slideshow_interval
            ));
        }
        self.redraw();
    }

    pub fn slideshow_interval(&mut self, delta: f32) {
        let v = (self.cfg.slideshow_interval + delta).clamp(1.0, 60.0);
        self.cfg.slideshow_interval = v;
        self.cfg.save();
        if let Some(s) = &mut self.slideshow {
            s.next_at = Instant::now() + Duration::from_secs_f32(v);
        }
        self.toast(format!("{v} s por imagem"));
    }

    pub fn open_dialog(&mut self) {
        let folder = self.current_path().and_then(|p| p.parent().map(Path::to_path_buf));
        portal::open_files(self.portal_tx.clone(), folder);
    }

    pub fn open_with(&mut self) {
        if let Some(p) = self.current_path() {
            portal::open_with(self.portal_tx.clone(), p);
        }
    }

    pub fn set_wallpaper(&mut self) {
        if let Some(p) = self.current_path() {
            self.busy = Some("Definindo papel de parede…".into());
            portal::set_wallpaper(self.portal_tx.clone(), p, self.cfg.wallpaper_cmd.clone());
            self.redraw();
        }
    }

    pub fn save_dialog(&mut self) {
        let Some(p) = self.current_path() else { return };
        if self.current.is_none() {
            return;
        }
        // testes automatizados: salva direto, sem o seletor de arquivos do portal
        if let Some(target) = std::env::var_os("IMVIEW_SAVE_TO") {
            return self.on_save_target(PathBuf::from(target));
        }
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "imagem".into());
        let ext = match self.current.as_ref().map(|d| d.meta.format) {
            Some(Format::Png | Format::Gif | Format::Bmp | Format::Tiff | Format::Svg | Format::WebP)
                if self.current.as_ref().map(|d| d.meta.has_alpha).unwrap_or(false) =>
            {
                "png"
            }
            _ => "jpg",
        };
        let changed = self.edit.is_some() || !self.user_orient.is_identity();
        let name = if changed { format!("{stem}-editada.{ext}") } else { format!("{stem}.{ext}") };
        portal::save_file(self.portal_tx.clone(), p.parent().map(Path::to_path_buf), name);
    }

    pub fn copy(&mut self) {
        if self.current.is_none() {
            return;
        }
        self.ensure_full_then(Pending::Copy);
    }

    fn ensure_full_then(&mut self, p: Pending) {
        let Some(path) = self.current_path() else { return };
        if self.cache.has_full(&path) {
            self.run_pending(p);
        } else {
            self.busy = Some("Carregando resolução original…".into());
            self.pending = Some(p);
            self.request_decodes();
            self.redraw();
        }
    }

    fn run_pending(&mut self, p: Pending) {
        self.busy = None;
        match p {
            Pending::Copy => self.do_copy(),
            Pending::Save(path) => self.do_save(path),
        }
        self.redraw();
    }

    fn export_current(&mut self, with_edit: bool) -> Result<Pixels, String> {
        let d = self.current.clone().ok_or("sem imagem")?;
        let orient = self.orient();
        let (dw, dh) = orient.display_size(d.meta.width, d.meta.height);
        let (crop, adjust) = match (&self.edit, with_edit) {
            (Some(e), true) => (e.crop_px(), e.adjust_uniform()),
            _ => ([0, 0, dw, dh], None),
        };
        let r = self.renderer.as_mut().ok_or("GPU indisponível")?;
        r.export(&d, orient, crop, adjust)
    }

    fn do_copy(&mut self) {
        let px = match self.export_current(false) {
            Ok(px) => px,
            Err(e) => return self.toast(format!("Não foi possível copiar: {e}")),
        };
        let Some(ddm) = &self.ddm else { return self.toast("Área de transferência indisponível") };
        let Some(dev) = &self.data_device else { return self.toast("Área de transferência indisponível") };
        let src = ddm.create_copy_paste_source(&self.qh, ["image/png", "text/uri-list"]);
        src.set_selection(dev, self.last_serial);
        self.copy_source = Some(src);
        self.clip = Some(Arc::new(ClipData { pixels: px, png: OnceLock::new(), path: self.current_path() }));
        self.toast("Imagem copiada");
    }

    pub fn on_save_target(&mut self, path: PathBuf) {
        self.ensure_full_then(Pending::Save(path));
    }

    fn do_save(&mut self, path: PathBuf) {
        let px = match self.export_current(true) {
            Ok(px) => px,
            Err(e) => return self.toast(format!("Não foi possível salvar: {e}")),
        };
        let (ow, oh) = self.edit.as_ref().map(|e| e.output_size()).unwrap_or((px.width, px.height));
        let quality = QUALITIES[self.quality_idx];
        if self.cfg.jpeg_quality != quality {
            self.cfg.jpeg_quality = quality;
            self.cfg.save();
        }
        let src = self.current_path();
        let tx = self.task_tx.clone();
        self.busy = Some("Salvando…".into());
        std::thread::spawn(move || {
            let res = (|| -> Result<PathBuf, String> {
                let px = edit::resize(px, ow, oh)?;
                let exif = src.as_ref().and_then(|s| std::fs::read(s).ok());
                edit::encode_and_write(&px, &path, quality, exif.as_deref())?;
                Ok(path)
            })();
            let _ = tx.send(TaskMsg::Saved(res));
        });
    }

    pub fn save_rotation(&mut self) {
        let Some(d) = &self.current else { return };
        let Some(path) = self.current_path() else { return };
        if d.meta.format != Format::Jpeg {
            return self.toast("Rotação sem perda só existe para JPEG");
        }
        if self.user_orient.is_identity() {
            return self.toast("Gire a imagem antes (R / Shift+R)");
        }
        let meta = d.meta.clone();
        let user = self.user_orient;
        let tx = self.task_tx.clone();
        self.busy = Some("Gravando rotação…".into());
        std::thread::spawn(move || {
            let r = edit::save_jpeg_rotation(&path, &meta, user);
            let _ = tx.send(TaskMsg::Rotated(path, r));
        });
        self.redraw();
    }

    pub fn on_task(&mut self, msg: TaskMsg) {
        self.busy = None;
        match msg {
            TaskMsg::Saved(Ok(path)) => {
                self.toast(format!("Salvo: {}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
                self.edit = None;
                self.view.fit = true;
                if Some(path.as_path()) == self.lib.current() {
                    self.cache.invalidate(&path);
                    self.lib.touch_current();
                    self.on_navigate();
                } else if self.lib.refresh_if_changed() {
                    self.request_decodes();
                }
            }
            TaskMsg::Saved(Err(e)) => self.toast(format!("Erro ao salvar: {e}")),
            TaskMsg::Rotated(path, Ok(how)) => {
                self.cache.invalidate(&path);
                self.lib.touch_current();
                if Some(path.as_path()) == self.lib.current() {
                    self.on_navigate();
                }
                self.toast(format!("Rotação gravada sem perda ({how})"));
            }
            TaskMsg::Rotated(_, Err(e)) => self.toast(format!("Não foi possível gravar a rotação: {e}")),
        }
        self.redraw();
    }

    pub fn on_portal(&mut self, r: PortalResult) {
        match r {
            PortalResult::Opened(paths) => self.open_paths(paths),
            PortalResult::SaveTo(p) => self.on_save_target(p),
            PortalResult::OpenedWith | PortalResult::Cancelled => {
                self.busy = None;
            }
            PortalResult::Wallpaper(Ok(how)) => {
                self.busy = None;
                self.toast(format!("Papel de parede definido ({how})"));
            }
            PortalResult::Wallpaper(Err(e)) => {
                self.busy = None;
                self.toast(format!("Papel de parede: {e}"));
            }
            PortalResult::Error(e) => {
                self.busy = None;
                self.toast(format!("Portal indisponível: {e}"));
            }
        }
        self.redraw();
    }

    pub fn menu_action(&mut self, m: MenuItem) {
        self.ui.menu = None;
        match m {
            MenuItem::Open => self.open_dialog(),
            MenuItem::OpenWith => self.open_with(),
            MenuItem::Copy => self.copy(),
            MenuItem::SaveAs => self.save_dialog(),
            MenuItem::SaveRotation => self.save_rotation(),
            MenuItem::Wallpaper => self.set_wallpaper(),
            MenuItem::Slideshow => self.toggle_slideshow(),
            MenuItem::Sort => self.cycle_sort(),
            MenuItem::Background => self.cycle_background(),
            MenuItem::Fullscreen => self.toggle_fullscreen(),
        }
        self.redraw();
    }

    pub fn activate(&mut self, hit: Hit) {
        match hit {
            Hit::Prev => self.step(-1),
            Hit::Next => self.step(1),
            Hit::RotCcw => self.rotate(false),
            Hit::RotCw => self.rotate(true),
            Hit::ZoomOut => self.zoom_step(false),
            Hit::ZoomIn => self.zoom_step(true),
            Hit::ZoomLabel => self.zoom_toggle(),
            Hit::Info => self.toggle_info(),
            Hit::Edit => self.start_edit(),
            Hit::More => {
                self.ui.menu = if self.ui.menu.is_some() { None } else { Some((-1.0, -1.0)) };
            }
            Hit::Fullscreen => self.toggle_fullscreen(),
            Hit::Close => self.exit = true,
            Hit::Menu(m) => self.menu_action(m),
            Hit::MapLink => {
                if let Some((lat, lon)) = self.current.as_ref().and_then(|d| d.meta.gps) {
                    let url =
                        format!("https://www.openstreetmap.org/?mlat={lat:.6}&mlon={lon:.6}#map=15/{lat:.6}/{lon:.6}");
                    let _ = std::process::Command::new("xdg-open")
                        .arg(url)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                }
            }
            Hit::EditTab(t) => {
                if let Some(e) = &mut self.edit {
                    e.tool = t;
                    e.field = None;
                }
                self.view.fit = true;
            }
            Hit::EditCancel => {
                self.edit = None;
                self.view.fit = true;
            }
            Hit::EditSave => self.save_dialog(),
            Hit::Aspect(i) => {
                let (dw, dh) = self.disp_size();
                if let Some(e) = &mut self.edit {
                    e.aspect = i;
                    if i == 0 {
                        return self.redraw();
                    }
                    e.crop = [0.0, 0.0, dw, dh];
                    e.apply_aspect(dw, dh);
                }
            }
            Hit::ResizePreset(i) => {
                if let Some(e) = &mut self.edit {
                    let pct = edit::RESIZE_PRESETS[i];
                    e.long_edge = (e.crop_long() as f32 * pct as f32 / 100.0).round().max(1.0) as u32;
                    e.field = None;
                }
            }
            Hit::ResizeField => {
                if let Some(e) = &mut self.edit {
                    e.field = Some(String::new());
                }
            }
            Hit::Quality(i) => self.quality_idx = i,
            Hit::AdjAuto => {
                if let Some(d) = self.current.clone() {
                    if let Some(e) = &mut self.edit {
                        e.auto(&d.histogram);
                    }
                }
            }
            Hit::AdjReset => {
                if let Some(e) = &mut self.edit {
                    e.adjust = [0.0; 6];
                }
            }
            Hit::SlidePause => {
                if let Some(s) = &mut self.slideshow {
                    s.paused = !s.paused;
                    s.next_at = Instant::now() + Duration::from_secs_f32(self.cfg.slideshow_interval);
                }
            }
            Hit::SlideExit => self.toggle_slideshow(),
            Hit::Slider(_) | Hit::Panel => {}
        }
        self.redraw();
    }

    // ---------- teclado ----------

    pub fn on_key(&mut self, ev: &KeyEvent) {
        let k = ev.keysym;
        let ctrl = self.mods.ctrl;
        let shift = self.mods.shift;
        self.redraw();

        // campo numérico do redimensionamento
        if let Some(e) = &mut self.edit {
            if let Some(field) = &mut e.field {
                match k {
                    Keysym::BackSpace => {
                        field.pop();
                    }
                    Keysym::Return | Keysym::KP_Enter => {
                        if let Ok(v) = field.parse::<u32>() {
                            e.long_edge = v.clamp(1, e.crop_long());
                        }
                        e.field = None;
                    }
                    Keysym::Escape => e.field = None,
                    _ => {
                        if let Some(c) = ev.utf8.as_deref().and_then(|s| s.chars().next()) {
                            if c.is_ascii_digit() && field.len() < 6 {
                                field.push(c);
                            }
                        }
                    }
                }
                return;
            }
        }

        if self.ui.menu.is_some() && !ctrl {
            let items = crate::ui::menu_items(self);
            let n = items.len();
            let enabled = |i: usize| items[i].3;
            let mut sel = self.ui.menu_sel;
            match k {
                Keysym::Down | Keysym::Up => {
                    let dir = if k == Keysym::Down { 1 } else { n - 1 };
                    let mut i = sel.map(|i| (i + dir) % n).unwrap_or(if k == Keysym::Down { 0 } else { n - 1 });
                    for _ in 0..n {
                        if enabled(i) {
                            break;
                        }
                        i = (i + dir) % n;
                    }
                    sel = Some(i);
                    self.ui.menu_sel = sel;
                    return;
                }
                Keysym::Return | Keysym::KP_Enter | Keysym::space => {
                    if let Some(i) = sel.filter(|&i| enabled(i)) {
                        let item = items[i].0;
                        self.ui.menu_sel = None;
                        self.menu_action(item);
                    }
                    return;
                }
                Keysym::Escape | Keysym::m | Keysym::M | Keysym::Menu => {
                    self.ui.menu = None;
                    self.ui.menu_sel = None;
                    return;
                }
                _ => {}
            }
        }

        if ctrl {
            match k {
                Keysym::c | Keysym::C => self.copy(),
                Keysym::o if !shift => self.open_dialog(),
                Keysym::O | Keysym::o => self.open_with(),
                Keysym::s | Keysym::S => self.save_dialog(),
                Keysym::w | Keysym::W | Keysym::q | Keysym::Q => self.exit = true,
                Keysym::_0 | Keysym::KP_0 => self.zoom_fit(),
                Keysym::plus | Keysym::equal | Keysym::KP_Add => self.zoom_step(true),
                Keysym::minus | Keysym::KP_Subtract => self.zoom_step(false),
                _ => {}
            }
            return;
        }
        if self.mods.logo && matches!(k, Keysym::q | Keysym::Q) {
            self.exit = true;
            return;
        }

        match k {
            Keysym::Escape => {
                if self.ui.menu.is_some() {
                    self.ui.menu = None;
                } else if self.edit.is_some() {
                    self.edit = None;
                    self.view.fit = true;
                } else if self.slideshow.is_some() {
                    self.toggle_slideshow();
                } else if self.fullscreen {
                    self.window.unset_fullscreen();
                } else if self.ui.info {
                    self.ui.info = false;
                } else {
                    self.exit = true;
                }
            }
            Keysym::Return | Keysym::KP_Enter if self.edit.is_some() => self.save_dialog(),
            Keysym::Tab | Keysym::ISO_Left_Tab if self.edit.is_some() => {
                if let Some(e) = &mut self.edit {
                    let order = [Tool::Crop, Tool::Resize, Tool::Adjust];
                    let i = order.iter().position(|t| *t == e.tool).unwrap_or(0);
                    e.tool = order[(i + if shift { 2 } else { 1 }) % 3];
                    e.field = None;
                }
                self.view.fit = true;
            }
            Keysym::Left | Keysym::Page_Up | Keysym::BackSpace => self.nav_key(-1),
            Keysym::Right | Keysym::Page_Down => self.nav_key(1),
            Keysym::space => {
                if let Some(s) = &mut self.slideshow {
                    s.paused = !s.paused;
                    s.next_at = Instant::now() + Duration::from_secs_f32(self.cfg.slideshow_interval);
                    let msg = if s.paused { "Pausado" } else { "Continuando" };
                    self.toast(msg);
                } else {
                    self.nav_key(1);
                }
            }
            Keysym::Home => self.go_to(0),
            Keysym::End => self.go_to(self.lib.len().saturating_sub(1)),
            Keysym::Up if self.pannable() => self.pan_by(0.0, 80.0 * self.scale()),
            Keysym::Down if self.pannable() => self.pan_by(0.0, -80.0 * self.scale()),
            Keysym::q | Keysym::Q => self.exit = true,
            Keysym::f | Keysym::F | Keysym::F11 => self.toggle_fullscreen(),
            Keysym::_0 | Keysym::KP_0 => self.zoom_fit(),
            Keysym::_1 | Keysym::KP_1 => self.zoom_100(),
            Keysym::_2 | Keysym::KP_2 => {
                let c = self.area_center();
                self.zoom_at(c, 2.0, true);
            }
            Keysym::plus | Keysym::equal | Keysym::KP_Add => self.zoom_step(true),
            Keysym::minus | Keysym::KP_Subtract => self.zoom_step(false),
            Keysym::r => self.rotate(true),
            Keysym::R => self.rotate(false),
            Keysym::h | Keysym::H => self.flip(true),
            Keysym::v | Keysym::V => self.flip(false),
            Keysym::i | Keysym::I => self.toggle_info(),
            Keysym::e | Keysym::E => self.start_edit(),
            Keysym::s | Keysym::S => self.toggle_slideshow(),
            Keysym::b | Keysym::B => self.cycle_background(),
            Keysym::o | Keysym::O => self.cycle_sort(),
            Keysym::m | Keysym::M | Keysym::Menu => {
                self.ui.menu = if self.ui.menu.is_some() { None } else { Some((-1.0, -1.0)) };
            }
            Keysym::bracketleft => self.slideshow_interval(-1.0),
            Keysym::bracketright => self.slideshow_interval(1.0),
            _ => {}
        }
    }

    fn nav_key(&mut self, delta: isize) {
        if let Some(s) = &mut self.slideshow {
            s.next_at = Instant::now() + Duration::from_secs_f32(self.cfg.slideshow_interval);
        }
        self.step(delta);
    }

    // ---------- mouse ----------

    pub fn on_motion(&mut self, p: (f64, f64)) {
        let moved = (p.0 - self.ui.pointer.0).abs() + (p.1 - self.ui.pointer.1).abs() > 0.5;
        self.ui.pointer = p;
        self.ui.pointer_in = true;
        if moved {
            self.poke_osd();
        }
        match self.ui.drag {
            Drag::Pan { start, c0 } => {
                let (z, _, _) = self.target();
                let (cx, cy) =
                    self.clamp_center(z, c0.0 - (p.0 - start.0) as f32 / z, c0.1 - (p.1 - start.1) as f32 / z);
                self.view = View { zoom: z, cx, cy, fit: false };
                self.anim = None;
                self.redraw();
                return;
            }
            Drag::Slider(i) => {
                self.slider_to(i, p.0);
                return;
            }
            Drag::Crop { handle, start, crop0 } => {
                self.crop_drag(handle, start, crop0, p);
                return;
            }
            _ => {}
        }
        let hover = self.hit_at(p);
        if hover != self.ui.hover {
            self.ui.hover = hover;
            self.redraw();
        }
        let icon = self.cursor_for(p, hover);
        self.set_cursor(icon);
    }

    fn cursor_for(&self, p: (f64, f64), hover: Option<Hit>) -> CursorIcon {
        if let Some(h) = hover {
            return match h {
                Hit::Panel => CursorIcon::Default,
                Hit::Slider(_) => CursorIcon::EwResize,
                Hit::ResizeField => CursorIcon::Text,
                _ => CursorIcon::Pointer,
            };
        }
        if let Some(edge) = self.resize_edge(p) {
            return match edge {
                ResizeEdgeKind::N | ResizeEdgeKind::S => CursorIcon::NsResize,
                ResizeEdgeKind::E | ResizeEdgeKind::W => CursorIcon::EwResize,
                ResizeEdgeKind::NE | ResizeEdgeKind::SW => CursorIcon::NeswResize,
                ResizeEdgeKind::NW | ResizeEdgeKind::SE => CursorIcon::NwseResize,
            };
        }
        if self.edit.as_ref().map(|e| e.tool == Tool::Crop).unwrap_or(false) {
            return match self.crop_handle_at(p) {
                Some(CropHandle::Move) => CursorIcon::Move,
                Some(CropHandle::N | CropHandle::S) => CursorIcon::NsResize,
                Some(CropHandle::E | CropHandle::W) => CursorIcon::EwResize,
                Some(CropHandle::NE | CropHandle::SW) => CursorIcon::NeswResize,
                Some(CropHandle::NW | CropHandle::SE) => CursorIcon::NwseResize,
                None => CursorIcon::Default,
            };
        }
        if self.pannable() {
            return if matches!(self.ui.drag, Drag::Pan { .. }) { CursorIcon::Grabbing } else { CursorIcon::Grab };
        }
        CursorIcon::Default
    }

    /// Borda de redimensionamento sob o ponteiro, quando o app desenha a própria decoração.
    pub fn resize_edge(&self, p: (f64, f64)) -> Option<ResizeEdgeKind> {
        if !self.csd || self.fullscreen || self.tiled {
            return None;
        }
        let (w, h) = self.phys();
        let m = 6.0 * self.scale() as f64;
        let (l, r, t, b) = (p.0 < m, p.0 > w as f64 - m, p.1 < m, p.1 > h as f64 - m);
        Some(match (l, r, t, b) {
            (true, _, true, _) => ResizeEdgeKind::NW,
            (_, true, true, _) => ResizeEdgeKind::NE,
            (true, _, _, true) => ResizeEdgeKind::SW,
            (_, true, _, true) => ResizeEdgeKind::SE,
            (true, ..) => ResizeEdgeKind::W,
            (_, true, ..) => ResizeEdgeKind::E,
            (_, _, true, _) => ResizeEdgeKind::N,
            (_, _, _, true) => ResizeEdgeKind::S,
            _ => return None,
        })
    }

    pub fn on_leave(&mut self) {
        self.ui.pointer_in = false;
        self.ui.hover = None;
        self.redraw();
    }

    pub fn on_button(&mut self, button: u32, pressed: bool, serial: u32) {
        const BTN_LEFT: u32 = 0x110;
        const BTN_RIGHT: u32 = 0x111;
        const BTN_MIDDLE: u32 = 0x112;
        const BTN_SIDE: u32 = 0x113;
        const BTN_EXTRA: u32 = 0x114;
        self.last_serial = serial;
        self.pointer_serial = serial;
        let p = self.ui.pointer;
        self.poke_osd();

        if !pressed {
            if button == BTN_LEFT {
                if let Drag::Widget(h) = self.ui.drag {
                    if self.hit_at(p) == Some(h) {
                        self.activate(h);
                    }
                }
                self.ui.drag = Drag::None;
                let hover = self.hit_at(p);
                let icon = self.cursor_for(p, hover);
                self.set_cursor(icon);
                self.redraw();
            }
            return;
        }

        match button {
            BTN_SIDE => return self.step(-1),
            BTN_EXTRA => return self.step(1),
            BTN_MIDDLE => return self.zoom_toggle(),
            BTN_RIGHT => {
                self.ui.menu = if self.ui.menu.is_some() { None } else { Some((p.0 as f32, p.1 as f32)) };
                self.redraw();
                return;
            }
            BTN_LEFT => {}
            _ => return,
        }

        let hit = self.hit_at(p);
        // clique fora fecha o menu
        if self.ui.menu.is_some() && !matches!(hit, Some(Hit::Menu(_)) | Some(Hit::More)) {
            self.ui.menu = None;
            self.redraw();
            if hit.is_none() {
                return;
            }
        }
        if let Some(e) = &mut self.edit {
            if hit != Some(Hit::ResizeField) {
                e.field = None;
            }
        }
        if let Some(h) = hit {
            self.ui.drag = match h {
                Hit::Slider(i) => {
                    self.slider_to(i, p.0);
                    Drag::Slider(i)
                }
                Hit::Panel => Drag::None,
                _ => Drag::Widget(h),
            };
            self.redraw();
            return;
        }
        if let Some(edge) = self.resize_edge(p) {
            if let Some(seat) = &self.seat {
                self.window.resize(seat, serial, edge.to_xdg());
            }
            return;
        }
        if self.edit.as_ref().map(|e| e.tool == Tool::Crop).unwrap_or(false) {
            if let Some(handle) = self.crop_handle_at(p) {
                let crop0 = self.edit.as_ref().unwrap().crop;
                self.ui.drag = Drag::Crop { handle, start: p, crop0 };
                return;
            }
        }

        // duplo clique: tela cheia
        let now = Instant::now();
        if let Some(t) = self.ui.last_click {
            if now.duration_since(t) < Duration::from_millis(350) && self.edit.is_none() {
                self.ui.last_click = None;
                self.toggle_fullscreen();
                return;
            }
        }
        self.ui.last_click = Some(now);

        if self.pannable() {
            let (_, cx, cy) = self.target();
            self.ui.drag = Drag::Pan { start: p, c0: (cx, cy) };
            self.set_cursor(CursorIcon::Grabbing);
        } else if !self.fullscreen {
            if let Some(seat) = &self.seat {
                self.window.move_(seat, serial);
            }
        }
    }

    pub fn on_scroll(&mut self, dx: f64, dy: f64, discrete: bool) {
        self.poke_osd();
        if self.ui.info && self.hit_at(self.ui.pointer) == Some(Hit::Panel) && self.pointer_over_info() {
            let step = if discrete { dy as f32 * 48.0 } else { dy as f32 / self.scale() };
            let max = self.ui.info_max_scroll.get();
            self.ui.info_scroll = (self.ui.info_scroll + step).clamp(0.0, max);
            self.redraw();
            return;
        }
        if self.current.is_none() {
            return;
        }
        if self.edit.is_some() && !discrete {
            return;
        }
        if discrete && self.mods.shift {
            if dy.abs() > 0.0 {
                self.step(if dy > 0.0 { 1 } else { -1 });
            }
            return;
        }
        if discrete || self.mods.ctrl {
            // roda do mouse: zoom no ponteiro
            let steps = -dy / if discrete { 1.0 } else { 40.0 };
            if steps.abs() < 1e-6 {
                return;
            }
            let (z, _, _) = self.target();
            let nz = z * 1.18f32.powf(steps as f32);
            let p = self.ui.pointer;
            self.zoom_at(p, nz, false);
            return;
        }
        // touchpad: arrasta a imagem; sem zoom, um gesto horizontal troca de imagem
        if self.pannable() {
            self.pan_by(-dx as f32, -dy as f32);
        } else {
            self.ui.swipe += dx;
            let th = 120.0 * self.scale() as f64;
            if self.ui.swipe > th {
                self.ui.swipe = 0.0;
                self.step(1);
            } else if self.ui.swipe < -th {
                self.ui.swipe = 0.0;
                self.step(-1);
            }
        }
    }

    fn pointer_over_info(&self) -> bool {
        let (w, _) = self.phys();
        let s = self.scale();
        self.ui.pointer.0 as f32 > w as f32 - (12.0 + 310.0) * s
    }

    pub fn on_scroll_end(&mut self) {
        self.ui.swipe = 0.0;
    }

    pub fn on_pinch(&mut self, phase: u8, scale: f64) {
        match phase {
            0 => {
                let (z, _, _) = self.target();
                self.ui.pinch0 = Some((z, self.ui.pointer));
            }
            1 => {
                if let Some((z0, p)) = self.ui.pinch0 {
                    self.zoom_at(p, z0 * scale as f32, false);
                }
            }
            _ => {
                self.ui.pinch0 = None;
                // ao soltar perto do ajuste, encaixa
                let (z, _, _) = self.target();
                if !self.view.fit && (z / self.fit_zoom() - 1.0).abs() < 0.05 {
                    self.zoom_fit();
                }
            }
        }
    }

    // ---------- edição: sliders e recorte ----------

    pub fn slider_rect(&self, i: usize) -> Option<[f32; 4]> {
        self.ui.hits.iter().find(|(_, h)| *h == Hit::Slider(i)).map(|(r, _)| *r)
    }

    fn slider_to(&mut self, i: usize, x: f64) {
        let Some(r) = self.slider_rect(i) else { return };
        let pad = 8.0 * self.scale();
        let t = ((x as f32 - r[0] - pad) / (r[2] - 2.0 * pad)).clamp(0.0, 1.0);
        let (_, lo, hi) = edit::SLIDERS[i];
        let mut v = lo + (hi - lo) * t;
        if v.abs() < (hi - lo) * 0.02 {
            v = 0.0; // encaixa no zero
        }
        if let Some(e) = &mut self.edit {
            e.adjust[i] = v;
        }
        self.redraw();
    }

    /// Retângulo de recorte na tela (px físicos).
    pub fn crop_screen(&self) -> Option<[f32; 4]> {
        let e = self.edit.as_ref()?;
        let (z, cx, cy) = self.effective();
        let o = self.origin(z, cx, cy);
        let [x, y, w, h] = e.crop;
        Some([o.0 + x * z, o.1 + y * z, w * z, h * z])
    }

    pub fn crop_handle_at(&self, p: (f64, f64)) -> Option<CropHandle> {
        let [x, y, w, h] = self.crop_screen()?;
        let (px, py) = (p.0 as f32, p.1 as f32);
        let m = 14.0 * self.scale();
        let near = |a: f32, b: f32| (a - b).abs() <= m;
        let inside_x = px > x - m && px < x + w + m;
        let inside_y = py > y - m && py < y + h + m;
        if !(inside_x && inside_y) {
            return None;
        }
        let (l, r, t, b) = (near(px, x), near(px, x + w), near(py, y), near(py, y + h));
        Some(match (l, r, t, b) {
            (true, _, true, _) => CropHandle::NW,
            (_, true, true, _) => CropHandle::NE,
            (true, _, _, true) => CropHandle::SW,
            (_, true, _, true) => CropHandle::SE,
            (true, ..) => CropHandle::W,
            (_, true, ..) => CropHandle::E,
            (_, _, true, _) => CropHandle::N,
            (_, _, _, true) => CropHandle::S,
            _ if px > x && px < x + w && py > y && py < y + h => CropHandle::Move,
            _ => return None,
        })
    }

    fn crop_drag(&mut self, handle: CropHandle, start: (f64, f64), c0: [f32; 4], p: (f64, f64)) {
        let (z, _, _) = self.effective();
        let (dw, dh) = self.disp_size();
        let dx = (p.0 - start.0) as f32 / z;
        let dy = (p.1 - start.1) as f32 / z;
        let Some(e) = &mut self.edit else { return };
        let ratio = e.ratio(dw, dh);
        let min = 16.0f32.min(dw).min(dh);
        let [x0, y0, w0, h0] = c0;
        let (mut l, mut t, mut r, mut b) = (x0, y0, x0 + w0, y0 + h0);
        use CropHandle::*;
        match handle {
            Move => {
                let nx = (x0 + dx).clamp(0.0, dw - w0);
                let ny = (y0 + dy).clamp(0.0, dh - h0);
                e.crop = [nx, ny, w0, h0];
                self.redraw();
                return;
            }
            _ => {
                if matches!(handle, W | NW | SW) {
                    l = (x0 + dx).clamp(0.0, r - min);
                }
                if matches!(handle, E | NE | SE) {
                    r = (x0 + w0 + dx).clamp(l + min, dw);
                }
                if matches!(handle, N | NW | NE) {
                    t = (y0 + dy).clamp(0.0, b - min);
                }
                if matches!(handle, S | SW | SE) {
                    b = (y0 + h0 + dy).clamp(t + min, dh);
                }
            }
        }
        if let Some(ratio) = ratio {
            // mantém a proporção: a largura manda, a altura acompanha (ou o contrário nas bordas N/S)
            let (mut w, mut h) = (r - l, b - t);
            if matches!(handle, N | S) {
                w = h * ratio;
            } else {
                h = w / ratio;
            }
            // cabe na imagem
            let max_w = if matches!(handle, W | NW | SW) { r } else { dw - l };
            let max_h = if matches!(handle, N | NW | NE) { b } else { dh - t };
            let k = (max_w / w).min(max_h / h).min(1.0);
            w *= k;
            h *= k;
            if matches!(handle, W | NW | SW) {
                l = r - w;
            } else {
                r = l + w;
            }
            if matches!(handle, N | NW | NE) {
                t = b - h;
            } else {
                b = t + h;
            }
            if matches!(handle, N | S) {
                let cx = (x0 + w0 / 2.0).clamp(w / 2.0, dw - w / 2.0);
                l = cx - w / 2.0;
                r = l + w;
            }
            if matches!(handle, E | W) {
                let cy = (y0 + h0 / 2.0).clamp(h / 2.0, dh - h / 2.0);
                t = cy - h / 2.0;
                b = t + h;
            }
        }
        e.crop = [l, t, r - l, b - t];
        e.long_edge = e.crop_long();
        self.redraw();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResizeEdgeKind {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl ResizeEdgeKind {
    pub fn to_xdg(self) -> wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge {
        use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge as E;
        match self {
            ResizeEdgeKind::N => E::Top,
            ResizeEdgeKind::S => E::Bottom,
            ResizeEdgeKind::E => E::Right,
            ResizeEdgeKind::W => E::Left,
            ResizeEdgeKind::NE => E::TopRight,
            ResizeEdgeKind::NW => E::TopLeft,
            ResizeEdgeKind::SE => E::BottomRight,
            ResizeEdgeKind::SW => E::BottomLeft,
        }
    }
}
