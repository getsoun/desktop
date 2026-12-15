// Replaces libdrm's drmWaitVBlank(), which WebKitGTK uses for frame timing. NVIDIA's driver doesn't support that ioctl and
// WebKitGTK then falls back to 60 Hz. Here the ioctl is tried first, and if it isn't supported we sleep until the next frame at the
// monitor's real refresh rate. build.rs exports the symbol so that ours is found before the library's.
use std::cell::Cell;
use std::ffi::{c_int, c_ulong, c_void};
use std::time::{Duration, Instant};

const WAIT: c_ulong = 0xC018_643A; // DRM_IOCTL_WAIT_VBLANK
const RELATIVE: u32 = 1;
const SECONDARY: u32 = 0x2000_0000;
const NOT_SUPPORTED: i32 = 95;
const AGAIN: i32 = 4; // EINTR

/// drmVBlank, a union of request and reply
#[repr(C)]
pub struct VBlank {
    kind: u32,
    sequence: u32,
    rest: [u64; 2],
}

#[repr(C)]
struct Resources {
    count_fbs: c_int,
    fbs: *mut u32,
    count_crtcs: c_int,
    crtcs: *mut u32,
}

/// First fields of drmModeCrtc
#[repr(C)]
struct Crtc {
    ids: [u32; 6],
    valid: c_int,
    clock: u32, // kHz
    hdisplay: u16,
    hsync: [u16; 2],
    htotal: u16,
    hskew: u16,
    vdisplay: u16,
    vsync: [u16; 2],
    vtotal: u16,
}

#[link(name = "drm")]
extern "C" {
    fn drmModeGetResources(fd: c_int) -> *mut Resources;
    fn drmModeFreeResources(r: *mut Resources);
    fn drmModeGetCrtc(fd: c_int, id: u32) -> *mut Crtc;
    fn drmModeFreeCrtc(c: *mut Crtc);
}
#[link(name = "gdk-3")]
extern "C" {
    fn gdk_display_get_default() -> *mut c_void;
    fn gdk_display_get_n_monitors(display: *mut c_void) -> c_int;
    fn gdk_display_get_monitor(display: *mut c_void, n: c_int) -> *mut c_void;
    fn gdk_monitor_get_refresh_rate(monitor: *mut c_void) -> c_int;
}
extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

fn period(clock: u32, htotal: u16, vtotal: u16) -> Option<Duration> {
    let hz = f64::from(clock) * 1000.0 / (f64::from(htotal) * f64::from(vtotal));
    (20.0..=1000.0).contains(&hz).then(|| Duration::from_secs_f64(1.0 / hz))
}

/// Frame time of the monitor on CRTC number `pipe`
fn ask(fd: c_int, pipe: usize) -> Option<Duration> {
    // SAFETY: pointers from libdrm, checked for null and freed by it
    unsafe {
        let all = drmModeGetResources(fd).as_mut()?;
        let id = (pipe < all.count_crtcs.max(0) as usize && !all.crtcs.is_null()).then(|| *all.crtcs.add(pipe));
        drmModeFreeResources(all);
        let crtc = drmModeGetCrtc(fd, id?).as_mut()?;
        let found = if crtc.valid != 0 { period(crtc.clock, crtc.htotal, crtc.vtotal) } else { None };
        drmModeFreeCrtc(crtc);
        found
    }
}

/// WebKitGTK divides by the refresh rate, so every monitor has to report one
fn rates_known() -> bool {
    // SAFETY: called on the GTK thread, pointers are checked for null
    unsafe {
        let display = gdk_display_get_default();
        !display.is_null() && (0..gdk_display_get_n_monitors(display)).all(|n| { let m = gdk_display_get_monitor(display, n); !m.is_null() && gdk_monitor_get_refresh_rate(m) >= 20_000 })
    }
}

/// Time left until the next multiple of `every`
fn until_next(now: Duration, every: Duration) -> Duration {
    let (now, every) = (now.as_nanos(), every.as_nanos().max(1));
    Duration::from_nanos((every - now % every) as u64)
}

thread_local! {
    // WebKitGTK has one thread per monitor
    static BEGAN: Instant = Instant::now();
    static RATE: Cell<Option<(c_int, usize, Instant, Duration)>> = const { Cell::new(None) };
}

fn wait_by_clock(fd: c_int, pipe: usize) -> bool {
    let kept = RATE.get().filter(|(f, p, at, _)| *f == fd && *p == pipe && at.elapsed().as_secs() < 5).map(|k| k.3);
    let Some(every) = kept.or_else(|| ask(fd, pipe)) else { return false };
    if kept.is_none() {
        RATE.set(Some((fd, pipe, Instant::now(), every)));
    }
    std::thread::sleep(until_next(BEGAN.with(Instant::elapsed), every));
    true
}

/// # Safety
/// As libdrm's: `v` points to a drmVBlank.
#[no_mangle]
pub unsafe extern "C" fn drmWaitVBlank(fd: c_int, v: *mut VBlank) -> c_int {
    let Some(v) = v.as_mut() else { return -1 };
    let (asked, sequence) = (v.kind, v.sequence);
    loop {
        let ret = ioctl(fd, WAIT, std::ptr::from_mut(v).cast::<c_void>());
        let error = if ret == 0 { 0 } else { std::io::Error::last_os_error().raw_os_error().unwrap_or(0) };
        v.kind &= !RELATIVE; // same as libdrm: after EINTR the sequence is already absolute
        if error == AGAIN {
            continue;
        }
        if error != NOT_SUPPORTED || asked & RELATIVE == 0 {
            return ret;
        }
        let pipe = if asked & SECONDARY != 0 { 1 } else { (asked >> 1 & 0x1f) as usize };
        // WebKitGTK probes with sequence 0
        let there = if sequence == 0 { rates_known() && ask(fd, pipe).is_some() } else { wait_by_clock(fd, pipe) };
        return if there { 0 } else { -1 };
    }
}

/// Nothing calls it here, so keep the linker from dropping it
#[used]
static KEPT: unsafe extern "C" fn(c_int, *mut VBlank) -> c_int = drmWaitVBlank;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_comes_from_the_mode() {
        let hz = |p: Option<Duration>| 1.0 / p.unwrap().as_secs_f64();
        assert!((hz(period(148_500, 2200, 1125)) - 60.0).abs() < 0.01);
        assert!((hz(period(325_080, 2032, 1112)) - 143.86).abs() < 0.01);
        assert_eq!(period(0, 0, 0), None);
    }

    #[test]
    fn beats_fall_on_multiples() {
        let every = Duration::from_millis(7);
        assert_eq!(until_next(Duration::from_millis(0), every), every);
        assert_eq!(until_next(Duration::from_millis(20), every), Duration::from_millis(1));
        assert_eq!(until_next(Duration::from_millis(21), every), every);
    }

    #[test]
    fn layouts_are_libdrms() {
        assert_eq!(size_of::<VBlank>(), 24);
        assert_eq!(std::mem::offset_of!(Crtc, clock), 28);
        assert_eq!(std::mem::offset_of!(Crtc, htotal), 38);
        assert_eq!(std::mem::offset_of!(Crtc, vtotal), 48);
    }
}
