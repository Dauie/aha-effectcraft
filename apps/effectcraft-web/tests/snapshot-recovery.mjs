// The test reads and replaces only the two real recovery keys in a disposable origin.
// It models a tab ending between independent writes without adding an app test endpoint.
async function recoveryKeys(replace) {
  const keys = ['config/session.ecproj', 'config/session.json'];
  if (effectcraft.info().storage.backend === 'opfs') {
    const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle('effectcraft');
    const handles = await Promise.all(keys.map(key => dir.getFileHandle(encodeURIComponent(key))));
    if (replace) {
      const stream = await handles[replace[0]].createWritable();
      await stream.write(replace[1]);
      await stream.close();
      return true;
    }
    return Promise.all(handles.map(async handle => (await handle.getFile()).text()));
  }
  if (effectcraft.info().storage.backend !== 'indexeddb') throw new Error('recovery test requires durable Browser Storage');
  const request = req => new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  const db = await request(indexedDB.open('effectcraft', 1));
  try {
    if (replace) {
      await new Promise((resolve, reject) => {
        const tx = db.transaction('entries', 'readwrite');
        tx.oncomplete = resolve;
        tx.onabort = () => reject(tx.error);
        tx.objectStore('entries').put({key: keys[replace[0]], data: new TextEncoder().encode(replace[1]).buffer, modified: Date.now()});
      });
      return true;
    }
    const tx = db.transaction('entries', 'readonly');
    const records = await Promise.all(keys.map(key => request(tx.objectStore('entries').get(key))));
    return records.map(record => new TextDecoder().decode(record.data));
  } finally {
    db.close();
  }
}

export async function checkSnapshotRecovery(js, reload) {
  const assert = (ok, note) => { if (!ok) throw new Error(note); };
  const keys = param => js(`(${recoveryKeys})(${JSON.stringify(param ?? null)})`);
  const summary = () => js(`effectcraft.execute('project.summary')`);
  const save = (name, title) => js(`(async () => {
    await effectcraft.execute('comp.new', {name: ${JSON.stringify(title)}, width: 20, height: 20});
    await effectcraft.saveToBrowser(${JSON.stringify('/' + name + '.ecproj')});
    await effectcraft.prepareReload();
  })()`);

  // Make both the original and a differently named storage copy from the same file. After a
  // real reload, the valid paired details restore the internal path but Save offers the name.
  await save('Juniper Map', 'Juniper map comp');
  const collision = await js(`(async () => {
    const original = effectcraft.readFile('/Juniper Map.ecproj');
    const path = await effectcraft.addFile(new File([original], 'Juniper Map.ecproj'));
    await effectcraft.execute('comp.new', {name: 'Juniper edited copy', width: 20, height: 20});
    const written = await effectcraft.saveToBrowser();
    if (written.path !== path) throw new Error('saving to Browser Storage changed the collision path');
    if (new TextDecoder().decode(effectcraft.readFile('/Juniper Map.ecproj')).includes('Juniper edited copy')) throw new Error('the original received the edit');
    await effectcraft.prepareReload();
    return path;
  })()`);
  assert(collision === '/Juniper Map (2).ecproj', 'must make a browser collision copy');
  await reload();
  const matched = await summary();
  assert(matched.path === collision && !matched.dirty && matched.items.some(item => item.name === 'Juniper edited copy'), 'matching recovery details did not restore the edited saved copy');
  const suggestion = await js(`(async () => {
    const saved = window.showSaveFilePicker;
    let name;
    window.showSaveFilePicker = options => {
      name = options.suggestedName;
      return Promise.reject(new DOMException('test cancelled', 'AbortError'));
    };
    try {
      await effectcraft.execute('file.save').then(() => { throw new Error('expected picker cancellation'); }, () => {});
      return name;
    } finally {
      window.showSaveFilePicker = saved;
    }
  })()`);
  assert(suggestion === 'Juniper Map.ecproj', 'collision suffix leaked after reload: ' + suggestion);

  const mismatches = [];
  for (const [index, label] of [[0, 'old snapshot / new details'], [1, 'new snapshot / old details']]) {
    const oldTitle = 'Earlier recovery ' + index, newTitle = 'Newer recovery ' + index;
    await save('Recovery Old ' + index, oldTitle);
    const old = await keys();
    await save('Recovery New ' + index, newTitle);
    const latest = await keys();
    assert(old[0] !== latest[0] && old[1] !== latest[1], 'need distinct on-disk snapshot pairs');
    await keys([index, old[index]]);
    await reload();
    const restored = await summary();
    const names = restored.items.map(item => item.name);
    assert(restored.path === null && restored.dirty, label + ': recovered work kept an unsafe Save path or opened clean');
    assert(names.includes(oldTitle) && names.includes(newTitle) === (index === 1), label + ': restored neither the actual snapshot nor its expected edits');
    mismatches.push(label);
  }
  return {matchingPath: collision, suggestion, mismatches};
}
