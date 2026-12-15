// Exports localStorage and IndexedDB from WebKitGTK for move-in.cjs. engine.rs runs it in the page every 30 seconds.
// Blobs become separate files and are sent once, the rest is one JSON. Nothing is deleted here.
(() => {
  const PIECE = 384 * 1024; // multiple of 3, so base64 chunks can be joined
  const STUCK = 60_000; // WebKitGTK sometimes never answers, start again after this
  // `sent` starts from the time, so a reloaded page doesn't overwrite files the last manifest points to
  const me = (window.__sounMoving ??= { files: new Map(), sent: Date.now() % 1e7, run: 0, busy: false, moved: 0, last: "" });
  if (location.origin !== "https://soun.bonnyhka.dev" || (me.busy && performance.now() - me.moved < STUCK)) return;
  const run = ++me.run;
  const invoke = async (what, args) => {
    if (run !== me.run) throw new Error("another one goes on");
    me.moved = performance.now();
    return window.__TAURI__.core.invoke(what, args);
  };
  const base64 = (blob) => new Promise((done, fail) => {
    const r = new FileReader();
    r.onload = () => done(r.result.slice(r.result.indexOf(",") + 1));
    r.onerror = () => fail(r.error);
    r.readAsDataURL(blob);
  });
  const send = async (name, blob) => {
    for (let at = 0; at === 0 || at < blob.size; at += PIECE) await invoke("move_put", { name, data: blob.size ? await base64(blob.slice(at, at + PIECE)) : "", first: at === 0 });
  };
  /** Makes a record fit into JSON: special types become {$: type, ...}. `where` identifies a blob, so it is sent once */
  const plain = async (v, where) => {
    if (v instanceof Blob) {
      const key = `${where}|${v.size}|${v.type}|${v.lastModified || 0}`;
      if (!me.files.has(key)) {
        const name = `b${++me.sent}`;
        // WebKitGTK throws NotFoundError for a blob rewritten in this session, it can be read after a restart.
        // After a few starts (__sounLeave) give up and export an empty one
        await send(name, v).catch((e) => { if (e?.name !== "NotFoundError" || !window.__sounLeave) throw e; return send(name, new Blob([])); });
        await invoke("move_done", { name });
        me.files.set(key, name);
      }
      return { $: v instanceof File ? "file" : "blob", in: me.files.get(key), type: v.type, name: v.name, at: v.lastModified };
    }
    if (v instanceof Date) return { $: "date", at: +v };
    if (v instanceof ArrayBuffer) return { $: "buffer", of: [...new Uint8Array(v)] };
    if (ArrayBuffer.isView(v)) return { $: "array", kind: v.constructor.name, of: [...v] };
    if (Array.isArray(v)) return Promise.all(v.map((x, i) => plain(x, `${where}.${i}`)));
    if (v && typeof v === "object") {
      const out = {};
      for (const k of Object.keys(v)) if (v[k] !== undefined) out[k] = await plain(v[k], `${where}.${k}`);
      return out;
    }
    return typeof v === "number" && !Number.isFinite(v) ? null : v;
  };
  const when = (r) => new Promise((done, fail) => { r.onsuccess = () => done(r.result); r.onerror = () => fail(r.error); });
  me.busy = true;
  me.moved = performance.now();
  (async () => {
    const bases = [];
    for (const { name } of await indexedDB.databases()) {
      const db = await when(indexedDB.open(name));
      const stores = [];
      for (const s of db.objectStoreNames) {
        const all = db.transaction(s).objectStore(s);
        const [keys, records] = await Promise.all([when(all.getAllKeys()), when(all.getAll())]);
        const kept = [];
        for (let i = 0; i < keys.length; i++) kept.push([keys[i], await plain(records[i], `${name}/${s}/${keys[i]}`)]);
        stores.push({ name: s, path: all.keyPath, counts: all.autoIncrement, kept });
      }
      bases.push({ name, version: db.version, stores });
      db.close();
    }
    const all = JSON.stringify({ local: { ...localStorage }, bases });
    if (all === me.last) return;
    await send("manifest", new Blob([all]));
    await invoke("move_done", { name: "manifest" });
    if (!me.last) document.dispatchEvent(new Event("soun:renewed")); // the page shows its restart button
    me.last = all;
  })().catch((e) => console.warn("soun: moving", e)).finally(() => { if (run === me.run) me.busy = false; });
})();
