// Self-update. The page downloads the new version and passes it here in chunks. The page isn't trusted: the file needs a valid
// minisign signature, and its signed comment has to name this system and a newer version.
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const KEY: &str = "RWRzb3VucGMwMfvSAWIeSly4bGXu4BxrdjPXrqnia7ze5z5BBZAOgBlq";
const SYSTEM: &str = if cfg!(windows) { "windows" } else { "linux" };
/// So a broken page can't fill the memory
const MOST: usize = 80 << 20;

static GOT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
/// Taken at startup: after the file is replaced, current_exe() on Linux points to the deleted one
static EXE: OnceLock<PathBuf> = OnceLock::new();

pub fn begin() {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = EXE.set(exe.clone());
    // on Windows the old file can't be deleted until the old process exits
    std::thread::spawn(move || {
        for _ in 0..10 {
            if sweep(&exe) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    });
}

#[cfg(target_os = "linux")]
pub fn place() -> Option<PathBuf> {
    EXE.get().cloned()
}

fn beside(exe: &Path, end: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_owned();
    name.push(end);
    exe.with_file_name(name)
}

/// Names for the old file while it is still running
fn olds(exe: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    (0..9).map(|n| beside(exe, &format!(".old{n}")))
}

/// True if nothing is left
fn sweep(exe: &Path) -> bool {
    olds(exe).filter(|f| f.exists()).all(|f| std::fs::remove_file(f).is_ok())
}

fn number(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|p| p.parse().ok());
    let out = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(out)
}

/// Returns the version if `file` may replace `have`
fn check(key: &str, file: &[u8], signature: &str, system: &str, have: &str) -> Result<String, String> {
    let key = minisign_verify::PublicKey::from_base64(key).map_err(|e| e.to_string())?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| e.to_string())?;
    key.verify(file, &signature, false).map_err(|e| e.to_string())?;
    let version = signature.trusted_comment().strip_prefix(&format!("soun {system} ")).ok_or("made for another system")?;
    if number(version).ok_or("no version")? <= number(have).ok_or("no version")? {
        return Err("not newer".into());
    }
    Ok(version.to_owned())
}

/// If anything fails the old file stays
fn replace(exe: &Path, file: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let new = beside(exe, ".new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
    let written = options.open(&new).and_then(|mut f| f.write_all(file).and_then(|_| f.sync_all()));
    let done = written.and_then(|_| {
        if !cfg!(windows) {
            return std::fs::rename(&new, exe);
        }
        // Windows: a running exe can't be overwritten but can be renamed
        sweep(exe);
        let old = olds(exe).find(|f| !f.exists()).ok_or(std::io::ErrorKind::AlreadyExists)?;
        std::fs::rename(exe, &old)?;
        std::fs::rename(&new, exe).inspect_err(|_| {
            let _ = std::fs::rename(&old, exe);
        })
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done
}

/// A base64 chunk, `first` starts over
#[tauri::command]
pub fn update_part(data: String, first: bool) -> Result<(), String> {
    use base64::Engine;
    let piece = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
    let mut got = GOT.lock().map_err(|e| e.to_string())?;
    if first {
        got.clear();
    }
    if got.len() + piece.len() > MOST {
        *got = Vec::new();
        return Err("too big".into());
    }
    got.extend(piece);
    Ok(())
}

/// Checks the collected file and installs it, returns its version
#[tauri::command(async)]
pub fn update_ready(signature: String) -> Result<String, String> {
    let file = std::mem::take(&mut *GOT.lock().map_err(|e| e.to_string())?);
    let version = check(KEY, &file, &signature, SYSTEM, env!("CARGO_PKG_VERSION"))?;
    replace(EXE.get().ok_or("where am I?")?, &file).map_err(|e| e.to_string())?;
    Ok(version)
}

#[tauri::command(async)]
pub fn update_restart(app: tauri::AppHandle) {
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    // test key, signs "a new soun" as "soun linux 9.9.9"
    const TEST_KEY: &str = include_str!("../tests/update.key");
    const TEST_SIGNATURE: &str = include_str!("../tests/update.sig");
    const FILE: &[u8] = b"a new soun";

    fn ask(file: &[u8], signature: &str, system: &str, have: &str) -> Result<String, String> {
        check(TEST_KEY.trim(), file, signature, system, have)
    }

    #[test]
    fn only_a_newer_signed_one_for_this_system() {
        assert_eq!(ask(FILE, TEST_SIGNATURE, "linux", "0.3.0").as_deref(), Ok("9.9.9"));
        assert!(ask(b"another soun", TEST_SIGNATURE, "linux", "0.3.0").is_err());
        assert!(ask(FILE, TEST_SIGNATURE, "windows", "0.3.0").is_err());
        assert!(ask(FILE, TEST_SIGNATURE, "linux", "9.9.9").is_err());
        assert!(ask(FILE, TEST_SIGNATURE, "linux", "10.0.0").is_err());
        assert!(ask(FILE, &TEST_SIGNATURE.replace("9.9.9", "9.9.10"), "linux", "0.3.0").is_err());
        assert!(ask(FILE, "", "linux", "0.3.0").is_err());
        assert!(check(KEY, FILE, TEST_SIGNATURE, "linux", "0.3.0").is_err()); // wrong key
    }

    #[test]
    fn versions_are_numbers() {
        assert!(number("0.10.0") > number("0.9.9"));
        assert_eq!((number("1.2"), number("1.2.3.4"), number("1.x.3")), (None, None, None));
    }

    /// Replaces a running copy of this test binary
    #[test]
    fn a_running_program_is_replaced() {
        let dir = std::env::temp_dir().join(format!("soun update {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(if cfg!(windows) { "soun.exe" } else { "soun" });
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let mut running = std::process::Command::new(&exe).args(["--ignored", "--exact", "update::tests::stays_open"]).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(700));
        replace(&exe, b"first").unwrap();
        replace(&exe, b"second").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"second");
        assert!(running.try_wait().unwrap().is_none(), "it ended");
        running.kill().unwrap();
        running.wait().unwrap();
        assert!(sweep(&exe));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "the program the test above replaces"]
    fn stays_open() {
        std::thread::sleep(std::time::Duration::from_secs(20));
    }
}
