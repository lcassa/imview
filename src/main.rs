//! imview — visualizador de imagens minimalista e nativo para Wayland, renderizado na GPU.

mod app;
mod cache;
mod config;
mod decode;
mod edit;
mod egl;
mod library;
mod orient;
mod portal;
mod render;
mod text;
mod ui;
mod wl;

use std::path::PathBuf;
use std::time::Instant;

use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop::channel::{channel, Event};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::xdg::window::WindowDecorations;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::Shm;
use wayland_client::globals::registry_queue_init;
use wayland_client::Connection;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use crate::app::{App, Init};
use crate::cache::Cache;
use crate::config::Config;
use crate::library::{path_from_arg, Library};

const HELP: &str = "imview — visualizador de imagens para Wayland

uso: imview [opções] [arquivo|pasta]...

  um arquivo       navega pelas imagens da pasta dele
  vários arquivos  navega só entre os arquivos abertos
  uma pasta        navega pelas imagens da pasta

opções:
  --trace      mostra o tempo de cada etapa (desempenho)
  -h, --help   esta ajuda
  -V, --version

atalhos: ←/→ navegar · roda/pinça zoom · 0 ajustar · 1 100% · F tela cheia
         R/Shift+R girar · H/V espelhar · I informações · E editar · S slideshow
         B fundo · O ordenação · Ctrl+C copiar · Ctrl+O abrir · Ctrl+S salvar como
         M ou botão direito: menu · Esc sair do modo / fechar
";

fn main() {
    let t0 = Instant::now();
    // a fonte carrega em paralelo com todo o resto
    let text = text::Text::new();
    let mut trace = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--trace" => trace = true,
            "-h" | "--help" => {
                print!("{HELP}");
                return;
            }
            "-V" | "--version" => {
                println!("imview {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--" => {}
            a if a.starts_with("--") => {
                eprintln!("imview: opção desconhecida: {a}");
                std::process::exit(2);
            }
            a => paths.push(path_from_arg(a)),
        }
    }
    let trace = trace.then_some(t0);

    let cfg = Config::load();
    let lib = Library::new(paths, cfg.sort);

    // começa a decodificar antes mesmo de conectar no Wayland
    let mut event_loop: EventLoop<App> = EventLoop::try_new().expect("falha ao criar o event loop");
    let (dec_tx, dec_rx) = channel();
    let mut cache = Cache::new(cfg.cache_mb, dec_tx);
    // palpite antes de saber o tamanho da janela; se faltar resolução, a original assume
    cache.fit = (1920, 1200);
    if let Some(cur) = lib.current() {
        cache.want(&[(cur.to_path_buf(), cache::Want::Full)]);
    }

    let tr = |what: &str| {
        if let Some(t0) = trace {
            eprintln!("[{:7.1} ms] {what}", t0.elapsed().as_secs_f64() * 1000.0);
        }
    };
    tr("config e lista prontos, decodificação iniciada");
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("imview: não foi possível conectar ao Wayland: {e}");
            std::process::exit(1);
        }
    };
    // o driver EGL/Mesa leva dezenas de ms para iniciar: em paralelo com a janela
    let egl_conn = conn.clone();
    let egl_init = std::thread::Builder::new()
        .name("imview-egl".into())
        .spawn(move || egl::Egl::new(&egl_conn))
        .expect("thread do EGL");
    let (globals, queue) = registry_queue_init(&conn).expect("falha ao ler o registro Wayland");
    let qh = queue.handle();
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue).insert(handle.clone()).expect("falha ao inserir a fonte Wayland");

    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor indisponível");
    let xdg = XdgShell::bind(&globals, &qh).expect("xdg_shell indisponível");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm indisponível");

    tr("registro Wayland lido");
    let surface = compositor.create_surface(&qh);
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fractional_mgr: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let (viewport, fractional) = match (&viewporter, &fractional_mgr) {
        (Some(vp), Some(fm)) => {
            (Some(vp.get_viewport(&surface, &qh, ())), Some(fm.get_fractional_scale(&surface, &qh, ())))
        }
        _ => (None, None),
    };
    let gestures: Option<ZwpPointerGesturesV1> = globals.bind(&qh, 1..=3, ()).ok();
    let ddm = DataDeviceManagerState::bind(&globals, &qh).ok();

    let window = xdg.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title("imview");
    window.set_app_id("imview");
    window.set_min_size(Some((360, 240)));
    window.commit();

    let (portal_tx, portal_rx) = channel();
    let (task_tx, task_rx) = channel();

    tr("janela criada");
    let mut app = App::new(Init {
        conn: conn.clone(),
        qh: qh.clone(),
        loop_handle: handle.clone(),
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        shm,
        window,
        viewport,
        fractional,
        gestures,
        ddm,
        portal_tx,
        task_tx,
        lib,
        cache,
        cfg,
        trace,
        text,
        egl_init: Some(egl_init),
    });
    app.tracef("app pronto, esperando o compositor");

    handle
        .insert_source(dec_rx, |ev, _, app: &mut App| {
            if let Event::Msg(done) = ev {
                app.on_decoded(done);
            }
        })
        .expect("canal de decodificação");
    handle
        .insert_source(portal_rx, |ev, _, app: &mut App| {
            if let Event::Msg(r) = ev {
                app.on_portal(r);
            }
        })
        .expect("canal de portais");
    handle
        .insert_source(task_rx, |ev, _, app: &mut App| {
            if let Event::Msg(m) = ev {
                app.on_task(m);
            }
        })
        .expect("canal de tarefas");

    loop {
        let timeout = if app.dirty && !app.frame_pending && app.configured {
            Some(std::time::Duration::ZERO)
        } else {
            app.next_deadline().map(|d| d.saturating_duration_since(Instant::now()))
        };
        if let Err(e) = event_loop.dispatch(timeout, &mut app) {
            eprintln!("imview: erro no event loop: {e}");
            break;
        }
        if app.exit {
            break;
        }
        app.tick();
        if app.dirty && !app.frame_pending {
            app.draw();
            if app.exit {
                break;
            }
        }
    }
    // o compositor pode demorar a liberar: sai sem esperar destrutores pesados
    let _ = app.window.wl_surface();
    std::process::exit(0);
}
