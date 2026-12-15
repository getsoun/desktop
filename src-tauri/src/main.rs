// One frameless window with the web player in the system's web view (WebView2 on Windows). On Linux this is only the fallback,
// normally engine.rs starts Electron instead. The page draws its own title bar.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod clock;
#[cfg(target_os = "linux")]
mod desk;
mod discord;
#[cfg(target_os = "linux")]
mod engine;
#[cfg(target_os = "linux")]
mod graphics;
mod links;
mod local;
#[cfg(windows)]
mod rest;
#[cfg(windows)]
mod taskbar;
mod update;
#[cfg(target_os = "linux")]
mod vblank;

use std::sync::OnceLock;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

/// Google and Spotify refuse to sign in inside an embedded view
#[cfg_attr(windows, allow(dead_code))]
const SIGN_IN_HOSTS: [&str; 2] = ["accounts.google.com", "accounts.spotify.com"];

static APP: OnceLock<AppHandle> = OnceLock::new();
static TRAY_PLAY: OnceLock<MenuItem<Wry>> = OnceLock::new();

pub fn app() -> Option<&'static AppHandle> {
    APP.get()
}

/// "prev", "toggle" or "next", from the taskbar buttons and the tray
pub fn media(action: &str) {
    if let Some(w) = APP.get().and_then(|a| a.get_webview_window("main")) {
        let _ = w.eval(format!("window.sounMedia && window.sounMedia({action:?})"));
    }
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Called by the page: playing or not, and the translated labels
#[tauri::command]
fn media_state(playing: bool, play: String, pause: String) {
    if let Some(item) = TRAY_PLAY.get() {
        let _ = item.set_text(if playing { pause } else { play });
    }
    #[cfg(windows)]
    taskbar::set_playing(playing);
}

/// Translated tray labels
#[tauri::command]
fn tray_words(app: AppHandle, prev: String, next: String, open: String, quit: String) {
    if let Some(tray) = app.tray_by_id("main") {
        if let Ok(menu) = build_menu(&app, &prev, &next, &open, &quit) {
            let _ = tray.set_menu(Some(menu));
        }
    }
}

fn build_menu(app: &AppHandle, prev: &str, next: &str, open: &str, quit: &str) -> tauri::Result<Menu<Wry>> {
    let play = TRAY_PLAY.get().cloned().map(Ok).unwrap_or_else(|| MenuItem::with_id(app, "toggle", "Play", true, None::<&str>))?;
    let _ = TRAY_PLAY.set(play.clone());
    Menu::with_items(app, &[
        &MenuItem::with_id(app, "prev", prev, true, None::<&str>)?,
        &play,
        &MenuItem::with_id(app, "next", next, true, None::<&str>)?,
        &PredefinedMenuItem::separator(app)?,
        &MenuItem::with_id(app, "open", open, true, None::<&str>)?,
        &MenuItem::with_id(app, "quit", quit, true, None::<&str>)?,
    ])
}

fn main() {
    #[cfg(target_os = "linux")]
    {
        engine::begin();
        graphics::choose();
    }
    update::begin();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            show_window(app);
            if let (Some(code), Some(w)) = (links::code_in(&args), app.get_webview_window("main")) {
                let _ = w.eval(format!("window.sounOpen && window.sounOpen({code:?})"));
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            local::music_dirs, local::music_roots, local::pick_folder, local::scan_music, local::read_song, local::song_cover,
            media_state, tray_words, discord::discord_status, update::update_part, update::update_ready, update::update_restart,
            #[cfg(target_os = "linux")]
            engine::move_put,
            #[cfg(target_os = "linux")]
            engine::move_done
        ])
        .setup(|app| {
            let _ = APP.set(app.handle().clone());
            app.manage(local::roots(app.handle()));
            // the window is created here and not by tauri.conf.json because on_navigation has to be set before it loads
            let mut config = app.config().app.windows.first().cloned().expect("the main window's config");
            #[cfg(windows)]
            links::register();
            // with the Edge user agent from tauri.conf.json sites would send formats WebKit can't play
            #[cfg(target_os = "linux")]
            {
                config.user_agent = Some(format!("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15 soun-desktop/{}", env!("CARGO_PKG_VERSION")));
            }
            // started from a soun:// link
            if let (Some(code), tauri::WebviewUrl::External(url)) = (links::code_in(&std::env::args().collect::<Vec<_>>()), &mut config.url) {
                url.set_query(Some(&format!("s={code}")));
            }
            let window = tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?
                .on_navigation(|url| {
                    let host = url.host_str().unwrap_or("");
                    let web = matches!(url.scheme(), "http" | "https");
                    // WebView2 reports only top level navigation here, WebKitGTK reports iframes too
                    #[cfg(windows)]
                    {
                        if (url.scheme() == "https" && host == "soun.bonnyhka.dev") || url.scheme() == "about" {
                            return true;
                        }
                        if web {
                            let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
                        }
                        false
                    }
                    #[cfg(not(windows))]
                    {
                        if web && SIGN_IN_HOSTS.contains(&host) {
                            let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
                            return false;
                        }
                        true
                    }
                })
                .build()?;
            #[cfg(windows)]
            taskbar::attach(&window);
            #[cfg(target_os = "linux")]
            {
                graphics::watch(&window);
                clock::keep(&window);
                engine::prepare(app.handle().clone());
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            let _ = window;

            let menu = build_menu(app.handle(), "Previous", "Next", "Open soun", "Quit")?;
            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().cloned().expect("the app icon"))
                .tooltip("soun")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "prev" => media("prev"),
                    "toggle" => media("toggle"),
                    "next" => media("next"),
                    "open" => show_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        show_window(tray.app_handle());
                    }
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            #[cfg(windows)]
            rest::watch(window, event);
            #[cfg(not(windows))]
            let _ = (window, event);
        })
        .run(tauri::generate_context!())
        .expect("soun could not start");
}
