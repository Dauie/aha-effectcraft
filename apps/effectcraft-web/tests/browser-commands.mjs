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
    for (const id of ['app.quit', 'file.collectFiles', 'file.watchFolder', 'render.saveCurrentPreview']) {
      assert(!menu.some(row => row.id === id), id + ' still in the menu');
      assert(!commands.some(row => row.id === id), id + ' still in command search');
      assert(!shortcuts.some(row => row.command === id), id + ' still bound');
      await refuses(() => invoke(id), id);
      await refuses(() => exec(id), id);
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
    const path = '/Browser Command Copy.ecproj';
    const copy = await invoke('file.saveCopy', {path});
    assert(copy.path === path && copy.bytes > 0 && warns(), 'Save a Copy has output without cleaning the project');
    await invoke('file.closeProject');
    const dontSave = 'dialog.unsaved.dontSave';
    await wait(async () => (await request('ui.elements', {prefix: dontSave})).some(row => row.id === dontSave), 'Close Project must ask');
    await request('ui.click', {id: dontSave});
    await wait(() => !warns(), 'discarded work should no longer require a warning');
    await exec('comp.new', {name: 'Later working composition'});
    await wait(warns, 'a later edit must still arm the leave warning');
    return {copy, leaveWarningRearmed: true};
  })()`);
}
