// The Linux window. Started by src-tauri/src/engine.rs, which stays running and handles what needs the system: music folders,
// Discord, updates. preload.cjs gives the page the same API as Tauri.
// For work on the window alone: `electron .` in this folder, those parts don't work then.
const { app, BrowserWindow, dialog, ipcMain, Menu, session, shell, Tray } = require("electron");
const fs = require("node:fs");
const net = require("node:net");
const path = require("node:path");

const SITE = "https://soun.bonnyhka.dev";
const ICON = [path.join(__dirname, "soun.png"), path.join(__dirname, "../linux/soun.png")].find((f) => fs.existsSync(f));
const CODE = /^soun:\/\/s\/([A-Za-z0-9]{8})\/?$/;
const AGAIN = 64; // exit code, engine.rs restarts the app
const PATIENCE = 120_000;

const codeIn = (args) => args.map((a) => CODE.exec(a)?.[1]).find(Boolean);
const ours = (url) => { try { return new URL(url).origin === SITE; } catch { return false; } };
const openOutside = (url) => (/^(https?|spotify):/.test(url) ? shell.openExternal(url) : Promise.reject(new Error("not a web link")));

// {id, ask, with} -> {id, ok} or {id, no}, one JSON per line
const home = process.env.SOUN_HOME;
const line = process.env.SOUN_LINE ? new net.Socket({ fd: Number(process.env.SOUN_LINE), readable: true, writable: true }) : null;
delete process.env.SOUN_LINE;
const waiting = new Map();
let asked = 0, half = "";
line?.setEncoding("utf8").on("data", (text) => {
  const lines = (half + text).split("\n");
  half = lines.pop();
  for (const l of lines) {
    const { id, ok, no } = JSON.parse(l), w = waiting.get(id);
    waiting.delete(id);
    if (no === undefined) w?.done(ok); else w?.fail(new Error(no));
  }
}).on("error", () => {}).on("close", () => app.quit());
const ask = (name, args = {}) => new Promise((done, fail) => {
  if (!line) return fail(new Error("soun isn't behind this window"));
  waiting.set(++asked, { done, fail });
  line.write(JSON.stringify({ id: asked, ask: name, with: args }) + "\n");
});

let win = null, tray = null, playing = false, again = false;
let words = { prev: "Previous", next: "Next", open: "Open soun", quit: "Quit", play: "Play", pause: "Pause" };

const tell = (name, value) => win?.webContents.executeJavaScript(`window.${name}?.(${JSON.stringify(value)})`).catch(() => {});
const show = () => { if (win?.isMinimized()) win.restore(); win?.show(); win?.focus(); };
function drawTray() {
  tray?.setContextMenu(Menu.buildFromTemplate([
    { label: words.prev, click: () => tell("sounMedia", "prev") },
    { label: playing ? words.pause : words.play, click: () => tell("sounMedia", "toggle") },
    { label: words.next, click: () => tell("sounMedia", "next") },
    { type: "separator" },
    { label: words.open, click: show },
    { label: words.quit, click: () => app.quit() },
  ]));
}

/** engine.rs lets the page read only folders picked here */
async function pickFolder() {
  const { filePaths: [chosen] } = await dialog.showOpenDialog(win, { properties: ["openDirectory"] });
  return chosen && (await ask("add_folder", { path: chosen })) ? chosen : null;
}

const behind = (name) => (args) => ask(name, args);
/** everything the page can call */
const MAY = {
  minimize: () => win.minimize(),
  toggleMaximize: () => (win.isMaximized() ? win.unmaximize() : win.maximize()),
  isMaximized: () => win.isMaximized(),
  close: () => win.close(),
  openUrl: (url) => openOutside(String(url)),
  media_state: (s) => { playing = !!s.playing; words = { ...words, play: String(s.play), pause: String(s.pause) }; drawTray(); },
  tray_words: (w) => { words = { ...words, prev: String(w.prev), next: String(w.next), open: String(w.open), quit: String(w.quit) }; drawTray(); },
  music_dirs: behind("music_dirs"), music_roots: behind("music_roots"), scan_music: behind("scan_music"), discord_status: behind("discord_status"),
  pick_folder: pickFolder,
  read_song: async (s) => fs.promises.readFile(await ask("song_path", { path: String(s.path) })),
  song_cover: async (s) => Buffer.from(await ask("song_cover", { path: String(s.path) }), "base64"),
  update_part: behind("update_part"), update_ready: behind("update_ready"),
  update_restart: () => { again = true; app.quit(); },
};
ipcMain.handle("soun", (e, name, args) => {
  // YouTube and SoundCloud players run in iframes of the same page, they must not get here
  if (e.senderFrame !== win?.webContents.mainFrame || !ours(e.senderFrame.url) || !Object.hasOwn(MAY, name)) throw new Error(`soun can't ${name}`);
  return MAY[name](args);
});

const agent = () => `Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${process.versions.chrome.split(".")[0]}.0.0.0 Safari/537.36 soun-desktop/${app.getVersion()}`;
const safe = (preload) => ({ preload: path.join(__dirname, preload), sandbox: true, contextIsolation: true, nodeIntegration: false });

function open() {
  win = new BrowserWindow({ title: "soun", icon: ICON, width: 1320, height: 840, minWidth: 980, minHeight: 640, frame: false, backgroundColor: "#0B0B0C", webPreferences: safe("preload.cjs") });
  const page = win.webContents, code = codeIn(process.argv), at = `${SITE}/player${code ? `?s=${code}` : ""}`;
  // Google and Spotify refuse to sign in inside an embedded view
  page.on("will-navigate", (e) => { if (!ours(e.url)) { e.preventDefault(); openOutside(e.url).catch(() => {}); } });
  page.setWindowOpenHandler(({ url }) => { openOutside(url).catch(() => {}); return { action: "deny" }; });
  // Tauri's drag attribute, for Electron
  page.on("dom-ready", () => page.insertCSS("[data-tauri-drag-region] { -webkit-app-region: drag; } .tb-btn { -webkit-app-region: no-drag; }"));
  page.on("did-finish-load", () => ask("up").catch(() => {}));
  // offline on first start: retry, and report "up" so that engine.rs doesn't blame the engine
  page.on("did-fail-load", (_, why, __, ___, whole) => { if (whole && why !== -3) { ask("up").catch(() => {}); setTimeout(() => win?.loadURL(at).catch(() => {}), 3000); } });
  // reload after a crash, up to 3 times a minute
  let died = [];
  page.on("render-process-gone", (_, { reason }) => {
    if (reason === "clean-exit") return;
    console.error(`soun: the page stopped (${reason})`);
    died = [...died.filter((t) => Date.now() - t < 60_000), Date.now()];
    if (died.length <= 3) win?.webContents.reload();
  });
  win.on("closed", () => { win = null; app.quit(); });
  win.loadURL(at).catch(() => {});
}

// import of the WebKitGTK data that move-out.js left in `moving`
async function moveIn() {
  const from = path.join(home, "moving"), list = path.join(from, "manifest.json");
  if (fs.existsSync(path.join(home, "moved")) || !fs.existsSync(list)) return;
  for (const c of JSON.parse(await fs.promises.readFile(path.join(from, "cookies.json"), "utf8"))) {
    await session.defaultSession.cookies.set({ url: SITE, name: c.name, value: c.value, httpOnly: c.httpOnly, secure: true, sameSite: "lax", ...(c.until ? { expirationDate: c.until } : {}) });
  }
  // hidden window on our own origin, so localStorage and IndexedDB end up where the player looks
  const box = new BrowserWindow({ show: false, webPreferences: safe("move-in.cjs") });
  const only = (e) => { if (e.sender !== box.webContents || !ours(e.senderFrame.url)) throw new Error("not for you"); };
  try {
    await new Promise((done, fail) => {
      ipcMain.handle("moving", (e) => { only(e); return fs.promises.readFile(list, "utf8"); });
      ipcMain.handle("moving-file", (e, name) => { only(e); if (!/^b\d+$/.test(name)) throw new Error("no such thing"); return fs.promises.readFile(path.join(from, name)); });
      ipcMain.handle("moving-done", (e, why) => { only(e); if (why) fail(new Error(why)); else done(); });
      setTimeout(fail, PATIENCE, new Error("it took too long"));
      box.webContents.on("render-process-gone", () => fail(new Error("the page stopped")));
      box.loadURL(`${SITE}/note.json`).catch(fail);
    });
    session.defaultSession.flushStorageData();
    await session.defaultSession.cookies.flushStore();
    await fs.promises.writeFile(path.join(home, "moved"), "");
    await fs.promises.rm(from, { recursive: true, force: true });
    await fs.promises.rm(path.join(home, "moving-starts"), { force: true });
  } finally {
    for (const name of ["moving", "moving-file", "moving-done"]) ipcMain.removeHandler(name);
    box.destroy();
  }
}

/** removes old Electron versions */
async function tidy() {
  const all = path.join(home, "engine");
  for (const name of await fs.promises.readdir(all)) {
    if (/^\d+\.\d+\.\d+(\.part)?$/.test(name) && name !== process.versions.electron) await fs.promises.rm(path.join(all, name), { recursive: true, force: true });
  }
}

app.setPath("userData", home ? path.join(home, "profile") : path.join(app.getPath("appData"), "soun-chromium"));
app.commandLine.appendSwitch("autoplay-policy", "no-user-gesture-required");
app.userAgentFallback = agent();
if (!app.requestSingleInstanceLock()) app.quit();
else {
  app.on("second-instance", (_, args) => { show(); const code = codeIn(args); if (code) tell("sounOpen", code); });
  app.on("window-all-closed", () => { /* open() quits; the import window closing must not */ });
  app.on("quit", () => { if (again) process.exit(AGAIN); });
  app.whenReady().then(async () => {
    const may = new Set(["clipboard-sanitized-write", "fullscreen", "notifications"]);
    session.defaultSession.setPermissionRequestHandler((_, what, answer, about) => answer(may.has(what) && ours(about.requestingUrl)));
    // if it fails the data stays in `moving` and is tried again on the next start
    if (home) await moveIn().catch((e) => console.error(`soun: your things didn't all come over yet: ${e.message}`));
    open();
    tray = new Tray(ICON);
    tray.setToolTip("soun");
    tray.on("click", show);
    drawTray();
    if (home) {
      if (!fs.existsSync(path.join(home, "moving/manifest.json"))) fs.writeFileSync(path.join(home, "moved"), "");
      setTimeout(() => tidy().catch(() => {}), 30_000);
    }
  });
}
