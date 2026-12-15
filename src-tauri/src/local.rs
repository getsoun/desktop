// Local music: folders, tags, file contents.
//
// The page only sends paths, whether they may be opened is decided here. A path has to be on a local disk and, once canonicalized,
// inside Downloads, Music or a folder picked in the system dialog.

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::ipc::Response;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

const AUDIO: [&str; 9] = ["mp3", "flac", "m4a", "aac", "ogg", "oga", "opus", "wav", "webm"];
const MAX_SONGS: usize = 5000;
const MAX_DEPTH: usize = 6;
const MAX_BYTES: u64 = 600 * 1024 * 1024; // files are read into memory whole
const MAX_ROOTS: usize = 64;

/// Folders the page may read. Used by the Tauri commands below and by engine.rs
pub struct Roots {
    /// Downloads and Music
    usual: Vec<Dir>,
    /// (path as picked, canonical path)
    all: Mutex<Vec<(String, PathBuf)>>,
    /// folders.json
    kept: Option<PathBuf>,
}

/// Checked before touching the path: on Windows just opening \\server\share sends the user's credentials there
#[cfg(windows)]
fn on_disk(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(p.components().next(), Some(Component::Prefix(x)) if matches!(x.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}
#[cfg(not(windows))]
fn on_disk(p: &Path) -> bool {
    p.is_absolute()
}

/// Canonical path, so `..` and symlinks can't lead out of the folder
fn real(p: &str) -> Option<PathBuf> {
    let p = Path::new(p);
    if !on_disk(p) {
        return None;
    }
    std::fs::canonicalize(p).ok()
}

fn add(all: &mut Vec<(String, PathBuf)>, name: String) -> bool {
    match real(&name) {
        Some(c) if all.len() < MAX_ROOTS => {
            if !all.iter().any(|(_, r)| *r == c) {
                all.push((name, c));
            }
            true
        }
        _ => false,
    }
}

impl Roots {
    pub fn new(downloads: Option<PathBuf>, music: Option<PathBuf>, data: Option<PathBuf>) -> Self {
        let usual: Vec<Dir> = [("downloads", downloads), ("music", music)]
            .into_iter()
            .filter_map(|(key, d)| d.map(|d| Dir { key, path: d.to_string_lossy().into_owned() }))
            .collect();
        let kept = data.map(|d| d.join("folders.json"));
        let mut all = Vec::new();
        for d in &usual {
            add(&mut all, d.path.clone());
        }
        let saved: Vec<String> = kept.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        for name in saved.into_iter().take(MAX_ROOTS) {
            add(&mut all, name);
        }
        Roots { usual, all: Mutex::new(all), kept }
    }

    fn inside(&self, p: &str) -> Result<PathBuf, String> {
        let c = real(p).ok_or_else(|| "not on this computer's disks".to_string())?;
        let ok = self.all.lock().map(|r| r.iter().any(|(_, root)| c.starts_with(root))).unwrap_or(false);
        if ok { Ok(c) } else { Err("outside the music folders".into()) }
    }

    pub fn names(&self) -> Vec<String> {
        self.all.lock().map(|r| r.iter().map(|(name, _)| name.clone()).collect()).unwrap_or_default()
    }

    pub fn usual(&self) -> Vec<Dir> {
        self.usual.clone()
    }

    /// Adds a folder picked in the dialog and saves the list
    pub fn take(&self, picked: String) -> bool {
        let Ok(mut all) = self.all.lock() else { return false };
        if !add(&mut all, picked) {
            return false;
        }
        if let Some(f) = &self.kept {
            if let Some(dir) = f.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let names: Vec<&String> = all.iter().map(|(name, _)| name).collect();
            let _ = std::fs::write(f, serde_json::to_string(&names).unwrap_or_else(|_| "[]".into()));
        }
        true
    }

    /// All songs in `dirs`, newest first. Folders that aren't allowed are skipped
    pub fn scan(&self, dirs: Vec<String>) -> Vec<Song> {
        let mut paths = Vec::new();
        for d in dirs.into_iter().take(MAX_ROOTS).filter(|d| self.inside(d).is_ok()) {
            walk(Path::new(&d), 0, &mut paths);
        }
        paths.sort();
        paths.dedup();
        let mut songs: Vec<Song> = paths.iter().map(|p| song(p)).collect();
        songs.sort_by(|a, b| b.added.cmp(&a.added));
        songs
    }

    pub fn audio(&self, path: &str) -> Result<PathBuf, String> {
        let p = self.inside(path)?;
        let size = std::fs::metadata(&p).map(|m| if m.is_file() { m.len() } else { u64::MAX }).unwrap_or(u64::MAX);
        if !is_audio(&p) || size > MAX_BYTES {
            return Err("not a song on this computer".into());
        }
        Ok(p)
    }
}

/// Cover from the tags
pub fn picture(p: &Path) -> Result<Vec<u8>, String> {
    let f = Probe::open(p).ok().and_then(|p| p.guess_file_type().ok()).and_then(|p| p.read().ok()).ok_or_else(|| "unreadable".to_string())?;
    f.primary_tag().or_else(|| f.first_tag()).and_then(|t| t.pictures().first().map(|p| p.data().to_vec())).ok_or_else(|| "no cover".to_string())
}

pub fn roots(app: &AppHandle) -> Roots {
    let p = app.path();
    Roots::new(p.download_dir().ok(), p.audio_dir().ok(), p.app_data_dir().ok())
}

#[tauri::command]
pub fn music_roots(app: AppHandle) -> Vec<String> {
    app.state::<Roots>().names()
}

fn is_audio(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| AUDIO.contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false)
}

#[derive(Clone, Serialize)]
pub struct Dir {
    key: &'static str,
    path: String,
}

#[tauri::command]
pub fn music_dirs(app: AppHandle) -> Vec<Dir> {
    app.state::<Roots>().usual()
}

/// Without a parent the dialog can open behind the window
#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut dialog = app.dialog().file();
    if let Some(w) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&w);
    }
    dialog.pick_folder(move |f| {
        let _ = tx.send(f.and_then(|f| f.into_path().ok()).map(|p| p.to_string_lossy().into_owned()));
    });
    let picked = tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten()).await.ok().flatten()?;
    app.state::<Roots>().take(picked.clone()).then_some(picked)
}

#[derive(Serialize)]
pub struct Song {
    path: String,
    title: String,
    artist: String,
    album: String,
    duration: f64,
    added: u64,
}

fn song(path: &Path) -> Song {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let added = std::fs::metadata(path).and_then(|m| m.modified()).ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
    let mut s = Song { path: path.to_string_lossy().into_owned(), title: String::new(), artist: String::new(), album: String::new(), duration: 0.0, added };
    // covers are skipped, otherwise a few thousand files take too long
    let read = Probe::open(path).ok()
        .and_then(|p| p.options(ParseOptions::new().read_cover_art(false)).guess_file_type().ok())
        .and_then(|p| p.read().ok());
    if let Some(f) = read {
        s.duration = f.properties().duration().as_secs_f64();
        if let Some(t) = f.primary_tag().or_else(|| f.first_tag()) {
            s.title = t.title().map(|v| v.trim().to_string()).unwrap_or_default();
            s.artist = t.artist().map(|v| v.trim().to_string()).unwrap_or_default();
            s.album = t.album().map(|v| v.trim().to_string()).unwrap_or_default();
        }
    }
    // no tags, try "Artist - Title" from the file name
    if s.title.is_empty() {
        match stem.split_once(" - ") {
            Some((a, t)) if s.artist.is_empty() => { s.artist = a.trim().to_string(); s.title = t.trim().to_string(); }
            _ => s.title = stem,
        }
    }
    s
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH || out.len() >= MAX_SONGS {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            let hidden = p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with('.') || n.starts_with('$')).unwrap_or(true);
            if !hidden { walk(&p, depth + 1, out); }
        } else if kind.is_file() && is_audio(&p) {
            out.push(p);
            if out.len() >= MAX_SONGS { return; }
        }
    }
}

#[tauri::command]
pub async fn scan_music(app: AppHandle, dirs: Vec<String>) -> Vec<Song> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Roots>().scan(dirs)).await.unwrap_or_default()
}

#[tauri::command]
pub async fn read_song(app: AppHandle, path: String) -> Result<Response, String> {
    let p = app.state::<Roots>().audio(&path)?;
    tauri::async_runtime::spawn_blocking(move || std::fs::read(p)).await.map_err(|e| e.to_string())?
        .map(Response::new).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn song_cover(app: AppHandle, path: String) -> Result<Response, String> {
    let p = app.state::<Roots>().audio(&path)?;
    tauri::async_runtime::spawn_blocking(move || picture(&p)).await.map_err(|e| e.to_string())?.map(Response::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chosen_folders_are_read() {
        let top = std::env::temp_dir().join(format!("soun folders {}", std::process::id()));
        let (music, other, data) = (top.join("Music"), top.join("Other"), top.join("data"));
        for d in [&music, &other] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("A - B.mp3"), b"not really").unwrap();
        }
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let r = Roots::new(None, Some(music.clone()), Some(data.clone()));
        let found = r.scan(vec![text(&music), text(&other), "/".into()]);
        assert_eq!(found.iter().map(|s| (s.artist.as_str(), s.title.as_str())).collect::<Vec<_>>(), [("A", "B")]);
        assert!(r.audio(&text(&other.join("A - B.mp3"))).is_err());
        assert!(r.audio(&text(&music.join("../Other/A - B.mp3"))).is_err());
        assert!(r.take(text(&other)));
        assert!(r.audio(&text(&other.join("A - B.mp3"))).is_ok());
        assert_eq!(Roots::new(None, None, Some(data)).names(), [text(&music), text(&other)]);
        std::fs::remove_dir_all(&top).unwrap();
    }
}
