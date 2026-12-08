//! Lista de navegação: a pasta inteira (um arquivo aberto) ou só a seleção (dois ou mais).

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const EXTENSIONS: [&str; 9] = ["jpg", "jpeg", "jpe", "png", "gif", "webp", "bmp", "tif", "tiff"];
const SVG_EXTENSIONS: [&str; 2] = ["svg", "svgz"];

pub fn is_supported(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| EXTENSIONS.iter().chain(SVG_EXTENSIONS.iter()).any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Date,
    Size,
}

impl SortKey {
    pub fn next(self) -> Self {
        match self {
            SortKey::Name => SortKey::Date,
            SortKey::Date => SortKey::Size,
            SortKey::Size => SortKey::Name,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "nome",
            SortKey::Date => "data",
            SortKey::Size => "tamanho",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "name" => Some(SortKey::Name),
            "date" => Some(SortKey::Date),
            "size" => Some(SortKey::Size),
            _ => None,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Date => "date",
            SortKey::Size => "size",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Navega por todas as imagens da pasta do arquivo aberto.
    Folder,
    /// Navega só pelos arquivos que foram abertos juntos.
    Selection,
}

struct Item {
    path: PathBuf,
    name: String,
    mtime: SystemTime,
    size: u64,
}

impl Item {
    fn new(path: PathBuf) -> Self {
        let meta = std::fs::metadata(&path).ok();
        Item {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            mtime: meta.as_ref().and_then(|m| m.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH),
            size: meta.map(|m| m.len()).unwrap_or(0),
            path,
        }
    }
}

pub struct Library {
    items: Vec<Item>,
    idx: usize,
    pub mode: Mode,
    pub sort: SortKey,
    /// Pasta monitorada no modo Folder e seu mtime, para detectar mudanças.
    folder: Option<(PathBuf, Option<SystemTime>)>,
}

/// Ordenação "natural" (img2 < img10), sem diferenciar maiúsculas.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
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

fn scan_dir(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file() && is_supported(p)).collect())
        .unwrap_or_default()
}

fn dir_mtime(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

/// Normaliza um argumento: aceita caminhos e URIs `file://` (com escapes %XX).
pub fn path_from_arg(arg: &str) -> PathBuf {
    let p = match arg.strip_prefix("file://") {
        Some(rest) => {
            // file://host/caminho: descarta o host (normalmente vazio ou localhost)
            let rest = match rest.find('/') {
                Some(i) => &rest[i..],
                None => rest,
            };
            PathBuf::from(percent_decode(rest))
        }
        None => PathBuf::from(arg),
    };
    std::fs::canonicalize(&p).unwrap_or(p)
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Library {
    /// Monta a lista a partir dos caminhos abertos.
    /// - Um arquivo: a pasta inteira, começando nele.
    /// - Dois ou mais arquivos (ou alguma pasta): só a seleção; pastas viram as imagens que contêm.
    pub fn new(paths: Vec<PathBuf>, sort: SortKey) -> Library {
        let mut lib = Library { items: Vec::new(), idx: 0, mode: Mode::Folder, sort, folder: None };
        lib.open(paths);
        lib
    }

    pub fn open(&mut self, paths: Vec<PathBuf>) {
        let single_file = paths.len() == 1 && !paths[0].is_dir();
        if single_file {
            let file = paths.into_iter().next().unwrap();
            let dir = file.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
            let mut files = scan_dir(&dir);
            if !files.iter().any(|p| p == &file) {
                files.push(file.clone());
            }
            self.mode = Mode::Folder;
            self.items = files.into_iter().map(Item::new).collect();
            self.folder = Some((dir.clone(), dir_mtime(&dir)));
            self.sort_items();
            self.idx = self.items.iter().position(|i| i.path == file).unwrap_or(0);
        } else {
            let mut files = Vec::new();
            for p in paths {
                if p.is_dir() {
                    let mut inner = scan_dir(&p);
                    inner.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
                    files.extend(inner);
                } else if !files.contains(&p) {
                    files.push(p);
                }
            }
            let first = files.first().cloned();
            self.mode = Mode::Selection;
            self.items = files.into_iter().map(Item::new).collect();
            self.folder = None;
            self.sort_items();
            self.idx = first.and_then(|f| self.items.iter().position(|i| i.path == f)).unwrap_or(0);
        }
    }

    fn sort_items(&mut self) {
        let key = self.sort;
        self.items.sort_by(|a, b| match key {
            SortKey::Name => natural_cmp(&a.name, &b.name),
            // data: mais recentes primeiro, como nos gerenciadores de fotos
            SortKey::Date => b.mtime.cmp(&a.mtime).then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Size => b.size.cmp(&a.size).then_with(|| natural_cmp(&a.name, &b.name)),
        });
    }

    pub fn set_sort(&mut self, sort: SortKey) {
        let cur = self.current().map(Path::to_path_buf);
        self.sort = sort;
        self.sort_items();
        if let Some(cur) = cur {
            self.idx = self.items.iter().position(|i| i.path == cur).unwrap_or(0);
        }
    }

    /// Reexamina a pasta se ela mudou (chamado ao ganhar foco). Retorna true se a lista mudou.
    pub fn refresh_if_changed(&mut self) -> bool {
        let Some((dir, old)) = self.folder.clone() else { return false };
        let now = dir_mtime(&dir);
        if now == old {
            return false;
        }
        let cur = self.current().map(Path::to_path_buf);
        let mut files = scan_dir(&dir);
        if let Some(c) = &cur {
            if c.exists() && !files.contains(c) {
                files.push(c.clone());
            }
        }
        self.items = files.into_iter().map(Item::new).collect();
        self.folder = Some((dir, now));
        self.sort_items();
        let old_idx = self.idx;
        self.idx = cur
            .and_then(|c| self.items.iter().position(|i| i.path == c))
            .unwrap_or(old_idx.min(self.items.len().saturating_sub(1)));
        true
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn index(&self) -> usize {
        self.idx
    }
    pub fn current(&self) -> Option<&Path> {
        self.items.get(self.idx).map(|i| i.path.as_path())
    }
    pub fn current_name(&self) -> &str {
        self.items.get(self.idx).map(|i| i.name.as_str()).unwrap_or("")
    }
    pub fn current_size(&self) -> u64 {
        self.items.get(self.idx).map(|i| i.size).unwrap_or(0)
    }
    pub fn current_mtime(&self) -> SystemTime {
        self.items.get(self.idx).map(|i| i.mtime).unwrap_or(SystemTime::UNIX_EPOCH)
    }
    /// Caminho relativo ao atual (delta pode ser negativo), com volta circular.
    pub fn neighbor(&self, delta: isize) -> Option<&Path> {
        let n = self.items.len() as isize;
        if n == 0 {
            return None;
        }
        let i = (self.idx as isize + delta).rem_euclid(n) as usize;
        Some(self.items[i].path.as_path())
    }
    pub fn step(&mut self, delta: isize) -> bool {
        let n = self.items.len() as isize;
        if n <= 1 {
            return false;
        }
        self.idx = (self.idx as isize + delta).rem_euclid(n) as usize;
        true
    }
    pub fn go(&mut self, idx: usize) -> bool {
        if idx < self.items.len() && idx != self.idx {
            self.idx = idx;
            true
        } else {
            false
        }
    }
    /// Atualiza tamanho/data do item atual (depois de salvar sobre ele).
    pub fn touch_current(&mut self) {
        if let Some(it) = self.items.get_mut(self.idx) {
            *it = Item::new(it.path.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["img10.png", "img2.png", "IMG1.png", "img02b.png"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["IMG1.png", "img2.png", "img02b.png", "img10.png"]);
    }

    #[test]
    fn uri_decoding() {
        assert_eq!(percent_decode("/a%20b/c%C3%A7.jpg"), "/a b/cç.jpg");
        assert_eq!(path_from_arg("file:///nao/existe%20x.png"), PathBuf::from("/nao/existe x.png"));
    }

    #[test]
    fn selection_mode() {
        let dir = std::env::temp_dir().join(format!("imview-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.png", "b.png", "c.png", "nota.txt"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let lib = Library::new(vec![dir.join("b.png")], SortKey::Name);
        assert_eq!(lib.mode, Mode::Folder);
        assert_eq!(lib.len(), 3);
        assert_eq!(lib.index(), 1);

        let lib = Library::new(vec![dir.join("c.png"), dir.join("a.png")], SortKey::Name);
        assert_eq!(lib.mode, Mode::Selection);
        assert_eq!(lib.len(), 2);
        assert_eq!(lib.current(), Some(dir.join("c.png").as_path()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
