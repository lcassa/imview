//! Renderização com OpenGL ES 3: a imagem (em tiles, com mipmaps), o fundo e a camada de UI.
//!
//! Zoom e pan só mudam a geometria: nenhum pixel é reprocessado na CPU.

use std::sync::Arc;

use glow::HasContext;

use crate::decode::{Decoded, Frames, Pixels};
use crate::orient::Orient;

const IMG_VS: &str = r#"#version 300 es
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_uv;
uniform vec2 u_screen;
uniform float u_flip;
out vec2 v_uv;
void main() {
    v_uv = a_uv;
    vec2 ndc = a_pos / u_screen * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y * u_flip, 0.0, 1.0);
}
"#;

const IMG_FS: &str = r#"#version 300 es
precision highp float;
in vec2 v_uv;
uniform sampler2D u_tex;
uniform int u_bg;            // 0 = cor sólida, 1 = xadrez, 2 = sem fundo (exportação)
uniform vec3 u_bgcolor;
uniform float u_checker;     // lado do quadrado do xadrez, em pixels
uniform float u_opacity;
uniform vec4 u_adj1;         // exposição, brilho, contraste, saturação
uniform vec4 u_adj2;         // temperatura, tonalidade, ativo, -
out vec4 o;

vec3 adjust(vec3 c) {
    // exposição em espaço linear (aproximação gama 2.2)
    vec3 lin = pow(max(c, 0.0), vec3(2.2)) * exp2(u_adj1.x);
    c = pow(lin, vec3(1.0 / 2.2));
    c += u_adj1.y * 0.25;
    c = (c - 0.5) * (1.0 + u_adj1.z) + 0.5;
    float l = dot(c, vec3(0.2126, 0.7152, 0.0722));
    c = mix(vec3(l), c, 1.0 + u_adj1.w);
    c.r += u_adj2.x * 0.08;
    c.b -= u_adj2.x * 0.08;
    c.g -= u_adj2.y * 0.08;
    return clamp(c, 0.0, 1.0);
}

void main() {
    vec4 c = texture(u_tex, v_uv);
    if (u_adj2.z > 0.5) c.rgb = adjust(c.rgb);
    if (u_bg == 2) { o = c; return; }
    vec3 bg = u_bgcolor;
    if (u_bg == 1) {
        vec2 q = floor(gl_FragCoord.xy / u_checker);
        bg = mod(q.x + q.y, 2.0) < 1.0 ? vec3(0.80) : vec3(0.62);
    }
    o = vec4(mix(bg, c.rgb, c.a), u_opacity);
}
"#;

const UI_VS: &str = r#"#version 300 es
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec2 a_local;
layout(location = 4) in vec2 a_half;
layout(location = 5) in vec3 a_extra;   // raio, tipo, suavidade
uniform vec2 u_screen;
out vec2 v_uv;
out vec4 v_color;
out vec2 v_local;
out vec2 v_half;
out vec3 v_extra;
void main() {
    v_uv = a_uv; v_color = a_color; v_local = a_local; v_half = a_half; v_extra = a_extra;
    vec2 ndc = a_pos / u_screen * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
"#;

const UI_FS: &str = r#"#version 300 es
precision highp float;
in vec2 v_uv;
in vec4 v_color;
in vec2 v_local;
in vec2 v_half;
in vec3 v_extra;
uniform sampler2D u_atlas;
out vec4 o;
void main() {
    float a;
    if (v_extra.y < 0.5) {
        // retângulo arredondado por SDF, com borda suave (antialias ou sombra)
        vec2 q = abs(v_local) - v_half + v_extra.x;
        float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - v_extra.x;
        float s = max(v_extra.z, 0.5);
        a = clamp(0.5 - d / (2.0 * s), 0.0, 1.0);
        if (v_extra.z > 0.5) a = 1.0 - smoothstep(-s, s, d);
    } else {
        a = texture(u_atlas, v_uv).r;
    }
    o = vec4(v_color.rgb, v_color.a * a);
}
"#;

pub const ATLAS_SIZE: i32 = 2048;
const UI_STRIDE: usize = 15;

/// Lista de quads da interface, montada a cada frame.
#[derive(Default)]
pub struct Batch {
    pub v: Vec<f32>,
}

impl Batch {
    pub fn clear(&mut self) {
        self.v.clear();
    }

    #[allow(clippy::too_many_arguments)]
    fn quad(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        uv: [f32; 4],
        color: [f32; 4],
        radius: f32,
        kind: f32,
        soft: f32,
        pad: f32,
    ) {
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let (hw, hh) = (w / 2.0, h / 2.0);
        let (x0, y0, x1, y1) = (x - pad, y - pad, x + w + pad, y + h + pad);
        let (u0, v0, u1, v1) = (uv[0], uv[1], uv[2], uv[3]);
        let corners = [(x0, y0, u0, v0), (x1, y0, u1, v0), (x1, y1, u1, v1), (x0, y1, u0, v1)];
        for &i in &[0usize, 1, 2, 0, 2, 3] {
            let (px, py, u, v) = corners[i];
            self.v.extend_from_slice(&[
                px,
                py,
                u,
                v,
                color[0],
                color[1],
                color[2],
                color[3],
                px - cx,
                py - cy,
                hw,
                hh,
                radius,
                kind,
                soft,
            ]);
        }
    }

    /// Retângulo arredondado preenchido.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: [f32; 4]) {
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        self.quad(x, y, w, h, [0.0; 4], color, r, 0.0, 0.0, 1.0);
    }

    /// Sombra suave em volta de um retângulo arredondado.
    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, blur: f32, color: [f32; 4]) {
        let r = radius.min(w / 2.0).min(h / 2.0);
        self.quad(x, y, w, h, [0.0; 4], color, r, 0.0, blur, blur * 2.0);
    }

    /// Quad texturizado com a máscara do atlas (glifos e ícones).
    pub fn mask(&mut self, x: f32, y: f32, w: f32, h: f32, uv: [f32; 4], color: [f32; 4]) {
        self.quad(x, y, w, h, uv, color, 0.0, 1.0, 0.0, 0.0);
    }
}

struct Tile {
    tex: glow::Texture,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

struct ImageTex {
    /// Identidade do `Arc<Decoded>` que originou a textura.
    id: usize,
    frame: usize,
    src_w: u32,
    src_h: u32,
    tiles: Vec<Tile>,
    /// Quantos tiles já estão na GPU (upload progressivo).
    uploaded: usize,
    last_used: u64,
}

/// Como desenhar a imagem atual.
pub struct ImageDraw<'a> {
    pub decoded: &'a Arc<Decoded>,
    pub frame: usize,
    pub orient: Orient,
    /// Posição na tela (px físicos) do canto (0,0) da imagem exibida (já orientada).
    pub origin: (f32, f32),
    /// Pixels físicos por pixel da imagem original.
    pub zoom: f32,
    pub opacity: f32,
    pub adjust: Option<[f32; 6]>,
    /// Recorte em coordenadas da imagem exibida (x, y, w, h); None = imagem inteira.
    pub clip: Option<[f32; 4]>,
}

pub struct Renderer {
    pub gl: glow::Context,
    img_prog: glow::Program,
    ui_prog: glow::Program,
    img_vao: glow::VertexArray,
    img_vbo: glow::Buffer,
    ui_vao: glow::VertexArray,
    ui_vbo: glow::Buffer,
    pub atlas: glow::Texture,
    textures: Vec<ImageTex>,
    tick: u64,
    max_tex: u32,
    screen: (u32, u32),
    force_nearest: bool,
}

unsafe fn compile(gl: &glow::Context, vs: &str, fs: &str) -> Result<glow::Program, String> {
    let prog = gl.create_program()?;
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, vs), (glow::FRAGMENT_SHADER, fs)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, src);
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            return Err(gl.get_shader_info_log(s));
        }
        gl.attach_shader(prog, s);
        shaders.push(s);
    }
    gl.link_program(prog);
    if !gl.get_program_link_status(prog) {
        return Err(gl.get_program_info_log(prog));
    }
    for s in shaders {
        gl.detach_shader(prog, s);
        gl.delete_shader(s);
    }
    Ok(prog)
}

impl Renderer {
    pub fn new(gl: glow::Context) -> Result<Renderer, String> {
        unsafe {
            let img_prog = compile(&gl, IMG_VS, IMG_FS)?;
            let ui_prog = compile(&gl, UI_VS, UI_FS)?;

            let img_vao = gl.create_vertex_array()?;
            let img_vbo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(img_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(img_vbo));
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 16, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, 16, 8);

            let ui_vao = gl.create_vertex_array()?;
            let ui_vbo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(ui_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(ui_vbo));
            let stride = (UI_STRIDE * 4) as i32;
            for (loc, size, off) in [(0u32, 2i32, 0i32), (1, 2, 2), (2, 4, 4), (3, 2, 8), (4, 2, 10), (5, 3, 12)] {
                gl.enable_vertex_attrib_array(loc);
                gl.vertex_attrib_pointer_f32(loc, size, glow::FLOAT, false, stride, off * 4);
            }
            gl.bind_vertex_array(None);

            let atlas = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(atlas));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::R8 as i32,
                ATLAS_SIZE,
                ATLAS_SIZE,
                0,
                glow::RED,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&vec![0u8; (ATLAS_SIZE * ATLAS_SIZE) as usize])),
            );
            for (p, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
            }

            let max_tex = (gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) as u32).clamp(2048, 16384);
            Ok(Renderer {
                gl,
                img_prog,
                ui_prog,
                img_vao,
                img_vbo,
                ui_vao,
                ui_vbo,
                atlas,
                textures: Vec::new(),
                tick: 0,
                max_tex,
                screen: (1, 1),
                force_nearest: false,
            })
        }
    }

    pub fn atlas_upload(&self, x: i32, y: i32, w: i32, h: i32, data: &[u8]) {
        unsafe {
            let gl = &self.gl;
            gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
            gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 0);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                x,
                y,
                w,
                h,
                glow::RED,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(data)),
            );
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        }
    }

    pub fn begin(&mut self, w: u32, h: u32, bg: [f32; 3]) {
        self.screen = (w.max(1), h.max(1));
        self.tick += 1;
        unsafe {
            let gl = &self.gl;
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, w as i32, h as i32);
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_color(bg[0], bg[1], bg[2], 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    /// Garante que a imagem (e o quadro pedido) está inteira na GPU. Retorna o índice da textura.
    pub fn ensure(&mut self, d: &Arc<Decoded>, frame: usize) -> usize {
        let i = self.slot(d, frame);
        let px = frame_pixels(d, self.textures[i].frame);
        while self.textures[i].uploaded < self.textures[i].tiles.len() {
            self.upload_tile(i, px);
        }
        i
    }

    /// Sobe tiles da imagem até estourar o orçamento de tempo. Retorna true quando completa.
    pub fn upload_step(&mut self, d: &Arc<Decoded>, budget: std::time::Duration) -> bool {
        let t = std::time::Instant::now();
        let i = self.slot(d, 0);
        let px = frame_pixels(d, self.textures[i].frame);
        while self.textures[i].uploaded < self.textures[i].tiles.len() {
            self.upload_tile(i, px);
            if t.elapsed() >= budget {
                break;
            }
        }
        self.textures[i].uploaded == self.textures[i].tiles.len()
    }

    pub fn is_complete(&self, d: &Arc<Decoded>) -> bool {
        let id = Arc::as_ptr(d) as usize;
        self.textures.iter().any(|t| t.id == id && t.uploaded == t.tiles.len())
    }

    pub fn has_texture(&self, d: &Arc<Decoded>) -> bool {
        self.is_complete(d)
    }

    /// Encontra ou cria a textura (sem subir pixels, exceto troca de quadro de animação).
    fn slot(&mut self, d: &Arc<Decoded>, frame: usize) -> usize {
        let id = Arc::as_ptr(d) as usize;
        let frame = match &d.frames {
            Frames::Still(_) => 0,
            Frames::Anim(v) => frame % v.len(),
        };
        self.tick += 1;
        if let Some(i) = self.textures.iter().position(|t| t.id == id) {
            self.textures[i].last_used = self.tick;
            if self.textures[i].frame != frame {
                self.textures[i].frame = frame;
                self.textures[i].uploaded = 0;
            }
            return i;
        }
        // poucas texturas: atual (reduzida e original), vizinhas e a anterior (crossfade)
        while self.textures.len() >= 6 {
            let (i, _) = self.textures.iter().enumerate().min_by_key(|(_, t)| t.last_used).unwrap();
            let t = self.textures.swap_remove(i);
            unsafe {
                for tile in t.tiles {
                    self.gl.delete_texture(tile.tex);
                }
            }
        }
        let px = frame_pixels(d, frame);
        // tiles de 2048: cada passo do upload progressivo cabe num frame
        let tile = self.max_tex.min(2048);
        let mut tiles = Vec::new();
        let mut y = 0;
        while y < px.height {
            let h = tile.min(px.height - y);
            let mut x = 0;
            while x < px.width {
                let w = tile.min(px.width - x);
                unsafe {
                    let tex = self.gl.create_texture().expect("falha ao criar textura");
                    tiles.push(Tile { tex, x, y, w, h });
                }
                x += w;
            }
            y += h;
        }
        self.textures.push(ImageTex {
            id,
            frame,
            src_w: px.width,
            src_h: px.height,
            tiles,
            uploaded: 0,
            last_used: self.tick,
        });
        self.textures.len() - 1
    }

    fn upload_tile(&mut self, i: usize, px: &Pixels) {
        let t = &mut self.textures[i];
        let k = t.uploaded;
        let tile = &t.tiles[k];
        let gl = &self.gl;
        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, px.width as i32);
            gl.bind_texture(glow::TEXTURE_2D, Some(tile.tex));
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, tile.x as i32);
            gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, tile.y as i32);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                tile.w as i32,
                tile.h as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&px.rgba)),
            );
            gl.generate_mipmap(glow::TEXTURE_2D);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
            gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 0);
        }
        t.uploaded += 1;
    }

    /// Desenha a imagem. `bg`: 0 cor, 1 xadrez, 2 sem fundo.
    pub fn draw_image(&mut self, d: &ImageDraw, bg: i32, bg_color: [f32; 3], checker: f32, flip_y: bool) {
        let i = self.ensure(d.decoded, d.frame);
        let meta = &d.decoded.meta;
        let (mw, mh) = (meta.width as f32, meta.height as f32);
        let t = &self.textures[i];
        // pixels decodificados -> pixels da imagem original
        let (sx, sy) = (mw / t.src_w as f32, mh / t.src_h as f32);
        // amostragem: mipmaps ao reduzir; pixels nítidos a partir de 2x
        let texel_zoom = d.zoom * sx.max(sy);
        let (mag, min) = if self.force_nearest {
            (glow::NEAREST, glow::NEAREST)
        } else {
            (
                if texel_zoom >= 2.0 { glow::NEAREST } else { glow::LINEAR },
                if texel_zoom < 0.999 { glow::LINEAR_MIPMAP_LINEAR } else { glow::LINEAR },
            )
        };

        let mut verts: Vec<f32> = Vec::with_capacity(t.tiles.len() * 24);
        let clip = d.clip;
        for tile in &t.tiles {
            let (x0, y0) = (tile.x as f32 * sx, tile.y as f32 * sy);
            let (x1, y1) = ((tile.x + tile.w) as f32 * sx, (tile.y + tile.h) as f32 * sy);
            let corners = [(x0, y0, 0.0, 0.0), (x1, y0, 1.0, 0.0), (x1, y1, 1.0, 1.0), (x0, y1, 0.0, 1.0)];
            let mapped: Vec<(f32, f32, f32, f32)> = corners
                .iter()
                .map(|&(x, y, u, v)| {
                    let (dx, dy) = d.orient.map(mw, mh, x, y);
                    (d.origin.0 + dx * d.zoom, d.origin.1 + dy * d.zoom, u, v)
                })
                .collect();
            for &k in &[0usize, 1, 2, 0, 2, 3] {
                let (x, y, u, v) = mapped[k];
                verts.extend_from_slice(&[x, y, u, v]);
            }
        }

        let gl = &self.gl;
        unsafe {
            gl.use_program(Some(self.img_prog));
            let loc = |n: &str| gl.get_uniform_location(self.img_prog, n);
            gl.uniform_2_f32(loc("u_screen").as_ref(), self.screen.0 as f32, self.screen.1 as f32);
            gl.uniform_1_f32(loc("u_flip").as_ref(), if flip_y { -1.0 } else { 1.0 });
            gl.uniform_1_i32(loc("u_tex").as_ref(), 0);
            gl.uniform_1_i32(loc("u_bg").as_ref(), bg);
            gl.uniform_3_f32(loc("u_bgcolor").as_ref(), bg_color[0], bg_color[1], bg_color[2]);
            gl.uniform_1_f32(loc("u_checker").as_ref(), checker.max(1.0));
            gl.uniform_1_f32(loc("u_opacity").as_ref(), d.opacity);
            let a = d.adjust.unwrap_or([0.0; 6]);
            gl.uniform_4_f32(loc("u_adj1").as_ref(), a[0], a[1], a[2], a[3]);
            gl.uniform_4_f32(loc("u_adj2").as_ref(), a[4], a[5], if d.adjust.is_some() { 1.0 } else { 0.0 }, 0.0);

            if let Some([cx, cy, cw, ch]) = clip {
                // recorte em coordenadas da imagem exibida -> retângulo de tela
                let x = d.origin.0 + cx * d.zoom;
                let y = d.origin.1 + cy * d.zoom;
                let (w, h) = (cw * d.zoom, ch * d.zoom);
                let sy = if flip_y { y } else { self.screen.1 as f32 - (y + h) };
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(x.round() as i32, sy.round() as i32, w.round() as i32, h.round() as i32);
            }
            if d.opacity < 1.0 {
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            } else {
                gl.disable(glow::BLEND);
            }
            gl.bind_vertex_array(Some(self.img_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.img_vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes_of(&verts), glow::STREAM_DRAW);
            gl.active_texture(glow::TEXTURE0);
            for (k, tile) in t.tiles.iter().enumerate() {
                gl.bind_texture(glow::TEXTURE_2D, Some(tile.tex));
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, mag as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, min as i32);
                gl.draw_arrays(glow::TRIANGLES, (k * 6) as i32, 6);
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
        }
    }

    pub fn draw_ui(&mut self, batch: &Batch) {
        if batch.v.is_empty() {
            return;
        }
        let gl = &self.gl;
        unsafe {
            gl.use_program(Some(self.ui_prog));
            gl.uniform_2_f32(
                gl.get_uniform_location(self.ui_prog, "u_screen").as_ref(),
                self.screen.0 as f32,
                self.screen.1 as f32,
            );
            gl.uniform_1_i32(gl.get_uniform_location(self.ui_prog, "u_atlas").as_ref(), 0);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
            gl.enable(glow::BLEND);
            gl.blend_func_separate(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.bind_vertex_array(Some(self.ui_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.ui_vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes_of(&batch.v), glow::STREAM_DRAW);
            gl.draw_arrays(glow::TRIANGLES, 0, (batch.v.len() / UI_STRIDE) as i32);
            gl.disable(glow::BLEND);
        }
    }

    /// Renderiza a imagem orientada, recortada e ajustada em resolução 1:1 e devolve RGBA.
    /// É o mesmo shader da tela, então o arquivo salvo é idêntico à pré-visualização.
    pub fn export(
        &mut self,
        decoded: &Arc<Decoded>,
        orient: Orient,
        crop: [u32; 4],
        adjust: Option<[f32; 6]>,
    ) -> Result<Pixels, String> {
        let [cx, cy, cw, ch] = crop;
        if cw == 0 || ch == 0 {
            return Err("recorte vazio".into());
        }
        let tile = self.max_tex.min(4096);
        let mut out = vec![0u8; cw as usize * ch as usize * 4];
        let saved_screen = self.screen;
        unsafe {
            let fbo_tex = self.gl.create_texture()?;
            self.gl.bind_texture(glow::TEXTURE_2D, Some(fbo_tex));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                tile as i32,
                tile as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            let fbo = self.gl.create_framebuffer()?;
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            self.gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(fbo_tex),
                0,
            );
            if self.gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                self.gl.delete_framebuffer(fbo);
                self.gl.delete_texture(fbo_tex);
                return Err("framebuffer incompleto".into());
            }
            let mut row_buf = vec![0u8; tile as usize * tile as usize * 4];
            let mut ty = 0;
            while ty < ch {
                let th = tile.min(ch - ty);
                let mut tx = 0;
                while tx < cw {
                    let tw = tile.min(cw - tx);
                    self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                    self.gl.viewport(0, 0, tw as i32, th as i32);
                    self.screen = (tw, th);
                    self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
                    self.gl.clear(glow::COLOR_BUFFER_BIT);
                    let draw = ImageDraw {
                        decoded,
                        frame: 0,
                        orient,
                        origin: (-((cx + tx) as f32), -((cy + ty) as f32)),
                        zoom: 1.0,
                        opacity: 1.0,
                        adjust,
                        clip: None,
                    };
                    self.draw_image_raw(&draw);
                    self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                    self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
                    self.gl.read_pixels(
                        0,
                        0,
                        tw as i32,
                        th as i32,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut row_buf[..(tw * th * 4) as usize])),
                    );
                    // com u_flip = -1 a linha 0 do FBO já é a linha de cima
                    for r in 0..th as usize {
                        let src = &row_buf[r * tw as usize * 4..(r + 1) * tw as usize * 4];
                        let dst_off = ((ty as usize + r) * cw as usize + tx as usize) * 4;
                        out[dst_off..dst_off + tw as usize * 4].copy_from_slice(src);
                    }
                    tx += tw;
                }
                ty += th;
            }
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.delete_framebuffer(fbo);
            self.gl.delete_texture(fbo_tex);
        }
        self.screen = saved_screen;
        Ok(Pixels { width: cw, height: ch, rgba: out })
    }

    /// Desenho 1:1 para exportação: amostragem exata (NEAREST), sem fundo, com y invertido
    /// para que a linha 0 lida do FBO seja a linha de cima.
    fn draw_image_raw(&mut self, d: &ImageDraw) {
        self.force_nearest = true;
        self.draw_image(d, 2, [0.0; 3], 1.0, true);
        self.force_nearest = false;
    }
}

fn frame_pixels(d: &Decoded, frame: usize) -> &Pixels {
    match &d.frames {
        Frames::Still(p) => p,
        Frames::Anim(v) => &v[frame % v.len()].0,
    }
}

fn bytes_of(v: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}
