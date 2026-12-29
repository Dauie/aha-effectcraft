// Loads the program and offers the page API (docs/web.md). A file of its own: the page policy allows no inline script.
const t0 = performance.now();
window.effectcraftLoad = {};
// The agent / test API: the desktop control channel as promises (docs/web.md).
function pageApi(ec) { return {
  request: (method, params) => ec.request(method, params ?? {}),
  execute: (command, params) => ec.request("engine.execute", { command, params: params ?? {} }),
  commands: () => ec.request("engine.commands", {}),
  inspect: () => ec.request("ui.inspect", {}),
  screenshot: (params) => ec.request("ui.screenshot", params ?? {}),
  renderFrame: (params) => ec.request("render.frame", { base64: true, ...(params ?? {}) }),
  files: () => ec.files(),
  readFile: (path) => ec.readFile(path),
  addFile: async (fileOrUrl, name) => {
    let bytes;
    if (typeof fileOrUrl === "string") {
      bytes = new Uint8Array(await (await fetch(fileOrUrl)).arrayBuffer());
      name = name ?? fileOrUrl.split("/").pop();
    } else {
      bytes = new Uint8Array(await fileOrUrl.arrayBuffer());
      name = name ?? fileOrUrl.name;
    }
    return ec.addFile(name, bytes);
  },
  info: () => ({
    ...ec.info(),
    crossOriginIsolated: self.crossOriginIsolated,
    webgpu: !!navigator.gpu,
    load: window.effectcraftLoad,
  }),
  // Browser storage (OPFS / IndexedDB): save without downloading, list, remove, wait for writes.
  saveToBrowser: (path) => ec.saveToBrowser(path ?? undefined),
  listStored: () => ec.listStored(),
  removeStored: (path) => ec.removeStored(path),
  flush: () => ec.flush(),
  prepareReload: () => ec.prepareReload(),
  // A frame rendered in a frame worker (its GPU by default) vs the page's CPU: {maxDiff, meanDiff, over4, …}.
  workerFrameCheck: (params) => ec.workerFrameCheck(params ?? {}).then(JSON.parse),
}; }
try {
  // A missing module can fail before the Rust handoff ever runs.
  const ec = await import("./effectcraft_web.js");
  window.effectcraft = pageApi(ec);
  // Compile once: the page and its render workers instantiate the same module.
  const wasmUrl = new URL("effectcraft_web_bg.wasm", location.href);
  let module;
  try {
    module = await WebAssembly.compileStreaming(fetch(wasmUrl));
  } catch {
    module = await WebAssembly.compile(await (await fetch(wasmUrl)).arrayBuffer());
  }
  window.effectcraftModule = module;
  await ec.default({ module_or_path: module });
  window.effectcraftLoad.wasmMs = performance.now() - t0;
  await ec.start("effectcraft_canvas");
  window.effectcraftLoad.readyMs = performance.now() - t0;
} catch (e) {
  document.getElementById("aha-startup")?.setAttribute("data-editor-phase", "failed");
  const s = document.getElementById("status");
  if (s) { s.className = "err"; s.textContent = "Aha Parallax failed to start:\n" + (e && e.stack || e); }
  window.effectcraftLoad.error = String(e);
  throw e;
}
