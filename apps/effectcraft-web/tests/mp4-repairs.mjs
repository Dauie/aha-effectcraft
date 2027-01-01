// Fresh editor launch for each case. `js` evaluates in the editor page; `click` is a real pointer action.
export const mp4RepairCases = ['preview-log', 'mixed', 'missing-footage', 'mid-failure', 'mid-stop'];

export async function checkMp4Repair(js, mode, click) {
  const state = '__parallaxMp4Repair';
  try {
    const result = await js(`(${startMp4Repair.toString()})(${JSON.stringify(mode)}, ${JSON.stringify(state)})`);
    if (mode !== 'mid-stop') return result;
    await click(...result.stopPoint);
    return await js(`window.${state}.afterStop()`);
  } finally {
    await js(`window.${state}?.cleanup()`);
  }
}

async function startMp4Repair(mode, key) {
  const api = window.effectcraft;
  const run = (id, params = {}) => api.execute(id, params);
  const request = (method, params = {}) => api.request(method, params);
  const assert = (ok, note) => { if (!ok) throw Error(note); };
  const until = async (read, label) => {
    const end = performance.now() + 40000;
    while (performance.now() < end) {
      const value = await read();
      if (value) return value;
      await new Promise(resolve => setTimeout(resolve, 40));
    }
    throw Error(label);
  };
  const short = 'Short repair witness', long = 'Long repair witness';
  const comp = (name, width, height, duration, open = true) => run('comp.new', {name, width, height, duration, frameRate: 30, open});
  const queue = (comp, output, extra = {}) => request('ui.menu.invoke', {id: 'renderQueue.add', params: {comp, output, format: 'h264', audio: 'off', ...extra}});
  const badSize = {resize: {width: 16386, height: 48, lockAspect: false}};
  const list = () => run('renderQueue.list');
  const toast = test => until(async () => {
    const visible = (await request('ui.elements', {prefix: 'toast'})).find(e => e.id === 'toast')?.label.split('\n')[0];
    return visible && test(visible) && visible;
  }, 'render message did not appear on screen');
  const idle = () => until(async () => { const q = await list(); return !q.rendering && q; }, 'render did not finish');
  const render = (params = {}) => run('renderQueue.render', {wait: false, ...params});
  const completed = row => row.statusLabel === 'Done';
  const refused = row => row.statusLabel === 'Failed' && !row.last_output;
  const moviePaths = () => api.files().map(f => f.path).filter(p => /\.mp4$/i.test(p)).sort();
  const preview = 'render.saveCurrentPreview';
  const offers = [], warnings = [];
  const blobs = new Map(), originalURL = URL.createObjectURL;
  const originalClick = HTMLAnchorElement.prototype.click, originalWarn = console.warn, originalWorker = window.Worker;
  let jobWorker;
  window[key] = {cleanup() {
    HTMLAnchorElement.prototype.click = originalClick;
    URL.createObjectURL = originalURL;
    console.warn = originalWarn;
    window.Worker = originalWorker;
    delete window[key];
  }};
  URL.createObjectURL = function (blob) {
    const url = originalURL.call(this, blob);
    if (blob instanceof Blob) blobs.set(url, blob);
    return url;
  };
  HTMLAnchorElement.prototype.click = function () {
    if (this.download) {
      offers.push({name: this.download, blob: blobs.get(this.href)});
      blobs.delete(this.href);
    }
    return originalClick.call(this);
  };
  const same = (a, b) => a && b && a.length === b.length && a.every((byte, i) => byte === b[i]);
  const ftyp = bytes => bytes?.length > 8 && new TextDecoder().decode(bytes.subarray(4, 8)) === 'ftyp';
  // The app writes stored ZIPs without data descriptors. Read every local entry and match
  // it to the central directory; a stray or differently named entry fails the test.
  function zipEntries(bytes) {
    const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const u16 = i => data.getUint16(i, true), u32 = i => data.getUint32(i, true);
    const end = bytes.length - 22;
    assert(end >= 0 && u32(end) === 0x06054b50 && u16(end + 20) === 0, 'ZIP end record missing');
    const count = u16(end + 10), cd = u32(end + 16);
    assert(cd + u32(end + 12) === end, 'bad ZIP central directory size');
    const text = new TextDecoder(), entries = [];
    let local = 0, central = cd;
    for (let i = 0; i < count; i++) {
      assert(u32(local) === 0x04034b50 && u32(central) === 0x02014b50 && u32(central + 42) === local, 'ZIP headers disagree');
      assert(u16(local + 6) === 0x0800 && u16(local + 8) === 0 && u16(central + 10) === 0, 'not a stored ZIP entry');
      const n = u16(local + 26), size = u32(local + 18), start = local + 30 + n + u16(local + 28);
      const name = text.decode(bytes.subarray(local + 30, local + 30 + n));
      assert(n === u16(central + 28) && name === text.decode(bytes.subarray(central + 46, central + 46 + n)) &&
        size === u32(central + 20) && start + size <= cd, 'ZIP entry name or size disagrees');
      entries.push({name, bytes: bytes.subarray(start, start + size)});
      local = start + size;
      central += 46 + n + u16(central + 30) + u16(central + 32);
    }
    assert(local === cd && central === end, 'unexpected bytes outside the indexed ZIP entries');
    return entries;
  }
  const filesOffered = async (from = 0) => (await Promise.all(offers.slice(from).map(async ({name, blob}) => {
    assert(blob instanceof Blob, `no original download bytes for ${name}`);
    const bytes = new Uint8Array(await blob.arrayBuffer());
    return /\.zip$/i.test(name) ? zipEntries(bytes) : [{name, bytes}];
  }))).flat();
  const names = entries => entries.map(e => e.name).sort();
  const expectNames = (entries, expected) => assert(JSON.stringify(names(entries)) === JSON.stringify([...expected].sort()), JSON.stringify(names(entries)));
  const completionMessage = () => toast(line => /Rendered \d+ item\(s\); \d+ failed/.test(line));
  if (mode === 'preview-log') {
    console.warn = (...args) => { warnings.push(args.join(' ')); originalWarn.apply(console, args); };
    await comp(short, 64, 48, 0.2);
    // Leave the wide composition out of the live viewer: this is the CPU Preview encoder's check.
    const {comp: id} = await comp('Oversize Preview', 16386, 48, 0.2, false);
    const error = await request('ui.menu.invoke', {id: preview, params: {comp: id, path: '/Refused Preview.mp4'}}).then(() => '', String);
    const message = await toast(line => line.includes('The video could not be saved.'));
    assert(message.includes('frame size') && !message.includes('encode:'), message);
    assert(error.includes('The video could not be saved.'), error);
    expectNames(await filesOffered(), []);
    assert(moviePaths().length === 0, 'refused preview stored an MP4');
    assert(warnings.some(line => /Save Current Preview: encode: invalid dimensions/.test(line)), JSON.stringify({error, warnings}));
    const log = warnings.find(line => /Aha Parallax Render Log[\s\S]*Result: Failed[\s\S]*invalid dimensions[\s\S]*Timing:/.test(line));
    assert(log && !/^Output:/m.test(log) && !log.includes('/Refused Preview.mp4'), JSON.stringify(warnings));
    return {error, message, warnings};
  }

  await comp(short, 64, 48, 0.4);
  if (mode === 'missing-footage') {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 8;
    canvas.getContext('2d').fillRect(1, 1, 6, 6);
    const blob = await new Promise(resolve => canvas.toBlob(resolve, 'image/png'));
    const path = await api.addFile(new File([blob], 'Requeue Footage.png'));
    await api.flush();
    const footage = (await run('project.summary')).items.find(row => row.name === 'Requeue Footage.png');
    assert(footage?.id, 'source footage was not imported');
    await run('layer.addItem', {comp: short, item: footage.id});
    const row = await queue(short, '/Previously Finished.mp4');
    await render();
    const first = (await idle()).items.find(i => i.id === row.id);
    assert(completed(first) && first.last_output, JSON.stringify(first));
    await until(() => offers.length, 'first movie download was not offered');
    expectNames(await filesOffered(), ['Previously Finished.mp4']);
    const previous = api.readFile(first.last_output);
    assert(previous?.length > 8, 'original movie bytes not available');
    assert(api.removeStored(path), 'could not remove the source fixture');
    await api.flush();
    await run('renderQueue.setRender', {item: row.id, render: true});
    const error = await render({allowMissing: false}).then(() => '', String);
    const after = (await list()).items.find(i => i.id === row.id);
    assert(error.includes('Requeue Footage.png') && after.statusLabel === 'Failed', JSON.stringify({error, after}));
    const message = await toast(line => line.includes('Not rendered:') && line.includes('Requeue Footage.png'));
    const actual = api.readFile(first.last_output);
    expectNames(await filesOffered(), ['Previously Finished.mp4']);
    assert(same(actual, previous), 'previous movie changed');
    assert(refused(after), JSON.stringify(after));
    return {error, message, previous: first.last_output, after};
  }

  await comp(long, 1280, 720, 12);
  const signal = await run('layer.newSolid', {comp: long, name: 'Unsaved signal', width: 90, height: 90});
  const position = {comp: long, layer: signal.layer, path: 'transform/position'};
  await run('prop.addKey', {...position, value: [100, 360, 0], time: 0});
  await run('prop.addKey', {...position, value: [1180, 360, 0], time: 11});
  const badFirst = mode === 'mixed' || mode === 'mid-stop';
  const first = await queue(short, '/First Repair Movie.mp4', badFirst ? badSize : {});
  const second = await queue(long, '/Long Repair Movie.mp4');
  // Only the fault case wraps worker construction. The worker still encodes and reports frames.
  // Dispatch its error event after a real progress reply, without changing the package or the CSP.
  if (mode === 'mid-failure') {
    window.Worker = new Proxy(originalWorker, {construct(target, args, newTarget) {
      const worker = Reflect.construct(target, args, newTarget);
      if (args[1]?.name === 'effectcraft-worker') jobWorker = worker;
      return worker;
    }});
  }
  await render();
  const live = await until(async () => {
    const q = await list(), p = q.progress;
    assert(q.rendering, 'worker finished before live progress was observed');
    const row = q.items.find(i => i.id === first.id);
    const fraction = mode === 'mixed' ? 0 : 0.4;
    return (badFirst ? refused(row) : completed(row)) && p?.current === second.id && p.done > p.total * fraction && p.done < p.total && p;
  }, 'first outcome was not applied while the long movie was still rendering');
  if (mode !== 'mixed') assert(live.done < live.total * 0.8, 'missed the mid-movie window');
  if (mode === 'mixed') {
    const final = await idle(), message = await completionMessage();
    const row = final.items.find(i => i.id === second.id);
    assert(completed(row), JSON.stringify(final));
    await until(() => offers.length, 'valid movie and failure log were not offered');
    assert(offers.length === 1 && /\.zip$/i.test(offers[0].name), 'mixed results should be delivered in one ZIP');
    const entries = await filesOffered();
    expectNames(entries, ['First Repair Movie_RenderLog.txt', 'Long Repair Movie.mp4']);
    const movie = entries.find(e => e.name === 'Long Repair Movie.mp4').bytes;
    const log = entries.find(e => e.name === 'First Repair Movie_RenderLog.txt').bytes;
    assert(ftyp(movie) && same(movie, api.readFile(row.last_output)), 'ZIP movie differs from the finished queue output');
    assert(/Result: Failed[\s\S]*invalid dimensions/.test(new TextDecoder().decode(log)), 'ZIP misses the failure diagnostics');
    assert(message.includes('Rendered 1 item(s); 1 failed') && message.includes('frame size'), message);
    return {live, message, zip: offers[0].name, entries: names(entries), movieBytes: movie.length};
  }
  const interrupted = async () => {
    const final = await idle(), message = await completionMessage();
    const row = final.items.find(i => i.id === second.id);
    assert(!row.last_output && !moviePaths().some(p => p.includes('Long Repair Movie')), JSON.stringify(row));
    const kept = badFirst ? ['First Repair Movie_RenderLog.txt'] : ['First Repair Movie.mp4'];
    await until(() => offers.length, 'earlier completed output or failure log was not offered');
    const entries = await filesOffered();
    expectNames(entries, kept);
    if (!badFirst) assert(ftyp(entries[0].bytes) && same(entries[0].bytes, api.readFile(final.items.find(i => i.id === first.id).last_output)),
      'earlier completed movie was not handed over whole');
    const project = await run('project.summary');
    const layer = await run('layer.tree', {comp: long, layer: signal.layer, depth: 0});
    const {keys} = await run('prop.get', position);
    const keyValues = keys.map(k => [k.time, k.value]);
    assert(project.dirty && project.items.some(i => i.name === long) && layer.name === 'Unsaved signal', 'open project or unsaved edit lost');
    assert(JSON.stringify(keyValues) === JSON.stringify([[0, [100, 360, 0]], [11, [1180, 360, 0]]]), JSON.stringify(keys));
    const beforeRetry = offers.length;

    await run('renderQueue.setRender', {item: first.id, render: false});
    const retry = await queue(short, '/Retry Repair Movie.mp4');
    await run('renderQueue.setRender', {item: second.id, render: false});
    await render();
    const next = (await idle()).items.find(i => i.id === retry.id);
    const bytes = next.last_output && api.readFile(next.last_output);
    assert(completed(next) && ftyp(bytes), JSON.stringify(next));
    await until(() => offers.length > beforeRetry, 'retry download was not offered');
    const retryFiles = await filesOffered(beforeRetry);
    expectNames(retryFiles, ['Retry Repair Movie.mp4']);
    assert(same(retryFiles[0].bytes, bytes), 'retry download differs from the finished output');
    if (mode === 'mid-stop') {
      assert(/stopped/i.test(row.statusLabel) && /1 failed; render stopped/.test(message) && /frame size/i.test(message), JSON.stringify({row, message}));
    } else {
      assert(refused(row) && /Rendered 1 item\(s\); 1 failed: Test movie worker interrupted/.test(message), JSON.stringify({row, message}));
    }
    return {live, message, status: row.statusLabel, keys: keyValues, downloads: offers.map(o => o.name), entries: names([...entries, ...retryFiles])};
  };
  if (mode === 'mid-failure') {
    assert(jobWorker, 'the active Render Queue worker was not captured');
    jobWorker.dispatchEvent(new ErrorEvent('error', {message: 'Test movie worker interrupted'}));
    return interrupted();
  }
  window[key].afterStop = interrupted;
  const stop = (await request('ui.elements', {prefix: 'renderQueue.stop'})).find(x => x.id === 'renderQueue.stop');
  assert(stop?.rect, 'visible Stop control not found');
  const [x, y, w, h] = stop.rect;
  return {stopPoint: [Math.round(x + w / 2), Math.round(y + h / 2)]};
}
