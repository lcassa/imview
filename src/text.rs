//! Atlas de glifos e ícones numa textura R8, com empacotamento em prateleiras.
//! Texto via fontdue (fonte do sistema, achada pelo fontconfig); ícones são SVGs embutidos.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::render::{Batch, Renderer, ATLAS_SIZE};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Prev,
    Next,
    RotateCcw,
    RotateCw,
    ZoomIn,
    ZoomOut,
    Info,
    Edit,
    More,
    Close,
    Fullscreen,
    Unfullscreen,
    Crop,
    Resize,
    Adjust,
    Play,
    Pause,
    Map,
    Image,
}

impl Icon {
    fn svg(self) -> &'static str {
        // 24x24, traço branco; a cor final vem do shader
        match self {
            Icon::Prev => r#"<path d="M15 5l-7 7 7 7"/>"#,
            Icon::Next => r#"<path d="M9 5l7 7-7 7"/>"#,
            Icon::RotateCcw => r#"<path d="M4 5v5h5"/><path d="M4.6 10A8 8 0 1 1 6 16.5"/>"#,
            Icon::RotateCw => r#"<path d="M20 5v5h-5"/><path d="M19.4 10A8 8 0 1 0 18 16.5"/>"#,
            Icon::ZoomIn => {
                r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L20 20M10.5 7.5v6M7.5 10.5h6"/>"#
            }
            Icon::ZoomOut => r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L20 20M7.5 10.5h6"/>"#,
            Icon::Info => {
                r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v6"/><circle cx="12" cy="7.5" r="0.6" fill="white"/>"#
            }
            Icon::Edit => r#"<path d="M4 20h4L19 9l-4-4L4 16z"/><path d="M13 7l4 4"/>"#,
            Icon::More => {
                r#"<circle cx="5.5" cy="12" r="1.2" fill="white"/><circle cx="12" cy="12" r="1.2" fill="white"/><circle cx="18.5" cy="12" r="1.2" fill="white"/>"#
            }
            Icon::Close => r#"<path d="M6 6l12 12M18 6L6 18"/>"#,
            Icon::Fullscreen => r#"<path d="M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5"/>"#,
            Icon::Unfullscreen => r#"<path d="M9 4v5H4M20 9h-5V4M15 20v-5h5M4 15h5v5"/>"#,
            Icon::Crop => r#"<path d="M6 2v14a2 2 0 0 0 2 2h14"/><path d="M2 6h14a2 2 0 0 1 2 2v14"/>"#,
            Icon::Resize => r#"<path d="M14 4h6v6M10 20H4v-6M20 4l-7 7M4 20l7-7"/>"#,
            Icon::Adjust => {
                r#"<path d="M4 7h10M18 7h2M4 17h2M10 17h10"/><circle cx="16" cy="7" r="2"/><circle cx="8" cy="17" r="2"/>"#
            }
            Icon::Play => r#"<path d="M7 4.5v15l12-7.5z" fill="white"/>"#,
            Icon::Pause => r#"<path d="M8 5v14M16 5v14"/>"#,
            Icon::Map => {
                r#"<path d="M12 21s-7-6.2-7-11.5a7 7 0 0 1 14 0C19 14.8 12 21 12 21z"/><circle cx="12" cy="9.5" r="2.5"/>"#
            }
            Icon::Image => {
                r#"<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="1.8"/><path d="M21 16l-5-5-9 9"/>"#
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    /// posição no atlas
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// métricas (glifos)
    xmin: f32,
    ymin: f32,
    advance: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Glyph(char, u16),
    Icon(Icon, u16),
}

pub struct Text {
    font: Option<fontdue::Font>,
    /// Carregamento da fonte em segundo plano (fc-match custa dezenas de ms).
    loading: Option<std::thread::JoinHandle<Option<fontdue::Font>>>,
    entries: HashMap<Key, Entry>,
    shelf_x: i32,
    shelf_y: i32,
    shelf_h: i32,
}

fn load_font() -> Option<fontdue::Font> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for pattern in ["sans-serif:weight=medium", "sans-serif"] {
        if let Ok(out) = std::process::Command::new("fc-match").args(["-f", "%{file}", pattern]).output() {
            if out.status.success() {
                candidates.push(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
            }
        }
    }
    for p in [
        "/usr/share/fonts/noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ] {
        candidates.push(PathBuf::from(p));
    }
    candidates.into_iter().find_map(|p| {
        let data = std::fs::read(p).ok()?;
        fontdue::Font::from_bytes(data, fontdue::FontSettings::default()).ok()
    })
}

impl Text {
    /// Placeholder sem fonte, usado só para emprestar o atlas temporariamente.
    pub fn empty() -> Text {
        Text { font: None, loading: None, entries: HashMap::new(), shelf_x: 0, shelf_y: 0, shelf_h: 0 }
    }

    /// Começa a carregar a fonte numa thread; ela só é esperada no primeiro texto desenhado.
    pub fn new() -> Text {
        let loading = std::thread::Builder::new().name("imview-font".into()).spawn(load_font).ok();
        Text { font: None, loading, entries: HashMap::new(), shelf_x: 0, shelf_y: 0, shelf_h: 0 }
    }

    fn font_ready(&mut self) {
        if let Some(h) = self.loading.take() {
            self.font = h.join().ok().flatten();
        }
    }

    /// Reserva espaço no atlas. Se lotar, limpa tudo (raro) e recomeça.
    fn alloc(&mut self, w: i32, h: i32) -> (i32, i32) {
        let pad = 1;
        if self.shelf_x + w + pad > ATLAS_SIZE {
            self.shelf_y += self.shelf_h + pad;
            self.shelf_x = 0;
            self.shelf_h = 0;
        }
        if self.shelf_y + h + pad > ATLAS_SIZE {
            self.entries.clear();
            self.shelf_x = 0;
            self.shelf_y = 0;
            self.shelf_h = 0;
        }
        let pos = (self.shelf_x, self.shelf_y);
        self.shelf_x += w + pad;
        self.shelf_h = self.shelf_h.max(h);
        pos
    }

    fn glyph(&mut self, r: &Renderer, c: char, px: f32) -> Option<Entry> {
        let size = (px.round() as u16).max(1);
        let key = Key::Glyph(c, size);
        if let Some(e) = self.entries.get(&key) {
            return Some(*e);
        }
        self.font_ready();
        let font = self.font.as_ref()?;
        let (m, bmp) = font.rasterize(c, size as f32);
        let (w, h) = (m.width as i32, m.height as i32);
        let (x, y) = if w > 0 && h > 0 { self.alloc(w, h) } else { (0, 0) };
        if w > 0 && h > 0 {
            r.atlas_upload(x, y, w, h, &bmp);
        }
        let e = Entry { x, y, w, h, xmin: m.xmin as f32, ymin: m.ymin as f32, advance: m.advance_width };
        self.entries.insert(key, e);
        Some(e)
    }

    pub fn line_metrics(&mut self, px: f32) -> (f32, f32) {
        self.font_ready();
        self.font
            .as_ref()
            .and_then(|f| f.horizontal_line_metrics(px.round()))
            .map(|m| (m.ascent, m.descent))
            .unwrap_or((px * 0.8, -px * 0.2))
    }

    pub fn measure(&mut self, r: &Renderer, s: &str, px: f32) -> f32 {
        s.chars().filter_map(|c| self.glyph(r, c, px)).map(|e| e.advance).sum()
    }

    /// Desenha `s` com o topo da linha em `y`. Retorna a largura.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, r: &Renderer, b: &mut Batch, s: &str, x: f32, y: f32, px: f32, color: [f32; 4]) -> f32 {
        let (ascent, _) = self.line_metrics(px);
        let baseline = (y + ascent).round();
        let mut pen = x;
        for c in s.chars() {
            let Some(e) = self.glyph(r, c, px) else { continue };
            if e.w > 0 {
                let gx = (pen + e.xmin).round();
                let gy = baseline - (e.h as f32 + e.ymin);
                let a = ATLAS_SIZE as f32;
                let uv = [e.x as f32 / a, e.y as f32 / a, (e.x + e.w) as f32 / a, (e.y + e.h) as f32 / a];
                b.mask(gx, gy, e.w as f32, e.h as f32, uv, color);
            }
            pen += e.advance;
        }
        pen - x
    }

    /// Corta o texto com "…" para caber em `max_w`.
    pub fn ellipsize(&mut self, r: &Renderer, s: &str, px: f32, max_w: f32) -> String {
        if self.measure(r, s, px) <= max_w {
            return s.to_string();
        }
        let ell = self.measure(r, "…", px);
        let mut out = String::new();
        let mut w = 0.0;
        for c in s.chars() {
            let cw = self.glyph(r, c, px).map(|e| e.advance).unwrap_or(0.0);
            if w + cw + ell > max_w {
                break;
            }
            w += cw;
            out.push(c);
        }
        out + "…"
    }

    /// Desenha um ícone quadrado de lado `size` (px físicos) com canto em (x, y).
    pub fn icon(&mut self, r: &Renderer, b: &mut Batch, icon: Icon, x: f32, y: f32, size: f32, color: [f32; 4]) {
        let s = (size.round() as u16).max(4);
        let key = Key::Icon(icon, s);
        let e = match self.entries.get(&key) {
            Some(e) => *e,
            None => {
                let Some(mask) = rasterize_icon(icon, s as u32) else { return };
                let (ax, ay) = self.alloc(s as i32, s as i32);
                r.atlas_upload(ax, ay, s as i32, s as i32, &mask);
                let e = Entry { x: ax, y: ay, w: s as i32, h: s as i32, xmin: 0.0, ymin: 0.0, advance: 0.0 };
                self.entries.insert(key, e);
                e
            }
        };
        let a = ATLAS_SIZE as f32;
        let uv = [e.x as f32 / a, e.y as f32 / a, (e.x + e.w) as f32 / a, (e.y + e.h) as f32 / a];
        b.mask(x.round(), y.round(), e.w as f32, e.h as f32, uv, color);
    }
}

fn rasterize_icon(icon: Icon, size: u32) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">{}</svg>"#,
        icon.svg()
    );
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let mut pm = tiny_skia::Pixmap::new(size, size)?;
    let k = size as f32 / 24.0;
    resvg::render(&tree, tiny_skia::Transform::from_scale(k, k), &mut pm.as_mut());
    Some(pm.data().as_chunks::<4>().0.iter().map(|p| p[3]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_icons_parse() {
        for icon in [
            Icon::Prev,
            Icon::Next,
            Icon::RotateCcw,
            Icon::RotateCw,
            Icon::ZoomIn,
            Icon::ZoomOut,
            Icon::Info,
            Icon::Edit,
            Icon::More,
            Icon::Close,
            Icon::Fullscreen,
            Icon::Unfullscreen,
            Icon::Crop,
            Icon::Resize,
            Icon::Adjust,
            Icon::Play,
            Icon::Pause,
            Icon::Map,
            Icon::Image,
        ] {
            let m = rasterize_icon(icon, 24).expect("ícone inválido");
            assert!(m.iter().any(|&a| a > 0), "{icon:?} vazio");
        }
    }
}
