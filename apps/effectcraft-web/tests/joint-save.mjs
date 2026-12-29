// Real page commands and dialogs; only the operating-system picker and its files are replaced.
// Stream close, picker resolution and Open's read can be held independently.
export async function checkJointSave(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const request = (id, params = {}) => effectcraft.request(id, params);
    const menu = (id, params = {}) => request('ui.menu.invoke', {id, params});
    const summary = () => run('project.summary');
    const edit = name => run('layer.newSolid', {name});
    const assert = (ok, note) => { if (!ok) throw new Error(note); };
    const wait = async (read, label) => {
      for (let i = 0; i < 150; i++) {
        const got = await read();
        if (got) return got;
        await new Promise(resolve => setTimeout(resolve, 20));
      }
      throw new Error(label);
    };
    const refused = promise => promise.then(() => '', String);
    const warning = () => !dispatchEvent(new Event('beforeunload', {cancelable: true}));
    const elements = prefix => request('ui.elements', {prefix});
    const button = async id => (await elements(id)).some(row => row.id === id);
    const click = id => request('ui.click', {id});
    const discard = 'dialog.unsaved.dontSave';
    const original = {save: window.showSaveFilePicker, open: window.showOpenFilePicker, confirm: window.confirm, click: HTMLAnchorElement.prototype.click};
    let picks = 0, reads = 0, prompts = 0, writes = 0, permissions = 0, downloads = 0;
    let writing, openPicker, next = 0, unreadable = false, permission = 'granted', refuseGesture = false;
    const names = ['Joint First.ecproj', 'Joint Second.ecproj', 'Not a project.txt'];
    const files = [new Uint8Array(), new Uint8Array(), new Uint8Array([5, 6])];
    const stamps = [11, 11, 11];
    const handle = i => ({
      name: names[i], key: i,
      async isSameEntry(other) { return other.key === i; },
      async queryPermission({mode}) { assert(mode === 'readwrite', 'permission mode'); permissions++; return permission; },
      requestPermission(opts) { return this.queryPermission(opts); },
      async getFile() {
        if (unreadable) throw new DOMException('test metadata unreadable', 'NotReadableError');
        const file = new File([files[i]], names[i], {lastModified: stamps[i]});
        const read = file.arrayBuffer.bind(file);
        file.arrayBuffer = () => { reads++; return read(); };
        return file;
      },
      async createWritable({mode} = {}) {
        assert(mode === 'exclusive', 'Save must request an exclusive stream');
        const number = ++writes;
        let proposed;
        return {async write(bytes) { proposed = new Uint8Array(bytes); }, async abort() {}, close() {
          return new Promise((resolve, reject) => { writing = {number, i, finish(fail = false) {
            writing = null;
            if (fail) return reject(new DOMException('test close denied', 'QuotaExceededError'));
            files[i] = proposed;
            stamps[i]++;
            resolve();
          }}; });
        }};
      },
    });
    const closed = n => wait(() => writing?.number === n, 'stream ' + n + ' not waiting to close');
    window.showSaveFilePicker = options => {
      picks++;
      if (refuseGesture) throw new DOMException('activation required', 'SecurityError');
      assert(options.excludeAcceptAllOption && options.types[0].accept['application/octet-stream'][0] === '.ecproj', 'Save must offer the project suffix');
      return Promise.resolve(handle(next));
    };
    window.showOpenFilePicker = () => new Promise(resolve => { openPicker = resolve; });
    window.confirm = () => { prompts++; return false; };
    try {
      await edit('First snapshot');
      const first = run('file.saveAs', {path: '/Joint First.ecproj'}).then(value => ({value}), error => ({error: String(error)}));
      await closed(1);
      await edit('Change during write');
      next = 1;
      const second = run('file.saveAs', {path: '/Joint Second.ecproj'}).then(value => ({value}), error => ({error: String(error)}));
      await summary();
      assert(picks === 1 && warning(), 'second request queues while the first is writing');
      for (const route of [run, menu]) {
        for (const id of ['file.newProject', 'file.open', 'file.openDemoProject', 'file.revert']) {
          const problem = await refused(route(id));
          assert(problem.includes('save is already in progress'), id + ' must refuse during a write: ' + problem);
        }
      }
      assert(openPicker === undefined && !(await button(discard)), 'a busy command opened a picker or a question');
      refuseGesture = true;
      writing.finish();
      const firstResult = await first;
      assert(firstResult.value?.earlierVersion && (await summary()).dirty, 'older receipt must not report the current edit saved');
      const proceed = 'dialog.browserSave.continue';
      await wait(() => button(proceed), 'deferred picker must offer Continue');
      await edit('Edit while waiting for Continue');
      refuseGesture = false;
      await click(proceed);
      await closed(2);
      writing.finish();
      const secondResult = await second;
      assert(secondResult.value?.earlierVersion && (await summary()).dirty, 'Continue must write the already prepared snapshot');
      const written = new TextDecoder().decode(files[1]);
      assert(written.includes('Change during write') && !written.includes('Edit while waiting for Continue'), 'wrong queued snapshot');

      // External metadata changes require permission/confirmation and do not overwrite on refusal.
      stamps[1]++;
      await refused(run('file.save'));
      assert(prompts === 1 && writes === 2 && permissions > 0 && warning(), 'changed external file was not refused');
      unreadable = true;
      await refused(run('file.save'));
      unreadable = false;
      assert(prompts === 2 && writes === 2, 'unreadable file metadata was not questioned');
      permission = 'denied';
      const denied = await refused(run('file.save'));
      assert(denied.includes("didn't give permission") && writes === 2, 'no write without permission');
      permission = 'granted';
      next = 2;
      const foreign = await refused(run('file.saveAs', {path: '/Refused Output.ecproj'}));
      assert(foreign.includes('may now be empty') && files[2].join() === '5,6' && writes === 2, 'foreign suffix reached the stream');
      window.showSaveFilePicker = undefined;
      HTMLAnchorElement.prototype.click = function () { if (this.download) downloads++; };
      const copy = await run('file.saveAs', {path: '/Unconfirmed Download.ecproj'});
      assert(copy.downloaded && downloads === 1 && (await summary()).dirty && warning(), 'download must not advance the saved baseline');

      for (const changeWhilePicking of [false, true]) {
        const before = await summary();
        await menu('file.open');
        await wait(() => button(discard), 'menu Open must ask before opening the picker');
        await click(discard);
        await wait(() => openPicker, 'Open did not invoke the handle picker');
        assert((await summary()).dirty && (await summary()).path === before.path, 'opening the picker must not discard the old project');
        if (changeWhilePicking) await edit('New edit while picker pending');
        const beforeRead = reads;
        const finish = openPicker;
        openPicker = null;
        finish([handle(1)]);
        if (changeWhilePicking) {
          await wait(() => button(discard), 'an intervening edit requires a new decision');
          assert(reads === beforeRead && (await summary()).dirty, 'picked file read before fresh consent');
          await click(discard);
        }
        await wait(async () => !(await summary()).dirty, 'one consent must open the selection without a duplicate prompt');
        assert(reads === beforeRead + 1, 'chosen file was not read exactly once');
        if (!changeWhilePicking) await edit('Dirty for next Open');
      }

      // The handle is retained. After Save, Open reads again instead of replaying old bytes.
      await edit('Newest contents after Save and Open');
      window.showSaveFilePicker = () => Promise.resolve(handle(1));
      await menu('file.open');
      await wait(() => button('dialog.unsaved.save'), 'Open asks to save after new edits');
      await click('dialog.unsaved.save');
      await closed(3);
      const oldReads = reads;
      writing.finish();
      await wait(() => openPicker, 'picker must follow the confirmed save');
      assert(reads === oldReads, 'Open read while the write ran');
      openPicker([handle(1)]);
      openPicker = null;
      await wait(() => reads === oldReads + 1, 'same-file Open must read fresh bytes');
      await wait(async () => (await run('comp.info')).layers.some(row => row.name === 'Newest contents after Save and Open'), 'fresh edit missing on reopen');

      // A clean current version can still be endangered by a failed selected-file write.
      await menu('file.saveAs');
      // A repick of this tracked file compares equal and needs no extra confirmation.
      await closed(4);
      const closing = await run('file.closeProject');
      assert(closing.waitingForSave && warning(), 'page close must wait for the pending write');
      writing.finish(true);
      await wait(() => button(discard), 'failed selected-file write must make even the previously clean project ask');
      assert((await summary()).dirty && warning(), 'failed selected-file write disarmed the leave warning');
      await click('dialog.unsaved.cancel');
      await wait(async () => !(await button(discard)), 'Close cancellation must dismiss the question');

      // The drop/API path has only a File snapshot, unlike an Open handle. It must never install
      // a pre-Save snapshot of the same name as a clean project.
      const stale = new File([files[1]], names[1]);
      await edit('Same name drop must keep my current edit');
      window.confirm = () => true;
      const intake = refused(effectcraft.addFile(stale));
      await wait(() => button('dialog.unsaved.save'), 'same-name intake must ask');
      await click('dialog.unsaved.save');
      await closed(5);
      writing.finish();
      assert((await intake).includes('Open the file again'), 'must repick an unrefreshable same-name snapshot');
      assert((await run('comp.info')).layers.some(row => row.name === 'Same name drop must keep my current edit'), 'stale same-name bytes replaced the saved project');
      // A page command can replace the app's question while the Continue modal holds a save.
      await edit('Keep after a replaced Continue');
      window.showSaveFilePicker = () => Promise.resolve(handle(1));
      const confirming = run('file.saveAs', {path: '/Joint Second.ecproj'});
      await closed(6);
      const replaced = refused(run('file.saveAs', {path: '/Deferred after write.ecproj'}));
      await summary();
      window.showSaveFilePicker = () => { throw new DOMException('activation required', 'SecurityError'); };
      writing.finish();
      await confirming;
      await wait(() => button(proceed), 'second Save needs Continue');
      await menu('app.settings', {page: 'project'});
      await wait(async () => !(await button(proceed)), 'a replacement dialog must dismiss Continue');
      assert((await replaced).includes('Save cancelled'), 'a replaced Continue settles its page reply');
      await request('ui.key', {key: 'Escape'});
      await edit('Edit after the replaced Continue');
      window.showSaveFilePicker = undefined;
      assert((await run('file.saveAs', {path: '/After replaced Continue.ecproj'})).downloaded, 'next Save no longer waits');
      await run('file.closeProject');
      await wait(() => button(discard), 'next Close uses the unsaved guard');
      await click('dialog.unsaved.cancel');
      return {writes, picks, reads, prompts, downloads, permissionChecks: permissions};
    } finally {
      window.showSaveFilePicker = original.save;
      window.showOpenFilePicker = original.open;
      window.confirm = original.confirm;
      HTMLAnchorElement.prototype.click = original.click;
    }
  })()`);
}
