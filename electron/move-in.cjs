// Imports what move-out.js exported. Preload of a hidden window on the player's origin, see moveIn() in main.cjs.
const { ipcRenderer } = require("electron");

const when = (r) => new Promise((done, fail) => { r.onsuccess = () => done(r.result); r.onerror = () => fail(r.error); });
const KINDS = { Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array };

async function whole(v) {
  if (Array.isArray(v)) return Promise.all(v.map(whole));
  if (!v || typeof v !== "object") return v;
  if (v.$ === "file") return new File([await ipcRenderer.invoke("moving-file", v.in)], v.name, { type: v.type, lastModified: v.at });
  if (v.$ === "blob") return new Blob([await ipcRenderer.invoke("moving-file", v.in)], { type: v.type });
  if (v.$ === "date") return new Date(v.at);
  if (v.$ === "buffer") return new Uint8Array(v.of).buffer;
  if (v.$ === "array") return new KINDS[v.kind](v.of);
  const out = {};
  for (const k of Object.keys(v)) out[k] = await whole(v[k]);
  return out;
}

async function moveIn() {
  const { local, bases } = JSON.parse(await ipcRenderer.invoke("moving"));
  for (const [k, v] of Object.entries(local)) localStorage.setItem(k, v);
  for (const { name, version, stores } of bases) {
    const ask = indexedDB.open(name, version);
    ask.onupgradeneeded = () => { for (const s of stores) if (!ask.result.objectStoreNames.contains(s.name)) ask.result.createObjectStore(s.name, { keyPath: s.path, autoIncrement: s.counts }); };
    const db = await when(ask);
    for (const s of stores) {
      for (const [key, kept] of s.kept) { // one record at a time, saved songs don't fit in memory together
        const v = await whole(kept), put = db.transaction(s.name, "readwrite", { durability: "strict" }).objectStore(s.name);
        await when(s.path === null ? put.put(v, key) : put.put(v));
      }
    }
    db.close();
  }
}

if (location.origin === "https://soun.bonnyhka.dev") moveIn().then(() => ipcRenderer.invoke("moving-done"), (e) => ipcRenderer.invoke("moving-done", String(e?.message || e)));
