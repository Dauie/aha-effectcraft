// Run with node --test apps/effectcraft-web/tests/intake-host.mjs. No server or browser required.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

const here = (path) => new URL(path, import.meta.url);
const source = (path) => readFileSync(path, 'utf8');
const host = await import('data:text/javascript;base64,' + Buffer.from(source(process.env.PARALLAX_TEST_HOST || here('../js/host.js'))).toString('base64'));

function replace(t, key, value) {
  const old = Object.getOwnPropertyDescriptor(globalThis, key);
  Object.defineProperty(globalThis, key, {configurable: true, value});
  t.after(() => old ? Object.defineProperty(globalThis, key, old) : delete globalThis[key]);
}

function node() {
  return {children: [], setAttribute() {}, append(...items) { this.children.push(...items); }};
}

test('a memory-only tab can view a picked folder without writing or deleting a remembered handle', async (t) => {
  const handle = {name: 'Same folder name', async *entries() {}};
  replace(t, 'self', {showDirectoryPicker: async () => handle});
  let dbOpens = 0;
  replace(t, 'indexedDB', {open() { dbOpens++; throw new Error('unexpected database open'); }});
  assert.deepEqual(await host.browsePickFolder(false), {name: handle.name, entries: []});
  await host.browseForget(handle.name, false);
  assert.equal(dbOpens, 0, 'memory-only browsing must not touch the remembered folders database');
});

test('graphics-loss reload waits for a fresh snapshot, not just already queued writes', async (t) => {
  const body = node();
  let reloads = 0, snapshots = 0, oldFlushes = 0, finish;
  replace(t, 'document', {body, getElementById: () => null, createElement: node});
  replace(t, 'self', {effectcraft: {
    prepareReload() { snapshots++; return new Promise(resolve => { finish = resolve; }); },
    async flush() { oldFlushes++; },
  }});
  replace(t, 'location', {reload() { reloads++; }});
  host.showDeviceLost('fixture: graphics device lost', true);
  const reload = body.children[0].children.at(-1).children[1];
  const pending = reload.onclick();
  try {
    assert.deepEqual([snapshots, oldFlushes, reloads], [1, 0, 0]);
  } finally {
    finish?.();
    await pending;
  }
  assert.equal(reloads, 1);
});

test('the Store startup panel gets a failed phase even if importing the editor module fails', async (t) => {
  const root = mkdtempSync(join(tmpdir(), 'parallax-startup-test-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  writeFileSync(join(root, 'package.json'), '{"type":"module"}');
  writeFileSync(join(root, 'start.js'), source(process.env.PARALLAX_TEST_START || here('../web/start.js')));
  writeFileSync(join(root, 'effectcraft_web.js'), 'throw new Error("fixture: module would not load");');
  const status = {}, phases = [];
  replace(t, 'window', {});
  replace(t, 'document', {getElementById(id) {
    if (id === 'aha-startup') return {setAttribute: (name, value) => phases.push([name, value])};
    if (id === 'status') return status;
    return null;
  }});
  await assert.rejects(import(pathToFileURL(join(root, 'start.js'))), /fixture: module would not load/);
  assert.deepEqual(phases, [['data-editor-phase', 'failed']]);
  assert.match(status.textContent, /Aha Parallax failed to start/);
});

test('the standalone page requests a versioned editor stylesheet', () => {
  const html = source(process.env.PARALLAX_TEST_INDEX || here('../web/index.html'));
  const href = /<link rel="stylesheet" href="([^"]+)"/.exec(html)?.[1];
  assert.ok(href, 'editor stylesheet link');
  const url = new URL(href, 'https://local.invalid/index.html');
  assert.equal(url.pathname, '/editor.css');
  assert.match(url.searchParams.get('v') || '', /^\d+$/, 'an earlier unversioned copy cannot satisfy the request');
});
