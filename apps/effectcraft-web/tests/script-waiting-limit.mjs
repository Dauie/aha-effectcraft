// Run on a disposable origin/profile on the full web build, after any memory measurement.
// This stages almost 512 MiB. Use smoke.mjs --script-waiting-limit to run only this case.
export async function checkScriptWaitingLimit(js) {
  const limit = 512 * 1024 * 1024;
  const fixture = '/Linden budget fixture.ecproj';
  const staged = await js(`(async () => {
    const exec = (id, params = {}) => effectcraft.execute(id, params);
    const backend = effectcraft.info().storage.backend;
    if (!['opfs', 'indexeddb'].includes(backend)) throw Error('waiting-limit case requires durable storage');
    if (!(await exec('script.run', {code:'app.newProject();'})).ok) throw Error('fixture New failed');
    const comp = await exec('comp.new', {name:'Linden waiting-limit witness',width:16,height:16,duration:1});
    await exec('project.setComment', {items:[comp.id??comp.comp],comment:'q'.repeat(10*1024*1024)});
    const seed = await effectcraft.saveToBrowser(${JSON.stringify(fixture)});
    if (seed.bytes < 9*1024*1024 || seed.bytes > 12*1024*1024) throw Error('fixture is not about 10 MiB');
    const click = HTMLAnchorElement.prototype.click;
    const offers = window.lindenBudgetOffers = [];
    HTMLAnchorElement.prototype.click = function () {
      if (/^Linden budget [0-9]+\\.ecproj$/.test(this.download)) offers.push(this.download);
      else click.call(this);
    };
    window.lindenBudgetRestore = () => { HTMLAnchorElement.prototype.click = click; };
    const r = await exec('script.run', {code:'for (var i=1; i<=80; i++) { var p="/Linden budget " + i + ".ecproj"; app.project.save(new File(p)); $.writeln(p); } $.writeln("DID NOT STOP"); app.newProject();'});
    return {backend, bytes:seed.bytes, output:r.output, ok:r.ok, message:r.error?.message??''};
  })()`);
  try {
    const accepted = Math.floor(limit / staged.bytes);
    const paths = Array.from({length:accepted}, (_, i) => `/Linden budget ${i + 1}.ecproj`);
    const refused = `/Linden budget ${accepted + 1}.ecproj`;
    const sentence = 'Earlier script saves are kept and are being written now; wait for them before saving again.';
    if (staged.ok || staged.output?.length !== paths.length || paths.some((p, i) => p !== staged.output[i]) ||
        !staged.message.includes(refused) || !staged.message.includes(sentence)) {
      throw Error('The script did not stop at the named limit refusal: ' + JSON.stringify(staged));
    }
    const witness = await js(`(async () => {
      const paths = ${JSON.stringify(paths)};
      await effectcraft.flush();
      for (let i=0; i<200 && window.lindenBudgetOffers.length<paths.length; i++) await new Promise(r=>setTimeout(r,25));
      const current = await effectcraft.execute('project.summary');
      if (!current.dirty || !current.items.some(i=>i.name==='Linden waiting-limit witness')) throw Error('refusal did not keep the project open and unsaved');
      const stagedNames = /^\\/Linden budget [0-9]+\\.ecproj(?:\\.crswap)?$/;
      const exact = keys => keys.length===paths.length && paths.every(p=>keys.includes(p));
      if (!exact(effectcraft.files().map(e=>e.path).filter(p=>stagedNames.test(p)))) throw Error('a rejected or later save reached the file table, or an accepted save is missing');
      const request = req => new Promise((resolve,reject)=>{req.onsuccess=()=>resolve(req.result);req.onerror=()=>reject(req.error);});
      const opfs = ${JSON.stringify(staged.backend)} === 'opfs';
      const disk = opfs ? await (await navigator.storage.getDirectory()).getDirectoryHandle('effectcraft') : await request(indexedDB.open('effectcraft',1));
      const idb = () => disk.transaction('entries','readonly').objectStore('entries');
      const fixture = effectcraft.readFile(${JSON.stringify(fixture)});
      const text = new TextDecoder().decode(fixture);
      JSON.parse(text);
      if (fixture.length !== ${staged.bytes} || !text.includes('Linden waiting-limit witness') || !text.includes('q'.repeat(10*1024*1024))) throw Error('fixture bytes are incomplete');
      let durableBytes = 0;
      try {
        const keys = [];
        if (opfs) {
          for await (const key of disk.keys()) keys.push(decodeURIComponent(key));
        } else keys.push(...await request(idb().getAllKeys()));
        if (!exact(keys.filter(key=>key.startsWith('files/')).map(key=>key.slice(5)).filter(p=>stagedNames.test(p)))) throw Error('partial, rejected, later, or missing durable save');
        for (const path of paths) {
          const key = 'files' + path;
          const data = opfs
            ? await (await (await disk.getFileHandle(encodeURIComponent(key))).getFile()).arrayBuffer()
            : (await request(idb().get(key)))?.data;
          const actual = new Uint8Array(data??0);
          if (actual.length !== fixture.length) throw Error('incomplete durable project: ' + path);
          for (let i=0; i<actual.length; i++) if (actual[i] !== fixture[i]) throw Error('durable bytes differ from the saved fixture: ' + path);
          durableBytes += actual.length;
        }
      } finally { if (!opfs) disk.close(); }
      if (window.lindenBudgetOffers.join('|') !== paths.map(p=>p.slice(1)).join('|')) throw Error('offers did not name every accepted save in order');
      await effectcraft.execute('comp.new',{name:'Linden next edit',width:16,height:16});
      const alive = (await effectcraft.execute('project.summary')).items.some(i=>i.name==='Linden next edit');
      if (!alive) throw Error('tab could not edit after the backlog refusal');
      return {durableBytes, offered:paths.length, tabAlive:alive};
    })()`);
    return {backend:staged.backend, fixtureBytes:staged.bytes, accepted, refused, message:staged.message, ...witness};
  } finally {
    await js('(window.lindenBudgetRestore?.(),true)').catch(()=>{});
  }
}
