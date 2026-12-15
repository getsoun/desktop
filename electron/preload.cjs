// The parts of window.__TAURI__ the player uses.
const { contextBridge, ipcRenderer } = require("electron");

const ask = (name, args) => ipcRenderer.invoke("soun", name, args);
if (location.origin === "https://soun.bonnyhka.dev") {
  const win = { minimize: () => ask("minimize"), toggleMaximize: () => ask("toggleMaximize"), isMaximized: () => ask("isMaximized"), close: () => ask("close") };
  contextBridge.exposeInMainWorld("__TAURI__", {
    core: { invoke: (name, args) => ask(name, args) },
    opener: { openUrl: (url) => ask("openUrl", url) },
    window: { getCurrentWindow: () => win },
  });
}
