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
    for (const method of ['engine.execute', 'ui.menu.invoke']) {
      for (const [id, params] of [
        ['file.newProject', {}], ['file.open', {path: next}], ['file.open', {}],
        ['file.openDemoProject', {}], ['file.revert', {}], ['file.closeProject', {}],
      ]) {
        const result = await request(method, {id, params});
        assert(result.dialog === 'unsavedChanges', method + ' / ' + id + ' must use the save question');
        await wait(() => has(cancel), 'missing save question: ' + id);
        await click(cancel);
        await wait(async () => !(await has(cancel)), 'Cancel must dismiss the question');
        assert(intact() && await sameDirtyProject(), 'Cancel from ' + method + ' / ' + id + ' discarded work');
      }
      for (const step of [
        {command: 'file.newProject'}, {id: 'file.open', params: {path: next}},
        {command: 'file.openDemoProject'}, {id: 'file.revert'}, {command: 'file.closeProject'},
      ]) {
        const problem = await request(method, {id: 'engine.batch', params: {steps: [step]}}).then(() => '', String);
        const id = step.command ?? step.id;
        assert(problem.includes(id) && problem.includes('outside the batch'), 'batch must refuse ' + method + ' / ' + id + ': ' + problem);
        assert(!(await has(cancel)) && intact() && await sameDirtyProject(), 'batch ran a step or opened a question');
      }
    }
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
      const savePicker = window.showSaveFilePicker;
      try {
        let suggested;
        window.showSaveFilePicker = options => {
          suggested = options.suggestedName;
          return Promise.reject(new DOMException('Cancel name witness', 'AbortError'));
        };
        await command('file.save').then(() => { throw new Error('the name witness cancelled Save'); }, () => {});
        assert(suggested === original.slice(1), 'a collision suffix leaked into the save suggestion: ' + suggested);
        await command('file.openRecent', {index: 0});
        assert((await summary()).path === copied, 'Open Recent did not reopen the collision copy');
        suggested = undefined;
        await command('file.save').then(() => { throw new Error('the name witness cancelled Save'); }, () => {});
        assert(suggested === original.slice(1), 'a collision suffix leaked after Open Recent: ' + suggested);
        assert(intact() && (await summary()).path === copied, 'naming must not replace the stored original or change the open copy');
      } finally {
        window.showSaveFilePicker = savePicker;
      }
      const rejected = await effectcraft.addFile(new File(['invalid project bytes'], original.slice(1))).then(() => false, () => true);
      assert(rejected && intact() && (await summary()).path === copied, 'invalid bytes cannot overwrite or replace the current project');
      assert(!effectcraft.readFile('/intake-baseline (3).ecproj'), 'invalid bytes leave no staged file');
      await command('layer.newSolid', {name: 'Edit before the replaced question'});
      let replaced;
      const abandoned = effectcraft.addFile(new File([incoming], original.slice(1))).then(() => replaced = 'opened', error => replaced = String(error));
      await wait(() => has(dontSave), 'intake holds a question for unsaved work');
      await request('ui.menu.invoke', {id: 'app.settings', params: {page: 'project'}});
      await wait(() => replaced, 'replacing the intake question must settle the page reply');
      await abandoned;
      assert(replaced === 'Open cancelled.' && (await summary()).dirty && intact(), 'replaced question must not drop the edit or replace stored bytes');
      await request('ui.key', {key: 'Escape'});
      await request('ui.menu.invoke', {id: 'file.closeProject'});
      await wait(() => has(cancel), 'Close after a replaced question still asks');
      await click(cancel);
      return {picked, cancelledPrompt: true, originalPreserved: true, opened: copied, corruptRejected: rejected};
    } finally {
      if (pickerClick) Object.defineProperty(HTMLInputElement.prototype, 'click', pickerClick);
      else delete HTMLInputElement.prototype.click;
    }
  })()`);
}

export async function checkMediaBrowserProjectCollisions(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const same = (a, b) => a?.length === b.length && a.every((x, i) => x === b[i]);
    const wait = async (read, label) => {
      for (let i = 0; i < 150; i++) {
        if (read()) return;
        await new Promise(resolve => setTimeout(resolve, 20));
      }
      throw new Error(label);
    };
    const originalClick = HTMLInputElement.prototype.click;
    let names;
    HTMLInputElement.prototype.click = function () {
      const transfer = new DataTransfer();
      for (const name of names) {
        const file = new File(['incoming ' + name], name.split('/').pop());
        if (this.webkitdirectory) Object.defineProperty(file, 'webkitRelativePath', {value: name});
        transfer.items.add(file);
      }
      this.files = transfer.files;
      this.dispatchEvent(new Event('change'));
    };
    try {
      for (const [action, path] of [['addFiles', 'Browser Collision.ecproj'], ['uploadFolder', 'Witness/Browser Collision.ecprojx']]) {
        await effectcraft.saveToBrowser('/' + path);
        const old = effectcraft.readFile('/' + path);
        names = [path];
        await run('mediaBrowser.action', {action});
        const newName = '/' + path.replace(/(\\.ecprojx?)$/, ' (2)$1');
        const incoming = new TextEncoder().encode('incoming ' + path);
        await wait(() => same(effectcraft.readFile(newName), incoming) || same(effectcraft.readFile('/' + path), incoming), 'wait for picked files');
        if (!same(effectcraft.readFile('/' + path), old) || !same(effectcraft.readFile(newName), incoming)) throw new Error(action + ' overwrote the saved project');
      }
      return true;
    } finally {
      HTMLInputElement.prototype.click = originalClick;
    }
  })()`);
}

export async function checkProjectTemplateControls(js) {
  return js(`(async () => {
    await effectcraft.request('ui.menu.invoke', {id: 'app.settings', params: {page: 'project'}});
    for (let i = 0; i < 150; i++) {
      const rows = await effectcraft.request('ui.elements', {prefix: 'settings.project.'});
      if (rows.some(row => row.id === 'settings.project.compactProjectFiles')) {
        if (!rows.some(row => row.id === 'settings.project.useTemplate') || !rows.some(row => row.id === 'settings.project.templatePath')) {
          throw new Error('the browser must keep the working Template Project switch and path');
        }
        if (rows.some(row => row.id === 'settings.project.templatePath.choose')) {
          throw new Error('only the unsupported Template Project Choose button is hidden');
        }
        await effectcraft.request('ui.key', {key: 'Escape'});
        return true;
      }
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    throw new Error('the real Project Settings page must render');
  })()`);
}
