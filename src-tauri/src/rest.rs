// WebView2 keeps rendering a minimised window unless the host says it's hidden. Hiding it and lowering the memory target takes
// the app from 202 MB to 7 MB, the music keeps playing.

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{Window, WindowEvent};
use tauri::Manager;
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL};
use windows::core::Interface;

static RESTING: AtomicBool = AtomicBool::new(false);

pub fn watch(window: &Window, event: &WindowEvent) {
    if !matches!(event, WindowEvent::Resized(_) | WindowEvent::Focused(_)) {
        return;
    }
    let minimised = window.is_minimized().unwrap_or(false);
    if RESTING.swap(minimised, Ordering::Relaxed) == minimised {
        return;
    }
    let Some(page) = window.app_handle().get_webview_window(window.label()) else { return };
    let _ = page.with_webview(move |w| unsafe {
        let controller = w.controller();
        let _ = controller.SetIsVisible(!minimised);
        // not in older WebView2
        if let Ok(view) = controller.CoreWebView2().and_then(|v| v.cast::<ICoreWebView2_19>()) {
            let level = if minimised { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
            let _ = view.SetMemoryUsageTargetLevel(level);
        }
    });
}
