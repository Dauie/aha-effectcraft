// Test the real browser host with fake IndexedDB and OPFS. Optionally pass a pinned
// host.js file to exercise the old two-call startup protocol against the same storage.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';

const source = readFileSync(process.argv[2] ?? new URL('../js/host.js', import.meta.url)).toString('base64');
const key = 'files/Project.ecproj';
const bytes = text => new TextEncoder().encode(text);
const text = data => new TextDecoder().decode(data);
let serial = 0;
globalThis.self = globalThis;
const fresh = () => import(`data:text/javascript;base64,${source}#page-${++serial}`);
const setStorage = storage => Object.defineProperty(globalThis, 'navigator', {configurable: true, value: {storage}});
const later = () => { let done; const wait = new Promise(resolve => {done = resolve;}); return {wait, done}; };

async function open(host, prefer) {
  const result = await host.storeOpen(prefer);
  if (typeof result === 'string') return {name:result, entries:await host.storeLoadAll()};
  return result;
}

function fakeIdb(rows, read) {
  globalThis.indexedDB = {open() {
    const request = {result:{transaction(_store, mode) {
      if (mode === 'readonly') return {objectStore: () => ({getAll() {
        const request = {};
        Promise.resolve().then(read).then(() => {
          request.result = [...rows].map(([key,value]) => ({key, data:bytes(value), modified:1}));
          request.onsuccess();
        }, error => {request.error = error; request.onerror();});
        return request;
      }})};
      const tx = {objectStore: () => ({put(row) {
        rows.set(row.key, text(row.data));
        queueMicrotask(() => tx.oncomplete());
      }})};
      return tx;
    }}};
    queueMicrotask(() => request.onsuccess());
    return request;
  }};
}

function fakeOpfs(files, unreadable) {
  const dir = {
    async getFileHandle(name) {
      return {async createWritable() {
        return {async write(data) { files.set(decodeURIComponent(name), text(data)); }, async close() {}};
      }};
    },
    async removeEntry(name) { files.delete(name); },
    async *entries() {
      for (const [name, body] of files) {
        yield [encodeURIComponent(name), {kind:'file', async getFile() {
          if (name === unreadable) throw new DOMException('file unreadable', 'NotReadableError');
          return {lastModified:1, async arrayBuffer() { return bytes(body).buffer; }};
        }}];
      }
    },
  };
  setStorage({async getDirectory() {return {async getDirectoryHandle() {return dir;}};}});
}

test('a rejected IndexedDB startup read cannot expose a persistent store to explicit writes', async () => {
  setStorage({});
  const rows = new Map([[key,'saved before startup']]);
  fakeIdb(rows, () => {throw new DOMException('startup read failed', 'NotReadableError');});
  const host = await fresh();
  await assert.rejects(open(host, 'indexeddb'), {name:'NotReadableError'});
  await host.storePut(key, bytes('explicit flush after that failure'), 2);
  assert.equal(rows.get(key), 'saved before startup', 'the unseen saved file was overwritten');
  assert.equal((await host.storeEstimate()).backend, 'memory');
  assert.equal(host.storeActivate(), false, 'a failed read leaves no candidate to activate');
});

test('a partial OPFS startup read leaves all pre-existing files untouched', async () => {
  const files = new Map([['config/prefs.json','first entry reads'],[key,'second entry unreadable']]);
  fakeOpfs(files, key);
  const host = await fresh();
  await assert.rejects(open(host, 'opfs'), {name:'NotReadableError'});
  await host.storePut('config/prefs.json', bytes('settings from the incomplete mirror'), 2);
  assert.equal(files.get('config/prefs.json'), 'first entry reads', 'write reached a partially read store');
  assert.equal(files.get(key), 'second entry unreadable');
  assert.equal((await host.storeEstimate()).backend, 'memory');
  assert.equal(host.storeActivate(), false);
});

test('a complete read is necessary but not sufficient: writes wait for explicit activation', async () => {
  setStorage({});
  const rows = new Map([[key,'old copy']]);
  const reading = later(), release = later();
  fakeIdb(rows, () => {reading.done(); return release.wait;});
  const host = await fresh();
  const opening = open(host, 'indexeddb');
  await reading.wait;
  try {
    await host.storePut(key, bytes('too early'), 2);
  } finally {
    release.done();
  }
  const data = await opening;
  assert.equal(rows.get(key), 'old copy', 'writes must be volatile while loading');
  assert.equal(data.name, 'indexeddb');
  assert.equal(text(data.entries[0].data), 'old copy');
  await host.storePut(key, bytes('before the mirror and write hook are installed'), 3);
  assert.equal(rows.get(key), 'old copy', 'writes must still be volatile after reading, before activation');
  assert.equal(host.storeActivate(), true);
  await host.storePut(key, bytes('ready'), 4);
  assert.equal(rows.get(key), 'ready');
});
