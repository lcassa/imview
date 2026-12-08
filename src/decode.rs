//! Decodificação. Sempre produz RGBA8 sem aplicar a orientação EXIF (a GPU aplica).
//!
//! JPEG usa a libjpeg-turbo do sistema e pode decodificar já reduzido (1/2, 1/4, 1/8 direto
//! do DCT), o que deixa a primeira imagem muito rápida. Os outros formatos usam decoders Rust.

use std::io::{BufReader, Cursor};
use std::path::Path;
use std::time::Duration;

use crate::orient::Orient;

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub enum Frames {
    Still(Pixels),
    /// Quadros já compostos no tamanho do canvas, com a duração de cada um.
    Anim(Vec<(Pixels, Duration)>),
}

impl Frames {
    pub fn first(&self) -> &Pixels {
        match self {
            Frames::Still(p) => p,
            Frames::Anim(v) => &v[0].0,
        }
    }
    pub fn bytes(&self) -> usize {
        match self {
            Frames::Still(p) => p.rgba.len(),
            Frames::Anim(v) => v.iter().map(|(p, _)| p.rgba.len()).sum(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    WebP,
    Bmp,
    Tiff,
    Svg,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Jpeg => "JPEG",
            Format::Png => "PNG",
            Format::Gif => "GIF",
            Format::WebP => "WebP",
            Format::Bmp => "BMP",
            Format::Tiff => "TIFF",
            Format::Svg => "SVG",
        }
    }
}

/// Informações da imagem, independentes da resolução decodificada.
#[derive(Clone, Debug)]
pub struct Meta {
    pub format: Format,
    /// Dimensões da imagem de origem, antes da orientação.
    pub width: u32,
    pub height: u32,
    pub orient: Orient,
    pub has_alpha: bool,
    /// Pares (rótulo, valor) do EXIF já formatados para exibição.
    pub exif: Vec<(String, String)>,
    /// Latitude e longitude em graus decimais.
    pub gps: Option<(f64, f64)>,
}

pub struct Decoded {
    pub meta: Meta,
    pub frames: Frames,
    /// true quando os pixels estão na resolução original.
    pub full: bool,
    /// Histograma R, G, B e luminância (256 faixas cada).
    pub histogram: Box<[[u32; 256]; 4]>,
}

pub fn sniff(head: &[u8], path: &Path) -> Option<Format> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(Format::Jpeg);
    }
    if head.starts_with(b"\x89PNG") {
        return Some(Format::Png);
    }
    if head.starts_with(b"GIF8") {
        return Some(Format::Gif);
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some(Format::WebP);
    }
    if head.starts_with(b"BM") {
        return Some(Format::Bmp);
    }
    if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        return Some(Format::Tiff);
    }
    let ext_svg = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"))
        .unwrap_or(false);
    let text = String::from_utf8_lossy(&head[..head.len().min(1024)]);
    if text.contains("<svg") || (ext_svg && (text.contains("<?xml") || head.starts_with(&[0x1F, 0x8B]))) {
        return Some(Format::Svg);
    }
    None
}

/// Decodifica `path`. Com `fit = Some((w, h))` (tamanho da tela em pixels físicos), formatos que
/// suportam isso são decodificados reduzidos, só o suficiente para cobrir a tela.
pub fn decode(path: &Path, fit: Option<(u32, u32)>) -> Result<Decoded, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let format = sniff(&data, path).ok_or_else(|| "formato não suportado".to_string())?;
    let (exif, gps, exif_orient) = read_exif(&data, format);

    let (frames, width, height, has_alpha, full) = match format {
        Format::Jpeg => {
            let (px, w, h, full) = decode_jpeg(&data, fit, exif_orient)?;
            (Frames::Still(px), w, h, false, full)
        }
        Format::Svg => {
            let px = decode_svg(&data, fit)?;
            let (w, h) = (px.width, px.height);
            (Frames::Still(px), w, h, true, true)
        }
        Format::Gif | Format::WebP => {
            let (frames, alpha) = decode_animated(&data, format)?;
            let first = frames.first();
            let (w, h) = (first.width, first.height);
            (frames, w, h, alpha, true)
        }
        Format::Png | Format::Bmp | Format::Tiff => {
            let (px, alpha) = decode_generic(&data, format)?;
            let (w, h) = (px.width, px.height);
            (Frames::Still(px), w, h, alpha, true)
        }
    };

    let histogram = histogram(frames.first());
    Ok(Decoded {
        meta: Meta { format, width, height, orient: exif_orient, has_alpha, exif, gps },
        frames,
        full,
        histogram,
    })
}

fn decode_jpeg(data: &[u8], fit: Option<(u32, u32)>, orient: Orient) -> Result<(Pixels, u32, u32, bool), String> {
    use turbojpeg::{Colorspace, Decompressor, Image, PixelFormat, ScalingFactor};
    let mut d = Decompressor::new().map_err(|e| e.to_string())?;
    let header = d.read_header(data).map_err(|e| e.to_string())?;
    let (w, h) = (header.width, header.height);

    // menor fator de redução que ainda cobre o tamanho "ajustado à tela"
    let mut factor = ScalingFactor::ONE;
    if let Some((tw, th)) = fit {
        let (dw, dh) = orient.display_size(w as u32, h as u32);
        let s = (tw as f64 / dw as f64).min(th as f64 / dh as f64);
        if s < 1.0 {
            let mut best = (1.0f64, ScalingFactor::ONE);
            for f in Decompressor::supported_scaling_factors() {
                let v = f.num() as f64 / f.denom() as f64;
                if v >= s && v < best.0 {
                    best = (v, f);
                }
            }
            factor = best.1;
        }
    }
    d.set_scaling_factor(factor).map_err(|e| e.to_string())?;
    let scaled = header.scaled(factor);
    let (sw, sh) = (scaled.width, scaled.height);
    let full = sw == w && sh == h;

    let cmyk = matches!(header.colorspace, Colorspace::CMYK | Colorspace::YCCK);
    let mut out = vec![0u8; sw * sh * 4];
    let format = if cmyk { PixelFormat::CMYK } else { PixelFormat::RGBA };
    d.decompress(data, Image { pixels: out.as_mut_slice(), width: sw, pitch: sw * 4, height: sh, format })
        .map_err(|e| e.to_string())?;
    if cmyk {
        // JPEGs CMYK (Adobe) guardam os valores invertidos
        for px in out.as_chunks_mut::<4>().0 {
            let (c, m, y, k) = (px[0] as u32, px[1] as u32, px[2] as u32, px[3] as u32);
            px[0] = (c * k / 255) as u8;
            px[1] = (m * k / 255) as u8;
            px[2] = (y * k / 255) as u8;
            px[3] = 255;
        }
    }
    Ok((Pixels { width: sw as u32, height: sh as u32, rgba: out }, w as u32, h as u32, full))
}

fn image_format(f: Format) -> image::ImageFormat {
    match f {
        Format::Png => image::ImageFormat::Png,
        Format::Gif => image::ImageFormat::Gif,
        Format::WebP => image::ImageFormat::WebP,
        Format::Bmp => image::ImageFormat::Bmp,
        Format::Tiff => image::ImageFormat::Tiff,
        Format::Jpeg => image::ImageFormat::Jpeg,
        Format::Svg => unreachable!(),
    }
}

fn decode_generic(data: &[u8], format: Format) -> Result<(Pixels, bool), String> {
    let mut reader = image::ImageReader::with_format(Cursor::new(data), image_format(format));
    reader.no_limits();
    let img = reader.decode().map_err(|e| e.to_string())?;
    let alpha = img.color().has_alpha();
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((Pixels { width: w, height: h, rgba: rgba.into_raw() }, alpha))
}

/// Limite de memória para guardar todos os quadros de uma animação.
const ANIM_BUDGET: usize = 768 << 20;

fn decode_animated(data: &[u8], format: Format) -> Result<(Frames, bool), String> {
    use image::AnimationDecoder;
    let frames: Box<dyn Iterator<Item = image::ImageResult<image::Frame>>> = match format {
        Format::Gif => {
            let dec =
                image::codecs::gif::GifDecoder::new(BufReader::new(Cursor::new(data))).map_err(|e| e.to_string())?;
            Box::new(dec.into_frames())
        }
        _ => {
            let dec =
                image::codecs::webp::WebPDecoder::new(BufReader::new(Cursor::new(data))).map_err(|e| e.to_string())?;
            if !dec.has_animation() {
                let (px, alpha) = decode_generic(data, format)?;
                return Ok((Frames::Still(px), alpha));
            }
            Box::new(dec.into_frames())
        }
    };
    let mut out: Vec<(Pixels, Duration)> = Vec::new();
    let mut total = 0usize;
    for f in frames {
        let f = f.map_err(|e| e.to_string())?;
        let (num, den) = f.delay().numer_denom_ms();
        let ms = num.checked_div(den).unwrap_or(100);
        // navegadores tratam atrasos muito curtos como 100 ms
        let ms = if ms < 20 { 100 } else { ms };
        let buf = f.into_buffer();
        let (w, h) = buf.dimensions();
        total += buf.len();
        out.push((Pixels { width: w, height: h, rgba: buf.into_raw() }, Duration::from_millis(ms as u64)));
        if total > ANIM_BUDGET {
            out.truncate(1);
            break;
        }
    }
    if out.is_empty() {
        return Err("animação sem quadros".into());
    }
    let alpha = true;
    if out.len() == 1 {
        let (p, _) = out.pop().unwrap();
        return Ok((Frames::Still(p), alpha));
    }
    Ok((Frames::Anim(out), alpha))
}

fn decode_svg(data: &[u8], fit: Option<(u32, u32)>) -> Result<Pixels, String> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(data, &usvg::Options::default(), &usvg::Resolvers::default())
        .map_err(|e| e.to_string())?;
    let size = tree.size();
    let (iw, ih) = (size.width().max(1.0), size.height().max(1.0));
    // renderiza pelo menos no tamanho intrínseco e com folga para zoom 2x da tela
    let (tw, th) = fit.unwrap_or((2048, 2048));
    let fit_scale = (tw as f32 / iw).min(th as f32 / ih);
    let mut scale = (fit_scale * 2.0).max(1.0);
    let max_side = 8192.0;
    scale = scale.min(max_side / iw.max(ih));
    let (w, h) = ((iw * scale).round().max(1.0) as u32, (ih * scale).round().max(1.0) as u32);
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("SVG grande demais")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    // tiny-skia usa alfa pré-multiplicado; o renderizador espera alfa direto
    let mut rgba = pixmap.take();
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Ok(Pixels { width: w, height: h, rgba })
}

fn histogram(p: &Pixels) -> Box<[[u32; 256]; 4]> {
    let mut hist = Box::new([[0u32; 256]; 4]);
    let n = (p.width as usize) * (p.height as usize);
    // amostra no máximo ~2 milhões de pixels
    let step = (n / 2_000_000).max(1);
    for px in p.rgba.as_chunks::<4>().0.iter().step_by(step) {
        if px[3] == 0 {
            continue;
        }
        let (r, g, b) = (px[0], px[1], px[2]);
        hist[0][r as usize] += 1;
        hist[1][g as usize] += 1;
        hist[2][b as usize] += 1;
        let l = (r as u32 * 54 + g as u32 * 183 + b as u32 * 19) >> 8;
        hist[3][l.min(255) as usize] += 1;
    }
    hist
}

type ExifInfo = (Vec<(String, String)>, Option<(f64, f64)>, Orient);

fn read_exif(data: &[u8], format: Format) -> ExifInfo {
    let mut out = Vec::new();
    if matches!(format, Format::Gif | Format::Bmp | Format::Svg) {
        return (out, None, Orient::IDENTITY);
    }
    let Ok(ex) = exif::Reader::new().read_from_container(&mut Cursor::new(data)) else {
        return (out, None, Orient::IDENTITY);
    };
    use exif::{In, Tag, Value};
    let get = |t: Tag| ex.get_field(t, In::PRIMARY);
    let text = |t: Tag| -> Option<String> {
        let f = get(t)?;
        let s = match &f.value {
            Value::Ascii(v) => {
                v.iter().map(|b| String::from_utf8_lossy(b).trim().to_string()).collect::<Vec<_>>().join(" ")
            }
            _ => f.display_value().with_unit(&ex).to_string(),
        };
        let s = s.trim().trim_matches('"').trim().to_string();
        (!s.is_empty()).then_some(s)
    };

    let orient = get(Tag::Orientation).and_then(|f| f.value.get_uint(0)).map(Orient::from_exif).unwrap_or_default();

    let make = text(Tag::Make).unwrap_or_default();
    let model = text(Tag::Model).unwrap_or_default();
    let camera = if !make.is_empty() && model.to_lowercase().starts_with(&make.to_lowercase()) {
        model
    } else {
        format!("{make} {model}").trim().to_string()
    };
    if !camera.is_empty() {
        out.push(("Câmera".into(), camera));
    }
    if let Some(v) = text(Tag::LensModel) {
        out.push(("Lente".into(), v));
    }
    let rational = |t: Tag| -> Option<f64> {
        match &get(t)?.value {
            Value::Rational(v) if !v.is_empty() && v[0].denom != 0 => Some(v[0].to_f64()),
            _ => None,
        }
    };
    if let Some(f) = rational(Tag::FNumber) {
        out.push(("Abertura".into(), format!("ƒ/{}", trim_float(f, 1))));
    }
    if let Some(Value::Rational(v)) = get(Tag::ExposureTime).map(|f| &f.value) {
        if let Some(r) = v.first().filter(|r| r.denom != 0 && r.num != 0) {
            let secs = r.to_f64();
            let s = if secs >= 1.0 {
                format!("{} s", trim_float(secs, 1))
            } else {
                format!("1/{} s", (1.0 / secs).round())
            };
            out.push(("Exposição".into(), s));
        }
    }
    if let Some(iso) = get(Tag::PhotographicSensitivity).and_then(|f| f.value.get_uint(0)) {
        out.push(("ISO".into(), iso.to_string()));
    }
    if let Some(f) = rational(Tag::FocalLength) {
        let mut s = format!("{} mm", trim_float(f, 1));
        if let Some(f35) = get(Tag::FocalLengthIn35mmFilm).and_then(|f| f.value.get_uint(0)) {
            if f35 > 0 && (f35 as f64 - f).abs() > 0.5 {
                s += &format!(" ({f35} mm equiv.)");
            }
        }
        out.push(("Distância focal".into(), s));
    }
    if let Some(v) = text(Tag::DateTimeOriginal).or_else(|| text(Tag::DateTime)) {
        out.push(("Data da foto".into(), format_exif_date(&v)));
    }
    if let Some(v) = text(Tag::Software) {
        out.push(("Software".into(), v));
    }

    let coord = |t: Tag, r: Tag| -> Option<f64> {
        let Value::Rational(v) = &get(t)?.value else { return None };
        if v.len() < 3 || v.iter().any(|x| x.denom == 0) {
            return None;
        }
        let deg = v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0;
        let neg = text(r).map(|s| s.starts_with('S') || s.starts_with('W')).unwrap_or(false);
        Some(if neg { -deg } else { deg })
    };
    let gps = match (coord(Tag::GPSLatitude, Tag::GPSLatitudeRef), coord(Tag::GPSLongitude, Tag::GPSLongitudeRef)) {
        (Some(lat), Some(lon)) if lat.abs() <= 90.0 && lon.abs() <= 180.0 && (lat, lon) != (0.0, 0.0) => {
            Some((lat, lon))
        }
        _ => None,
    };
    (out, gps, orient)
}

fn trim_float(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// "2024:05:17 14:03:22" -> "17/05/2024 14:03"
fn format_exif_date(s: &str) -> String {
    let parts: Vec<&str> = s.split([':', ' ']).collect();
    if parts.len() >= 5 {
        format!("{}/{}/{} {}:{}", parts[2], parts[1], parts[0], parts[3], parts[4])
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffing() {
        let p = Path::new("x");
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0], p), Some(Format::Jpeg));
        assert_eq!(sniff(b"\x89PNG\r\n", p), Some(Format::Png));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 ", p), Some(Format::WebP));
        assert_eq!(sniff(b"<?xml version=\"1.0\"?><svg>", p), Some(Format::Svg));
        assert_eq!(sniff(b"hello", p), None);
    }

    #[test]
    fn dates() {
        assert_eq!(format_exif_date("2024:05:17 14:03:22"), "17/05/2024 14:03");
    }

    #[test]
    fn png_roundtrip_and_scaled_jpeg() {
        let dir = std::env::temp_dir().join(format!("imview-dec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = image::RgbaImage::from_fn(64, 32, |x, y| image::Rgba([x as u8 * 4, y as u8 * 8, 0, 200]));
        let png = dir.join("a.png");
        img.save(&png).unwrap();
        let d = decode(&png, None).unwrap();
        assert_eq!((d.meta.width, d.meta.height), (64, 32));
        assert!(d.meta.has_alpha && d.full);
        assert_eq!(d.frames.first().rgba[..4], [0, 0, 0, 200]);

        // JPEG 800x400 pedido para caber em 100x100 -> decodifica a 1/8
        let rgb: Vec<u8> = (0..800 * 400 * 3).map(|i| (i % 251) as u8).collect();
        let jpeg = turbojpeg::compress(
            turbojpeg::Image {
                pixels: rgb.as_slice(),
                width: 800,
                pitch: 2400,
                height: 400,
                format: turbojpeg::PixelFormat::RGB,
            },
            90,
            turbojpeg::Subsamp::Sub2x2,
        )
        .unwrap();
        let jp = dir.join("b.jpg");
        std::fs::write(&jp, &*jpeg).unwrap();
        let d = decode(&jp, Some((100, 100))).unwrap();
        assert_eq!((d.meta.width, d.meta.height), (800, 400));
        assert_eq!(d.frames.first().width, 100);
        assert!(!d.full);
        let d = decode(&jp, None).unwrap();
        assert!(d.full && d.frames.first().width == 800);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
