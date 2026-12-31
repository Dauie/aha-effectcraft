// Fresh profile with ?empty. Hold an ordinary write, let the visible app go idle,
// then let that same native write settle. Do not send an editor request or user input.
export function holdStartupFlush() {
  if (location.protocol !== 'http:' && location.protocol !== 'https:') return;
  const p = FileSystemFileHandle.prototype;
  const create = p.createWritable;
  const state = window.__leaveFlushTest = {};
  p.createWritable = async function (...args) {
    const stream = await create.apply(this, args);
    if (decodeURIComponent(this.name) !== 'config/session.lock') return stream;
    p.createWritable = create;
    const close = stream.close.bind(stream);
    stream.close = async () => {
      await new Promise(resolve => state.release = resolve);
      await close();
      state.closed = true;
    };
    return stream;
  };
}

export async function checkLeaveFlush(js) {
  return js(`(async () => {
    const state = window.__leaveFlushTest;
    if (effectcraft.info().storage.backend !== 'opfs' || !state) throw Error('needs a fresh OPFS visit with the startup hold installed');
    const leave = () => {
      const event = new Event('beforeunload', {cancelable:true});
      window.dispatchEvent(event);
      return event.defaultPrevented;
    };
    const sleep = (ms) => new Promise(resolve => setTimeout(resolve, ms));
    const until = async (predicate, timeout) => {
      const end = performance.now() + timeout;
      while (performance.now() < end) {
        if (predicate()) return true;
        await sleep(25);
      }
      return false;
    };
    if (!await until(() => state.release && leave(), 4000)) throw Error('held session lock never armed the leave hook');
    try {
      // Initial drawing must not save a missed flush wake. No editor RPCs while waiting.
      await sleep(1600);
      if (!leave() || state.closed || navigator.userActivation.hasBeenActive) throw Error('lost the held clean-start witness');
      const flushed = effectcraft.flush();
      state.release();
      await flushed;
      if (!state.closed) throw Error('flush resolved before the native close');
      const committed = performance.now();
      if (!await until(() => !leave(), 2000)) throw Error('ordinary flush committed, but the idle leave hook stayed armed');
      if (navigator.userActivation.hasBeenActive) throw Error('unexpected editor input');
      return {closed:true, heldAfter:leave(), msAfterFlush:performance.now()-committed};
    } finally { state.release?.(); }
  })()`);
}
