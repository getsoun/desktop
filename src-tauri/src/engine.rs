// Runs the player in Electron instead of WebKitGTK, which needs 4 to 5 times the CPU for the same page.
//
// First start: the window opens in WebKitGTK, Electron is downloaded to ~/.local/share/soun in the background and the page's data
// (cookies, localStorage, IndexedDB) is exported with move-out.js.
// Next start: Electron opens, imports the data (move-in.cjs) and talks to this process over a socket, one JSON per line.
// If Electron can't start, or the system doesn't allow unprivileged user namespaces (Ubuntu 24.04+), WebKitGTK is used.
// We never run Chromium with --no-sandbox. SOUN_ENGINE=webkit forces WebKitGTK.
use crate::{discord, links, local, update};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const DOWNLOAD_URL: &str = "https://soun.bonnyhka.dev/app/engine";
const ENGINE_ENV: &str = "SOUN_ENGINE";
/// Electron app, written to disk on every start
const WINDOW_FILES: [(&str, &[u8]); 5] = [
    ("package.json", include_bytes!("../../electron/package.json")),
    ("main.cjs", include_bytes!("../../electron/main.cjs")),
    ("preload.cjs", include_bytes!("../../electron/preload.cjs")),
    ("move-in.cjs", include_bytes!("../../electron/move-in.cjs")),
    ("soun.png", include_bytes!("../../linux/soun.png")),
];
/// Exit code of main.cjs that means restart
const EXIT_RESTART: i32 = 64;
/// After this many failed starts stay on WebKitGTK until the next Electron version
const MAX_FAILURES: usize = 2;
/// After this many starts move-out.js skips files WebKitGTK can't read
const MAX_EXPORTS: u64 = 3;
/// WebKitGTK profile, named after the Tauri identifier
const WEBKIT_DATA: &str = "dev.bonnyhka.soun.desktop";

#[derive(Deserialize)]
struct Engine {
    version: String,
    size: u64,
    sha256: String,
}

fn engine() -> Engine {
    serde_json::from_str(include_str!("../../linux/engine.json")).expect("engine.json is built in")
}

/// ~/.local/share/soun:
///   engine/<version>  Electron
///   app               its main.cjs and preload
///   profile           Chromium profile
///   moving, moved     data export from WebKitGTK, and the mark that it has been imported
///   old.lock          held while the WebKitGTK window is open
fn home() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("soun"))
}

/// Are unprivileged user namespaces allowed?
fn sandbox(sys: &Path) -> bool {
    let is = |f: &str, v: &str| fs::read_to_string(sys.join(f)).is_ok_and(|t| t.trim() == v);
    !is("kernel/apparmor_restrict_unprivileged_userns", "1") && !is("kernel/unprivileged_userns_clone", "0") && !is("user/max_user_namespaces", "0")
}

/// How many times this version failed to start
fn failed(home: &Path, version: &str) -> usize {
    fs::read_to_string(home.join("engine/failed")).map_or(0, |t| t.lines().filter(|l| *l == version).count())
}

fn ready(home: &Path, old: &Path, version: &str) -> bool {
    home.join("engine").join(version).join("electron").is_file()
        && failed(home, version) < MAX_FAILURES
        && (home.join("moved").exists() || home.join("moving/manifest.json").exists() || !old.exists())
}

fn wanted() -> bool {
    std::env::var(ENGINE_ENV).as_deref() != Ok("webkit") && sandbox(Path::new("/proc/sys"))
}

static LOCK: OnceLock<File> = OnceLock::new();

fn old_is_open(home: &Path) -> bool {
    let held = || File::open(home.join("old.lock")).is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)));
    // after the restart button the old process needs a moment to exit
    for _ in 0..50 {
        if !held() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Call first in main(). Returns only if the window has to open in WebKitGTK
pub fn begin() {
    if std::env::args().nth(1).as_deref() == Some("--engine") {
        std::process::exit(fetch_now());
    }
    let Some(home) = home() else { return };
    let Some(old) = dirs::data_dir().map(|d| d.join(WEBKIT_DATA)) else { return };
    let engine = engine();
    if wanted() && ready(&home, &old, &engine.version) && !old_is_open(&home) {
        update::begin();
        match run(&home, &engine.version) {
            Ok(EXIT_RESTART) => again(None),
            Ok(code) => std::process::exit(code),
            Err(why) => {
                eprintln!("soun: the new engine didn't start ({why}), going on with the old one");
                let _ = fs::OpenOptions::new().append(true).create(true).open(home.join("engine/failed")).and_then(|mut f| writeln!(f, "{}", engine.version));
                again(Some("webkit"));
            }
        }
    }
    let _ = fs::create_dir_all(&home);
    if let Ok(f) = File::create(home.join("old.lock")) {
        let _ = f.try_lock();
        let _ = LOCK.set(f);
    }
}

/// Replaces this process with a new one
fn again(wish: Option<&str>) -> ! {
    let mut next = Command::new(update::place().unwrap_or_else(|| "soun".into()));
    match wish {
        Some(w) => next.args(std::env::args_os().skip(1)).env(ENGINE_ENV, w),
        None => next.env_remove(ENGINE_ENV),
    };
    eprintln!("soun: {}", next.exec());
    std::process::exit(1);
}

extern "C" {
    fn fcntl(fd: std::ffi::c_int, what: std::ffi::c_int, ...) -> std::ffi::c_int;
}

/// Set by graphics.rs for WebKitGTK, still there after an update from an older version
const WEBKIT_ENV: [&str; 9] = [
    "WEBKIT_SKIA_ENABLE_CPU_RENDERING", "WEBKIT_DISABLE_DMABUF_RENDERER", "WEBKIT_DMABUF_RENDERER_FORCE_SHM", "WEBKIT_WEB_RENDER_DEVICE_FILE",
    "GST_PLUGIN_FEATURE_RANK", "__NV_DISABLE_EXPLICIT_SYNC", "__EGL_VENDOR_LIBRARY_FILENAMES", "DRI_PRIME", "ELECTRON_RUN_AS_NODE",
];

/// Exit code of the window, Err if it never opened
fn run(home: &Path, version: &str) -> Result<i32, String> {
    let app = home.join("app");
    let words = |e: std::io::Error| e.to_string();
    fs::create_dir_all(&app).map_err(words)?;
    for (name, text) in WINDOW_FILES {
        fs::write(app.join(name), text).map_err(words)?;
    }
    let (ours, theirs) = UnixStream::pair().map_err(words)?;
    let end = theirs.as_raw_fd();
    let mut window = Command::new(home.join("engine").join(version).join("electron"));
    window.arg(&app).env("SOUN_LINE", end.to_string()).env("SOUN_HOME", home);
    if let Some(code) = links::code_in(&std::env::args().collect::<Vec<_>>()) {
        window.arg(format!("soun://s/{code}"));
    }
    if std::env::var_os(WEBKIT_ENV[0]).is_some() {
        WEBKIT_ENV.iter().for_each(|k| { window.env_remove(k); });
    }
    // SAFETY: only fcntl between fork and exec, it clears FD_CLOEXEC on our end of the socket
    unsafe { window.pre_exec(move || if fcntl(end, 2, 0) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }) };
    let mut window = window.spawn().map_err(words)?;
    drop(theirs);
    let up = Arc::new(AtomicBool::new(false));
    let seen = up.clone();
    std::thread::spawn(move || answer(ours, &seen));
    let end = window.wait().map_err(words)?;
    match end.code() {
        Some(code) if code == 0 || code == EXIT_RESTART || up.load(Ordering::Relaxed) => Ok(code),
        _ if up.load(Ordering::Relaxed) => Ok(1),
        _ => Err(end.to_string()),
    }
}

/// {id, ask, with} -> {id, ok} or {id, no}, not necessarily in order
fn answer(line: UnixStream, up: &AtomicBool) {
    let data = dirs::data_dir().map(|d| d.join(WEBKIT_DATA));
    let roots = Arc::new(local::Roots::new(dirs::download_dir(), dirs::audio_dir(), data));
    let Ok(back) = line.try_clone() else { return };
    let back = Arc::new(Mutex::new(back));
    for asked in BufReader::new(line).lines().map_while(Result::ok) {
        let Ok(mut asked) = serde_json::from_str::<Value>(&asked) else { continue };
        let long = matches!(asked["ask"].as_str(), Some("scan_music" | "song_cover"));
        let (id, ask, with) = (asked["id"].take(), asked["ask"].as_str().unwrap_or_default().to_owned(), asked["with"].take());
        if ask == "up" {
            up.store(true, Ordering::Relaxed);
        }
        let (roots, back) = (roots.clone(), back.clone());
        let job = move || {
            let said = match of(&roots, &ask, with) {
                Ok(v) => json!({ "id": id, "ok": v }),
                Err(e) => json!({ "id": id, "no": e }),
            };
            if let Ok(mut back) = back.lock() {
                let _ = writeln!(back, "{said}");
            }
        };
        // slow ones get a thread
        if long { std::thread::spawn(job); } else { job(); }
    }
}

fn of(roots: &local::Roots, ask: &str, with: Value) -> Result<Value, String> {
    use base64::Engine;
    let text = |k: &str| with[k].as_str().map(str::to_owned).ok_or(format!("no {k}"));
    match ask {
        "up" => Ok(Value::Null),
        "music_dirs" => Ok(json!(roots.usual())),
        "music_roots" => Ok(json!(roots.names())),
        "add_folder" => Ok(json!(roots.take(text("path")?))),
        "scan_music" => Ok(json!(roots.scan(serde_json::from_value(with["dirs"].clone()).map_err(|e| e.to_string())?))),
        "song_path" => Ok(json!(roots.audio(&text("path")?)?)),
        "song_cover" => Ok(json!(base64::engine::general_purpose::STANDARD.encode(local::picture(&roots.audio(&text("path")?)?)?))),
        "discord_status" => discord::discord_status(text("app")?, Some(with["activity"].clone()).filter(|a| !a.is_null())).map(|_| Value::Null),
        "update_part" => update::update_part(text("data")?, with["first"] == true).map(|_| Value::Null),
        "update_ready" => update::update_ready(text("signature")?).map(Value::String),
        _ => Err(format!("soun can't {ask}")),
    }
}

/// Downloads (with resume), verifies and unpacks. `told` gets (downloaded, total)
fn fetch(home: &Path, engine: &Engine, told: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    let words = |e: std::io::Error| e.to_string();
    let all = home.join("engine");
    let (there, new, file) = (all.join(&engine.version), all.join("new"), all.join(format!("{}.part", engine.version)));
    if there.join("electron").is_file() {
        return Ok(());
    }
    fs::create_dir_all(&all).map_err(words)?;
    let mut part = fs::OpenOptions::new().read(true).append(true).create(true).open(&file).map_err(words)?;
    let mut have = part.metadata().map_err(words)?.len();
    if have > engine.size {
        part.set_len(0).map_err(words)?;
        have = 0;
    }
    if have < engine.size {
        let name = format!("{DOWNLOAD_URL}/electron-{}.tar.zst", engine.version);
        let mut got = ureq::get(&name).header("Range", &format!("bytes={have}-")).call().map_err(|e| e.to_string())?;
        if got.status() != 206 {
            part.set_len(0).map_err(words)?;
            have = 0;
        }
        let mut from = got.body_mut().with_config().limit(engine.size + 1).reader();
        let mut piece = vec![0; 1 << 16];
        loop {
            let n = from.read(&mut piece).map_err(words)?;
            if n == 0 {
                break;
            }
            part.write_all(&piece[..n]).map_err(words)?;
            have += n as u64;
            told(have, engine.size);
        }
    }
    if have < engine.size {
        return Err("cut off".into());
    }
    part.rewind().map_err(words)?;
    let mut sum = Sha256::new();
    let mut piece = vec![0; 1 << 16];
    loop {
        let n = part.read(&mut piece).map_err(words)?;
        if n == 0 {
            break;
        }
        sum.update(&piece[..n]);
    }
    let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sum != engine.sha256 {
        let _ = fs::remove_file(&file);
        return Err("not the engine soun expects".into());
    }
    let _ = fs::remove_dir_all(&new);
    part.rewind().map_err(words)?;
    let done = zstd::Decoder::new(part).and_then(|d| tar::Archive::new(d).unpack(&new)).map_err(words).and_then(|_| tried(&new)).and_then(|_| fs::rename(&new, &there).map_err(words));
    if done.is_err() {
        let _ = fs::remove_dir_all(&new);
        return done;
    }
    let _ = fs::remove_file(&file);
    Ok(())
}

/// Catches missing or too old system libraries
fn tried(engine: &Path) -> Result<(), String> {
    let said = Command::new(engine.join("electron")).arg("--version").env_remove("ELECTRON_RUN_AS_NODE").output().map_err(|e| e.to_string())?;
    if said.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&said.stderr).trim().to_owned()) }
}

/// `soun --engine`, used by install.sh
fn fetch_now() -> i32 {
    let Some(home) = home() else { return 1 };
    if !wanted() {
        return 0;
    }
    let mut last = 101;
    let done = fetch(&home, &engine(), &mut |have, all| {
        let now = have * 100 / all;
        if now != last {
            last = now;
            eprint!("\rDownloading the engine... {now} %");
        }
    });
    if last != 101 {
        eprintln!();
    }
    match done {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("soun: {why}");
            1
        }
    }
}

/// Runs next to the WebKitGTK window: downloads Electron, then exports the page's data for it
pub fn prepare(app: tauri::AppHandle) {
    let (Some(home), engine) = (home(), engine()) else { return };
    if !wanted() || failed(&home, &engine.version) >= MAX_FAILURES {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20)); // don't compete with the first song
        let mut pause = 60;
        while let Err(why) = fetch(&home, &engine, &mut |_, _| ()) {
            eprintln!("soun: no new engine yet: {why}");
            std::thread::sleep(Duration::from_secs(pause));
            pause = (pause * 2).min(3600);
        }
        if home.join("moved").exists() {
            return;
        }
        // exported again on every start and kept up to date while the window is open
        let _ = fs::remove_dir_all(home.join("moving"));
        if fs::DirBuilder::new().mode(0o700).create(home.join("moving")).is_err() {
            return;
        }
        MOVING.store(true, Ordering::Relaxed);
        let starts = home.join("moving-starts");
        let before = fs::metadata(&starts).map_or(0, |m| m.len());
        let _ = fs::OpenOptions::new().append(true).create(true).open(&starts).and_then(|mut f| f.write_all(b"."));
        let code = format!("window.__sounLeave = {};\n{}", before >= MAX_EXPORTS, include_str!("../../electron/move-out.js"));
        loop {
            if let Some(w) = tauri::Manager::get_webview_window(&app, "main") {
                let _ = w.eval(&code);
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

static MOVING: AtomicBool = AtomicBool::new(false);

/// A chunk from move-out.js. `name` is "b<number>" for a file or "manifest"
#[tauri::command(async)]
pub fn move_put(name: String, data: String, first: bool) -> Result<(), String> {
    use base64::Engine;
    let blob = name.strip_prefix('b').is_some_and(|n| !n.is_empty() && n.len() < 9 && n.bytes().all(|b| b.is_ascii_digit()));
    if !MOVING.load(Ordering::Relaxed) || !(blob || name == "manifest") {
        return Err("not now".into());
    }
    let piece = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
    let file = home().ok_or("no home")?.join("moving").join(format!("{name}.new"));
    let mut to = fs::OpenOptions::new();
    to.mode(0o600).create(true).write(true).append(!first).truncate(first);
    to.open(file).and_then(|mut f| f.write_all(&piece)).map_err(|e| e.to_string())
}

/// `name` is complete. "manifest" comes last and adds the cookies, which are HttpOnly
#[tauri::command(async)]
pub fn move_done(window: tauri::WebviewWindow, name: String) -> Result<(), String> {
    if !MOVING.load(Ordering::Relaxed) || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("not now".into());
    }
    let moving = home().ok_or("no home")?.join("moving");
    if name == "manifest" {
        let at = "https://soun.bonnyhka.dev/".parse().map_err(|_| "no address")?;
        let cookies: Vec<Value> = window.cookies_for_url(at).map_err(|e| e.to_string())?.iter()
            .map(|c| json!({ "name": c.name(), "value": c.value(), "httpOnly": c.http_only().unwrap_or(false), "until": c.expires_datetime().map(|t| t.unix_timestamp()) }))
            .collect();
        let mut to = fs::OpenOptions::new();
        to.mode(0o600).create(true).write(true).truncate(true);
        to.open(moving.join("cookies.json")).and_then(|mut f| f.write_all(json!(cookies).to_string().as_bytes())).map_err(|e| e.to_string())?;
        return fs::rename(moving.join("manifest.new"), moving.join("manifest.json")).map_err(|e| e.to_string());
    }
    fs::rename(moving.join(format!("{name}.new")), moving.join(name)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("soun {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_windows_code_says_this_version() {
        let p: Value = serde_json::from_slice(WINDOW_FILES[0].1).unwrap();
        assert_eq!(p["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(engine().sha256.len(), 64);
    }

    #[test]
    fn a_system_without_a_sandbox_keeps_the_old_engine() {
        let sys = top("sys");
        assert!(sandbox(&sys));
        fs::create_dir_all(sys.join("kernel")).unwrap();
        fs::write(sys.join("kernel/apparmor_restrict_unprivileged_userns"), "0\n").unwrap();
        assert!(sandbox(&sys));
        fs::write(sys.join("kernel/apparmor_restrict_unprivileged_userns"), "1\n").unwrap();
        assert!(!sandbox(&sys));
        fs::remove_dir_all(&sys).unwrap();
    }

    #[test]
    fn the_new_engine_waits_for_the_listeners_things() {
        let t = top("ready");
        let (home, old) = (t.join("soun"), t.join("old"));
        fs::create_dir_all(home.join("engine/1.0.0")).unwrap();
        assert!(!ready(&home, &old, "1.0.0")); // not downloaded

        fs::write(home.join("engine/1.0.0/electron"), "").unwrap();
        assert!(ready(&home, &old, "1.0.0")); // no WebKitGTK profile
        fs::create_dir_all(&old).unwrap();
        assert!(!ready(&home, &old, "1.0.0"));
        fs::create_dir_all(home.join("moving")).unwrap();
        fs::write(home.join("moving/manifest.json"), "{}").unwrap();
        assert!(ready(&home, &old, "1.0.0"));
        fs::write(home.join("engine/failed"), "0.9.0\n1.0.0\n").unwrap();
        assert!(ready(&home, &old, "1.0.0"));
        fs::write(home.join("engine/failed"), "1.0.0\n1.0.0\n").unwrap();
        assert!(!ready(&home, &old, "1.0.0"));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_restart_waits_for_the_old_one_to_end() {
        let home = top("lock");
        assert!(!old_is_open(&home));
        let f = File::create(home.join("old.lock")).unwrap();
        f.try_lock().unwrap();
        assert!(old_is_open(&home));
        let ends = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(200)); drop(f); });
        assert!(!old_is_open(&home));
        ends.join().unwrap();
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_window_is_answered() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let up = Arc::new(AtomicBool::new(false));
        let seen = up.clone();
        let behind = std::thread::spawn(move || answer(ours, &seen));
        writeln!(theirs, "nonsense\n{}\n{}", json!({ "id": 1, "ask": "up" }), json!({ "id": 2, "ask": "song_path", "with": { "path": "/etc/passwd" } })).unwrap();
        let mut said = BufReader::new(theirs.try_clone().unwrap()).lines();
        assert_eq!(serde_json::from_str::<Value>(&said.next().unwrap().unwrap()).unwrap(), json!({ "id": 1, "ok": null }));
        let no: Value = serde_json::from_str(&said.next().unwrap().unwrap()).unwrap();
        assert!(no["id"] == 2 && no["no"].is_string());
        assert!(up.load(Ordering::Relaxed));
        theirs.shutdown(std::net::Shutdown::Both).unwrap();
        behind.join().unwrap();
    }
}
