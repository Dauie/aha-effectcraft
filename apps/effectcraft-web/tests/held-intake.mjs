// Synthetic files made here; only the chooser/arrayBuffer scheduling is simulated. The
// browser's drop listener, app file input, intake, project switch and prompts are real.
export async function checkHeldIntake(js) {
  return js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const request = (id, params = {}) => effectcraft.request(id, params);
    const assert = (ok, note) => { if (!ok) throw new Error(note); };
    const wait = async (read, note) => {
      for (let i = 0; i < 160; i++) {
        const result = await read();
        if (result) return result;
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      throw new Error(note);
    };
    const cancel = 'dialog.unsaved.cancel';
    const prompt = async () => (await request('ui.elements', {prefix: cancel})).some(row => row.id === cancel);
    const status = async () => (await effectcraft.inspect()).ui.status;
    const summary = () => run('project.summary');
    await run('comp.new', {name: 'Held read A', width: 32, height: 32});
    const a = '/Held read A.ecproj';
    const b = '/Held read B.ecproj';
    await effectcraft.saveToBrowser(a);
    await run('comp.new', {name: 'Held read B', width: 32, height: 32});
    await effectcraft.saveToBrowser(b);
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 8;
    const blob = await new Promise(resolve => canvas.toBlob(resolve, 'image/png'));
    const picker = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'click');
    const arrayBuffer = File.prototype.arrayBuffer;
    const arrayBufferDescriptor = Object.getOwnPropertyDescriptor(File.prototype, 'arrayBuffer');
    const failures = [];
    for (const route of ['drop', 'picker', 'page']) {
      for (const kind of ['media', 'project']) {
        const name = 'Held ' + route + ' ' + kind + (kind === 'media' ? '.png' : '.ecproj');
        let readStarted = false, readFinished = false, release, result;
        const held = new Promise(resolve => release = resolve);
        try {
          await run('file.open', {path: a});
          const file = new File([kind === 'media' ? blob : effectcraft.readFile(a)], name);
          File.prototype.arrayBuffer = function () {
            if (this.name !== name) return arrayBuffer.call(this);
            readStarted = true;
            return held.then(() => arrayBuffer.call(this)).then(bytes => {
              readFinished = true;
              return bytes;
            });
          };
          const transfer = new DataTransfer();
          transfer.items.add(file);
          if (route === 'drop') {
            document.querySelector('#effectcraft_canvas').dispatchEvent(new DragEvent('drop', {bubbles: true, cancelable: true, dataTransfer: transfer}));
          } else if (route === 'picker') {
            Object.defineProperty(HTMLInputElement.prototype, 'click', {configurable: true, value() {
              assert(this.type === 'file', 'expected Import file input');
              this.files = transfer.files;
              this.dispatchEvent(new Event('change'));
            }});
            await request('ui.menu.invoke', {id: 'file.import'});
          } else {
            void effectcraft.addFile(file).then(() => result = 'opened', error => result = String(error));
          }
          await wait(() => readStarted, route + ' did not reach the held File.arrayBuffer call');
          await run('file.open', {path: b});
          assert((await summary()).path === b, 'failed to switch to B during the held read');
          await run('comp.new', {name: 'Unsaved project B witness', width: 24, height: 24});
          const exists = () => effectcraft.files().some(entry => entry.path.endsWith('/' + name));
          release();
          await wait(() => readFinished, 'the held read did not finish');
          // Read state on separate app frames so a status left by the preceding arm cannot
          // hide a delayed import or unsaved-work question in this arm.
          await summary();
          await summary();
          await wait(async () => result || exists() || await prompt() || (await status())?.includes('changed while reading'), 'no intake decision after release: ' + route + ' ' + kind);
          const now = await summary();
          assert(!exists() && !await prompt() && now.path === b && now.dirty && !now.items.some(item => item.name === name), 'stale ' + route + ' ' + kind + ' reached project B or its prompt');
          const message = route === 'page' ? result : await status();
          assert(message?.includes('changed while reading'), 'no explanation for ' + route + ' ' + kind + ': ' + message);
        } catch (error) {
          failures.push(String(error));
        } finally {
          release();
          if (arrayBufferDescriptor) Object.defineProperty(File.prototype, 'arrayBuffer', arrayBufferDescriptor);
          else delete File.prototype.arrayBuffer;
          if (picker) Object.defineProperty(HTMLInputElement.prototype, 'click', picker);
          else delete HTMLInputElement.prototype.click;
          if (await prompt()) {
            await request('ui.click', {id: cancel});
            await wait(async () => !await prompt(), 'stale prompt did not close');
          }
          if ((await summary()).dirty) await effectcraft.saveToBrowser('/Held read cleanup.ecproj');
        }
      }
    }
    assert(!failures.length, failures.join('; '));
    return {routes: ['drop', 'picker', 'page'], refused: 6};
  })()`);
}
