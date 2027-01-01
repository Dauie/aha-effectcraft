// Regression for the old Save action: the browser can accept a download handoff without writing
// a file. The real page must keep that project's dirty state and its leave handler afterwards.
export async function checkSaveCancel(js) {
  const result = await js(`(async () => {
    const picker = Object.getOwnPropertyDescriptor(window, "showSaveFilePicker");
    const click = Object.getOwnPropertyDescriptor(HTMLAnchorElement.prototype, "click");
    let handoffs = 0;
    const allowLeave = () => {
      const leave = new Event("beforeunload", { cancelable: true });
      window.dispatchEvent(leave);
      return !leave.defaultPrevented;
    };
    const summary = () => effectcraft.execute("project.summary", {});
    try {
      Object.defineProperty(window, "showSaveFilePicker", { configurable: true, writable: true, value: undefined });
      HTMLAnchorElement.prototype.click = function () { if (this.download.endsWith(".ecproj")) handoffs++; };
      await effectcraft.execute("layer.newSolid", {name: "Save cancellation fixture"});
      const before = await summary();
      await effectcraft.execute("file.saveAs", {path: "/smoke-unwritten.ecproj"});
      const after = await summary();
      const allowedLeave = allowLeave();
      const failures = [];
      for (const [name, pick] of [
        ["smoke-cancelled.ecproj", async () => { throw new DOMException("test picker cancelled", "AbortError"); }],
        ["smoke-failed.ecproj", async () => ({name: "smoke-failed.ecproj", getFile: async () => new File([], "smoke-failed.ecproj", {lastModified: 1}), createWritable: async () => ({
          write: async () => {}, close: async () => { throw new DOMException("test close failed", "QuotaExceededError"); },
          abort: async () => {},
        })})],
      ]) {
        Object.defineProperty(window, "showSaveFilePicker", { configurable: true, writable: true, value: pick });
        const path = "/" + name;
        const error = await effectcraft.execute("file.saveAs", {path}).then(() => null, (e) => String(e));
        const current = await summary();
        failures.push({error, dirty: current.dirty, pathUnchanged: current.path === before.path,
          noFile: effectcraft.readFile(path) == null, allowedLeave: allowLeave()});
      }
      return {handoffs, before: before.dirty, after: after.dirty, pathUnchanged: before.path === after.path,
        noFile: effectcraft.readFile("/smoke-unwritten.ecproj") == null, allowedLeave, failures};
    } finally {
      if (picker) Object.defineProperty(window, "showSaveFilePicker", picker);
      else delete window.showSaveFilePicker;
      if (click) Object.defineProperty(HTMLAnchorElement.prototype, "click", click);
      else delete HTMLAnchorElement.prototype.click;
    }
  })()`);
  if (result.handoffs !== 1 || !result.before) {
    throw new Error(`save-cancel fixture did not submit one write from a dirty document: ${JSON.stringify(result)}`);
  }
  if (!result.after || !result.pathUnchanged || !result.noFile || result.allowedLeave) {
    throw new Error(`cancelling the browser save must leave the project unsaved with its leave warning: ${JSON.stringify(result)}`);
  }
  const [cancel, failed] = result.failures;
  if (cancel.error !== "Save cancelled." || !failed.error?.includes("The file you picked may now be empty.") ||
      result.failures.some((r) => !r.dirty || !r.pathUnchanged || !r.noFile || r.allowedLeave)) {
    throw new Error(`a cancelled picker or failed close must not mark the file saved: ${JSON.stringify(result.failures)}`);
  }
  return result;
}

// Fail the project's own durable write (not autosave or another file), using either web store.
export async function checkBrowserSaveReceipt(js) {
  const result = await js(`(async () => {
    const path = "/smoke-durable-save-failed.ecproj";
    const storageKey = "files" + path;
    const opfs = globalThis.FileSystemFileHandle?.prototype;
    const idb = globalThis.IDBObjectStore?.prototype;
    const writable = opfs && Object.getOwnPropertyDescriptor(opfs, "createWritable");
    const put = idb && Object.getOwnPropertyDescriptor(idb, "put");
    let attempts = 0;
    const fail = () => { attempts++; return new DOMException("test durable project write failed", "QuotaExceededError"); };
    await effectcraft.flush();
    const before = await effectcraft.execute("project.summary", {});
    try {
      if (writable?.value) Object.defineProperty(opfs, "createWritable", {...writable, value: async function (...args) {
        if (this.name === encodeURIComponent(storageKey)) throw fail();
        return writable.value.apply(this, args);
      }});
      if (put?.value) Object.defineProperty(idb, "put", {...put, value: function (entry, ...args) {
        if (entry?.key === storageKey) throw fail();
        return put.value.call(this, entry, ...args);
      }});
      const error = await effectcraft.saveToBrowser(path).then(() => null, (e) => String(e));
      // Even the old immediate-success implementation must reach the real failed write in this test.
      await effectcraft.flush().catch(() => {});
      const after = await effectcraft.execute("project.summary", {});
      const leave = new Event("beforeunload", {cancelable: true});
      window.dispatchEvent(leave);
      return {attempts, error, dirtyBefore: before.dirty, dirtyAfter: after.dirty,
        pathUnchanged: after.path === before.path, warned: leave.defaultPrevented};
    } finally {
      if (writable) Object.defineProperty(opfs, "createWritable", writable);
      if (put) Object.defineProperty(idb, "put", put);
      await effectcraft.flush();
      await effectcraft.removeStored(path);
      await effectcraft.flush();
    }
  })()`);
  if (!result.attempts || !result.dirtyBefore || !result.error?.includes("test durable project write failed") ||
      !result.dirtyAfter || !result.pathUnchanged || !result.warned) {
    throw new Error(`saveToBrowser must wait for the durable write and reject without changing the saved baseline: ${JSON.stringify(result)}`);
  }
  return result;
}
