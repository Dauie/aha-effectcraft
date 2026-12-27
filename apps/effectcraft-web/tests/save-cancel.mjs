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
      return {handoffs, before: before.dirty, after: after.dirty, pathUnchanged: before.path === after.path,
        noFile: effectcraft.readFile("/smoke-unwritten.ecproj") == null, allowedLeave: allowLeave()};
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
  return result;
}
