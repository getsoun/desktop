// Graphics setup for the WebKitGTK fallback, all of it through environment variables.
//
// Without DMA-BUF WebKitGTK takes a whole CPU core, and DMA-BUF between two GPUs comes out black. So we render on the GPU the
// compositor uses and hand frames over directly. If that isn't possible: the integrated GPU and shared memory.
//
// NVIDIA: explicit sync has to be off, otherwise GTK 3 loses the Wayland connection ("Error 71"). If the connection is lost
// anyway, or the page keeps crashing, that driver version is remembered and we restart with shared memory.
// Its EGL library also crashes on exit, hence no_reports().
//
// SOUN_GRAPHICS=plain turns DMA-BUF off, SOUN_GRAPHICS=system changes nothing.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

const NVIDIA: &str = "0x10de";
/// GStreamer loads CUDA (100 MB) for these and we don't play video
const DECODERS: &str = "nvh264dec:NONE,nvh265dec:NONE,nvav1dec:NONE,nvvp8dec:NONE,nvvp9dec:NONE,nvjpegdec:NONE,nvmpegvideodec:NONE,nvmpeg2videodec:NONE,nvmpeg4videodec:NONE";
const NO_SYNC: &str = "__NV_DISABLE_EXPLICIT_SYNC";
const MESA: &str = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";

#[derive(Debug, PartialEq)]
struct Card {
    vendor: String,
    slot: String,
    file: String,
}

fn cards(sys: &Path) -> Vec<Card> {
    let mut out: Vec<Card> = std::fs::read_dir(sys)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if !name.starts_with("renderD") {
                return None;
            }
            let device = e.path().join("device").canonicalize().ok()?;
            let vendor = std::fs::read_to_string(device.join("vendor")).ok()?.trim().to_owned();
            Some(Card { vendor, slot: device.file_name()?.to_str()?.to_owned(), file: format!("/dev/dri/{name}") })
        })
        .collect();
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

/// Oldest NVIDIA driver where direct DMA-BUF is tried, tested with 610
const DRIVER: u32 = 580;

/// Like "610.57.04", None if the module isn't loaded
fn driver() -> Option<String> {
    Some(std::fs::read_to_string("/sys/module/nvidia/version").ok()?.trim().to_owned())
}

/// Holds the driver version that failed
fn note() -> Option<PathBuf> {
    let home = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(home.join("soun/through-memory"))
}

fn trusted(driver: Option<&str>, failed: Option<&str>) -> bool {
    driver.is_some_and(|d| failed.map(str::trim) != Some(d) && d.split('.').next().and_then(|n| n.parse().ok()).is_some_and(|n: u32| n >= DRIVER))
}

/// Remember that this driver failed. False if we weren't using direct DMA-BUF on NVIDIA
fn careful() -> bool {
    if !DIRECT.load(Ordering::Relaxed) {
        return false;
    }
    let (Some(note), Some(driver)) = (note(), driver()) else { return false };
    note.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(note, driver).is_ok()
}

/// Direct DMA-BUF on NVIDIA is in use
static DIRECT: AtomicBool = AtomicBool::new(false);

/// Restarts with the original environment
fn again() -> ! {
    use std::os::unix::process::CommandExt;
    let mut next = std::process::Command::new(std::env::current_exe().unwrap_or_else(|_| "soun".into()));
    next.args(std::env::args_os().skip(1));
    for (key, value) in BEFORE.get().into_iter().flatten() {
        match value {
            Some(v) => next.env(key, v),
            None => next.env_remove(key),
        };
    }
    eprintln!("soun: {}", next.exec());
    std::process::exit(1);
}

/// Turns off core dumps. The limit is 1 because with 0 a core_pattern pipe still runs, see core(5)
fn no_reports() {
    #[repr(C)]
    struct Limit {
        now: u64,
        most: u64,
    }
    extern "C" {
        fn getrlimit(what: std::ffi::c_int, limit: *mut Limit) -> std::ffi::c_int;
        fn setrlimit(what: std::ffi::c_int, limit: *const Limit) -> std::ffi::c_int;
    }
    const CORE: std::ffi::c_int = 4;
    let mut limit = Limit { now: 0, most: 0 };
    // SAFETY: plain libc calls, Limit matches struct rlimit
    unsafe {
        if getrlimit(CORE, &mut limit) == 0 && limit.most >= 1 {
            limit.now = 1;
            setrlimit(CORE, &limit);
        }
    }
}

/// Original values of what choose() changed
static BEFORE: OnceLock<Vec<(&'static str, Option<std::ffi::OsString>)>> = OnceLock::new();

/// Variables to set (Some) and to remove (None). `desk` is the compositor's GPU, `trust` comes from trusted()
fn plan(cards: &[Card], mesa: bool, wish: &str, desk: Option<&str>, trust: bool) -> Vec<(&'static str, Option<String>)> {
    let set = |k, v: &str| (k, Some(v.to_owned()));
    if wish == "system" {
        return vec![];
    }
    if wish == "plain" {
        return vec![set("WEBKIT_DISABLE_DMABUF_RENDERER", "1")];
    }
    let mut out = vec![set("WEBKIT_SKIA_ENABLE_CPU_RENDERING", "1")];
    if !cards.iter().any(|c| c.vendor == NVIDIA) {
        return out;
    }
    if let Some(card) = cards.iter().find(|c| c.vendor == NVIDIA && trust && desk == Some(c.slot.as_str())) {
        out.extend([
            set("WEBKIT_DISABLE_DMABUF_RENDERER", "0"),
            set("WEBKIT_DMABUF_RENDERER_FORCE_SHM", "0"),
            set("WEBKIT_WEB_RENDER_DEVICE_FILE", &card.file),
            set(NO_SYNC, "1"),
            set("GST_PLUGIN_FEATURE_RANK", DECODERS),
            // left over from shared memory mode when we restart after an update
            ("__EGL_VENDOR_LIBRARY_FILENAMES", None),
            ("DRI_PRIME", None),
            ("GBM_BACKEND", None),
            ("__GLX_VENDOR_LIBRARY_NAME", None),
            ("LIBVA_DRIVER_NAME", None),
        ]);
        return out;
    }
    let own = cards.iter().find(|c| c.vendor == "0x1002" || c.vendor == "0x8086").filter(|_| mesa);
    let direct = own.is_some_and(|c| desk == Some(c.slot.as_str()));
    out.extend([set("WEBKIT_DISABLE_DMABUF_RENDERER", "0"), set("WEBKIT_DMABUF_RENDERER_FORCE_SHM", if direct { "0" } else { "1" }), set("GST_PLUGIN_FEATURE_RANK", DECODERS)]);
    match own {
        Some(own) => out.extend([
            set("__EGL_VENDOR_LIBRARY_FILENAMES", MESA),
            set("DRI_PRIME", &format!("pci-{}", own.slot.replace([':', '.'], "_"))),
            set("WEBKIT_WEB_RENDER_DEVICE_FILE", &own.file),
            // often set globally on NVIDIA systems
            ("GBM_BACKEND", None),
            ("__GLX_VENDOR_LIBRARY_NAME", None),
            ("LIBVA_DRIVER_NAME", None),
        ]),
        None => out.push(set(NO_SYNC, "1")),
    }
    out
}

/// Call before any thread starts, it changes the environment
pub fn choose() {
    let wish = std::env::var("SOUN_GRAPHICS").unwrap_or_default();
    let cards = cards(Path::new("/sys/class/drm"));
    let failed = note().and_then(|n| std::fs::read_to_string(n).ok());
    let (desk, trust) = (crate::desk::card(), trusted(driver().as_deref(), failed.as_deref()));
    let plan = plan(&cards, Path::new(MESA).exists(), &wish, desk.as_deref(), trust);
    DIRECT.store(wish.is_empty() && trust && cards.iter().any(|c| c.vendor == NVIDIA && desk.as_ref() == Some(&c.slot)), Ordering::Relaxed);
    if DIRECT.load(Ordering::Relaxed) {
        no_reports();
    }
    let _ = BEFORE.set(plan.iter().map(|(key, _)| (*key, std::env::var_os(key))).collect());
    for (key, value) in plan {
        // SAFETY: before any thread starts
        unsafe {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// GDK logs this right before it exits because the compositor closed the connection (EPROTO)
const LOST: &str = "Error 71 ";

fn guard() {
    if DIRECT.load(Ordering::Relaxed) {
        gtk::glib::log_set_handler(Some("Gdk"), gtk::glib::LogLevels::LEVEL_MESSAGE, true, false, |domain, level, text| {
            if text.starts_with(LOST) && careful() {
                again();
            }
            gtk::glib::log_default_handler(domain, level, Some(text));
        });
    }
}

/// Less caching for a single page app, and a reload if the web process dies (up to 3 times a minute)
pub fn watch(window: &tauri::WebviewWindow) {
    use webkit2gtk::{CacheModel, SettingsExt, WebContextExt, WebViewExt};
    guard();
    let _ = window.with_webview(|w| {
        if let Some(context) = w.inner().context() {
            context.set_cache_model(CacheModel::DocumentBrowser);
        }
        if let Some(settings) = w.inner().settings() {
            settings.set_enable_page_cache(false);
        }
        let died = std::cell::RefCell::new(Vec::<std::time::Instant>::new());
        w.inner().connect_web_process_terminated(move |view, why| {
            eprintln!("soun: the page stopped ({why:?})");
            let mut died = died.borrow_mut();
            died.retain(|t| t.elapsed().as_secs() < 60);
            if died.len() < 3 {
                died.push(std::time::Instant::now());
                view.reload();
            } else if careful() {
                again();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(vendor: &str, slot: &str, n: u32) -> Card {
        Card { vendor: vendor.into(), slot: slot.into(), file: format!("/dev/dri/renderD{n}") }
    }
    fn get(p: &[(&'static str, Option<String>)], key: &str) -> Option<String> {
        p.iter().find(|x| x.0 == key).and_then(|x| x.1.clone())
    }

    #[test]
    fn two_cards_take_the_built_in_one() {
        let both = [card(NVIDIA, "0000:01:00.0", 128), card("0x1002", "0000:05:00.0", 129)];
        let p = plan(&both, true, "", None, true);
        assert_eq!(get(&p, "DRI_PRIME").as_deref(), Some("pci-0000_05_00_0"));
        assert_eq!(get(&p, "WEBKIT_WEB_RENDER_DEVICE_FILE").as_deref(), Some("/dev/dri/renderD129"));
        assert_eq!(get(&p, "WEBKIT_DMABUF_RENDERER_FORCE_SHM").as_deref(), Some("1"));
        assert!(p.contains(&("GBM_BACKEND", None)));
        for (desk, shm) in [("0000:05:00.0", "0"), ("0000:01:00.0", "1")] {
            assert_eq!(get(&plan(&both, true, "", Some(desk), false), "WEBKIT_DMABUF_RENDERER_FORCE_SHM").as_deref(), Some(shm));
        }
        assert_eq!(get(&plan(&both, false, "", Some("0000:05:00.0"), true), "WEBKIT_DMABUF_RENDERER_FORCE_SHM").as_deref(), Some("1"));
    }

    #[test]
    fn a_desktop_on_nvidia_gets_its_pictures_directly() {
        let both = [card(NVIDIA, "0000:01:00.0", 128), card("0x1002", "0000:05:00.0", 129)];
        for cards in [&both[..], &both[..1]] {
            let p = plan(cards, true, "", Some("0000:01:00.0"), true);
            assert_eq!(get(&p, "WEBKIT_DMABUF_RENDERER_FORCE_SHM").as_deref(), Some("0"));
            assert_eq!(get(&p, "WEBKIT_WEB_RENDER_DEVICE_FILE").as_deref(), Some("/dev/dri/renderD128"));
            assert_eq!(get(&p, NO_SYNC).as_deref(), Some("1"));
            assert!(p.contains(&("DRI_PRIME", None)) && p.contains(&("__EGL_VENDOR_LIBRARY_FILENAMES", None)));
        }
        assert!(trusted(Some("610.57.04"), None));
        assert!(trusted(Some("610.57.04"), Some("600.10\n"))); // another driver failed
        assert!(!trusted(Some("610.57.04"), Some("610.57.04\n")));
        assert!(!trusted(Some("535.183.01"), None));
        assert!(!trusted(None, None));
    }

    #[test]
    fn nvidia_alone_goes_through_memory() {
        for p in [plan(&[card(NVIDIA, "0000:01:00.0", 128)], true, "", Some("0000:01:00.0"), false), plan(&[card(NVIDIA, "0000:01:00.0", 128), card("0x8086", "0000:00:02.0", 129)], false, "", None, true)] {
            assert_eq!(get(&p, "WEBKIT_DMABUF_RENDERER_FORCE_SHM").as_deref(), Some("1"));
            assert_eq!(get(&p, "DRI_PRIME"), None);
        }
    }

    #[test]
    fn others_choose_their_card_themselves() {
        for p in [plan(&[card("0x1002", "0000:05:00.0", 128)], true, "", Some("0000:05:00.0"), false), plan(&[], true, "", None, false)] {
            assert_eq!(p, vec![("WEBKIT_SKIA_ENABLE_CPU_RENDERING", Some("1".to_owned()))]);
        }
        assert!(plan(&[card(NVIDIA, "0000:01:00.0", 128)], true, "system", None, true).is_empty());
        assert_eq!(get(&plan(&[], true, "plain", None, true), "WEBKIT_DISABLE_DMABUF_RENDERER").as_deref(), Some("1"));
    }
}
