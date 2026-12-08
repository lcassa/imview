use std::cmp::Ordering;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

const BG: u32 = 0x00101010;
const EXTS: [&str; 5] = ["jpg", "jpeg", "png", "gif", "webp"];

fn is_supported(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

/// Ordenação "natural" (img2 < img10), como o Thunar faz.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    b.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                a.next();
                b.next();
            }
        }
    }
}

fn list_images(file: &Path) -> (Vec<PathBuf>, usize) {
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_file() && is_supported(p))
                .collect()
        })
        .unwrap_or_default();

    let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    files.sort_by(|a, b| natural_cmp(&name(a), &name(b)));

    let target = file.file_name();
    let idx = match files.iter().position(|p| p.file_name() == target) {
        Some(i) => i,
        None => {
            files.insert(0, file.to_path_buf());
            0
        }
    };
    (files, idx)
}

fn load(path: &Path) -> Result<RgbaImage, String> {
    let reader = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    // GIF: from_decoder pega só o primeiro quadro (sem animação)
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(img.into_rgba8())
}

fn load_font() -> Option<fontdue::Font> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(out) = std::process::Command::new("fc-match").args(["-f", "%{file}", "sans-serif"]).output() {
        if out.status.success() {
            candidates.push(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
        }
    }
    for p in [
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
    ] {
        candidates.push(PathBuf::from(p));
    }
    candidates.into_iter().find_map(|p| {
        let data = std::fs::read(p).ok()?;
        fontdue::Font::from_bytes(data, fontdue::FontSettings::default()).ok()
    })
}

/// Máscara de cobertura (0..255) com o texto já rasterizado.
struct Label {
    w: u32,
    h: u32,
    mask: Vec<u8>,
}

fn render_label(font: &fontdue::Font, text: &str, px: f32) -> Label {
    let lm = font.horizontal_line_metrics(px);
    let (ascent, descent) = lm.map(|m| (m.ascent, m.descent)).unwrap_or((px * 0.8, -px * 0.2));
    let h = (ascent - descent).ceil().max(1.0) as u32;
    let baseline = ascent.round() as i32;

    let glyphs: Vec<_> = text.chars().map(|c| font.rasterize(c, px)).collect();
    let w = glyphs.iter().map(|(m, _)| m.advance_width).sum::<f32>().ceil().max(1.0) as u32;

    let mut mask = vec![0u8; (w * h) as usize];
    let mut pen = 0.0f32;
    for (m, bmp) in &glyphs {
        let gx = pen.round() as i32 + m.xmin;
        let gy = baseline - (m.height as i32 + m.ymin);
        for y in 0..m.height as i32 {
            for x in 0..m.width as i32 {
                let (tx, ty) = (gx + x, gy + y);
                if tx < 0 || ty < 0 || tx >= w as i32 || ty >= h as i32 {
                    continue;
                }
                let v = bmp[(y * m.width as i32 + x) as usize];
                let dst = &mut mask[(ty as u32 * w + tx as u32) as usize];
                *dst = (*dst).max(v);
            }
        }
        pen += m.advance_width;
    }
    Label { w, h, mask }
}

#[inline]
fn blend(dst: u32, color: u32, a: u32) -> u32 {
    let ia = 255 - a;
    let ch = |s: u32| (((color >> s) & 0xff) * a + ((dst >> s) & 0xff) * ia) / 255;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

struct Gfx {
    window: Rc<Window>,
    _context: softbuffer::Context<Rc<Window>>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
}

struct App {
    files: Vec<PathBuf>,
    idx: usize,
    image: Option<RgbaImage>,
    /// cache da imagem já redimensionada: (largura, altura, pixels)
    scaled: Option<(u32, u32, RgbaImage)>,
    gfx: Option<Gfx>,
    mods: ModifiersState,
    font: Option<fontdue::Font>,
    /// cache do rótulo: (índice da imagem, fator de escala, máscara)
    label: Option<(usize, f64, Label)>,
}

impl App {
    fn open_current(&mut self) {
        let path = &self.files[self.idx];
        self.scaled = None;
        self.image = match load(path) {
            Ok(img) => Some(img),
            Err(e) => {
                eprintln!("imview: {}: {e}", path.display());
                None
            }
        };
        if let Some(g) = &self.gfx {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            g.window.set_title(&format!("{name} — imview"));
            g.window.request_redraw();
        }
    }

    fn step(&mut self, delta: isize) {
        let n = self.files.len() as isize;
        if n <= 1 {
            return;
        }
        self.idx = ((self.idx as isize + delta).rem_euclid(n)) as usize;
        self.open_current();
    }

    fn redraw(&mut self) {
        let Some(g) = self.gfx.as_mut() else { return };
        let size = g.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        if g.surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buf) = g.surface.buffer_mut() else { return };
        let (ww, wh) = (w.get(), h.get());
        buf.fill(BG);

        if let Some(img) = &self.image {
            let (iw, ih) = img.dimensions();
            // cabe na janela, sem ampliar imagens menores que ela
            let scale = (ww as f64 / iw as f64).min(wh as f64 / ih as f64).min(1.0);
            let dw = ((iw as f64 * scale).round() as u32).max(1);
            let dh = ((ih as f64 * scale).round() as u32).max(1);

            let fresh = matches!(&self.scaled, Some((sw, sh, _)) if *sw == dw && *sh == dh);
            if !fresh {
                let s = if (dw, dh) == (iw, ih) {
                    img.clone()
                } else {
                    image::imageops::thumbnail(img, dw, dh)
                };
                self.scaled = Some((dw, dh, s));
            }
            let src = &self.scaled.as_ref().unwrap().2;

            let ox = (ww - dw) / 2;
            let oy = (wh - dh) / 2;
            let (br, bgc, bb) = ((BG >> 16) & 0xff, (BG >> 8) & 0xff, BG & 0xff);
            for y in 0..dh {
                let row = ((oy + y) * ww + ox) as usize;
                let src_row = &src.as_raw()[(y * dw * 4) as usize..((y + 1) * dw * 4) as usize];
                for (x, px) in src_row.chunks_exact(4).enumerate() {
                    let (r, gg, b, a) = (px[0] as u32, px[1] as u32, px[2] as u32, px[3] as u32);
                    let (r, gg, b) = if a == 255 {
                        (r, gg, b)
                    } else {
                        let ia = 255 - a;
                        ((r * a + br * ia) / 255, (gg * a + bgc * ia) / 255, (b * a + bb * ia) / 255)
                    };
                    buf[row + x] = (r << 16) | (gg << 8) | b;
                }
            }
        }

        // nome do arquivo no canto inferior direito
        if let Some(font) = &self.font {
            let sf = g.window.scale_factor();
            let fresh = matches!(&self.label, Some((i, s, _)) if *i == self.idx && *s == sf);
            if !fresh {
                let name = self.files[self.idx]
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.label = Some((self.idx, sf, render_label(font, &name, (14.0 * sf) as f32)));
            }
            let l = &self.label.as_ref().unwrap().2;
            let pad = (6.0 * sf).round() as i64;
            let margin = (10.0 * sf).round() as i64;
            let (bw, bh) = (l.w as i64 + pad * 2, l.h as i64 + pad);
            let bx = ww as i64 - margin - bw;
            let by = wh as i64 - margin - bh;
            let (tx, ty) = (bx + pad, by + pad / 2);

            for y in by.max(0)..(by + bh).min(wh as i64) {
                for x in bx.max(0)..(bx + bw).min(ww as i64) {
                    let i = (y * ww as i64 + x) as usize;
                    let mut px = blend(buf[i], 0x000000, 150);
                    let (lx, ly) = (x - tx, y - ty);
                    if lx >= 0 && ly >= 0 && lx < l.w as i64 && ly < l.h as i64 {
                        let a = l.mask[(ly * l.w as i64 + lx) as usize] as u32;
                        if a > 0 {
                            px = blend(px, 0xeeeeee, a);
                        }
                    }
                    buf[i] = px;
                }
            }
        }

        g.window.pre_present_notify();
        let _ = buf.present();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("imview")
            .with_decorations(false);
        let window = Rc::new(el.create_window(attrs).expect("falha ao criar janela"));
        let context = softbuffer::Context::new(window.clone()).expect("falha no contexto softbuffer");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("falha na surface");
        self.gfx = Some(Gfx { window, _context: context, surface });
        self.open_current();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::Resized(_) => {
                if let Some(g) = &self.gfx {
                    g.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput {
                event: KeyEvent { logical_key, state: ElementState::Pressed, .. },
                ..
            } => match logical_key {
                Key::Named(NamedKey::ArrowRight) => self.step(1),
                Key::Named(NamedKey::ArrowLeft) => self.step(-1),
                Key::Character(c) if self.mods.super_key() && c.eq_ignore_ascii_case("q") => el.exit(),
                _ => {}
            },
            _ => {}
        }
    }
}

fn main() {
    let Some(arg) = std::env::args_os().nth(1) else {
        eprintln!("uso: imview <imagem>");
        std::process::exit(1);
    };
    let mut path = PathBuf::from(arg);
    // o Thunar pode passar URI (file://) dependendo do .desktop
    if let Some(s) = path.to_str().and_then(|s| s.strip_prefix("file://")) {
        path = PathBuf::from(s);
    }
    let path = std::fs::canonicalize(&path).unwrap_or(path);

    let (files, idx) = list_images(&path);
    let event_loop = EventLoop::new().expect("falha ao conectar no Wayland");
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App { files, idx, image: None, scaled: None, gfx: None,
        mods: ModifiersState::empty(),
        font: load_font(),
        label: None,
    };
    event_loop.run_app(&mut app).expect("erro no event loop");
}
