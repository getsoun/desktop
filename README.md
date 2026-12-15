# soun for Windows and Linux

![The soun player](player.png)

The desktop app of [soun](https://soun.bonnyhka.dev), a music player. The player itself is a web page, this is the window around
it and everything a page can't do on its own:

- plays music files from your computer
- shows the current song in Discord
- tray menu, and playback buttons in the Windows taskbar preview
- opens `soun://` links
- updates itself, signed builds only

Downloads are on [the website](https://soun.bonnyhka.dev/#made).

## How it works

On Windows it is a [Tauri](https://tauri.app) app that uses the system's WebView2.

Linux started the same way with WebKitGTK, but scrolling the player took more than a whole CPU core. So now the Rust program
downloads [Electron](https://www.electronjs.org) on first start, moves your data over and opens the window there. WebKitGTK stays as
a fallback for systems where Chromium's sandbox isn't allowed.

| File | What it does |
| --- | --- |
| `src-tauri/src/main.rs` | window, tray, commands the page can call |
| `src-tauri/src/local.rs` | local music, and which folders the page may read |
| `src-tauri/src/update.rs` | self-update and signature check |
| `src-tauri/src/discord.rs` | Discord Rich Presence |
| `src-tauri/src/taskbar.rs`, `rest.rs` | Windows only: taskbar buttons, memory of a minimised window |
| `src-tauri/src/engine.rs`, `electron/` | Linux only: Electron window and the move from WebKitGTK |
| `src-tauri/src/graphics.rs`, `desk.rs`, `clock.rs`, `vblank.rs` | Linux only: making WebKitGTK smooth, mostly on NVIDIA |

The page is treated as untrusted. It can only call the commands listed in `src-tauri/capabilities/player.json`, read audio files in
Downloads, Music and folders picked in the system dialog, and install updates signed with our key.

`linux/engine.json` points to the official Electron build, repacked without the languages soun doesn't have.

## Build

You need [Rust](https://rustup.rs). On Linux also the
[Tauri prerequisites](https://tauri.app/start/prerequisites/#linux) and libdrm.

```
cd src-tauri
cargo test
cargo run --release
```

`SOUN_ENGINE=webkit` keeps the window in WebKitGTK.

## Who made it

The idea, the design and the decisions are human. The code was written together with
[Claude](https://claude.com/claude-code).

Found a bug? Write to [@getsoun](https://t.me/getsoun).

## License

[GPL-3.0](LICENSE). The soun name and logo are not covered by it, so give your own version another name and icon.
