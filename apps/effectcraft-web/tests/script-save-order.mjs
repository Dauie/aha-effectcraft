// Fictional comps and two generated PNGs, no external fixtures. Exercise the stock drop
// handler and synchronous scripting model; download interception reads the offered blobs.
export async function checkScriptSaveOrder(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const assert = (ok, note) => { if (!ok) throw new Error(note); };
    const wait = async (f, note) => {
      for (let i = 0; i < 200; i++) {
        if (await f()) return;
        await new Promise(r => setTimeout(r, 25));
      }
      throw new Error(note);
    };
    const text = path => new TextDecoder().decode(effectcraft.readFile(path));
    const script = code => run('script.run', {code});
    const a = '/Normal Script First.ecproj', b = '/Normal Script Second.ecproj';
    const names = ['Quarry Lantern.png', 'Tip Meadow.png'];
    await run('comp.new', {name: 'Normal intake start', width: 32, height: 32});
    await effectcraft.saveToBrowser('/Normal start.ecproj');
    await run('file.open', {path: '/Normal start.ecproj'});
    const transfer = new DataTransfer();
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 8;
    for (const [i, name] of names.entries()) {
      const ctx = canvas.getContext('2d');
      ctx.fillStyle = i ? 'teal' : 'orange';
      ctx.fillRect(0, 0, 8, 8);
      transfer.items.add(new File([await new Promise(r => canvas.toBlob(r))], name, {type: 'image/png'}));
    }
    document.querySelector('#effectcraft_canvas').dispatchEvent(new DragEvent('drop', {bubbles: true, cancelable: true, dataTransfer: transfer}));
    const allMedia = items => names.every(name => items.some(item => item.name === name));
    await wait(async () => allMedia((await run('project.summary')).items), 'both dropped PNGs must import before the script');
    const click = HTMLAnchorElement.prototype.click;
    const picker = Object.getOwnPropertyDescriptor(window, 'showSaveFilePicker');
    let pickerCalls = 0;
    Object.defineProperty(window, 'showSaveFilePicker', {configurable: true, value() {
      pickerCalls++;
      return Promise.reject(new DOMException('test refused picker', 'AbortError'));
    }});
    const downloads = [];
    HTMLAnchorElement.prototype.click = function () {
      if (this.download.startsWith('Normal ')) downloads.push([this.download, fetch(this.href).then(r => r.text())]);
      else click.call(this);
    };
    try {
      const result = await script([
        'app.project.save(new File(' + JSON.stringify(a) + '));',
        'app.project.items.addComp("Normal second version", 32, 32, 1, 1, 24);',
        'app.project.save(new File(' + JSON.stringify(b) + '));',
        'app.newProject(); var empty = app.project.numItems;',
        'app.open(new File(' + JSON.stringify(a) + '));',
        '[empty, app.project.numItems, app.project.file.name, app.run("project.summary").dirty];',
      ].join(' '));
      assert(result.ok && result.result?.[0] === 0 && result.result?.[1] >= 3 && result.result?.[2] === a.slice(1), 'New/Open/query must return real values after two saves: ' + JSON.stringify(result));
      assert(result.result[3] === true, 'the first copy was reopened before storage could confirm it');
      assert(pickerCalls === 0, 'script saves should not ask for a physical file');
      assert(!text(a).includes('Normal second version') && text(b).includes('Normal second version'), 'script snapshots must keep their respective revisions');
      const refuse = await script('app.project.save(new File("/Normal refused.invalid")); app.newProject();');
      assert(!refuse.ok && refuse.error?.message.includes('Normal refused.invalid') && (await run('project.summary')).path === a, 'invalid table destination must stop the script before New');
      await wait(() => downloads.length === 2, 'did not offer both script downloads');
      assert(downloads[0][0] === a.slice(1) && downloads[1][0] === b.slice(1), 'script downloads changed order');
      assert(!(await downloads[0][1]).includes('Normal second version') && (await downloads[1][1]).includes('Normal second version'), 'downloads did not use the exact staged versions');
      await wait(async () => !(await run('project.summary')).dirty, 'opening the staged first copy must clean only after its durable receipt');
      await run('file.open', {path: b});
      Object.defineProperty(window, 'showSaveFilePicker', {configurable: true, value: undefined});
      await effectcraft.request('ui.menu.invoke', {id: 'file.save'});
      await wait(() => downloads.length === 3, 'normal File > Save did not offer a download');
      const path = await effectcraft.addFile(new File([await downloads[2][1]], 'Normal reopened.ecproj'));
      const reopened = await run('project.summary');
      assert(reopened.path === path && allMedia(reopened.items) && reopened.items.some(item => item.name === 'Normal second version'), 'the final saved/reopened project lost footage or the second script edit');

      const conflict = '/Normal overlap.ecproj';
      await effectcraft.saveToBrowser(conflict);
      const untouched = text(conflict);
      const repeat = await script('app.project.save(new File("' + conflict + '")); app.project.items.addComp("Repeat latest", 32, 32, 1, 1, 24); app.project.save(new File("' + conflict + '")); app.project.file.name;');
      assert(repeat.ok && repeat.result === 'Normal overlap (2).ecproj', 'same name must retain the script copy, not overwrite an unrelated project');
      await effectcraft.flush();
      await wait(async () => downloads.length >= 4 && (await effectcraft.inspect()).ui.status?.includes(repeat.result), 'download and notice must name the actual stored collision copy');
      assert(downloads.length === 4 && downloads[3][0] === repeat.result && (await downloads[3][1]).includes('Repeat latest'), 'same-path writes not yet started must offer only the newest captured bytes under the name written');
      assert(text('/' + repeat.result).includes('Repeat latest') && text(conflict) === untouched, 'the table must hold the latest eligible copy and retain the other file');
      return {scriptCopies: [a, b], reopened: reopened.path, footage: names, tableRefused: true, sameName: repeat.result};
    } finally {
      if (picker) Object.defineProperty(window, 'showSaveFilePicker', picker);
      else delete window.showSaveFilePicker;
      HTMLAnchorElement.prototype.click = click;
    }
  })()`);
}
