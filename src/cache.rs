//! Cache de imagens decodificadas e pool de workers de decodificação.
//!
//! A cada navegação a UI diz o que quer, em ordem de prioridade (a imagem atual primeiro,
//! depois as vizinhas). Jobs ainda na fila que deixaram de interessar são descartados.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::decode::{self, Decoded};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// Qualquer versão serve, de preferência reduzida ao tamanho da tela (rápida).
    Preview,
    /// Resolução original.
    Full,
}

struct Job {
    path: PathBuf,
    fit: Option<(u32, u32)>,
}

pub struct Done {
    pub path: PathBuf,
    pub preview: bool,
    pub result: Result<Arc<Decoded>, String>,
    pub elapsed_ms: f64,
}

#[derive(Default)]
struct Entry {
    preview: Option<Arc<Decoded>>,
    full: Option<Arc<Decoded>>,
    error: Option<String>,
    last_used: u64,
}

impl Entry {
    fn bytes(&self) -> usize {
        self.preview.as_ref().map(|d| d.frames.bytes()).unwrap_or(0)
            + self.full.as_ref().map(|d| d.frames.bytes()).unwrap_or(0)
    }
}

type Queue = Arc<(Mutex<VecDeque<Job>>, Condvar)>;

pub struct Cache {
    entries: HashMap<PathBuf, Entry>,
    queue: Queue,
    /// (caminho, é_preview) em decodificação agora.
    inflight: HashSet<(PathBuf, bool)>,
    budget: usize,
    tick: u64,
    /// Tamanho da tela em pixels físicos, usado para as versões reduzidas.
    pub fit: (u32, u32),
    protected: Vec<PathBuf>,
}

impl Cache {
    pub fn new(budget_mb: usize, tx: Sender<Done>) -> Cache {
        let queue: Queue = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        let workers = n.saturating_sub(1).clamp(1, 3);
        for i in 0..workers {
            let q = queue.clone();
            let tx = tx.clone();
            std::thread::Builder::new()
                .name(format!("imview-decode-{i}"))
                .spawn(move || worker(q, tx))
                .expect("falha ao criar thread de decodificação");
        }
        Cache {
            entries: HashMap::new(),
            queue,
            inflight: HashSet::new(),
            budget: budget_mb << 20,
            tick: 0,
            fit: (1920, 1080),
            protected: Vec::new(),
        }
    }

    /// Melhor versão disponível (original se houver).
    pub fn get(&mut self, path: &Path) -> Option<Arc<Decoded>> {
        self.tick += 1;
        let e = self.entries.get_mut(path)?;
        e.last_used = self.tick;
        e.full.clone().or_else(|| e.preview.clone())
    }

    /// Versão reduzida (se houver), senão a original.
    pub fn get_preview(&self, path: &Path) -> Option<Arc<Decoded>> {
        let e = self.entries.get(path)?;
        e.preview.clone().or_else(|| e.full.clone())
    }

    pub fn error(&self, path: &Path) -> Option<&str> {
        self.entries.get(path).and_then(|e| e.error.as_deref())
    }

    pub fn has_full(&self, path: &Path) -> bool {
        self.entries.get(path).map(|e| e.full.is_some()).unwrap_or(false)
    }

    /// Esquece uma imagem (por exemplo, depois de sobrescrever o arquivo).
    pub fn invalidate(&mut self, path: &Path) {
        self.entries.remove(path);
    }

    /// Declara o que interessa agora, em ordem de prioridade, e reorganiza a fila.
    pub fn want(&mut self, wants: &[(PathBuf, Want)]) {
        self.protected = wants.iter().map(|(p, _)| p.clone()).collect();
        let queue = self.queue.clone();
        let (lock, cv) = &*queue;
        let mut q = lock.lock().unwrap();
        // jobs que ainda não começaram saem da fila; os que interessam voltam abaixo
        for old in q.drain(..) {
            self.inflight.remove(&(old.path, old.fit.is_some()));
        }
        for (path, want) in wants {
            let e = self.entries.get(path);
            if e.map(|e| e.error.is_some()).unwrap_or(false) {
                continue;
            }
            let has_any = e.map(|e| e.full.is_some() || e.preview.is_some()).unwrap_or(false);
            let has_full = e.map(|e| e.full.is_some()).unwrap_or(false);
            let busy_full = self.inflight.contains(&(path.clone(), false));
            let busy_prev = self.inflight.contains(&(path.clone(), true));
            let mut push = |fit: Option<(u32, u32)>, inflight: &mut HashSet<(PathBuf, bool)>| {
                inflight.insert((path.clone(), fit.is_some()));
                q.push_back(Job { path: path.clone(), fit });
            };
            match want {
                Want::Preview => {
                    if !has_any && !busy_prev && !busy_full {
                        push(Some(self.fit), &mut self.inflight);
                    }
                }
                Want::Full => {
                    // primeiro uma versão rápida para mostrar algo, depois a original
                    if !has_any && !busy_prev && !busy_full && is_jpeg(path) {
                        push(Some(self.fit), &mut self.inflight);
                    }
                    if !has_full && !busy_full {
                        push(None, &mut self.inflight);
                    }
                }
            }
        }
        cv.notify_all();
    }

    pub fn on_done(&mut self, done: &Done) {
        self.inflight.remove(&(done.path.clone(), done.preview));
        self.tick += 1;
        let e = self.entries.entry(done.path.clone()).or_default();
        e.last_used = self.tick;
        match &done.result {
            Ok(d) => {
                // a versão reduzida fica: na tela ajustada ela basta e evita subir a original para a GPU
                if d.full {
                    e.full = Some(d.clone());
                } else {
                    e.preview = Some(d.clone());
                }
            }
            Err(err) => {
                if e.full.is_none() && e.preview.is_none() {
                    e.error = Some(err.clone());
                }
            }
        }
        self.evict();
    }

    fn evict(&mut self) {
        let mut total: usize = self.entries.values().map(Entry::bytes).sum();
        if total <= self.budget {
            return;
        }
        let mut order: Vec<(u64, PathBuf)> = self
            .entries
            .iter()
            .filter(|(p, _)| !self.protected.contains(p))
            .map(|(p, e)| (e.last_used, p.clone()))
            .collect();
        order.sort();
        for (_, p) in order {
            if total <= self.budget {
                break;
            }
            if let Some(e) = self.entries.remove(&p) {
                total -= e.bytes();
            }
        }
        // ainda acima do limite: reduz as protegidas que não são a atual (a primeira)
        for p in self.protected.iter().skip(1) {
            if total <= self.budget {
                break;
            }
            if let Some(e) = self.entries.get_mut(p) {
                if let Some(full) = e.full.take() {
                    total -= full.frames.bytes();
                }
            }
        }
    }
}

fn is_jpeg(p: &Path) -> bool {
    let mut head = [0u8; 3];
    use std::io::Read;
    std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == [0xFF, 0xD8, 0xFF]
}

fn worker(q: Queue, tx: Sender<Done>) {
    loop {
        let job = {
            let (lock, cv) = &*q;
            let mut guard = lock.lock().unwrap();
            loop {
                if let Some(j) = guard.pop_front() {
                    break j;
                }
                guard = cv.wait(guard).unwrap();
            }
        };
        let t = std::time::Instant::now();
        let result = decode::decode(&job.path, job.fit).map(Arc::new);
        let done =
            Done { path: job.path, preview: job.fit.is_some(), result, elapsed_ms: t.elapsed().as_secs_f64() * 1000.0 };
        if tx.send(done).is_err() {
            return;
        }
    }
}
