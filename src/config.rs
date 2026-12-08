//! Configuração em `~/.config/imview/config`, formato `chave = valor`.

use std::path::PathBuf;

use crate::library::SortKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    Dark,
    Light,
    Checker,
}

impl Background {
    pub fn next(self) -> Self {
        match self {
            Background::Dark => Background::Light,
            Background::Light => Background::Checker,
            Background::Checker => Background::Dark,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Background::Dark => "dark",
            Background::Light => "light",
            Background::Checker => "checker",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Background::Dark => "escuro",
            Background::Light => "claro",
            Background::Checker => "xadrez",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub background: Background,
    pub sort: SortKey,
    /// Intervalo do slideshow em segundos.
    pub slideshow_interval: f32,
    /// Comando para definir o papel de parede quando o portal não existe; `%f` vira o caminho.
    pub wallpaper_cmd: Option<String>,
    /// Qualidade padrão ao salvar JPEG.
    pub jpeg_quality: u8,
    /// Memória máxima do cache de imagens decodificadas, em MB.
    pub cache_mb: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            background: Background::Dark,
            sort: SortKey::Name,
            slideshow_interval: 5.0,
            wallpaper_cmd: None,
            jpeg_quality: 90,
            cache_mb: 512,
        }
    }
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("imview").join("config"))
}

impl Config {
    pub fn load() -> Config {
        let mut c = Config::default();
        let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else { return c };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "background" => {
                    c.background = match v {
                        "light" => Background::Light,
                        "checker" => Background::Checker,
                        _ => Background::Dark,
                    }
                }
                "sort" => c.sort = SortKey::parse(v).unwrap_or(SortKey::Name),
                "slideshow_interval" => c.slideshow_interval = v.parse().unwrap_or(5.0f32).clamp(1.0, 600.0),
                "wallpaper_cmd" if !v.is_empty() => c.wallpaper_cmd = Some(v.to_string()),
                "jpeg_quality" => c.jpeg_quality = v.parse().unwrap_or(90u8).clamp(1, 100),
                "cache_mb" => c.cache_mb = v.parse().unwrap_or(512usize).clamp(64, 16384),
                _ => {}
            }
        }
        c
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut s = String::from("# imview — configuração\n");
        s += &format!("background = {}\n", self.background.key());
        s += &format!("sort = {}\n", self.sort.key());
        s += &format!("slideshow_interval = {}\n", self.slideshow_interval);
        s += &format!("jpeg_quality = {}\n", self.jpeg_quality);
        s += &format!("cache_mb = {}\n", self.cache_mb);
        match &self.wallpaper_cmd {
            Some(cmd) => s += &format!("wallpaper_cmd = {cmd}\n"),
            None => s += "# wallpaper_cmd = swww img %f\n",
        }
        let _ = std::fs::write(p, s);
    }
}
