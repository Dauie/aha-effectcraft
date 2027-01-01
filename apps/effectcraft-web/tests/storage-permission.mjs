// The actual browser host module, with a small in-memory stand-in for Firefox's storage APIs.
// Run with node --test apps/effectcraft-web/tests/storage-permission.mjs.
import assert from 'node:assert/strict';
import test from 'node:test';

let documentNumber = 0;
async function host(persist, siteData = new Map()) {
  const files = new Map(), activation = {hasBeenActive: false};
  const dir = {
    async getFileHandle(name) {
      return {async createWritable() {
        return {async write(bytes) { files.set(name, bytes); }, async close() {}};
      }};
    },
    async removeEntry(name) { files.delete(name); },
    async *entries() {},
  };
  Object.defineProperty(globalThis, 'navigator', {configurable: true, value: {
    userActivation: activation,
    storage: {async getDirectory() { return {async getDirectoryHandle() { return dir; }}; }, persist},
  }});
  Object.defineProperty(globalThis, 'localStorage', {configurable: true, value: {
    getItem: key => siteData.get(key) ?? null,
    setItem: (key, value) => siteData.set(key, value),
  }});
  const module = await import(`../js/host.js?document=${++documentNumber}`);
  return {module, activation, files};
}

test('opening, reading and saving do not wait for an unanswered permission', {timeout: 2000}, async () => {
  let calls = 0;
  const {module: m, activation, files} = await host(() => { calls++; return new Promise(() => {}); });
  assert.deepEqual(await m.storeOpen(''), {name:'opfs', entries:[]});
  assert.equal(m.storeActivate(), true);
  assert.deepEqual(await m.storeLoadAll(), []);
  assert.equal(calls, 0, 'startup never requests permission');
  m.storePersistAfterEdit();
  assert.equal(calls, 0, 'no automatic offer without a user gesture');
  activation.hasBeenActive = true;
  m.storePersistAfterEdit();
  assert.equal(calls, 1);
  const bytes = Uint8Array.of(1, 2, 3);
  await m.storePut('project', bytes, 0);
  assert.deepEqual(files.get('project'), bytes);
  m.storePersistAfterEdit();
  assert.equal(calls, 1, 'another edit does not duplicate the pending prompt');
});

for (const granted of [true, false]) {
  test(`automatic offer once after ${granted ? 'yes' : 'no'}; Settings remains usable`, async () => {
    let calls = 0;
    const ask = async () => { calls++; return granted; };
    const site = new Map(), first = await host(ask, site);
    await first.module.storeOpen('');
    assert.equal(first.module.storeActivate(), true);
    first.activation.hasBeenActive = true;
    first.module.storePersistAfterEdit();
    await Promise.resolve();
    first.module.storePersistAfterEdit();
    assert.equal(calls, 1);
    const reopened = await host(ask, site);
    await reopened.module.storeOpen('');
    assert.equal(reopened.module.storeActivate(), true);
    reopened.activation.hasBeenActive = true;
    reopened.module.storePersistAfterEdit();
    assert.equal(calls, 1, 'reopening the origin does not start another automatic prompt');
    assert.equal(await reopened.module.storePersist(), granted);
    assert.equal(calls, 2, 'the explicit Settings action still uses the browser permission');
  });
}

test('a memory-only tab never offers to make its storage persistent', async () => {
  let calls = 0;
  const site = new Map(), {module: m, activation} = await host(async () => { calls++; return true; }, site);
  assert.deepEqual(await m.storeOpen('memory'), {name:'memory', entries:[]});
  assert.equal(m.storeActivate(), true);
  activation.hasBeenActive = true;
  m.storePersistAfterEdit();
  assert.equal(calls, 0);
  assert.equal(site.size, 0);
});
