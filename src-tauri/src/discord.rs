// Discord Rich Presence over the local IPC socket. The page builds the activity, this only delivers it, on its own thread because
// Discord can be closed or slow.
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;
const ANSWER: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(15);
const BIGGEST: usize = 64 * 1024;

type Wish = (String, Option<Value>);
static WISHES: OnceLock<Mutex<Sender<Wish>>> = OnceLock::new();

/// `app` is the Discord application id, `activity` is None when nothing plays
#[tauri::command]
pub fn discord_status(app: String, activity: Option<Value>) -> Result<(), String> {
    if !(17..=20).contains(&app.len()) || !app.bytes().all(|b| b.is_ascii_digit()) {
        return Err("not a Discord application".into());
    }
    if activity.as_ref().is_some_and(|a| !a.is_object() || a.to_string().len() > 4096) {
        return Err("not an activity".into());
    }
    let sender = WISHES.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || keep(rx));
        Mutex::new(tx)
    });
    sender.lock().map_err(|e| e.to_string())?.send((app, activity)).map_err(|e| e.to_string())
}

fn keep(wishes: Receiver<Wish>) {
    let mut open: Option<(String, Pipe)> = None;
    let mut want: Option<Wish> = None;
    loop {
        // something to show but no Discord yet, look again every RETRY
        let waiting = open.is_none() && matches!(want, Some((_, Some(_))));
        let mut next = if waiting {
            match wishes.recv_timeout(RETRY) {
                Ok(w) => Some(w),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match wishes.recv() {
                Ok(w) => Some(w),
                Err(_) => return,
            }
        };
        while let Ok(newer) = wishes.try_recv() {
            next = Some(newer);
        }
        if next.is_some() {
            want = next;
        }
        let Some((app, activity)) = &want else { continue };
        if open.as_ref().is_some_and(|(a, _)| a != app) {
            open = None;
        }
        // if Discord was restarted the pipe is dead, reconnect once
        for _ in 0..2 {
            if open.is_none() && activity.is_some() {
                open = connect(app).map(|p| (app.clone(), p));
            }
            let Some((_, pipe)) = &mut open else { break };
            if show(pipe, activity).is_ok() {
                break;
            }
            open = None;
        }
    }
}

fn show(pipe: &mut Pipe, activity: &Option<Value>) -> io::Result<()> {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let nonce = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_string();
    send(pipe, FRAME, &json!({ "cmd": "SET_ACTIVITY", "nonce": nonce, "args": { "pid": std::process::id(), "activity": activity } }))?;
    answer(pipe).map(|_| ())
}

fn connect(app: &str) -> Option<Pipe> {
    for path in places() {
        let Ok(mut pipe) = Pipe::open(&path) else { continue };
        let hello = send(&mut pipe, HANDSHAKE, &json!({ "v": 1, "client_id": app })).and_then(|_| answer(&mut pipe));
        if hello.is_ok_and(|a| a["evt"] == "READY") {
            return Some(pipe);
        }
    }
    None
}

fn send(pipe: &mut impl Write, op: u32, body: &Value) -> io::Result<()> {
    let body = body.to_string();
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(body.as_bytes());
    pipe.write_all(&frame)
}

/// Reads the reply and answers pings on the way
fn answer(pipe: &mut (impl Read + Write)) -> io::Result<Value> {
    loop {
        let mut head = [0u8; 8];
        pipe.read_exact(&mut head)?;
        let op = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if size > BIGGEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut body = vec![0u8; size];
        pipe.read_exact(&mut body)?;
        let said: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        match op {
            PING => send(pipe, PONG, &said)?,
            CLOSE => return Err(io::ErrorKind::ConnectionAborted.into()),
            _ => return Ok(said),
        }
    }
}

#[cfg(unix)]
struct Pipe(std::os::unix::net::UnixStream);

#[cfg(unix)]
impl Pipe {
    fn open(path: &str) -> io::Result<Self> {
        let s = std::os::unix::net::UnixStream::connect(path)?;
        s.set_read_timeout(Some(ANSWER))?;
        s.set_write_timeout(Some(ANSWER))?;
        Ok(Pipe(s))
    }
}

/// Native, Flatpak, Snap and Vesktop
#[cfg(unix)]
fn places() -> Vec<String> {
    let base = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].iter().find_map(|k| std::env::var(k).ok()).unwrap_or_else(|| "/tmp".into());
    let base = base.trim_end_matches('/');
    ["", "/app/com.discordapp.Discord", "/snap.discord", "/.flatpak/dev.vencord.Vesktop/xdg-run"]
        .iter()
        .flat_map(|inside| (0..10).map(move |n| format!("{base}{inside}/discord-ipc-{n}")))
        .filter(|p| std::path::Path::new(p).exists())
        .collect()
}

#[cfg(windows)]
struct Pipe(std::fs::File);

#[cfg(windows)]
impl Pipe {
    fn open(path: &str) -> io::Result<Self> {
        std::fs::OpenOptions::new().read(true).write(true).open(path).map(Pipe)
    }

    /// Named pipes have no read timeout, so poll until there is data
    fn wait(&self) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::Pipes::PeekNamedPipe};
        let until = std::time::Instant::now() + ANSWER;
        loop {
            let mut there = 0u32;
            // SAFETY: our own open handle, we only ask for the number of bytes
            unsafe { PeekNamedPipe(HANDLE(self.0.as_raw_handle()), None, 0, None, Some(&mut there), None) }.map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            if there > 0 {
                return Ok(());
            }
            if std::time::Instant::now() > until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(windows)]
fn places() -> Vec<String> {
    (0..10).map(|n| format!(r"\\.\pipe\discord-ipc-{n}")).collect()
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        self.wait()?;
        self.0.read(buf)
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    fn frame(op: u32, body: &str) -> Vec<u8> {
        [&op.to_le_bytes()[..], &(body.len() as u32).to_le_bytes()[..], body.as_bytes()].concat()
    }

    #[test]
    fn shows_a_song_and_answers_a_ping_on_the_way() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let mut pipe = Pipe(ours);
        theirs.write_all(&[frame(PING, "{\"n\":1}"), frame(FRAME, "{\"cmd\":\"SET_ACTIVITY\"}")].concat()).unwrap();
        show(&mut pipe, &Some(json!({ "type": 2, "details": "Песня" }))).unwrap();
        let mut read = || {
            let mut head = [0u8; 8];
            theirs.read_exact(&mut head).unwrap();
            let mut body = vec![0u8; u32::from_le_bytes(head[4..].try_into().unwrap()) as usize];
            theirs.read_exact(&mut body).unwrap();
            (u32::from_le_bytes(head[..4].try_into().unwrap()), serde_json::from_slice::<Value>(&body).unwrap())
        };
        let (op, said) = read();
        assert_eq!((op, &said["cmd"], &said["args"]["activity"]["details"]), (FRAME, &json!("SET_ACTIVITY"), &json!("Песня")));
        assert_eq!(said["args"]["pid"], json!(std::process::id()));
        assert_eq!(read(), (PONG, json!({ "n": 1 })));
    }

    #[test]
    fn a_closed_or_mad_pipe_is_an_error() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let mut pipe = Pipe(ours);
        theirs.write_all(&frame(CLOSE, "{\"code\":4000}")).unwrap();
        assert!(answer(&mut pipe).is_err());
        theirs.write_all(&[FRAME.to_le_bytes(), u32::MAX.to_le_bytes()].concat()).unwrap();
        assert!(answer(&mut pipe).is_err());
    }

    #[test]
    fn takes_only_an_application_number_and_an_object() {
        assert!(discord_status("../x".into(), None).is_err());
        assert!(discord_status("123456789012345678".into(), Some(json!("text"))).is_err());
        assert!(discord_status("123456789012345678".into(), Some(json!({ "details": "x".repeat(5000) }))).is_err());
    }
}
