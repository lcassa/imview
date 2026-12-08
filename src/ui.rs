//! Interface desenhada na GPU: controles flutuantes (OSD), painel de informações, menu,
//! modo de edição e avisos. Modo imediato: a cada frame, desenha e registra as áreas clicáveis.

use std::time::Instant;

use crate::app::{App, Drag, Hit, MenuItem, QUALITIES};
use crate::decode::{Format, Frames};
use crate::edit::{Tool, ASPECTS, RESIZE_PRESETS, SLIDERS};
use crate::library::Mode;
use crate::render::{Batch, Renderer};
use crate::text::{Icon, Text};

const OSD_BG: [f32; 4] = [0.10, 0.10, 0.11, 0.88];
const FG: [f32; 4] = [1.0, 1.0, 1.0, 0.94];
const FG_DIM: [f32; 4] = [1.0, 1.0, 1.0, 0.58];
const ACCENT: [f32; 4] = [0.21, 0.52, 0.89, 1.0];
const SHADOW: [f32; 4] = [0.0, 0.0, 0.0, 0.32];

fn a(c: [f32; 4], k: f32) -> [f32; 4] {
    [c[0], c[1], c[2], c[3] * k]
}

struct P<'a> {
    r: &'a Renderer,
    t: &'a mut Text,
    b: &'a mut Batch,
    hits: &'a mut Vec<([f32; 4], Hit)>,
    s: f32,
    alpha: f32,
    hover: Option<Hit>,
    pressed: Option<Hit>,
}

impl P<'_> {
    fn u(&self, v: f32) -> f32 {
        v * self.s
    }
    fn hit(&mut self, x: f32, y: f32, w: f32, h: f32, hit: Hit) {
        if self.alpha > 0.3 {
            self.hits.push(([x, y, w, h], hit));
        }
    }
    fn surface(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32) {
        let k = self.alpha;
        self.b.shadow(x, y + self.u(2.0), w, h, radius, self.u(10.0), a(SHADOW, k));
        self.b.rect(x, y, w, h, radius, a(OSD_BG, k));
        self.hit(x, y, w, h, Hit::Panel);
    }
    fn hl(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, hit: Hit, selected: bool) {
        let k = self.alpha;
        if self.pressed == Some(hit) && self.hover == Some(hit) {
            self.b.rect(x, y, w, h, radius, [1.0, 1.0, 1.0, 0.24 * k]);
        } else if self.hover == Some(hit) {
            self.b.rect(x, y, w, h, radius, [1.0, 1.0, 1.0, 0.13 * k]);
        } else if selected {
            self.b.rect(x, y, w, h, radius, [1.0, 1.0, 1.0, 0.16 * k]);
        }
    }
    fn icon_button(&mut self, x: f32, y: f32, size: f32, icon: Icon, hit: Hit, enabled: bool) {
        if enabled {
            self.hl(x, y, size, size, size / 2.0, hit, false);
            self.hit(x, y, size, size, hit);
        }
        let is = self.u(20.0);
        let c = if enabled { FG } else { a(FG, 0.35) };
        self.t.icon(self.r, self.b, icon, x + (size - is) / 2.0, y + (size - is) / 2.0, is, a(c, self.alpha));
    }
    fn text(&mut self, s: &str, x: f32, y: f32, px: f32, color: [f32; 4]) -> f32 {
        let k = self.alpha;
        self.t.draw(self.r, self.b, s, x, y, px, a(color, k))
    }
    fn measure(&mut self, s: &str, px: f32) -> f32 {
        self.t.measure(self.r, s, px)
    }
    /// Texto centralizado verticalmente numa faixa de altura h.
    fn text_mid(&mut self, s: &str, x: f32, y: f32, h: f32, px: f32, color: [f32; 4]) -> f32 {
        let (asc, desc) = self.t.line_metrics(px);
        let th = asc - desc;
        self.text(s, x, y + (h - th) / 2.0, px, color)
    }
    /// Botão com texto (chip). Retorna a largura.
    #[allow(clippy::too_many_arguments)]
    fn chip(&mut self, label: &str, x: f32, y: f32, h: f32, hit: Hit, selected: bool, accent: bool) -> f32 {
        let px = self.u(13.5);
        let w = self.measure(label, px) + self.u(24.0);
        if accent {
            let c = if self.hover == Some(hit) { [0.28, 0.58, 0.95, 1.0] } else { ACCENT };
            self.b.rect(x, y, w, h, h / 2.0, a(c, self.alpha));
        } else if matches!(hit, Hit::AdjAuto | Hit::AdjReset | Hit::EditCancel) {
            // botões de ação têm fundo próprio; chips de opção só destacam o selecionado
            let k = if self.hover == Some(hit) { 0.2 } else { 0.1 };
            self.b.rect(x, y, w, h, h / 2.0, [1.0, 1.0, 1.0, k * self.alpha]);
        } else {
            self.hl(x, y, w, h, h / 2.0, hit, selected);
        }
        self.hit(x, y, w, h, hit);
        let c = if selected || accent { FG } else { a(FG, 0.85) };
        self.text_mid(label, x + self.u(12.0), y, h, px, c);
        w
    }
    fn chip_width(&mut self, label: &str) -> f32 {
        let px = self.u(13.5);
        self.measure(label, px) + self.u(24.0)
    }
}

pub fn build(app: &mut App, r: &Renderer) {
    let s = app.scale();
    let (pw, ph) = app.phys();
    let (w, h) = (pw as f32, ph as f32);
    let pressed = match app.ui.drag {
        Drag::Widget(h) => Some(h),
        _ => None,
    };
    let mut hits = std::mem::take(&mut app.ui.hits);
    let mut batch = std::mem::take(&mut app.batch);
    let mut text = std::mem::replace(&mut app.text, Text::empty());
    {
        let mut p = P { r, t: &mut text, b: &mut batch, hits: &mut hits, s, alpha: 1.0, hover: app.ui.hover, pressed };

        center_message(app, &mut p, w, h);

        if app.edit.is_some() {
            p.alpha = 1.0;
            crop_overlay(app, &mut p);
            edit_bars(app, &mut p, w, h);
        } else {
            let k = app.ui.osd_alpha;
            if k > 0.001 {
                p.alpha = k;
                osd(app, &mut p, w, h);
            }
            if app.ui.info && app.slideshow.is_none() {
                p.alpha = 1.0;
                info_panel(app, &mut p, w, h);
            }
            if app.ui.menu.is_some() {
                p.alpha = 1.0;
                menu(app, &mut p, w, h);
            }
        }
        p.alpha = 1.0;
        toast(app, &mut p, w);
    }
    app.ui.hits = hits;
    app.batch = batch;
    app.text = text;
}

fn center_message(app: &App, p: &mut P, w: f32, h: f32) {
    if app.current.is_some() {
        return;
    }
    let path = app.lib.current();
    let err = path.and_then(|pa| app.cache.error(pa));
    let (title, detail) = if app.lib.is_empty() {
        ("Nenhuma imagem".to_string(), "Ctrl+O para abrir ou arraste arquivos para cá".to_string())
    } else if let Some(e) = err {
        ("Não foi possível abrir a imagem".to_string(), e.to_string())
    } else if app.ui.shown_at.elapsed().as_millis() > 250 {
        ("Carregando…".to_string(), String::new())
    } else {
        return;
    };
    let light = app.cfg.background == crate::config::Background::Light;
    let fg = if light { [0.1, 0.1, 0.12, 0.9] } else { FG };
    let dim = if light { [0.1, 0.1, 0.12, 0.55] } else { FG_DIM };
    let is = p.u(48.0);
    p.t.icon(p.r, p.b, Icon::Image, (w - is) / 2.0, h / 2.0 - is - p.u(16.0), is, dim);
    let px = p.u(17.0);
    let tw = p.measure(&title, px);
    p.text(&title, (w - tw) / 2.0, h / 2.0, px, fg);
    if !detail.is_empty() {
        let px2 = p.u(13.0);
        let d = p.t.ellipsize(p.r, &detail, px2, w * 0.8);
        let dw = p.measure(&d, px2);
        p.text(&d, (w - dw) / 2.0, h / 2.0 + p.u(28.0), px2, dim);
    }
}

fn osd(app: &App, p: &mut P, w: f32, h: f32) {
    let has_image = app.current.is_some();
    let many = app.lib.len() > 1;
    let bh = p.u(46.0);
    let bs = p.u(36.0);
    let pad = p.u(5.0);
    let gap = p.u(10.0);
    let margin = p.u(18.0);

    // setas laterais, como no Loupe
    if many && app.slideshow.is_none() {
        let d = p.u(48.0);
        let y = (h - d) / 2.0;
        let right = if app.ui.info { w - p.u(12.0 + 310.0 + 12.0) - d } else { w - margin - d };
        for (x, icon, hit) in [(margin, Icon::Prev, Hit::Prev), (right, Icon::Next, Hit::Next)] {
            p.b.shadow(x, y + p.u(2.0), d, d, d / 2.0, p.u(10.0), a(SHADOW, p.alpha));
            p.b.rect(x, y, d, d, d / 2.0, a(OSD_BG, p.alpha));
            p.icon_button(x, y, d, icon, hit, true);
        }
    }

    // pílula inferior
    let zoom_label = if has_image { format!("{:.0}%", app.effective().0 * 100.0) } else { "—".into() };
    let label_px = p.u(13.5);
    let label_w = p.measure("0000%", label_px) + p.u(12.0);
    if let Some(sl) = &app.slideshow {
        let counter = format!("{} / {}", app.lib.index() + 1, app.lib.len());
        let cw = p.measure(&counter, label_px) + p.u(20.0);
        let total = pad * 2.0 + bs * 4.0 + cw + gap;
        let x0 = (w - total) / 2.0;
        let y0 = h - margin - bh;
        p.surface(x0, y0, total, bh, bh / 2.0);
        let mut x = x0 + pad;
        let by = y0 + (bh - bs) / 2.0;
        p.icon_button(x, by, bs, Icon::Prev, Hit::Prev, true);
        x += bs;
        p.icon_button(x, by, bs, if sl.paused { Icon::Play } else { Icon::Pause }, Hit::SlidePause, true);
        x += bs;
        p.icon_button(x, by, bs, Icon::Next, Hit::Next, true);
        x += bs + gap / 2.0;
        p.text_mid(&counter, x + p.u(10.0), y0, bh, label_px, FG_DIM);
        x += cw;
        p.icon_button(x, by, bs, Icon::Close, Hit::SlideExit, true);
        return;
    }
    let total = pad * 2.0 + bs * 7.0 + label_w + gap * 2.0;
    let x0 = (w - total) / 2.0;
    let y0 = h - margin - bh;
    p.surface(x0, y0, total, bh, bh / 2.0);
    let by = y0 + (bh - bs) / 2.0;
    let mut x = x0 + pad;
    p.icon_button(x, by, bs, Icon::RotateCcw, Hit::RotCcw, has_image);
    x += bs;
    p.icon_button(x, by, bs, Icon::RotateCw, Hit::RotCw, has_image);
    x += bs + gap;
    p.icon_button(x, by, bs, Icon::ZoomOut, Hit::ZoomOut, has_image);
    x += bs;
    if has_image {
        p.hl(x, by, label_w, bs, bs / 2.0, Hit::ZoomLabel, false);
        p.hit(x, by, label_w, bs, Hit::ZoomLabel);
    }
    let lw = p.measure(&zoom_label, label_px);
    p.text_mid(&zoom_label, x + (label_w - lw) / 2.0, by, bs, label_px, FG);
    x += label_w;
    p.icon_button(x, by, bs, Icon::ZoomIn, Hit::ZoomIn, has_image);
    x += bs + gap;
    p.icon_button(x, by, bs, Icon::Info, Hit::Info, true);
    if app.ui.info {
        p.b.rect(x + bs / 2.0 - p.u(2.0), by + bs - p.u(3.0), p.u(4.0), p.u(4.0), p.u(2.0), a(ACCENT, p.alpha));
    }
    x += bs;
    p.icon_button(x, by, bs, Icon::Edit, Hit::Edit, has_image);
    x += bs;
    p.icon_button(x, by, bs, Icon::More, Hit::More, true);

    // título no canto superior esquerdo
    if !app.lib.is_empty() {
        let th = p.u(32.0);
        let name_px = p.u(13.5);
        let name = p.t.ellipsize(p.r, app.lib.current_name(), name_px, w * 0.45);
        let counter = match app.lib.mode {
            Mode::Selection => format!("{} / {} selecionadas", app.lib.index() + 1, app.lib.len()),
            Mode::Folder => format!("{} / {}", app.lib.index() + 1, app.lib.len()),
        };
        let nw = p.measure(&name, name_px);
        let cw = p.measure(&counter, name_px);
        let tw = nw + cw + p.u(14.0 * 2.0 + 10.0);
        let (tx, ty) = (margin, margin);
        p.surface(tx, ty, tw, th, th / 2.0);
        p.text_mid(&name, tx + p.u(14.0), ty, th, name_px, FG);
        p.text_mid(&counter, tx + p.u(14.0) + nw + p.u(10.0), ty, th, name_px, FG_DIM);
    }

    // canto superior direito: tela cheia e fechar (quando o app desenha a decoração)
    let show_close = app.csd || app.fullscreen;
    let n = if show_close { 2.0 } else { 1.0 };
    let tw = pad * 2.0 + bs * n;
    let tx = w - margin - tw;
    let ty = margin - (bh - p.u(32.0)) / 2.0;
    p.surface(tx, ty, tw, bh, bh / 2.0);
    let fs_icon = if app.fullscreen { Icon::Unfullscreen } else { Icon::Fullscreen };
    p.icon_button(tx + pad, ty + (bh - bs) / 2.0, bs, fs_icon, Hit::Fullscreen, true);
    if show_close {
        p.icon_button(tx + pad + bs, ty + (bh - bs) / 2.0, bs, Icon::Close, Hit::Close, true);
    }
}

pub fn menu_items(app: &App) -> Vec<(MenuItem, String, &'static str, bool)> {
    let has = app.current.is_some();
    let jpeg_rot =
        app.current.as_ref().map(|d| d.meta.format == Format::Jpeg).unwrap_or(false) && !app.user_orient.is_identity();
    vec![
        (MenuItem::Open, "Abrir…".into(), "Ctrl+O", true),
        (MenuItem::OpenWith, "Abrir com…".into(), "Ctrl+Shift+O", has),
        (MenuItem::Copy, "Copiar imagem".into(), "Ctrl+C", has),
        (MenuItem::SaveAs, "Salvar como…".into(), "Ctrl+S", has),
        (MenuItem::SaveRotation, "Salvar rotação sem perda".into(), "", jpeg_rot),
        (MenuItem::Wallpaper, "Definir como papel de parede".into(), "", has),
        (MenuItem::Slideshow, "Slideshow".into(), "S", app.lib.len() > 1),
        (
            MenuItem::Sort,
            format!("Ordenar por: {}", app.lib.sort.label()),
            "O",
            app.lib.mode == Mode::Folder || app.lib.len() > 1,
        ),
        (MenuItem::Background, format!("Fundo: {}", app.cfg.background.label()), "B", true),
        (
            MenuItem::Fullscreen,
            if app.fullscreen { "Sair da tela cheia".into() } else { "Tela cheia".into() },
            "F",
            true,
        ),
    ]
}

fn menu(app: &App, p: &mut P, w: f32, h: f32) {
    let items = menu_items(app);
    let ih = p.u(34.0);
    let pad = p.u(6.0);
    let mw = p.u(290.0);
    let mh = pad * 2.0 + ih * items.len() as f32;
    let (mut x, mut y) = app.ui.menu.unwrap_or((-1.0, -1.0));
    if x < 0.0 {
        // ancorado acima do botão "mais"
        let bh = p.u(46.0);
        x = w / 2.0 + p.u(150.0) - mw;
        y = h - p.u(18.0) - bh - p.u(8.0) - mh;
    }
    let x = x.clamp(p.u(8.0), (w - mw - p.u(8.0)).max(p.u(8.0)));
    let y = y.clamp(p.u(8.0), (h - mh - p.u(8.0)).max(p.u(8.0)));
    p.surface(x, y, mw, mh, p.u(12.0));
    let px = p.u(13.5);
    for (i, (item, label, key, enabled)) in items.iter().enumerate() {
        let iy = y + pad + ih * i as f32;
        let hit = Hit::Menu(*item);
        if *enabled {
            let kb = app.ui.menu_sel == Some(i);
            p.hl(x + pad, iy, mw - pad * 2.0, ih, p.u(7.0), hit, kb);
            p.hit(x + pad, iy, mw - pad * 2.0, ih, hit);
        }
        let c = if *enabled { FG } else { a(FG, 0.35) };
        p.text_mid(label, x + pad + p.u(10.0), iy, ih, px, c);
        if !key.is_empty() {
            let kw = p.measure(key, p.u(12.5));
            p.text_mid(
                key,
                x + mw - pad - p.u(10.0) - kw,
                iy,
                ih,
                p.u(12.5),
                a(FG_DIM, if *enabled { 1.0 } else { 0.6 }),
            );
        }
    }
}

fn human_size(b: u64) -> String {
    let b = b as f64;
    if b < 1024.0 {
        format!("{b:.0} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0).replace('.', ",")
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0).replace('.', ",")
    } else {
        format!("{:.2} GB", b / 1024.0 / 1024.0 / 1024.0).replace('.', ",")
    }
}

fn local_offset() -> i64 {
    static OFF: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        let out = std::process::Command::new("date").arg("+%z").output();
        let s = out.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        if s.len() == 5 {
            let sign = if s.starts_with('-') { -1 } else { 1 };
            let h: i64 = s[1..3].parse().unwrap_or(0);
            let m: i64 = s[3..5].parse().unwrap_or(0);
            sign * (h * 3600 + m * 60)
        } else {
            0
        }
    })
}

fn format_time(t: std::time::SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + local_offset();
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // algoritmo de Howard Hinnant (dias desde 1970 -> data civil)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{d:02}/{m:02}/{y} {:02}:{:02}", rem / 3600, (rem % 3600) / 60)
}

fn info_panel(app: &App, p: &mut P, w: f32, h: f32) {
    let Some(path) = app.lib.current() else { return };
    let margin = p.u(12.0);
    let pw = p.u(310.0).min(w - 2.0 * margin);
    let x0 = w - margin - pw;
    let y0 = margin + p.u(48.0);
    let ph = h - y0 - margin - p.u(64.0);
    if ph < p.u(120.0) {
        return;
    }
    p.surface(x0, y0, pw, ph, p.u(14.0));
    let pad = p.u(16.0);
    let top = y0 + pad;
    let mut y = top - app.ui.info_scroll * p.s;
    let label_w = p.u(98.0);
    let px = p.u(13.0);
    let row_h = p.u(22.0);
    let value_w = pw - pad * 2.0 - label_w;
    let bottom = y0 + ph - pad;

    let visible = |y: f32, h: f32| y >= top - 0.5 && y + h <= bottom + 0.5;
    let section = |p: &mut P, title: &str, y: &mut f32| {
        *y += p.u(6.0);
        if visible(*y, p.u(20.0)) {
            p.text(title, x0 + pad, *y, p.u(14.5), FG);
        }
        *y += p.u(26.0);
    };
    let row = |p: &mut P, label: &str, value: &str, y: &mut f32| {
        if !visible(*y, row_h) {
            *y += row_h;
            return;
        }
        p.text(label, x0 + pad, *y, px, FG_DIM);
        let v = p.t.ellipsize(p.r, value, px, value_w);
        p.text(&v, x0 + pad + label_w, *y, px, FG);
        *y += row_h;
    };

    section(p, "Arquivo", &mut y);
    row(p, "Nome", app.lib.current_name(), &mut y);
    let dir = path.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    let dir = if !home.is_empty() && dir.starts_with(&home) { format!("~{}", &dir[home.len()..]) } else { dir };
    row(p, "Pasta", &dir, &mut y);
    row(p, "Tamanho", &human_size(app.lib.current_size()), &mut y);
    row(p, "Modificado", &format_time(app.lib.current_mtime()), &mut y);

    let Some(d) = &app.current else { return };
    section(p, "Imagem", &mut y);
    row(p, "Formato", d.meta.format.name(), &mut y);
    let (dw, dh) = app.orient().display_size(d.meta.width, d.meta.height);
    let mp = dw as f64 * dh as f64 / 1e6;
    let dims = if mp >= 1.0 {
        format!("{dw} × {dh}  ({} MP)", format!("{mp:.1}").replace('.', ","))
    } else {
        format!("{dw} × {dh}")
    };
    row(p, "Dimensões", &dims, &mut y);
    if let Frames::Anim(v) = &d.frames {
        let total: f32 = v.iter().map(|(_, t)| t.as_secs_f32()).sum();
        row(p, "Animação", &format!("{} quadros, {} s", v.len(), format!("{total:.1}").replace('.', ",")), &mut y);
    }
    if d.meta.has_alpha {
        row(p, "Transparência", "sim", &mut y);
    }
    if !d.meta.exif.is_empty() {
        section(p, "Câmera", &mut y);
        for (k, v) in &d.meta.exif {
            row(p, k, v, &mut y);
        }
    }
    if let Some((lat, lon)) = d.meta.gps {
        section(p, "Local", &mut y);
        let coord = format!(
            "{:.5}° {}, {:.5}° {}",
            lat.abs(),
            if lat >= 0.0 { "N" } else { "S" },
            lon.abs(),
            if lon >= 0.0 { "L" } else { "O" }
        )
        .replace('.', ",");
        row(p, "Coordenadas", &coord, &mut y);
        if visible(y, p.u(28.0)) {
            let bh = p.u(28.0);
            let bw = p.chip_width("Abrir no mapa") + p.u(22.0);
            let bx = x0 + pad;
            p.hl(bx, y, bw, bh, bh / 2.0, Hit::MapLink, true);
            p.hit(bx, y, bw, bh, Hit::MapLink);
            let is = p.u(16.0);
            p.t.icon(p.r, p.b, Icon::Map, bx + p.u(10.0), y + (bh - is) / 2.0, is, FG);
            p.text_mid("Abrir no mapa", bx + p.u(32.0), y, bh, px, FG);
        }
        y += p.u(28.0 + 6.0);
    }

    // histograma
    let hh = p.u(86.0);
    section(p, "Histograma", &mut y);
    let content_end = y + hh + pad;
    // quanto dá para rolar (em px lógicos), guardado para o próximo evento de rolagem
    let overflow = ((content_end - (y0 + ph)) / p.s + app.ui.info_scroll).max(0.0);
    app.ui.info_max_scroll.set(overflow);
    if overflow > 0.0 {
        // indicador de rolagem
        let track = ph - pad * 2.0;
        let k = track / (track + overflow * p.s);
        let bar_h = (track * k).max(p.u(24.0));
        let pos = (app.ui.info_scroll / overflow).clamp(0.0, 1.0) * (track - bar_h);
        p.b.rect(x0 + pw - p.u(6.0), top + pos, p.u(3.0), bar_h, p.u(1.5), [1.0, 1.0, 1.0, 0.25]);
    }
    if !visible(y, hh) {
        return;
    }
    let hw = pw - pad * 2.0;
    let hx = x0 + pad;
    p.b.rect(hx, y, hw, hh, p.u(6.0), [1.0, 1.0, 1.0, 0.05]);
    let hist = &d.histogram;
    // normaliza pelo 2º maior valor para picos isolados não achatarem o resto
    let mut peaks: Vec<u32> = hist.iter().flat_map(|c| c[1..255].iter().copied()).collect();
    peaks.sort_unstable();
    let maxv = peaks.get(peaks.len().saturating_sub(4)).copied().unwrap_or(1).max(1) as f32;
    let bw = hw / 256.0;
    let colors = [[1.0, 0.33, 0.33, 0.55], [0.35, 0.9, 0.4, 0.55], [0.35, 0.55, 1.0, 0.6], [1.0, 1.0, 1.0, 0.35]];
    for (ch, color) in [3usize, 0, 1, 2].iter().map(|&c| (c, colors[c])) {
        for (i, &count) in hist[ch].iter().enumerate() {
            let v = (count as f32 / maxv).min(1.0);
            if v <= 0.0 {
                continue;
            }
            let bh = v * (hh - p.u(4.0));
            p.b.rect(hx + i as f32 * bw, y + hh - bh, bw.max(1.0), bh, 0.0, color);
        }
    }
}

fn crop_overlay(app: &App, p: &mut P) {
    let Some(e) = &app.edit else { return };
    if e.tool != Tool::Crop {
        return;
    }
    let Some([cx, cy, cw, ch]) = app.crop_screen() else { return };
    let (z, ix, iy) = app.effective();
    let o = app.origin(z, ix, iy);
    let (dw, dh) = app.disp_size();
    let (ix0, iy0, iw, ih) = (o.0, o.1, dw * z, dh * z);
    let shade = [0.0, 0.0, 0.0, 0.58];
    p.b.rect(ix0, iy0, iw, cy - iy0, 0.0, shade);
    p.b.rect(ix0, cy + ch, iw, iy0 + ih - (cy + ch), 0.0, shade);
    p.b.rect(ix0, cy, cx - ix0, ch, 0.0, shade);
    p.b.rect(cx + cw, cy, ix0 + iw - (cx + cw), ch, 0.0, shade);
    let lw = p.u(1.0).max(1.0);
    let white = [1.0, 1.0, 1.0, 0.9];
    p.b.rect(cx, cy, cw, lw, 0.0, white);
    p.b.rect(cx, cy + ch - lw, cw, lw, 0.0, white);
    p.b.rect(cx, cy, lw, ch, 0.0, white);
    p.b.rect(cx + cw - lw, cy, lw, ch, 0.0, white);
    if matches!(app.ui.drag, Drag::Crop { .. }) {
        // regra dos terços enquanto arrasta
        for k in [1.0, 2.0] {
            p.b.rect(cx + cw * k / 3.0, cy, lw, ch, 0.0, [1.0, 1.0, 1.0, 0.45]);
            p.b.rect(cx, cy + ch * k / 3.0, cw, lw, 0.0, [1.0, 1.0, 1.0, 0.45]);
        }
    }
    let hs = p.u(12.0);
    for (hx, hy) in [
        (cx, cy),
        (cx + cw, cy),
        (cx, cy + ch),
        (cx + cw, cy + ch),
        (cx + cw / 2.0, cy),
        (cx + cw / 2.0, cy + ch),
        (cx, cy + ch / 2.0),
        (cx + cw, cy + ch / 2.0),
    ] {
        p.b.shadow(hx - hs / 2.0, hy - hs / 2.0, hs, hs, hs / 2.0, p.u(3.0), [0.0, 0.0, 0.0, 0.5]);
        p.b.rect(hx - hs / 2.0, hy - hs / 2.0, hs, hs, hs / 2.0, [1.0, 1.0, 1.0, 1.0]);
    }
}

fn edit_bars(app: &App, p: &mut P, w: f32, h: f32) {
    let Some(e) = &app.edit else { return };
    let margin = p.u(16.0);
    let bh = p.u(46.0);
    let pad = p.u(5.0);
    let ch = p.u(36.0);
    let px = p.u(13.5);

    // barra principal: ferramentas + cancelar/salvar
    let tabs = [
        (Tool::Crop, Icon::Crop, "Recortar"),
        (Tool::Resize, Icon::Resize, "Tamanho"),
        (Tool::Adjust, Icon::Adjust, "Ajustes"),
    ];
    let tab_ws: Vec<f32> = tabs.iter().map(|(_, _, l)| p.measure(l, px) + p.u(20.0 + 26.0)).collect();
    let cancel_w = p.chip_width("Cancelar");
    let save_w = p.chip_width("Salvar como…");
    let total = pad * 2.0 + tab_ws.iter().sum::<f32>() + p.u(16.0) + cancel_w + save_w + p.u(4.0);
    let x0 = (w - total) / 2.0;
    let y0 = h - margin - bh;
    p.surface(x0, y0, total, bh, bh / 2.0);
    let by = y0 + (bh - ch) / 2.0;
    let mut x = x0 + pad;
    for ((tool, icon, label), tw) in tabs.iter().zip(&tab_ws) {
        let hit = Hit::EditTab(*tool);
        p.hl(x, by, *tw, ch, ch / 2.0, hit, e.tool == *tool);
        p.hit(x, by, *tw, ch, hit);
        let is = p.u(18.0);
        p.t.icon(p.r, p.b, *icon, x + p.u(12.0), by + (ch - is) / 2.0, is, FG);
        p.text_mid(label, x + p.u(12.0 + 26.0), by, ch, px, FG);
        x += tw;
    }
    x += p.u(16.0);
    x += p.chip("Cancelar", x, by, ch, Hit::EditCancel, false, false);
    x += p.u(4.0);
    p.chip("Salvar como…", x, by, ch, Hit::EditSave, false, true);

    // painel da ferramenta
    let panel_h = p.u(app.edit_panel_height());
    let py = y0 - p.u(10.0) - panel_h;
    let ppad = p.u(8.0);
    match e.tool {
        Tool::Crop => {
            let dims = {
                let c = e.crop_px();
                format!("{} × {}", c[2], c[3])
            };
            let chip_ws: Vec<f32> = ASPECTS.iter().map(|(l, _)| p.chip_width(l)).collect();
            let dims_w = p.measure(&dims, px) + p.u(28.0);
            let pw_total = ppad * 2.0 + chip_ws.iter().sum::<f32>() + dims_w;
            let px0 = (w - pw_total) / 2.0;
            p.surface(px0, py, pw_total, panel_h, panel_h / 2.0);
            let cy = py + (panel_h - ch) / 2.0;
            let mut x = px0 + ppad;
            for (i, (label, _)) in ASPECTS.iter().enumerate() {
                x += p.chip(label, x, cy, ch, Hit::Aspect(i), e.aspect == i, false);
            }
            p.text_mid(&dims, x + p.u(14.0), py, panel_h, px, FG_DIM);
        }
        Tool::Resize => {
            let (ow, oh) = e.output_size();
            let row1 = py + ppad;
            let row2 = row1 + ch + p.u(4.0);
            let field_text = match &e.field {
                Some(t) => format!("{t}|"),
                None => e.long_edge.to_string(),
            };
            let field_w = p.u(86.0);
            let chips_w: f32 = RESIZE_PRESETS.iter().map(|v| p.chip_width(&format!("{v}%"))).sum();
            let result = format!("resultado: {ow} × {oh} px");
            let res_w = p.measure(&result, px) + p.u(16.0);
            let label = "Lado maior";
            let label_w = p.measure(label, px) + p.u(10.0);
            let q_label = "Qualidade JPEG";
            let q_label_w = p.measure(q_label, px) + p.u(16.0);
            let q_w: f32 = QUALITIES.iter().map(|q| p.chip_width(&q.to_string())).sum();
            let row1_w = chips_w + p.u(16.0) + label_w + field_w + res_w;
            let row2_w = q_label_w + q_w;
            let pw_total = ppad * 2.0 + row1_w.max(row2_w) + p.u(8.0);
            let px0 = (w - pw_total) / 2.0;
            p.surface(px0, py, pw_total, panel_h, p.u(22.0));
            let mut x = px0 + ppad;
            let crop_long = e.crop_long();
            for (i, v) in RESIZE_PRESETS.iter().enumerate() {
                let target = (crop_long as f32 * *v as f32 / 100.0).round() as u32;
                x += p.chip(
                    &format!("{v}%"),
                    x,
                    row1,
                    ch,
                    Hit::ResizePreset(i),
                    e.long_edge == target && e.field.is_none(),
                    false,
                );
            }
            x += p.u(16.0);
            p.text_mid(label, x, row1, ch, px, FG_DIM);
            x += label_w;
            let focused = e.field.is_some();
            p.b.rect(
                x,
                row1 + p.u(2.0),
                field_w,
                ch - p.u(4.0),
                p.u(8.0),
                if focused { [1.0, 1.0, 1.0, 0.2] } else { [1.0, 1.0, 1.0, 0.1] },
            );
            if focused {
                let lw = p.u(1.5);
                let fy = row1 + p.u(2.0);
                let fh = ch - p.u(4.0);
                p.b.rect(x, fy + fh - lw, field_w, lw, 0.0, ACCENT);
            }
            p.hit(x, row1, field_w, ch, Hit::ResizeField);
            p.text_mid(&field_text, x + p.u(10.0), row1, ch, px, FG);
            x += field_w + p.u(10.0);
            p.text_mid(&result, x, row1, ch, px, FG_DIM);

            let mut x = px0 + ppad + p.u(10.0);
            p.text_mid(q_label, x, row2, ch, px, FG_DIM);
            x += q_label_w;
            for (i, q) in QUALITIES.iter().enumerate() {
                x += p.chip(&q.to_string(), x, row2, ch, Hit::Quality(i), app.quality_idx == i, false);
            }
        }
        Tool::Adjust => {
            let col_w = p.u(320.0);
            let btn_w = p.chip_width("Redefinir").max(p.chip_width("Auto"));
            let pw_total = ppad * 2.0 + col_w * 2.0 + p.u(12.0) + btn_w;
            let px0 = (w - pw_total) / 2.0;
            p.surface(px0, py, pw_total, panel_h, p.u(22.0));
            let row_h = p.u(36.0);
            let top = py + (panel_h - row_h * 3.0) / 2.0;
            let label_w = p.u(98.0);
            let val_w = p.u(44.0);
            for (i, (label, lo, hi)) in SLIDERS.iter().enumerate() {
                let col = i / 3;
                let rowi = i % 3;
                let x = px0 + ppad + p.u(10.0) + col as f32 * col_w;
                let y = top + rowi as f32 * row_h;
                p.text_mid(label, x, y, row_h, px, FG_DIM);
                let tx = x + label_w;
                let tw = col_w - label_w - val_w - p.u(20.0);
                let hit = Hit::Slider(i);
                p.hit(tx, y, tw, row_h, hit);
                let pad8 = p.u(8.0);
                let track_x = tx + pad8;
                let track_w = tw - pad8 * 2.0;
                let ty = y + row_h / 2.0;
                p.b.rect(track_x, ty - p.u(2.0), track_w, p.u(4.0), p.u(2.0), [1.0, 1.0, 1.0, 0.18]);
                let v = e.adjust[i];
                let t = (v - lo) / (hi - lo);
                let zero = (0.0 - lo) / (hi - lo);
                let (a0, a1) = if t < zero { (t, zero) } else { (zero, t) };
                p.b.rect(track_x + track_w * a0, ty - p.u(2.0), track_w * (a1 - a0), p.u(4.0), p.u(2.0), ACCENT);
                let kx = track_x + track_w * t;
                let ks = p.u(16.0);
                let active = p.hover == Some(hit) || matches!(app.ui.drag, Drag::Slider(j) if j == i);
                p.b.shadow(kx - ks / 2.0, ty - ks / 2.0, ks, ks, ks / 2.0, p.u(3.0), [0.0, 0.0, 0.0, 0.4]);
                p.b.rect(
                    kx - ks / 2.0,
                    ty - ks / 2.0,
                    ks,
                    ks,
                    ks / 2.0,
                    if active { [1.0, 1.0, 1.0, 1.0] } else { [0.92, 0.92, 0.94, 1.0] },
                );
                let vs = if v.abs() < 0.005 { "0".to_string() } else { format!("{:+.0}", v / (hi - lo) * 200.0) };
                p.text_mid(&vs, tx + tw + p.u(8.0), y, row_h, px, FG);
            }
            let bx = px0 + ppad + col_w * 2.0 + p.u(8.0);
            let by1 = top + p.u(4.0);
            p.chip("Auto", bx, by1, ch, Hit::AdjAuto, false, false);
            p.chip("Redefinir", bx, by1 + row_h * 2.0, ch, Hit::AdjReset, false, false);
        }
    }
}

fn toast(app: &App, p: &mut P, w: f32) {
    let msg = match (&app.busy, &app.ui.toast) {
        (Some(b), _) => b.clone(),
        (None, Some((m, _))) => m.clone(),
        _ => return,
    };
    let fade = match &app.ui.toast {
        Some((_, until)) if app.busy.is_none() => {
            let left = until.saturating_duration_since(Instant::now()).as_secs_f32();
            (left / 0.3).min(1.0)
        }
        _ => 1.0,
    };
    let px = p.u(13.5);
    let m = p.t.ellipsize(p.r, &msg, px, w * 0.8);
    let tw = p.measure(&m, px) + p.u(32.0);
    let th = p.u(36.0);
    let x = (w - tw) / 2.0;
    let y = p.u(70.0);
    p.alpha = fade;
    p.b.shadow(x, y + p.u(2.0), tw, th, th / 2.0, p.u(10.0), a(SHADOW, fade));
    p.b.rect(x, y, tw, th, th / 2.0, a(OSD_BG, fade));
    p.text_mid(&m, x + p.u(16.0), y, th, px, FG);
}
