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
    await refuses(() => exec(preview, {path: '/GPU Preview.mp4'}), 'synchronous video preview');
    for (const [suffix, magic] of [['wav', 'RIFF'], ['aiff', 'FORM']]) {
      const path = '/Silent Browser Preview.' + suffix;
      const audio = await exec(preview, {path});
      const bytes = effectcraft.readFile(path);
      assert(audio.bytes > 44 && bytes && new TextDecoder().decode(bytes.slice(0, 4)) === magic, 'audio preview writes ' + suffix);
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
    // Script save hands over the actual file, but is not a confirmed save or a new path.
    const base = await exec('project.summary');
    const anchorClick = HTMLAnchorElement.prototype.click;
    let started;
    HTMLAnchorElement.prototype.click = function () {
      if (this.download === 'Script Save.ecproj') started = fetch(this.href).then(response => response.text());
      else return anchorClick.call(this);
    };
    try {
      const script = await exec('script.run', {code: 'writeLn(app.project.save(new File("/Script Save.ecproj")));'});
      assert(script.output === 'true' && started, 'app.project.save starts a download');
      const bytes = await started;
      const after = await exec('project.summary');
      assert(JSON.parse(bytes) && bytes.includes('Browser command witness'), 'script download contains the edited project');
      assert(after.dirty && after.path === base.path && warns(), 'script save cannot clean or retarget the project');
    } finally {
      HTMLAnchorElement.prototype.click = anchorClick;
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
