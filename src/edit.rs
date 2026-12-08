//! Edição: recorte, redimensionamento, ajustes, codificação e rotação JPEG sem perda.

use std::path::Path;

use crate::decode::{Meta, Pixels};
use crate::orient::Orient;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Crop,
    Resize,
    Adjust,
}

pub const ASPECTS: [(&str, Option<(f32, f32)>); 6] = [
    ("Livre", None),
    ("Original", Some((0.0, 0.0))),
    ("1:1", Some((1.0, 1.0))),
    ("4:3", Some((4.0, 3.0))),
    ("3:2", Some((3.0, 2.0))),
    ("16:9", Some((16.0, 9.0))),
];

pub const RESIZE_PRESETS: [u32; 4] = [25, 50, 75, 100];

pub const SLIDERS: [(&str, f32, f32); 6] = [
    ("Exposição", -2.0, 2.0),
    ("Brilho", -1.0, 1.0),
    ("Contraste", -1.0, 1.0),
    ("Saturação", -1.0, 1.0),
    ("Temperatura", -1.0, 1.0),
    ("Tonalidade", -1.0, 1.0),
];

#[derive(Clone, Debug)]
pub struct EditState {
    pub tool: Tool,
    /// Recorte em coordenadas da imagem exibida (orientada), em pixels originais.
    pub crop: [f32; 4],
    pub aspect: usize,
    /// Lado maior da imagem final, em px (depois do recorte).
    pub long_edge: u32,
    /// Texto sendo digitado no campo de tamanho (Some = campo com foco).
    pub field: Option<String>,
    pub adjust: [f32; 6],
}

impl EditState {
    pub fn new(display_w: u32, display_h: u32) -> EditState {
        EditState {
            tool: Tool::Crop,
            crop: [0.0, 0.0, display_w as f32, display_h as f32],
            aspect: 0,
            long_edge: display_w.max(display_h),
            field: None,
            adjust: [0.0; 6],
        }
    }

    pub fn crop_px(&self) -> [u32; 4] {
        let [x, y, w, h] = self.crop;
        [x.round() as u32, y.round() as u32, w.round().max(1.0) as u32, h.round().max(1.0) as u32]
    }

    pub fn crop_long(&self) -> u32 {
        let c = self.crop_px();
        c[2].max(c[3])
    }

    /// Tamanho final (depois do recorte e do redimensionamento).
    pub fn output_size(&self) -> (u32, u32) {
        let [_, _, w, h] = self.crop_px();
        let long = w.max(h) as f32;
        let k = (self.long_edge as f32 / long).min(1.0);
        (((w as f32) * k).round().max(1.0) as u32, ((h as f32) * k).round().max(1.0) as u32)
    }

    pub fn has_adjust(&self) -> bool {
        self.adjust.iter().any(|v| v.abs() > 1e-3)
    }

    pub fn adjust_uniform(&self) -> Option<[f32; 6]> {
        self.has_adjust().then_some(self.adjust)
    }

    /// Aplica a proporção escolhida ao recorte atual, centralizado.
    pub fn apply_aspect(&mut self, display_w: f32, display_h: f32) {
        let Some(ratio) = self.ratio(display_w, display_h) else { return };
        let [x, y, w, h] = self.crop;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let (mut nw, mut nh) = (w, w / ratio);
        if nh > h {
            nh = h;
            nw = h * ratio;
        }
        let nx = (cx - nw / 2.0).clamp(0.0, display_w - nw);
        let ny = (cy - nh / 2.0).clamp(0.0, display_h - nh);
        self.crop = [nx, ny, nw, nh];
        self.long_edge = self.crop_long();
    }

    pub fn ratio(&self, display_w: f32, display_h: f32) -> Option<f32> {
        match ASPECTS[self.aspect].1 {
            None => None,
            Some((0.0, 0.0)) => Some(display_w / display_h),
            Some((a, b)) => {
                // segue a orientação do recorte atual (paisagem ou retrato)
                let r = a / b;
                if self.crop[3] > self.crop[2] && r > 1.0 {
                    Some(1.0 / r)
                } else {
                    Some(r)
                }
            }
        }
    }

    /// Ajuste automático simples, a partir do histograma de luminância.
    pub fn auto(&mut self, hist: &[[u32; 256]; 4]) {
        let l = &hist[3];
        let total: u64 = l.iter().map(|&v| v as u64).sum();
        if total == 0 {
            return;
        }
        let pct = |p: f64| -> f32 {
            let mut acc = 0u64;
            for (i, &v) in l.iter().enumerate() {
                acc += v as u64;
                if acc as f64 >= total as f64 * p {
                    return i as f32 / 255.0;
                }
            }
            1.0
        };
        let (lo, hi, mid) = (pct(0.01), pct(0.99), pct(0.5));
        let range = (hi - lo).max(0.05);
        // estica o contraste para ocupar a faixa e puxa a mediana para perto de 0,45
        self.adjust[2] = (1.0 / range - 1.0).clamp(0.0, 0.6);
        self.adjust[0] = ((0.45f32 / mid.max(0.02)).log2() * 0.6).clamp(-1.0, 1.0);
        self.adjust[1] = 0.0;
        // saturação levemente maior em fotos apagadas
        let (r, g, b) = (mean(&hist[0]), mean(&hist[1]), mean(&hist[2]));
        let spread = (r - g).abs().max((g - b).abs()).max((r - b).abs());
        self.adjust[3] = if spread < 0.03 { 0.15 } else { 0.05 };
        // balanço de branco: aproxima azul e vermelho
        self.adjust[4] = ((b - r) * 4.0).clamp(-0.5, 0.5);
    }
}

fn mean(h: &[u32; 256]) -> f32 {
    let total: u64 = h.iter().map(|&v| v as u64).sum();
    if total == 0 {
        return 0.0;
    }
    let s: u64 = h.iter().enumerate().map(|(i, &v)| i as u64 * v as u64).sum();
    s as f32 / total as f32 / 255.0
}

/// Redimensiona com Lanczos3 (SIMD).
pub fn resize(px: Pixels, w: u32, h: u32) -> Result<Pixels, String> {
    if (w, h) == (px.width, px.height) {
        return Ok(px);
    }
    use fast_image_resize as fr;
    let src =
        fr::images::Image::from_vec_u8(px.width, px.height, px.rgba, fr::PixelType::U8x4).map_err(|e| e.to_string())?;
    let mut dst = fr::images::Image::new(w, h, fr::PixelType::U8x4);
    let mut r = fr::Resizer::new();
    let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Lanczos3));
    r.resize(&src, &mut dst, &opts).map_err(|e| e.to_string())?;
    Ok(Pixels { width: w, height: h, rgba: dst.into_vec() })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OutFormat {
    Jpeg,
    Png,
}

pub fn format_for(path: &Path) -> OutFormat {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("png") => OutFormat::Png,
        _ => OutFormat::Jpeg,
    }
}

/// Codifica e grava de forma atômica (arquivo temporário + rename).
pub fn encode_and_write(px: &Pixels, path: &Path, quality: u8, exif_from: Option<&[u8]>) -> Result<(), String> {
    let bytes = match format_for(path) {
        OutFormat::Png => encode_png(px)?,
        OutFormat::Jpeg => {
            // JPEG não tem alfa: compõe sobre branco
            let mut rgb = Vec::with_capacity(px.rgba.len() / 4 * 3);
            for p in px.rgba.as_chunks::<4>().0 {
                let a = p[3] as u32;
                for c in &p[..3] {
                    rgb.push(((*c as u32 * a + 255 * (255 - a)) / 255) as u8);
                }
            }
            let img = turbojpeg::Image {
                pixels: rgb.as_slice(),
                width: px.width as usize,
                pitch: px.width as usize * 3,
                height: px.height as usize,
                format: turbojpeg::PixelFormat::RGB,
            };
            let mut c = turbojpeg::Compressor::new().map_err(|e| e.to_string())?;
            c.set_quality(quality as i32).map_err(|e| e.to_string())?;
            c.set_subsamp(if quality >= 90 { turbojpeg::Subsamp::None } else { turbojpeg::Subsamp::Sub2x2 })
                .map_err(|e| e.to_string())?;
            c.set_optimize(true).map_err(|e| e.to_string())?;
            let out = c.compress_to_vec(img).map_err(|e| e.to_string())?;
            match exif_from.and_then(jpeg_exif_segment) {
                Some(mut seg) => {
                    // a imagem já sai orientada: a tag volta a 1
                    set_orientation_in_segment(&mut seg, 1);
                    let mut v = Vec::with_capacity(out.len() + seg.len());
                    v.extend_from_slice(&out[..2]);
                    v.extend_from_slice(&seg);
                    v.extend_from_slice(&out[2..]);
                    v
                }
                None => out,
            }
        }
    };
    write_atomic(path, &bytes)
}

pub fn encode_png(px: &Pixels) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, px.width, px.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&px.rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.imview-tmp"));
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    // preserva as permissões do arquivo substituído
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Segmento APP1 "Exif" completo (marcador incluído) de um JPEG.
pub fn jpeg_exif_segment(data: &[u8]) -> Option<Vec<u8>> {
    let (start, len) = find_exif(data)?;
    Some(data[start..start + len].to_vec())
}

/// (início do marcador APP1, tamanho total do segmento)
fn find_exif(data: &[u8]) -> Option<(usize, usize)> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            return None;
        }
        let marker = data[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        if marker == 0xE1 && data.get(i + 4..i + 10) == Some(b"Exif\0\0") {
            if i + 2 + len > data.len() {
                return None;
            }
            return Some((i, len + 2));
        }
        i += 2 + len;
    }
    None
}

/// Troca o valor da tag Orientation (0x0112) dentro de um segmento APP1 Exif.
/// Retorna false se a tag não existir.
pub fn set_orientation_in_segment(seg: &mut [u8], value: u16) -> bool {
    // FF E1 len(2) "Exif\0\0" e então o cabeçalho TIFF
    let t = 10;
    if seg.len() < t + 8 {
        return false;
    }
    let le = &seg[t..t + 2] == b"II";
    let rd16 = |b: &[u8], o: usize| -> Option<u16> {
        let s = b.get(o..o + 2)?;
        Some(if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) })
    };
    let rd32 = |b: &[u8], o: usize| -> Option<u32> {
        let s = b.get(o..o + 4)?;
        Some(if le {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };
    let Some(ifd0) = rd32(seg, t + 4) else { return false };
    let ifd = t + ifd0 as usize;
    let Some(count) = rd16(seg, ifd) else { return false };
    for k in 0..count as usize {
        let e = ifd + 2 + k * 12;
        if rd16(seg, e) == Some(0x0112) && rd16(seg, e + 2) == Some(3) {
            let bytes = if le { value.to_le_bytes() } else { value.to_be_bytes() };
            if let Some(dst) = seg.get_mut(e + 8..e + 10) {
                dst.copy_from_slice(&bytes);
                return true;
            }
        }
    }
    false
}

/// Grava a orientação total de forma lossless. Primeiro tenta a transformação perfeita do
/// libjpeg-turbo (blocos DCT reordenados); se as bordas não estiverem alinhadas aos blocos,
/// só reescreve a tag EXIF Orientation. Retorna a descrição do método usado.
pub fn save_jpeg_rotation(path: &Path, meta: &Meta, user: Orient) -> Result<&'static str, String> {
    let total = meta.orient.then(user);
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    use turbojpeg::{Transform, TransformOp};
    let op = match (total.rot, total.flip) {
        (0, false) => TransformOp::None,
        (0, true) => TransformOp::Hflip,
        (1, false) => TransformOp::Rot90,
        (2, false) => TransformOp::Rot180,
        (3, false) => TransformOp::Rot270,
        (2, true) => TransformOp::Vflip,
        (1, true) => TransformOp::Transverse,
        (3, true) => TransformOp::Transpose,
        _ => TransformOp::None,
    };
    let mut t = Transform::op(op);
    t.perfect = true;
    match turbojpeg::transform(&t, &data) {
        Ok(out) => {
            let mut out = out.to_vec();
            if let Some((s, l)) = find_exif(&out) {
                set_orientation_in_segment(&mut out[s..s + l], 1);
            }
            write_atomic(path, &out)?;
            Ok("blocos DCT reorganizados")
        }
        Err(_) => {
            // bordas parciais: grava só a orientação no EXIF (também sem perda)
            let mut out = data;
            let Some((s, l)) = find_exif(&out) else {
                return Err("dimensões não alinhadas e sem EXIF para gravar a orientação".into());
            };
            if !set_orientation_in_segment(&mut out[s..s + l], total.to_exif() as u16) {
                return Err("a imagem não tem a tag de orientação no EXIF".into());
            }
            write_atomic(path, &out)?;
            Ok("tag de orientação do EXIF")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exif_jpeg(orientation: u16) -> Vec<u8> {
        // JPEG 32x16 com APP1 Exif mínimo (big-endian) contendo só a Orientation
        let rgb = vec![128u8; 32 * 16 * 3];
        let jpg = turbojpeg::compress(
            turbojpeg::Image {
                pixels: rgb.as_slice(),
                width: 32,
                pitch: 96,
                height: 16,
                format: turbojpeg::PixelFormat::RGB,
            },
            90,
            turbojpeg::Subsamp::Sub2x2,
        )
        .unwrap();
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        tiff.extend_from_slice(&1u16.to_be_bytes());
        tiff.extend_from_slice(&0x0112u16.to_be_bytes());
        tiff.extend_from_slice(&3u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let mut seg = vec![0xFF, 0xE1];
        seg.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
        seg.extend_from_slice(b"Exif\0\0");
        seg.extend_from_slice(&tiff);
        let mut out = jpg[..2].to_vec();
        out.extend_from_slice(&seg);
        out.extend_from_slice(&jpg[2..]);
        out
    }

    #[test]
    fn orientation_patch() {
        let mut j = exif_jpeg(6);
        let (s, l) = find_exif(&j).unwrap();
        assert!(set_orientation_in_segment(&mut j[s..s + l], 1));
        let ex = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(&j)).unwrap();
        let o = ex.get_field(exif::Tag::Orientation, exif::In::PRIMARY).unwrap();
        assert_eq!(o.value.get_uint(0), Some(1));
    }

    #[test]
    fn lossless_rotation_swaps_dims() {
        let dir = std::env::temp_dir().join(format!("imview-rot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("r.jpg");
        std::fs::write(&p, exif_jpeg(1)).unwrap();
        let meta = crate::decode::decode(&p, None).unwrap().meta;
        let how = save_jpeg_rotation(&p, &meta, Orient::IDENTITY.rotated(true)).unwrap();
        assert_eq!(how, "blocos DCT reorganizados");
        let d = crate::decode::decode(&p, None).unwrap();
        assert_eq!((d.meta.width, d.meta.height), (16, 32));
        assert!(d.meta.orient.is_identity());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crop_and_output_size() {
        let mut e = EditState::new(4000, 3000);
        e.aspect = 2; // 1:1
        e.apply_aspect(4000.0, 3000.0);
        assert_eq!(e.crop_px(), [500, 0, 3000, 3000]);
        e.long_edge = 1000;
        assert_eq!(e.output_size(), (1000, 1000));
    }
}
