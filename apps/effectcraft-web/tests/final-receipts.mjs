// Synthetic, controlled picker; actual editor, scripting and Browser Storage. Tests never touch an OS file.
export async function checkLatePickedReceipt(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const summary = () => run('project.summary');
    const assert = (ok, note) => { if (!ok) throw new Error(note); };
    const wait = async (f, note) => {
      for (let i = 0; i < 200; i++) {
        if (await f()) return;
        await new Promise(r => setTimeout(r, 25));
      }
      throw new Error(note);
    };
    const x = 'Meridian Picked.ecproj', y = '/Meridian Script.ecproj';
    const oldPicker = Object.getOwnPropertyDescriptor(window, 'showSaveFilePicker');
    const oldClick = HTMLAnchorElement.prototype.click;
    let release, xBytes, writeCount = 0, nextPicker;
    HTMLAnchorElement.prototype.click = function () { if (this.download !== y.slice(1)) oldClick.call(this); };
    const handle = {
      name: x,
      async queryPermission() { return 'granted'; },
      async requestPermission() { return 'granted'; },
      async isSameEntry(other) { return other.name === x; },
      async getFile() { return new File(xBytes ? [xBytes] : [], x, {lastModified: xBytes ? 2 : 1}); },
      async createWritable() {
        writeCount++;
        let bytes;
        return {async write(data) { bytes = new Uint8Array(data); }, async abort() {}, async close() {
          if (writeCount === 1) await new Promise(resolve => release = resolve);
          xBytes = bytes;
        }};
      },
    };
    try {
      Object.defineProperty(window, 'showSaveFilePicker', {configurable: true, writable: true, value: () => Promise.resolve(handle)});
      await run('comp.new', {name: 'Meridian older version', width: 24, height: 24});
      const picked = run('file.saveAs', {path: '/' + x}).then(value => ({value}), error => ({error: String(error)}));
      await wait(() => release, 'picked X never reached stream.close');
      await run('comp.new', {name: 'Meridian newer version', width: 24, height: 24});
      const script = await run('script.run', {code: 'app.project.save(new File(' + JSON.stringify(y) + '));'});
      assert(script.ok, 'script failed before it staged Y: ' + JSON.stringify(script));
      await wait(async () => { const p = await summary(); return p.path === y && !p.dirty; }, 'Y was not confirmed while X was held');
      release();
      const completed = await picked;
      assert(completed.value?.earlierVersion === true, 'X must be reported as an earlier version');
      const pathAfterLateReceipt = await summary();
      const old = new TextDecoder().decode(xBytes);
      assert(old.includes('Meridian older version') && !old.includes('Meridian newer version'), 'the picker did not write the first version of X');
      await run('comp.new', {name: 'Meridian next edit', width: 24, height: 24});
      window.showSaveFilePicker = options => {
        nextPicker = options.suggestedName;
        return Promise.reject(new DOMException('cancelled witness', 'AbortError'));
      };
      await run('file.save').catch(() => {});
      assert(nextPicker === y.slice(1), 'the next plain Save did not ask for Y (it may have reused X): ' + nextPicker);
      assert(pathAfterLateReceipt.path === y && !pathAfterLateReceipt.dirty, 'late receipt took back the path or the clean state');
      assert(writeCount === 1 && new TextDecoder().decode(xBytes) === old, 'plain Save overwrote old X');
      return {first: x, nextPicker, current: y};
    } finally {
      release?.();
      if (oldPicker) Object.defineProperty(window, 'showSaveFilePicker', oldPicker);
      else delete window.showSaveFilePicker;
      HTMLAnchorElement.prototype.click = oldClick;
    }
  })()`);
}

export async function checkScriptPathsAndBacklog(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const assert = (ok, note) => { if (!ok) throw new Error(note); };
    const bytes = path => new TextDecoder().decode(effectcraft.readFile(path));
    const script = async code => {
      const r = await run('script.run', {code});
      assert(r.ok, 'script failed: ' + JSON.stringify(r));
      return r.result;
    };
    const key = 'scripting.allowScriptsWriteFiles';
    const originalFilePermission = await run('prefs.get', {key});
    const seen = [];
    const click = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function () {
      if (this.download.startsWith('Cairn ')) seen.push([this.download, fetch(this.href).then(r => r.text())]);
      else click.call(this);
    };
    const wait = async (f, note) => {
      for (let i = 0; i < 200; i++) {
        if (await f()) return;
        await new Promise(r => setTimeout(r, 25));
      }
      throw new Error(note);
    };
    try {
      const x = '/Cairn Film.ecproj';
      await run('comp.new', {name: 'Stored original', width: 20, height: 20});
      await effectcraft.saveToBrowser(x);
      const original = bytes(x);
      await run('prefs.set', {key, value: true}); // Folder reads and File.copy use the regular gate.
      for (const use of ['flat', 'folders']) {
        const asked = use === 'flat' ? x : '/a/../a/Cairn Film.ecproj';
        const normalized = use === 'flat' ? x : '/a/Cairn Film.ecproj';
        const ref = JSON.stringify(normalized);
        const add = marker => 'app.project.items.addComp(' + JSON.stringify(marker) + ',20,20,1,1,24);';
        let stored;
        for (let i = 1; i <= 2; i++) {
          const marker = use + ' edition ' + i;
          const prefix = i === 1 ? 'app.newProject(); ' + add(marker) + ' app.project.save(new File(' + JSON.stringify(asked) + '));' : '';
          const copy = '/Cairn Read ' + use + ' ' + i + '.ecproj';
          const got = await script(prefix + 'app.newProject(); var alias = new File(' + ref + '); var exists = alias.exists; app.open(alias); var count = app.project.numItems; var actual = app.project.file; app.open(actual); ' + add(marker + ' after open') + ' app.project.save(alias);' +
            ' var size = alias.exists && alias.length; var text = alias.open("r") && alias.read(); alias.close();' +
            ' alias.encoding = "BINARY"; var binary = alias.open("r") && alias.read(); alias.close();' +
            ' var exact = app.project.file; var payload = exact.open("r") && exact.read(); exact.close();' +
            ' var copied = alias.copy(new File(' + JSON.stringify(copy) + '));' +
            ' [exists, count, actual.fsName, exact.fsName, size, text, binary, payload, copied];');
          assert(got[0] && got[1] === i && got[2] === got[3] && got[3] !== x, 'normalised alias or physical File was not the script copy');
          const latest = bytes(got[3]);
          assert(got[4] > 0 && got[5] === latest && got[6]?.includes(marker + ' after open') && got[7] === latest, 'File length/text/binary reads must use the saved copy for ' + asked);
          assert(got[8] && bytes(copy) === latest, 'File.copy must copy the alias source bytes to the literal destination for ' + asked);
          if (stored) assert(stored === got[3], 'second run allocated another copy of ' + asked);
          stored = got[3];
          assert(bytes(stored).includes(marker + ' after open') && bytes(x) === original, 'script replaced old X or did not write its own copy');
          await wait(async () => !(await run('project.summary')).dirty, 'alias write never settled');
        }
      }
      await run('file.openRecent', {path: x});
      assert((await run('project.summary')).path === x && bytes(x) === original && !(await run('project.summary')).items.some(i => i.name.includes('edition')), 'Open Recent must still refer to the original stored X');
      const twins = await script('var a = new File("/a/Cairn Twin.ecproj"), b = new File("/backup/Cairn Twin.ecproj"); app.newProject(); app.project.items.addComp("Twin one",20,20,1,1,24); app.project.save(a); var first = app.project.file.fsName; app.project.items.addComp("Twin two",20,20,1,1,24); app.project.save(b); var second = app.project.file.fsName; app.open(a); var aItems = app.project.numItems; app.open(b); [first, second, aItems, app.project.numItems];');
      assert(twins[0] !== twins[1] && twins[2] === 1 && twins[3] === 2, 'different full paths were merged: ' + JSON.stringify(twins));
      await wait(() => twins.slice(0, 2).every(path => seen.some(([name]) => name === path.slice(1))), 'downloads must name the actual distinct stored copies');
      const backlog = '/Cairn Rapid.ecproj';
      await script('app.newProject(); var path = new File(' + JSON.stringify(backlog) + '); for (var i = 1; i <= 50; i++) { app.project.items.addComp("Rapid " + i,20,20,1,1,24); app.project.save(path); }');
      await effectcraft.flush();
      await wait(async () => !(await run('project.summary')).dirty, 'final rapid save receipt missing');
      const rapid = seen.filter(([name]) => name === backlog.slice(1));
      assert(rapid.length === 1 && (await rapid[0][1]).includes('Rapid 50') && bytes(backlog).includes('Rapid 50'), 'pending same-path saves must coalesce to the last bytes, not download 50 copies');
      // OPFS can hold the write after storePut has already called the real file API. The first
      // version must survive; the waiting versions must not be claimed as an eager batch.
      let startedDownloads = 'not exposed by this storage backend';
      if (effectcraft.info().storage.backend === 'opfs') {
        const held = '/Cairn Held.ecproj';
        const key = encodeURIComponent('files' + held);
        const proto = FileSystemFileHandle.prototype;
        const create = proto.createWritable;
        let release;
        proto.createWritable = async function (...args) {
          const stream = await create.apply(this, args);
          if (this.name === key && !release) await new Promise(resolve => { release = resolve; });
          return stream;
        };
        try {
          await script('app.newProject(); app.project.items.addComp("Started only",20,20,1,1,24); app.project.save(new File(' + JSON.stringify(held) + '));');
          await wait(() => release, 'the first write never started');
          await script('var file = new File(' + JSON.stringify(held) + '); for (var i = 1; i <= 50; i++) { app.project.items.addComp("Waiting " + i,20,20,1,1,24); app.project.save(file); }');
          assert(!seen.some(([name]) => name === held.slice(1)) && bytes(held).includes('Waiting 50'), 'held write completed early or newest bytes are not immediately readable');
          release();
          await effectcraft.flush();
          await wait(async () => !(await run('project.summary')).dirty, 'last held-path receipt did not settle');
          const offers = seen.filter(([name]) => name === held.slice(1));
          assert(offers.length === 2, 'only the started and newest waiting versions should have downloads');
          const [first, last] = await Promise.all(offers.map(([, data]) => data));
          assert(first.includes('Started only') && !first.includes('Waiting 1') && last.includes('Waiting 50'), 'started/last receipts did not keep their own bytes');
          startedDownloads = offers.length;
        } finally {
          release?.();
          proto.createWritable = create;
        }
      }
      return {twoRuns: true, fileReadsAndCopies: true, twins: twins.slice(0, 2), rapidDownloads: rapid.length, startedDownloads, originalUnchanged: bytes(x) === original};
    } finally {
      HTMLAnchorElement.prototype.click = click;
      await run('prefs.set', {key, value: originalFilePermission});
    }
  })()`);
}
