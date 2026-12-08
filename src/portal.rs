//! Portais XDG via D-Bus: substituem os diálogos de um toolkit.
//! Cada chamada roda numa thread própria (o portal espera o usuário) e devolve o resultado
//! pelo canal do event loop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::library::path_from_arg;

const DEST: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";

#[derive(Debug)]
pub enum PortalResult {
    Opened(Vec<PathBuf>),
    SaveTo(PathBuf),
    OpenedWith,
    Wallpaper(Result<String, String>),
    Cancelled,
    Error(String),
}

const MIME_TYPES: [&str; 7] =
    ["image/jpeg", "image/png", "image/gif", "image/webp", "image/bmp", "image/tiff", "image/svg+xml"];

fn token() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("imview{}", n % 1_000_000_000)
}

/// Faz uma chamada de portal e espera o sinal Response do objeto Request.
fn call<B>(
    conn: &Connection,
    interface: &str,
    method: &str,
    token: &str,
    body: &B,
) -> Result<Option<HashMap<String, OwnedValue>>, String>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let unique = conn.unique_name().ok_or("sem nome no barramento")?.as_str().trim_start_matches(':').replace('.', "_");
    let req_path = format!("/org/freedesktop/portal/desktop/request/{unique}/{token}");
    let req = Proxy::new(conn, DEST, req_path.as_str(), "org.freedesktop.portal.Request").map_err(|e| e.to_string())?;
    // assina antes de chamar, para não perder a resposta
    let mut responses = req.receive_signal("Response").map_err(|e| e.to_string())?;
    let portal = Proxy::new(conn, DEST, PATH, interface).map_err(|e| e.to_string())?;
    let _handle: OwnedObjectPath = portal.call(method, body).map_err(|e| e.to_string())?;
    let msg = responses.next().ok_or("o portal não respondeu")?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize().map_err(|e| e.to_string())?;
    match code {
        0 => Ok(Some(results)),
        1 => Ok(None),
        _ => Err("o portal recusou a operação".into()),
    }
}

fn uris(results: &HashMap<String, OwnedValue>) -> Vec<PathBuf> {
    results
        .get("uris")
        .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default()
        .iter()
        .filter(|u| u.starts_with("file://"))
        .map(|u| path_from_arg(u))
        .collect()
}

fn filters() -> Vec<(String, Vec<(u32, String)>)> {
    vec![("Imagens".to_string(), MIME_TYPES.iter().map(|m| (1u32, m.to_string())).collect())]
}

fn spawn(tx: Sender<PortalResult>, f: impl FnOnce() -> PortalResult + Send + 'static) {
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
}

/// Seletor de arquivos para abrir uma ou várias imagens.
pub fn open_files(tx: Sender<PortalResult>, folder: Option<PathBuf>) {
    spawn(tx, move || {
        let run = || -> Result<PortalResult, String> {
            let conn = Connection::session().map_err(|e| e.to_string())?;
            let t = token();
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from(t.clone()));
            opts.insert("multiple", Value::from(true));
            opts.insert("filters", Value::from(filters()));
            if let Some(dir) = folder {
                opts.insert("current_folder", Value::from(path_bytes(&dir)));
            }
            Ok(match call(&conn, "org.freedesktop.portal.FileChooser", "OpenFile", &t, &("", "Abrir imagens", opts))? {
                Some(r) => {
                    let files = uris(&r);
                    if files.is_empty() {
                        PortalResult::Cancelled
                    } else {
                        PortalResult::Opened(files)
                    }
                }
                None => PortalResult::Cancelled,
            })
        };
        run().unwrap_or_else(PortalResult::Error)
    });
}

/// Seletor de arquivos para salvar.
pub fn save_file(tx: Sender<PortalResult>, folder: Option<PathBuf>, name: String) {
    spawn(tx, move || {
        let run = || -> Result<PortalResult, String> {
            let conn = Connection::session().map_err(|e| e.to_string())?;
            let t = token();
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from(t.clone()));
            opts.insert("current_name", Value::from(name));
            let f = vec![
                ("JPEG".to_string(), vec![(0u32, "*.jpg".to_string()), (0, "*.jpeg".to_string())]),
                ("PNG".to_string(), vec![(0u32, "*.png".to_string())]),
            ];
            opts.insert("filters", Value::from(f));
            if let Some(dir) = folder {
                opts.insert("current_folder", Value::from(path_bytes(&dir)));
            }
            Ok(
                match call(
                    &conn,
                    "org.freedesktop.portal.FileChooser",
                    "SaveFile",
                    &t,
                    &("", "Salvar imagem como", opts),
                )? {
                    Some(r) => match uris(&r).into_iter().next() {
                        Some(p) => PortalResult::SaveTo(p),
                        None => PortalResult::Cancelled,
                    },
                    None => PortalResult::Cancelled,
                },
            )
        };
        run().unwrap_or_else(PortalResult::Error)
    });
}

/// "Abrir com…": o portal mostra o seletor de aplicativos.
pub fn open_with(tx: Sender<PortalResult>, path: PathBuf) {
    spawn(tx, move || {
        let run = || -> Result<PortalResult, String> {
            let conn = Connection::session().map_err(|e| e.to_string())?;
            let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
            let t = token();
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from(t.clone()));
            opts.insert("ask", Value::from(true));
            let fd = zbus::zvariant::Fd::from(&file);
            Ok(match call(&conn, "org.freedesktop.portal.OpenURI", "OpenFile", &t, &("", fd, opts))? {
                Some(_) => PortalResult::OpenedWith,
                None => PortalResult::Cancelled,
            })
        };
        run().unwrap_or_else(PortalResult::Error)
    });
}

/// Define o papel de parede: portal primeiro; sem ele, comando configurado ou detectado.
pub fn set_wallpaper(tx: Sender<PortalResult>, path: PathBuf, custom_cmd: Option<String>) {
    spawn(tx, move || {
        let portal = || -> Result<Option<()>, String> {
            let conn = Connection::session().map_err(|e| e.to_string())?;
            let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
            let t = token();
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from(t.clone()));
            opts.insert("show-preview", Value::from(true));
            opts.insert("set-on", Value::from("background"));
            let fd = zbus::zvariant::Fd::from(&file);
            Ok(call(&conn, "org.freedesktop.portal.Wallpaper", "SetWallpaperFile", &t, &("", fd, opts))?.map(|_| ()))
        };
        if custom_cmd.is_none() {
            match portal() {
                Ok(Some(())) => return PortalResult::Wallpaper(Ok("portal".into())),
                Ok(None) => return PortalResult::Cancelled,
                Err(_) => {} // portal indisponível (ex.: wlroots/Hyprland): tenta comandos
            }
        }
        PortalResult::Wallpaper(wallpaper_command(&path, custom_cmd.as_deref()))
    });
}

fn in_path(bin: &str) -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file())).unwrap_or(false)
}

fn running(name: &str) -> bool {
    std::process::Command::new("pgrep").args(["-x", name]).output().map(|o| o.status.success()).unwrap_or(false)
}

fn wallpaper_command(path: &Path, custom: Option<&str>) -> Result<String, String> {
    let p = path.to_string_lossy().to_string();
    let run = |argv: Vec<String>| -> Result<(), String> {
        let out = std::process::Command::new(&argv[0]).args(&argv[1..]).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    };
    if let Some(cmd) = custom {
        // divide por espaços; %f vira o caminho (sem passar por um shell)
        let argv: Vec<String> = cmd.split_whitespace().map(|a| a.replace("%f", &p)).collect();
        if argv.is_empty() {
            return Err("wallpaper_cmd vazio".into());
        }
        run(argv)?;
        return Ok(cmd.split_whitespace().next().unwrap_or("").to_string());
    }
    if in_path("swww") && running("swww-daemon") {
        run(vec!["swww".into(), "img".into(), p])?;
        return Ok("swww".into());
    }
    if in_path("hyprctl") && running("hyprpaper") {
        run(vec!["hyprctl".into(), "hyprpaper".into(), "preload".into(), p.clone()])?;
        run(vec!["hyprctl".into(), "hyprpaper".into(), "wallpaper".into(), format!(",{p}")])?;
        return Ok("hyprpaper".into());
    }
    if in_path("swaybg") {
        let _ = std::process::Command::new("pkill").args(["-x", "swaybg"]).status();
        std::process::Command::new("swaybg")
            .args(["-m", "fill", "-i", &p])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok("swaybg".into());
    }
    Err("nenhum método disponível: configure wallpaper_cmd em ~/.config/imview/config".into())
}

fn path_bytes(p: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let mut v = p.as_os_str().as_bytes().to_vec();
    v.push(0);
    v
}
