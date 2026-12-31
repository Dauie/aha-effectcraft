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
  const comp = (name, width, height, duration) => run('comp.new', {name, width, height, duration, frameRate: 30});
  const queue = (comp, output, extra = {}) => request('ui.menu.invoke', {id: 'renderQueue.add', params: {comp, output, format: 'h264', audio: 'off', ...extra}});
  const badSize = {resize: {width: 16386, height: 48, lockAspect: false}};
  const list = () => run('renderQueue.list');
  const toast = async () => (await request('ui.inspect')).ui.status;
  const idle = () => until(async () => { const q = await list(); return !q.rendering && q; }, 'render did not finish');
  const render = (params = {}) => run('renderQueue.render', {wait: false, ...params});
  const completed = row => row.statusLabel === 'Done';
  const refused = row => row.statusLabel === 'Failed' && !row.last_output;
  const moviePaths = () => api.files().map(f => f.path).filter(p => /\.mp4$/i.test(p)).sort();
  const preview = 'render.saveCurrentPreview';
  const offers = [], warnings = [];
  const originalClick = HTMLAnchorElement.prototype.click, originalWarn = console.warn, originalWorker = window.Worker;
  let jobWorker;
  window[key] = {cleanup() {
    HTMLAnchorElement.prototype.click = originalClick;
    console.warn = originalWarn;
    window.Worker = originalWorker;
    delete window[key];
  }};
  HTMLAnchorElement.prototype.click = function () {
    if (this.download) offers.push(this.download);
    return originalClick.call(this);
  };
  const movieOffers = () => offers.filter(n => /\.mp4$/i.test(n));
  if (mode === 'preview-log') {
    console.warn = (...args) => { warnings.push(args.join(' ')); originalWarn.apply(console, args); };
    const {comp: id} = await comp(short, 16386, 48, 0.2);
    const error = await request('ui.menu.invoke', {id: preview, params: {comp: id, path: '/Refused Preview.mp4'}}).then(() => '', String);
    assert(error.includes('The video could not be saved.') && error.includes('frame size') && !error.includes('encode:'), error);
    assert(movieOffers().length === 0 && moviePaths().length === 0, 'refused preview offered an MP4');
    assert(warnings.some(line => /Save Current Preview: encode: invalid dimensions/.test(line)), JSON.stringify({error, warnings}));
    assert(warnings.some(line => /Aha Parallax Render Log[\s\S]*Result: Failed[\s\S]*invalid dimensions[\s\S]*Timing:/.test(line)), JSON.stringify(warnings));
    return {error, warnings};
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
    await until(() => movieOffers().length === 1, 'first movie download was not offered');
    const previous = api.readFile(first.last_output);
    assert(previous?.length > 8, 'original movie bytes not available');
    assert(api.removeStored(path), 'could not remove the source fixture');
    await api.flush();
    await run('renderQueue.setRender', {item: row.id, render: true});
    const error = await render({allowMissing: false}).then(() => '', String);
    const after = (await list()).items.find(i => i.id === row.id);
    assert(error.includes('Requeue Footage.png') && after.statusLabel === 'Failed', JSON.stringify({error, after}));
    const actual = api.readFile(first.last_output);
    assert(movieOffers().length === 1 && actual?.length === previous.length && actual.every((b, i) => b === previous[i]), 'previous movie changed or was offered again');
    assert(refused(after), JSON.stringify(after));
    return {error, previous: first.last_output, after};
  }

  await comp(long, 1280, 720, 12);
  const signal = await run('layer.newSolid', {comp: long, name: 'Unsaved signal', width: 90, height: 90});
  await run('prop.addKey', {comp: long, layer: signal.layer, path: 'transform/position', value: [100, 360, 0], time: 0});
  await run('prop.addKey', {comp: long, layer: signal.layer, path: 'transform/position', value: [1180, 360, 0], time: 11});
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
    const final = await idle(), message = await toast();
    assert(completed(final.items.find(i => i.id === second.id)), JSON.stringify(final));
    await until(() => movieOffers().length === 1, 'valid movie download was not offered');
    assert(message.includes('Rendered 1 item(s); 1 failed') && message.includes('frame size'), message);
    return {live, message};
  }
  const interrupted = async () => {
    const final = await idle(), message = await toast();
    const row = final.items.find(i => i.id === second.id);
    assert(!row.last_output && !moviePaths().some(p => p.includes('Long Repair Movie')), JSON.stringify(row));
    const kept = badFirst ? [] : ['First Repair Movie.mp4'];
    if (kept.length) await until(() => movieOffers().length >= kept.length, 'earlier complete movie was not offered');
    assert(JSON.stringify(movieOffers()) === JSON.stringify(kept), JSON.stringify(offers));
    const project = await run('project.summary');
    const layer = await run('layer.tree', {comp: long, layer: signal.layer, depth: 0});
    assert(project.dirty && project.items.some(i => i.name === long) && layer.name === 'Unsaved signal', 'open project or unsaved edit lost');

    await run('renderQueue.setRender', {item: first.id, render: false});
    const retry = await queue(short, '/Retry Repair Movie.mp4');
    await run('renderQueue.setRender', {item: second.id, render: false});
    await render();
    const next = (await idle()).items.find(i => i.id === retry.id);
    const bytes = next.last_output && api.readFile(next.last_output);
    assert(completed(next) && bytes && new TextDecoder().decode(bytes.slice(4, 8)) === 'ftyp', JSON.stringify(next));
    await until(() => movieOffers().length >= kept.length + 1, 'retry download was not offered');
    assert(JSON.stringify(movieOffers()) === JSON.stringify([...kept, 'Retry Repair Movie.mp4']), JSON.stringify(offers));
    if (mode === 'mid-stop') {
      assert(/stopped/i.test(row.statusLabel) && /1 failed; render stopped/.test(message) && /frame size/i.test(message), JSON.stringify({row, message}));
    } else {
      assert(refused(row) && /Rendered 1 item\(s\); 1 failed: Test movie worker interrupted/.test(message), JSON.stringify({row, message}));
    }
    return {live, message, status: row.statusLabel, downloads: movieOffers()};
  };
  if (mode === 'mid-failure') {
    assert(jobWorker, 'the active Render Queue worker was not captured');
    jobWorker.dispatchEvent(new ErrorEvent('error', {message: 'Test movie worker interrupted'}));
    return interrupted();
  }
  window[key].afterStop = interrupted;
  const stop = (await request('ui.elements', {prefix: 'renderQueue.stop'})).find(x => x.id === 'renderQueue.stop');
  assert(stop?.rect, 'visible Stop control not found');
  const [x0, y0, x1, y1] = stop.rect;
  return {stopPoint: [Math.round((x0 + x1) / 2), Math.round((y0 + y1) / 2)]};
}
