// Run before the smoke's real flush and reload. The original tone is a local synthetic fixture.
export async function checkRenderOutputCollisions(js) {
  return js(`(async () => {
    const invoke = (id, params = {}) => effectcraft.request('ui.menu.invoke', {id, params});
    const exec = (id, params = {}) => effectcraft.execute(id, params);
    const assert = (ok, note) => { if (!ok) throw new Error(note); };
    const same = (a, b) => a?.length === b?.length && a.every((byte, i) => byte === b[i]);
    const original = effectcraft.readFile('/tone.wav');
    assert(original?.length > 44, 'the persistence fixture must include a valid stored tone');
    const names = ['Preview.wav', 'Explicit Preview.wav', 'Queued Collision.wav'];
    for (const name of names) {
      assert(await effectcraft.addFile(new File([original], name)) === '/' + name, 'seed original ' + name);
    }
    await effectcraft.flush();
    const click = HTMLAnchorElement.prototype.click;
    const downloads = new Map();
    HTMLAnchorElement.prototype.click = function () {
      if (this.download) downloads.set(this.download, fetch(this.href).then(r => r.arrayBuffer()).then(buf => new Uint8Array(buf)));
      if (!this.download || this.download === 'Queued Collision.wav') click.call(this);
    };
    const downloaded = async (name, magic) => {
      for (let i = 0; i < 150 && !downloads.has(name); i++) await new Promise(resolve => setTimeout(resolve, 20));
      const b = await downloads.get(name);
      assert(b?.length > 44 && new TextDecoder().decode(b.slice(0, 4)) === magic, 'no valid download for ' + name);
      return b;
    };
    try {
      await invoke('render.saveCurrentPreview', {path: '/Preview.wav'});
      await exec('render.saveCurrentPreview', {path: '/Explicit Preview.wav'});
      await exec('render.saveCurrentPreview', {path: '/Preview Without Storage.aiff'});
      await downloaded('Preview.wav', 'RIFF');
      await downloaded('Explicit Preview.wav', 'RIFF');
      await downloaded('Preview Without Storage.aiff', 'FORM');
      assert(!effectcraft.files().some(f => /Preview.* \\(2\\)|Preview Without Storage/.test(f.path)), 'preview wrote into the file table');
      for (const name of names) assert(same(effectcraft.readFile('/' + name), original), 'preview replaced ' + name);

      const added = await invoke('renderQueue.add', {format: 'wav', output: '/Queued Collision.wav', timeSpan: 'custom', start: 0, end: 0.2});
      await exec('renderQueue.setOutputModule', {item: added.item, postRenderAction: 'import'});
      await exec('renderQueue.render');
      const rendered = await downloaded('Queued Collision.wav', 'RIFF');
      assert(!same(rendered, original), 'the queue download must be the rendered clip, not the stored original');
      assert(same(effectcraft.readFile('/Queued Collision (2).wav'), rendered), 'queue must give the rendered bytes their own live path');
      const summary = await exec('project.summary');
      assert(summary.items.some(item => item.name === 'Queued Collision (2).wav'), 'post-render import used the wrong file');
      await effectcraft.flush();
      for (const name of names) assert(same(effectcraft.readFile('/' + name), original), 'flush damaged ' + name);
      return {names, downloaded: [...downloads.keys()]};
    } finally {
      HTMLAnchorElement.prototype.click = click;
    }
  })()`);
}

// Run against the real page and its UI dispatcher, with synthetic beforeunload events
// to inspect the page's policy without navigating or asking the browser to show a dialog.
export async function checkBrowserCommands(js) {
  return js(`(async () => {
    const request = (method, params = {}) => effectcraft.request(method, params);
    const exec = (id, params = {}) => effectcraft.execute(id, params);
    const invoke = (id, params = {}) => request('ui.menu.invoke', {id, params});
    const assert = (ok, label) => { if (!ok) throw new Error(label); };
    const unavailable = "Aha Parallax can't do this in the browser.";
    const refuses = async (run, id) => {
      const error = await run().then(() => '', String);
      assert(error.includes(unavailable), id + ': ' + error);
    };
    const warns = () => !window.dispatchEvent(new Event('beforeunload', {cancelable: true}));
    const wait = async (read, label) => {
      for (let i = 0; i < 150; i++) {
        if (await read()) return;
        await new Promise(resolve => setTimeout(resolve, 20));
      }
      throw new Error(label);
    };
    const menu = await request('ui.menu.list');
    const commands = await request('engine.commands');
    const shortcuts = (await exec('shortcuts.list')).commands;
    for (const id of ['app.quit', 'file.collectFiles', 'file.watchFolder']) {
      assert(!menu.some(row => row.id === id), id + ' still in the menu');
      assert(!commands.some(row => row.id === id), id + ' still in command search');
      assert(!shortcuts.some(row => row.command === id), id + ' still bound');
      await refuses(() => invoke(id), id);
      await refuses(() => exec(id), id);
    }
    const preview = 'render.saveCurrentPreview';
    assert(menu.some(row => row.id === preview) && commands.some(row => row.id === preview), 'audio preview is discoverable');
    await exec('comp.new', {name: 'Silent browser preview', width: 20, height: 20, duration: 0.2});
    const previewClick = HTMLAnchorElement.prototype.click;
    const frames = new Map();
    HTMLAnchorElement.prototype.click = function () {
      if (this.download === 'Preview.mp4' || this.download.startsWith('CPU Preview')) frames.set(this.download, fetch(this.href).then(r => r.arrayBuffer()));
      else previewClick.call(this);
    };
    try {
      await invoke(preview);
      const mp4 = new Uint8Array(await frames.get('Preview.mp4'));
      assert(new TextDecoder().decode(mp4.slice(4, 8)) === 'ftyp', 'CPU preview did not produce MP4');
      await exec(preview, {path: '/CPU Preview.png'});
      const png = [...frames].find(([name]) => name.endsWith('.zip') || name.endsWith('.png'));
      assert(png, 'image preview did not offer a download');
      const signature = new Uint8Array(await png[1]);
      assert(png[0].endsWith('.zip') ? signature[0] === 80 && signature[1] === 75 : signature[0] === 137 && signature[1] === 80, 'image preview bytes');
      assert(!effectcraft.files().some(file => file.path.includes('CPU Preview') || file.path === '/Preview.mp4'), 'preview entered browser storage');
    } finally {
      HTMLAnchorElement.prototype.click = previewClick;
    }
    await invoke('app.settings', {page: 'export'});
    const folder = 'settings.export.defaultOutputFolder';
    const rows = () => request('ui.elements', {prefix: folder});
    await wait(async () => (await rows()).some(row => row.id === folder), 'Export Settings page must render');
    assert(!(await rows()).some(row => row.id === folder + '.choose'), 'unsupported OS folder chooser is still visible');
    await request('ui.key', {key: 'Escape'});
    // Check the attribution entry without calling the command that opens it.
    assert(!commands.some(row => ['help.discord', 'help.website', 'help.appPage'].includes(row.id)), 'legacy web links');
    assert(commands.some(row => row.id === 'help.originalSource'), 'original-source credit');
    await exec('layer.newSolid', {name: 'Browser command witness'});
    await wait(warns, 'first edit must arm the leave warning');
    await refuses(() => request('app.quit'), 'direct Quit');
    assert(warns(), 'blocked Quit must leave dirty state alone');
    // Keep the close tests independent of a confirmed script save. Script Save is tested below
    // with actual storage errors and both script replacement forms.
    await checkScriptSaveReceipt();
    await exec('comp.new', {name: 'Unsaved close witness', width: 20, height: 20});
    await exec('layer.newSolid', {name: 'Keep asking'});

    async function checkScriptSaveReceipt() {
      const backend = effectcraft.info().storage.backend;
      assert(backend === 'opfs' || backend === 'indexeddb', 'the script saving regression needs durable browser storage');
      const click = HTMLAnchorElement.prototype.click;
      const downloads = new Map();
      HTMLAnchorElement.prototype.click = function () {
        if (this.download.startsWith('Script ')) downloads.set(this.download, fetch(this.href).then(response => response.text()));
        else click.call(this);
      };
      const refused = ['Script Refused First.ecproj', 'Script Refused Second.ecproj'];
      const keys = refused.map(name => 'files/' + name);
      const target = backend === 'opfs' ? FileSystemFileHandle.prototype : IDBObjectStore.prototype;
      const method = backend === 'opfs' ? 'createWritable' : 'put';
      const originalWrite = target[method];
      const failed = new Set();
      target[method] = function (value, ...args) {
        const key = keys.find(key => backend === 'opfs' ? this.name === encodeURIComponent(key) : value?.key === key);
        if (key) {
          failed.add(key);
          throw new DOMException('test refused storage write', 'QuotaExceededError');
        }
        return originalWrite.call(this, value, ...args);
      };
      try {
        const summary = () => exec('project.summary');
        const script = code => exec('script.run', {code});
        await effectcraft.flush();
        const run = await script('app.project.save(new File("/' + refused[0] + '")); app.project.items.addComp("Refused version two", 20, 20, 1, 1, 24); app.project.save(new File("/' + refused[1] + '")); app.newProject(); app.project.numItems;');
        assert(run.ok && run.result === 0, 'after staging both copies New must really run');
        await wait(() => failed.size === 2, 'both script saves must reach browser storage');
        await wait(async () => {
          const status = (await request('ui.inspect')).ui.status;
          return status?.includes(refused[1]) && status.includes('test refused storage write') && status.includes('The download has started') && status.includes('copy remains in this tab');
        }, 'storage failure must name the file, offer its download and explain that the copy is still in the app');
        assert([...downloads.keys()].join('|') === refused.join('|'), 'failed writes must offer both exact downloads in script order');
        assert(!(await summary()).items.length && warns(), 'the closed project has two unconfirmed copies and the tab must warn');
        await wait(() => effectcraft.flush().then(() => true, () => false), 'ordinary pending writes must be drained before trying graphics-loss Reload');
        const resource = performance.getEntriesByType('resource').map(row => new URL(row.name)).find(url => url.origin === location.origin && url.pathname.endsWith('/js/host.js'));
        assert(resource, 'could not identify the shipped graphics-loss UI module');
        const host = await import(resource.href);
        const prepare = effectcraft.prepareReload;
        let wouldReload = false;
        // On the broken build, observe an unsafe approval but never actually navigate away.
        effectcraft.prepareReload = async () => {
          await prepare();
          wouldReload = true;
          throw new Error('test stopped an unsafe reload');
        };
        try {
          host.showDeviceLost('test: device lost', true);
          const notice = document.getElementById('device-lost');
          assert(notice, 'graphics-loss Reload was not offered');
          const reload = [...notice.querySelectorAll('button')].find(button => button.textContent === 'Reload');
          assert(reload, 'graphics-loss panel did not contain its Reload button');
          reload.click();
          await wait(() => reload.textContent === 'Try Reload Again', 'reload refusal was not shown');
          assert(!wouldReload && refused.every(name => notice.textContent.includes(name)) && warns(), 'graphics-loss Reload approved losing the script copies or hid their names');
        } finally {
          effectcraft.prepareReload = prepare;
          document.getElementById('device-lost')?.remove();
        }
        for (const [i, name] of refused.entries()) {
          const bytes = await downloads.get(name);
          assert(bytes?.includes('Browser command witness') && bytes.includes('Refused version two') === Boolean(i), 'storage failure offered the wrong bytes for ' + name);
          const listed = effectcraft.files().some(entry => entry.path === '/' + name);
          assert(listed, 'the person must be able to find ' + name);
          const opened = await invoke('file.openRecent', {path: '/' + name});
          if (i) {
            assert(opened.dialog === 'unsavedChanges', 'another unconfirmed copy must still ask before it is closed');
            const discard = 'dialog.unsaved.dontSave';
            await wait(async () => (await request('ui.elements', {prefix: discard})).some(row => row.id === discard), 'Open Recent did not ask about the first copy');
            await request('ui.click', {id: discard});
          }
          await wait(async () => (await summary()).path === '/' + name, 'Open Recent did not find ' + name);
          const restored = await summary();
          assert(restored.path === '/' + name && restored.dirty && restored.items.some(item => item.name === 'Refused version two') === Boolean(i), 'could not reopen the exact unsaved copy ' + name);
        }
        await script('app.open(new File("/' + refused[0] + '"));');
        await wait(async () => (await summary()).path === '/' + refused[0], 'return to first copy for the successful save');
      } finally {
        target[method] = originalWrite;
        HTMLAnchorElement.prototype.click = click;
      }

      HTMLAnchorElement.prototype.click = function () {
        if (this.download.startsWith('Script ')) downloads.set(this.download, fetch(this.href).then(response => response.text()));
        else click.call(this);
      };
      try {
        await exec('script.run', {code: 'app.project.save(new File("/Script New.ecproj")); app.newProject();'});
        await wait(() => downloads.has('Script New.ecproj'), 'Save followed by New must download after the browser write');
        assert((await downloads.get('Script New.ecproj')).includes('Browser command witness'), 'the script download lost the outgoing edit');
        await wait(async () => !(await exec('project.summary')).items.length, 'New did not run after the Script New copy was staged');
        for (const name of refused) effectcraft.removeStored('/' + name); // Both were reopened above; no longer at risk.
        await exec('file.open', {path: '/Script New.ecproj'});
        await exec('layer.newSolid', {name: 'Script close witness'});
        const beforeClose = downloads.get('Script New.ecproj');
        await exec('script.run', {code: 'app.project.close(CloseOptions.SAVE_CHANGES);'});
        await wait(async () => !(await exec('project.summary')).items.length, 'Close did not run after the edited copy was staged');
        await wait(() => downloads.get('Script New.ecproj') !== beforeClose && !warns(), 'confirmed Close copy must offer its bytes and eventually release the tab warning');
        assert((await downloads.get('Script New.ecproj')).includes('Script close witness'), 'Close offered the earlier bytes');
        const stored = effectcraft.readFile('/Script New.ecproj');
        assert(stored && new TextDecoder().decode(stored).includes('Script close witness'), 'Close must keep the latest project in browser storage');
      } finally {
        HTMLAnchorElement.prototype.click = click;
      }
    }
    const path = '/Browser Command Copy.ecproj';
    const copy = await invoke('file.saveCopy', {path});
    assert(copy.path === path && copy.bytes > 0 && warns(), 'Save a Copy has output without cleaning the project');
    const cancel = 'dialog.unsaved.cancel';
    await exec('file.closeProject');
    await wait(async () => (await request('ui.elements', {prefix: cancel})).some(row => row.id === cancel), 'page Close must ask after the download');
    await request('ui.click', {id: cancel});
    await wait(async () => !(await request('ui.elements', {prefix: cancel})).some(row => row.id === cancel), 'cancel the first close');
    assert((await exec('project.summary')).dirty && warns(), 'a cancelled page close keeps the project unsaved');
    await exec('file.closeProject');
    const dontSave = 'dialog.unsaved.dontSave';
    await wait(async () => (await request('ui.elements', {prefix: dontSave})).some(row => row.id === dontSave), 'Close Project must ask');
    await request('ui.click', {id: dontSave});
    await wait(() => !warns(), 'discarded work should no longer require a warning');
    await exec('comp.new', {name: 'Later working composition'});
    await wait(warns, 'a later edit must still arm the leave warning');
    return {copy, leaveWarningRearmed: true};
  })()`);
}

// Run on a freshly navigated ?storage=memory page, after the durable-backend checks.
export async function checkMemoryScriptSave(js) {
  return js(`(async () => {
    const exec = (id, params = {}) => effectcraft.execute(id, params);
    const assert = (ok, note) => { if (!ok) throw new Error(note); };
    assert(effectcraft.info().storage.backend === 'memory', 'script download fallback needs a memory-only page');
    await exec('comp.new', {name: 'Memory-only script', width: 20, height: 20});
    const witness = 'Keep this memory-only edit';
    await exec('layer.newSolid', {name: witness});
    const click = HTMLAnchorElement.prototype.click;
    const downloads = new Map();
    HTMLAnchorElement.prototype.click = function () {
      if (this.download.startsWith('Script Memory ')) downloads.set(this.download, fetch(this.href).then(r => r.text()));
      else click.call(this);
    };
    try {
      const names = ['Script Memory First.ecproj', 'Script Memory Second.ecproj'];
      const run = await exec('script.run', {code: 'app.project.save(new File("/' + names[0] + '")); app.project.items.addComp("Memory version two", 20, 20, 1, 1, 24); app.project.save(new File("/' + names[1] + '")); app.project.close(CloseOptions.DO_NOT_SAVE_CHANGES); app.project.numItems;'});
      assert(run.ok && run.result === 0, 'after staging both copies Close must really run');
      for (let i = 0; i < 150 && downloads.size < 2; i++) await new Promise(resolve => setTimeout(resolve, 20));
      assert(!window.dispatchEvent(new Event('beforeunload', {cancelable: true})), 'the leave warning must remain armed after Close');
      const status = (await effectcraft.inspect()).ui.status;
      assert(status?.includes(names[1]) && status.includes("can't check whether it was kept"), 'the unconfirmed download must name the file');
      for (const [i, name] of names.entries()) {
        const bytes = await downloads.get(name);
        assert(bytes?.includes(witness) && bytes.includes('Memory version two') === Boolean(i), 'wrong memory-only download for ' + name);
        assert(effectcraft.files().some(file => file.path === '/' + name), 'both saves must be reachable in the app');
        const opened = await effectcraft.request('ui.menu.invoke', {id: 'file.openRecent', params: {path: '/' + name}});
        if (i) {
          assert(opened.dialog === 'unsavedChanges', 'opening the second copy must ask about the first unconfirmed copy');
          const id = 'dialog.unsaved.dontSave';
          for (let attempt = 0; attempt < 150; attempt++) {
            if ((await effectcraft.request('ui.elements', {prefix: id})).some(row => row.id === id)) break;
            await new Promise(resolve => setTimeout(resolve, 20));
          }
          await effectcraft.request('ui.click', {id});
        }
        let restored;
        for (let attempt = 0; attempt < 150; attempt++) {
          restored = await exec('project.summary');
          if (restored.path === '/' + name) break;
          await new Promise(resolve => setTimeout(resolve, 20));
        }
        assert(restored.path === '/' + name && restored.dirty && restored.items.some(item => item.name === 'Memory version two') === Boolean(i), 'could not reopen the exact unsaved copy ' + name);
      }
      return {downloaded: [...downloads.keys()], dirty: true, reopened: names};
    } finally {
      HTMLAnchorElement.prototype.click = click;
    }
  })()`);
}
