fn main() {
    // see src/vblank.rs
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,--export-dynamic-symbol=drmWaitVBlank");
    }
    // commands the page may call, allowed in capabilities/player.json
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
        "music_dirs", "music_roots", "pick_folder", "scan_music", "read_song", "song_cover", "media_state", "tray_words", "discord_status",
        "update_part", "update_ready", "update_restart", "move_put", "move_done",
    ])))
    .expect("failed to run tauri-build");
}
