// Standalone measurement, not part of smoke. Run this same module in one fresh, isolated tab
// on each build. `js` evaluates on the app page, `sample` reads the *external* renderer's
// resident bytes (not JS heap: the saves live in Wasm). Sampling must not run in the page.
export async function measureScriptSaveMemory(js, sample) {
  const MiB = 1024 * 1024;
  const path = '/Memory measurement.ecproj';
  const fixture = await js(`(async () => {
    const run = (id, params = {}) => effectcraft.execute(id, params);
    const fresh = await run('script.run', {code: 'app.newProject();'});
    if (!fresh.ok) throw new Error('fixture New failed: ' + JSON.stringify(fresh));
    const comp = await run('comp.new', {name: 'Fictional field log', width: 16, height: 16, duration: 1});
    await run('project.setComment', {items: [comp.id ?? comp.comp], comment: 'a'.repeat(10 * 1024 * 1024)});
    const seed = await effectcraft.saveToBrowser('/Memory fixture only.ecproj');
    // Intercept only delivery of the synthetic download, not its creation or storage. This
    // avoids writing up to 2 GB of download files outside the isolated browser profile.
    const click = HTMLAnchorElement.prototype.click;
    window.memorySaveOffers = 0;
    HTMLAnchorElement.prototype.click = function () {
      if (this.download === 'Memory measurement.ecproj') window.memorySaveOffers++;
      else click.call(this);
    };
    await effectcraft.flush();
    await new Promise(resolve => setTimeout(resolve, 1000));
    await effectcraft.flush();
    return {bytes: seed.bytes, backend: effectcraft.info().storage.backend};
  })()`);
  if (fixture.bytes < 9 * MiB || fixture.bytes > 12 * MiB) throw new Error('expected a saved project of about 10 MiB: ' + JSON.stringify(fixture));
  const before = await sample();
  if (!Number.isFinite(before) || before <= 0) throw new Error('renderer memory metric unavailable');
  let peak = before, after = null, offers = null, script = null, failure = null, samples = 1;
  let sampling = true;
  const observe = async () => {
    while (sampling) {
      try {
        const bytes = await sample();
        if (Number.isFinite(bytes) && bytes > 0) {
          peak = Math.max(peak, bytes);
          samples++;
        }
      } catch { /* renderer may have exited; the last available sample remains the observed peak */ }
      await new Promise(resolve => setTimeout(resolve, 100));
    }
  };
  const pump = observe();
  try {
    script = await js(`effectcraft.execute('script.run', {code: ${JSON.stringify(`var p = new File(${JSON.stringify(path)}); for (var i=0; i<200; i++) app.project.save(p); i;`)}})`);
    await js(`(async () => {
      await effectcraft.flush();
      // Drain receipts and blob offers in the app tick, not just the storage writer.
      for (let i = 0; i < 80; i++) {
        const now = await effectcraft.execute('project.summary');
        if (!now.dirty) return;
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      throw new Error('the current save receipt did not settle');
    })()`);
    offers = await js('window.memorySaveOffers');
    await new Promise(resolve => setTimeout(resolve, 1000));
    const last = await sample();
    if (Number.isFinite(last) && last > 0) after = last;
  } catch (error) {
    failure = String(error?.message ?? error);
  } finally {
    sampling = false;
    await pump;
  }
  return {fixture, savesRequested: 200, savesReturned: script?.result ?? null, scriptError: script?.error ?? null,
    beforeBytes: before, sampledPeakBytes: Math.max(peak, after ?? 0), afterBytes: after, samples, sampleIntervalMs: 100,
    downloadOffers: offers, failure};
}
