// The page's Import picker hands files to the real application; only the disposable test's
// operating-system file chooser is replaced. A real unsaved-work prompt must be answered.
export async function checkProjectIntake(js) {
  return js(`(async () => {
    const command = (id, params = {}) => effectcraft.execute(id, params);
    const request = (id, params) => effectcraft.request(id, params);
    const summary = () => command('project.summary');
    const assert = (ok, message) => { if (!ok) throw new Error(message); };
    const wait = async (read, label) => {
      for (let i = 0; i < 150; i++) {
        const value = await read();
        if (value) return value;
        await new Promise(resolve => setTimeout(resolve, 20));
      }
      throw new Error(label);
    };
    const cancel = 'dialog.unsaved.cancel';
    const dontSave = 'dialog.unsaved.dontSave';
    const has = async (id) => (await request('ui.elements', {prefix: id})).some(row => row.id === id);
    const click = (id) => request('ui.click', {id});
    const original = '/intake-baseline.ecproj';
    const next = '/intake-different.ecproj';
    await effectcraft.saveToBrowser(original);
    const baseline = effectcraft.readFile(original);
    await command('layer.newSolid', {name: 'Incoming project fixture'});
    await effectcraft.saveToBrowser(next);
    const incoming = effectcraft.readFile(next);
    assert(baseline.length !== incoming.length || !baseline.every((byte, index) => incoming[index] === byte), 'distinct project bytes');
    await command('layer.newSolid', {name: 'Do not lose this unsaved edit'});
    const before = await summary();
    const intact = () => {
      const now = effectcraft.readFile(original);
      return now?.length === baseline.length && now.every((byte, index) => byte === baseline[index]);
    };
    const sameDirtyProject = async () => {
      const now = await summary();
      return now.dirty && now.path === before.path;
    };
    const pickerClick = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'click');
    let picked = 0;
    Object.defineProperty(HTMLInputElement.prototype, 'click', {configurable: true, writable: true, value() {
      assert(this.type === 'file', 'expected the Import file input');
      const transfer = new DataTransfer();
      transfer.items.add(new File([incoming], original.slice(1)));
      this.files = transfer.files;
      this.dispatchEvent(new Event('change'));
      picked++;
    }});
    const importSelected = () => request('ui.menu.invoke', {command: 'file.import', params: {}});
    try {
      await importSelected();
      await wait(() => has(cancel), 'File > Import must ask about unsaved work');
      assert(picked === 1 && intact() && await sameDirtyProject(), 'prompt must not change stored or active project');
      await click(cancel);
      await wait(async () => !(await has(cancel)), 'Cancel must answer the actual prompt');
      assert(intact() && await sameDirtyProject(), 'Cancel preserves the original and the unsaved edit');
      assert(!effectcraft.readFile('/intake-baseline (2).ecproj'), 'Cancel creates no copy');
      await importSelected();
      await wait(() => has(dontSave), 'a second Import reaches the prompt again');
      await click(dontSave);
      const copied = '/intake-baseline (2).ecproj';
      await wait(async () => (await summary()).path === copied, 'accepted Import opens a separate copy');
      assert(picked === 2 && intact() && !(await summary()).dirty, 'confirmed intake keeps the stored original');
      const got = effectcraft.readFile(copied);
      assert(got?.length === incoming.length && got.every((byte, index) => byte === incoming[index]), 'the opened copy is the selected project');
      const rejected = await effectcraft.addFile(new File(['invalid project bytes'], original.slice(1))).then(() => false, () => true);
      assert(rejected && intact() && (await summary()).path === copied, 'invalid bytes cannot overwrite or replace the current project');
      assert(!effectcraft.readFile('/intake-baseline (3).ecproj'), 'invalid bytes leave no staged file');
      return {picked, cancelledPrompt: true, originalPreserved: true, opened: copied, corruptRejected: rejected};
    } finally {
      if (pickerClick) Object.defineProperty(HTMLInputElement.prototype, 'click', pickerClick);
      else delete HTMLInputElement.prototype.click;
    }
  })()`);
}

export async function checkProjectTemplateControls(js) {
  return js(`(async () => {
    await effectcraft.request('ui.menu.invoke', {id: 'app.settings', params: {page: 'project'}});
    for (let i = 0; i < 150; i++) {
      const rows = await effectcraft.request('ui.elements', {prefix: 'settings.project.'});
      if (rows.some(row => row.id === 'settings.project.compactProjectFiles')) {
        if (rows.some(row => row.id === 'settings.project.templatePath.choose' || row.id === 'settings.project.useTemplate')) {
          throw new Error('Template Project cannot invoke Open in the web Settings');
        }
        await effectcraft.request('ui.key', {key: 'Escape'});
        return true;
      }
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    throw new Error('the real Project Settings page must render');
  })()`);
}
