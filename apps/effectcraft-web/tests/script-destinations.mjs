// Stock editor, disposable origin. Script offers are read from the actual download blobs.
export async function checkScriptDestinations(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const summary = () => run('project.summary');
    const assert = (ok, note) => { if (!ok) throw Error(note); };
    const wait = async (read, note) => {
      for (let i = 0; i < 200; i++) {
        const value = await read(); if (value) return value;
        await new Promise(r => setTimeout(r, 25));
      }
      throw Error(note);
    };
    const script = async code => {
      const result = await run('script.run', {code});
      assert(result.ok, 'script failed: ' + JSON.stringify(result));
      return result.result;
    };
    const add = name => 'app.project.items.addComp(' + JSON.stringify(name) + ',20,20,1,1,24);';
    const file = path => 'new File(' + JSON.stringify(path) + ')';
    const bytes = path => new TextDecoder().decode(effectcraft.readFile(path));
    const name = path => path.slice(path.lastIndexOf('/') + 1);
    const menu = id => effectcraft.request('ui.menu.invoke', {id});
    const all = [];
    const click = HTMLAnchorElement.prototype.click;
    const key = 'scripting.allowScriptsWriteFiles';
    const preference = await run('prefs.get', {key});
    HTMLAnchorElement.prototype.click = function () {
      if (this.download.endsWith('.ecproj')) all.push([this.download, fetch(this.href).then(r => r.text())]);
      else click.call(this);
    };
    const opfs = effectcraft.info().storage.backend === 'opfs';
    const paired = async (code, pathsOf) => {
      if (!opfs) return script(code);
      const proto = FileSystemFileHandle.prototype;
      const create = proto.createWritable;
      let waiting = 0, release;
      proto.createWritable = async function (...args) {
        const stream = await create.apply(this, args);
        if (/^files\\/Untitled Project(?: \\(\\d+\\))?\\.ecproj$/.test(decodeURIComponent(this.name)) && ++waiting === 2) {
          await new Promise(resolve => release = resolve);
        }
        return stream;
      };
      try {
        const result = await script(code);
        const paths = pathsOf(result);
        assert(paths.length === 2 && paths.every(Boolean) && paths[0] !== paths[1], 'the two saves must have different paths');
        await wait(() => release, 'second untitled write did not reach OPFS');
        await wait(async () => (await effectcraft.inspect()).ui.status?.includes(name(paths[0])), 'first save notice must name its stored copy');
        release();
        await wait(async () => (await effectcraft.inspect()).ui.status?.includes(name(paths[1])), 'second save notice must name its stored copy');
        return result;
      } finally {
        release?.();
        proto.createWritable = create;
      }
    };
    const notices = async (paths, texts) => {
      assert(paths.every(Boolean) && new Set(paths).size === paths.length, 'projects lost or shared a stored path: ' + paths);
      await effectcraft.flush();
      await wait(() => paths.every(path => all.some(([n]) => n === name(path))), 'not all stored files were offered by name');
      for (const [i, path] of paths.entries()) {
        const offers = all.filter(([n]) => n === name(path));
        const text = texts[i];
        assert(bytes(path).includes(text), path + ' lost ' + text);
        const checks = await Promise.all(offers.map(([, content]) => content));
        assert(checks.some(data => data.includes(text)), 'no named download for ' + path + ' (' + text + ')');
      }
    };
    try {
      const explicit = '/Untitled Project.ecproj';
      const named = await script('app.newProject();' + add('Mere explicit name') + 'app.project.save(' + file(explicit) + ');app.project.file.fsName;');
      await wait(async () => !(await summary()).dirty, 'explicit save did not settle');
      const two = await paired('app.newProject();' + add('Linden first unnamed') + 'app.project.save(); var a=app.project.file.fsName; app.newProject();' + add('Linden second unnamed') + 'app.project.save(); [a,app.project.file.fsName];', paths => paths);
      await wait(async () => !(await summary()).dirty, 'unnamed pair did not settle');
      await notices([named, ...two], ['Mere explicit name', 'Linden first unnamed', 'Linden second unnamed']);
      const beforeClose = new Set(effectcraft.files().map(e => e.path));
      const closeTexts = ['Linden first close', 'Linden second close'];
      const savedCloses = () => {
        const close = effectcraft.files().map(e => e.path).filter(p => !beforeClose.has(p) && p.endsWith('.ecproj'));
        assert(close.length === 2, 'Close with Save must keep two new files');
        return closeTexts.map(marker => close.find(p => bytes(p).includes(marker)));
      };
      const count = await paired('app.newProject();' + add(closeTexts[0]) + 'app.project.close(CloseOptions.SAVE_CHANGES);' + add(closeTexts[1]) + 'app.project.close(CloseOptions.SAVE_CHANGES);app.project.numItems;', savedCloses);
      assert(count === 0, 'both closes must actually run');
      const closePaths = savedCloses();
      await notices(closePaths, closeTexts);
      assert((await effectcraft.inspect()).ui.status?.includes(name(closePaths[1])), 'last Close save must name its stored copy');
      const laterA = await script(add('Linden separate first') + 'app.project.save();app.project.file.fsName;');
      await wait(async () => !(await summary()).dirty, 'first separate run did not settle');
      await menu('file.newProject');
      await wait(async () => !(await summary()).items.length, 'File > New did not replace the project');
      const laterB = await script(add('Linden separate second') + 'app.project.save();app.project.file.fsName;');
      await wait(async () => !(await summary()).dirty, 'second separate run did not settle');
      await notices([laterA, laterB], ['Linden separate first','Linden separate second']);
      const lastNamed = await script('app.newProject();' + add('Mere explicit again') + 'app.project.save(' + file(explicit) + ');app.project.file.fsName;');
      await wait(async () => !(await summary()).dirty, 'second explicit save did not settle');
      assert(lastNamed === named && bytes(named).includes('Mere explicit again') && bytes(laterB).includes('Linden separate second'), 'the explicit alias must stay separate and reusable');
      assert(bytes(two[0]).includes('Linden first unnamed') && bytes(two[1]).includes('Linden second unnamed'), 'explicit save replaced an invented name');

      const own = '/Linden owner.ecproj';
      await effectcraft.saveToBrowser(own);
      const same = await script(add('Linden edit in place') + 'app.project.save(new File(app.project.file.fsName)); app.project.file.fsName;');
      assert(same === own && bytes(own).includes('Linden edit in place'), 'the exact file this project owns must be written in place');
      await wait(async () => !(await summary()).dirty, 'in-place save did not settle');
      const other = '/Linden other.ecproj';
      await effectcraft.saveToBrowser(other);
      const original = bytes(own);
      const separate = await script(add('Linden not the owner') + 'app.project.save(' + file(own) + ');app.project.file.fsName;');
      assert(separate !== own && bytes(own) === original && bytes(separate).includes('Linden not the owner'), 'a different project name must not be overwritten');
      await wait(async () => !(await summary()).dirty, 'other-path save did not settle');

      await run('prefs.set', {key, value:true});
      await run('file.open', {path:own});
      const stale = await script(file(separate) + '.copy(' + file(own) + ');' + add('Linden stale owner copy') + 'app.project.save(new File(app.project.file.fsName)); app.project.file.fsName;');
      assert(stale !== own && stale !== separate && bytes(own) === bytes(separate), 'a changed own file must be kept byte for byte and a new copy made');
      await notices([stale], ['Linden stale owner copy']);
      assert((await effectcraft.inspect()).ui.status?.includes(name(stale)), 'stale own save notice must name the copy');

      const asked = '/a/Linden alias.ecproj';
      const actual = await script('app.newProject();' + add('Linden alias base') + 'app.project.save(' + file(asked) + ');app.project.file.fsName;');
      await wait(async () => !(await summary()).dirty, 'initial alias save did not settle');
      await run('comp.new', {name:'Linden wrote actual elsewhere',width:20,height:20});
      // The page changed the stored version outside the script alias table.
      await effectcraft.saveToBrowser(actual);
      const changed = bytes(actual);
      const fork = await script('app.open(' + file(asked) + ');' + add('Linden new branch') + 'app.project.save(); app.project.file.fsName;');
      assert(fork !== actual && bytes(actual) === changed && bytes(fork).includes('Linden new branch'), 'stale alias may read the changed entry but must not overwrite it');
      await wait(async () => !(await summary()).dirty, 'fork did not settle');
      const elsewhere = '/Linden alias later save.ecproj';
      const reopened = await script(add('Linden later elsewhere only') + 'app.project.save(' + file(elsewhere) + '); app.open(' + file(asked) + '); app.project.file.fsName;');
      assert(reopened === fork && bytes(reopened).includes('Linden new branch') && !bytes(reopened).includes('Linden later elsewhere only'), 'after saving elsewhere, opening the old alias must still find the fork');
      await wait(async () => !(await summary()).dirty, 'reopened fork did not settle');
      assert(bytes(actual) === changed, 'the old storage path was changed by alias reopen');

      const backup = '/Linden backup.ecproj';
      await run('comp.new', {name:'Linden backup contents',width:20,height:20});
      await effectcraft.flush(); // Opening the old alias does not settle the script's preceding save.
      await effectcraft.saveToBrowser(backup);
      const copied = await script(file(backup) + '.copy(' + file(asked) + '); app.open(' + file(asked) + '); app.project.file.fsName;');
      assert(copied === asked && bytes(copied).includes('Linden backup contents'), 'copy destination must become the named path’s latest contents');
      const direct = '/b/Linden write alias.ecproj';
      const redirected = await script('app.project.save(' + file(direct) + '); app.project.file.fsName;');
      await wait(async () => !(await summary()).dirty, 'second alias did not settle');
      const written = await script('var dest=' + file(direct) + '; var b=' + file(backup) + '; b.open("r"); var text=b.read().replace("Linden backup contents","Linden direct contents"); b.close(); dest.open("w");dest.write(text);dest.close();app.open(dest);app.project.file.fsName;');
      assert(written === direct && bytes(written).includes('Linden direct contents') && !bytes(redirected).includes('Linden direct contents'), 'File.write must follow the literal target without changing its former alias copy');
      return {unnamed:[...two,...closePaths,laterA,laterB],pairedNotices:opfs ? 'both observed per pair' : 'only last UI notice exposed; all named offers checked',explicit:named,inPlace:same,stale,fork,copyAndWrite:written};
    } finally {
      HTMLAnchorElement.prototype.click = click;
      await run('prefs.set', {key, value:preference});
    }
  })()`);
}

// The path requested by B must follow A's later in-place save without changing B's file.
export async function checkInPlaceScriptName(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const assert = (ok, note) => { if (!ok) throw Error(note); };
    const script = async code => {
      const r = await run('script.run', {code});
      assert(r.ok, 'script failed: ' + JSON.stringify(r));
      return r.result;
    };
    const add = name => 'app.project.items.addComp(' + JSON.stringify(name) + ',20,20,1,1,24);';
    const bytes = path => new TextDecoder().decode(effectcraft.readFile(path));
    const click = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function () {
      if (!this.download.startsWith('Linden name ')) click.call(this);
    };
    try {
      const checked = [];
      for (const mode of ['Script', 'Recent']) {
        const name = '/Linden name ' + mode + '.ecproj';
        await script('app.newProject();' + add('Linden A original'));
        const seed = await effectcraft.saveToBrowser(name);
        assert(seed.path === name, 'A did not start at the requested storage name');
        const b = 'var a=app.project.file, f=new File(a.fsName); app.newProject();' + add('Linden B original') +
          'app.project.save(f); var b=app.project.file.fsName;';
        const rewrite = add('Linden A edited') + 'app.project.save(f); var wrote=app.project.file.fsName; app.open(f);' +
          'var checked=[b,wrote,app.project.file.fsName,app.project.numItems];';
        let pair, originalB;
        if (mode === 'Script') {
          const recordB = 'var bk=app.project.file; bk.open("r"); var before=bk.read(); bk.close();';
          [pair, originalB] = await script(b + recordB + 'app.open(a);' + rewrite + '[checked,before];');
        } else {
          const bPath = await script(b + 'b;');
          originalB = bytes(bPath);
          await effectcraft.flush();
          for (let i=0; i<200 && (await run('project.summary')).dirty; i++) await new Promise(r => setTimeout(r,25));
          assert(!(await run('project.summary')).dirty, 'B did not settle before Open Recent');
          await run('file.openRecent', {path:name});
          assert((await run('project.summary')).path === name, 'Open Recent must open literal A, not the name of B');
          pair = await script('var f=new File(' + JSON.stringify(name) + '),b=' + JSON.stringify(bPath) + ';' + rewrite + 'checked;');
        }
        const [bPath, written, reopened, count] = pair;
        assert(bPath !== name && written === name, 'B must get a separate copy, and A must save in place');
        assert(reopened === written && count === 2 && bytes(reopened).includes('Linden A edited'), mode + ': the same File reopened B instead of edited A');
        const currentB = bytes(bPath);
        assert(currentB.includes('Linden B original') && currentB === originalB, 'B must stay untouched');
        const resultB = await script('app.open(new File(' + JSON.stringify(bPath) + ')); app.project.numItems;');
        assert(resultB === 1, 'B must still open under its own stored name');
        await effectcraft.flush();
        await run('project.summary'); // drain the completed receipts before returning to smoke
        checked.push({mode,written,reopened,unchanged:bPath});
      }
      return checked;
    } finally {
      HTMLAnchorElement.prototype.click = click;
    }
  })()`);
}

// A refused script Save must not outrank a picker Save As already writing the same project.
export async function checkRefusedScriptDestination(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const assert = (ok, note) => { if (!ok) throw Error(note); };
    const name = 'Linden held Save As.ecproj';
    const refused = '/Linden invalid.txt';
    const oldPicker = Object.getOwnPropertyDescriptor(window, 'showSaveFilePicker');
    let release, output, picked;
    const handle = {
      name,
      async queryPermission() { return 'granted'; },
      async requestPermission() { return 'granted'; },
      async isSameEntry(other) { return other === this; },
      async getFile() { return new File(output ? [output] : [], name); },
      async createWritable() {
        return { async write(bytes) { output = new Uint8Array(bytes); }, async abort() {},
          async close() { await new Promise(resolve => release = resolve); } };
      },
    };
    try {
      Object.defineProperty(window, 'showSaveFilePicker', {configurable:true, value:() => Promise.resolve(handle)});
      await run('comp.new', {name:'Linden held Save As bytes',width:20,height:20});
      picked = run('file.saveAs', {path:'/' + name}).then(value => ({value}), error => ({error:String(error)}));
      for (let i=0; i<200 && !release; i++) await new Promise(resolve => setTimeout(resolve,25));
      assert(release && output, 'controlled Save As did not reach stream.close');
      const bad = await run('script.run', {code:'app.project.save(new File(' + JSON.stringify(refused) + ')); app.newProject();'});
      assert(!bad.ok && bad.error?.message.includes(refused), 'invalid script destination must refuse the Save');
      release();
      const receipt = await picked;
      const now = await run('project.summary');
      assert(!receipt.error && receipt.value?.earlierVersion === false && now.path === receipt.value.path && !now.dirty, 'refused choice blocked the held Save As: ' + JSON.stringify({receipt, now}));
      assert(receipt.value.name === name && new TextDecoder().decode(output).includes('Linden held Save As bytes'), 'the picked file did not receive the expected project');
      return {bound:now.path,refused};
    } finally {
      release?.();
      if (oldPicker) Object.defineProperty(window, 'showSaveFilePicker', oldPicker);
      else delete window.showSaveFilePicker;
    }
  })()`);
}
