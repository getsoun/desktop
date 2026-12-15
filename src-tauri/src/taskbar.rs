// Previous, play/pause and next under the taskbar preview (ITaskbarList3). The window is subclassed to get TaskbarButtonCreated
// and the clicks (WM_COMMAND). Icons are drawn in code, 32 px.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use tauri::Manager;
use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, SetWindowSubclass, TaskbarList, THBF_ENABLED, THBN_CLICKED, THB_FLAGS, THB_ICON,
    THB_TOOLTIP, THUMBBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, RegisterWindowMessageW, HICON, ICONINFO, WM_COMMAND};

const PREV: u32 = 1;
const TOGGLE: u32 = 2;
const NEXT: u32 = 3;
const SIZE: i32 = 32;

static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static PLAYING: AtomicBool = AtomicBool::new(false);
static ADDED: AtomicBool = AtomicBool::new(false);
static CREATED_MSG: AtomicIsize = AtomicIsize::new(0);

/// `inside(x, y)` takes 0..1 coordinates and says if the pixel is white
fn icon(inside: impl Fn(f32, f32) -> bool) -> HICON {
    let n = SIZE as usize;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            // 2x2 supersampling
            let mut cover = 0;
            for sy in 0..2 {
                for sx in 0..2 {
                    if inside((x as f32 + 0.25 + sx as f32 * 0.5) / n as f32, (y as f32 + 0.25 + sy as f32 * 0.5) / n as f32) {
                        cover += 1;
                    }
                }
            }
            let a = (cover * 255 / 4) as u8;
            let i = (y * n + x) * 4;
            px[i..i + 4].copy_from_slice(&[a, a, a, a]); // BGRA, premultiplied white
        }
    }
    unsafe {
        let color = CreateBitmap(SIZE, SIZE, 1, 32, Some(px.as_ptr() as *const _));
        let mask_bits = vec![0u8; n * n / 8];
        let mask = CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bits.as_ptr() as *const _));
        let info = ICONINFO { fIcon: BOOL(1), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let h = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        h
    }
}

fn tri(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> bool {
    let s = |px: f32, py: f32, qx: f32, qy: f32, rx: f32, ry: f32| (px - rx) * (qy - ry) - (qx - rx) * (py - ry);
    let (d1, d2, d3) = (s(x, y, ax, ay, bx, by), s(x, y, bx, by, cx, cy), s(x, y, cx, cy, ax, ay));
    !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
}
fn bar(x: f32, y: f32, x0: f32, x1: f32) -> bool { x >= x0 && x <= x1 && y >= 0.25 && y <= 0.75 }

fn play_icon() -> HICON { icon(|x, y| tri(x, y, 0.33, 0.22, 0.33, 0.78, 0.8, 0.5)) }
fn pause_icon() -> HICON { icon(|x, y| bar(x, y, 0.3, 0.43) || bar(x, y, 0.57, 0.7)) }
fn prev_icon() -> HICON { icon(|x, y| bar(x, y, 0.24, 0.33) || tri(x, y, 0.76, 0.25, 0.76, 0.75, 0.35, 0.5)) }
fn next_icon() -> HICON { icon(|x, y| bar(x, y, 0.67, 0.76) || tri(x, y, 0.24, 0.25, 0.24, 0.75, 0.65, 0.5)) }

fn tip(s: &str) -> [u16; 260] {
    let mut t = [0u16; 260];
    for (i, c) in s.encode_utf16().take(259).enumerate() {
        t[i] = c;
    }
    t
}

fn button(id: u32, icon: HICON, text: &str) -> THUMBBUTTON {
    THUMBBUTTON { dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS, iId: id, iBitmap: 0, hIcon: icon, szTip: tip(text), dwFlags: THBF_ENABLED }
}

fn taskbar() -> Option<ITaskbarList3> {
    unsafe {
        // usually initialised already by WebView2
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let t: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok()?;
        t.HrInit().ok()?;
        Some(t)
    }
}

static PLAY_ICON: AtomicIsize = AtomicIsize::new(0);
static PAUSE_ICON: AtomicIsize = AtomicIsize::new(0);

fn cached(slot: &AtomicIsize, make: fn() -> HICON) -> HICON {
    let v = slot.load(Ordering::Relaxed);
    if v != 0 {
        return HICON(v as _);
    }
    let h = make();
    slot.store(h.0 as isize, Ordering::Relaxed);
    h
}

fn toggle_button() -> THUMBBUTTON {
    if PLAYING.load(Ordering::Relaxed) { button(TOGGLE, cached(&PAUSE_ICON, pause_icon), "Pause") }
    else { button(TOGGLE, cached(&PLAY_ICON, play_icon), "Play") }
}

fn add_buttons(hwnd: HWND) {
    if let Some(t) = taskbar() {
        let buttons = [button(PREV, prev_icon(), "Previous"), toggle_button(), button(NEXT, next_icon(), "Next")];
        // when Explorer restarts the buttons have to be updated, not added
        let ok = if ADDED.load(Ordering::Relaxed) {
            unsafe { t.ThumbBarUpdateButtons(hwnd, &buttons) }
        } else {
            unsafe { t.ThumbBarAddButtons(hwnd, &buttons) }
        };
        if ok.is_ok() {
            ADDED.store(true, Ordering::Relaxed);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg as isize == CREATED_MSG.load(Ordering::Relaxed) {
        ADDED.store(false, Ordering::Relaxed);
        add_buttons(hwnd);
    } else if msg == WM_COMMAND && ((wparam.0 >> 16) & 0xffff) as u32 == THBN_CLICKED {
        match (wparam.0 & 0xffff) as u32 {
            PREV => crate::media("prev"),
            TOGGLE => crate::media("toggle"),
            NEXT => crate::media("next"),
            _ => {}
        }
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

pub fn attach(window: &tauri::WebviewWindow) {
    let Ok(h) = window.hwnd() else { return };
    let raw = h.0 as isize;
    HWND_RAW.store(raw, Ordering::Relaxed);
    let _ = window.run_on_main_thread(move || unsafe {
        let hwnd = HWND(raw as _);
        CREATED_MSG.store(RegisterWindowMessageW(w!("TaskbarButtonCreated")) as isize, Ordering::Relaxed);
        let _ = SetWindowSubclass(hwnd, Some(proc), 0x50554e, 0);
        add_buttons(hwnd);
    });
    // TaskbarButtonCreated may come before the subclass is set, so retry for a few seconds
    let app = window.app_handle().clone();
    std::thread::spawn(move || {
        for wait in [300u64, 700, 1500, 3000, 6000] {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            if ADDED.load(Ordering::Relaxed) {
                break;
            }
            let _ = app.run_on_main_thread(move || add_buttons(HWND(raw as _)));
        }
    });
}

pub fn set_playing(playing: bool) {
    if PLAYING.swap(playing, Ordering::Relaxed) == playing {
        return;
    }
    let raw = HWND_RAW.load(Ordering::Relaxed);
    if raw == 0 || !ADDED.load(Ordering::Relaxed) {
        return;
    }
    if let Some(app) = crate::app() {
        let _ = app.run_on_main_thread(move || {
            if let Some(t) = taskbar() {
                let _ = unsafe { t.ThumbBarUpdateButtons(HWND(raw as _), &[toggle_button()]) };
            }
        });
    }
}
