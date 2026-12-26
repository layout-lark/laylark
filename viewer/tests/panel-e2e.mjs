// Run from repo root after building the wasm profile and desktop binary.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { sample } from '../ui/shells/wasm.js';

const { chromium } = createRequire(import.meta.url)('playwright-core');
const exe = process.env.LAYLARK_VIEWER ?? 'viewer/desktop/target/debug/laylark-viewer' +
  (process.platform === 'win32' ? '.exe' : '');
const dir = mkdtempSync(join(tmpdir(), 'laylark-panel-'));
const browser = await chromium.launch({ channel: 'chrome', args: ['--enable-unsafe-swiftshader'] });
const context = await browser.newContext();
const children = new Set();
let session = [];
function launch(op, ...args) {
  const child = spawn(exe, ['--panel-' + op, ...session, ...args], { stdio: ['ignore', 'pipe', 'inherit'] });
  children.add(child);
  const lines = createInterface({ input: child.stdout });
  const output = [];
  lines.on('line', line => output.push(line));
  const done = once(child, 'close').then(([code]) => {
    children.delete(child);
    const result = JSON.parse(output.at(-1));
    assert.equal(code, result.ok ? 0 : 1);
    return result;
  });
  return { lines, done };
}
async function check(child) {
  const result = await child.done;
  assert.equal(result.ok, true, JSON.stringify(result).slice(0, 600));
  return result;
}
const exec = async (...args) => (await check(launch('exec', ...args))).result;
const push = (...args) => launch('push', '--no-browser', ...args);
const ready = page => page.waitForFunction(() => window.laylarkViewer?.state().design.loaded &&
  !laylarkViewer.state().busy && !laylarkViewer.state().render.approximate);
try {
  const file = join(dir, 'chosen.lyk');
  writeFileSync(file, sample.replace('@entry(tech=Tech, dbu=nm, grid=nm)\ndef main():',
    '@cell(name="Parent", tech=Tech)\ndef parent():') + '\n@entry(tech=Tech, dbu=nm, grid=nm)\ndef main():\n    place(parent())\n');
  writeFileSync(join(dir, 'main.lyk'), 'invalid');
  writeFileSync(join(dir, 'chip.styles.json'), readFileSync('viewer/ui/styles/default.styles.json'));
  const first = push(file, '--entry', 'main');
  const [url] = await once(first.lines, 'line');
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/\?shell=panel.*#k=/);
  const { port, hash } = new URL(url);
  session = ['--port', port, '--key', hash.slice(3)];
  const page = await context.newPage();
  page.on('pageerror', e => console.error(e));
  page.on('console', m => { if (m.type() === 'error' && !m.text().includes('ERR_CONNECTION_REFUSED')) console.error(m.text()); });
  assert.equal((await fetch(new URL('/assets/shells/desktop.js', url))).status, 404);
  assert.equal((await fetch(new URL('/panel/job', url))).status, 403);
  page.on('requestfailed', r => {
    if (!r.url().endsWith('/panel/job')) console.error(r.url(), r.failure().errorText);
  });
  const swResponse = await fetch(new URL('/panel-sw.js', url));
  assert.equal(swResponse.headers.get('service-worker-allowed'), '/');
  assert.equal(swResponse.headers.get('cache-control'), 'no-cache');
  assert.equal((await fetch(new URL('/panel/job', url), { method: 'OPTIONS' })).status, 403);
  await page.goto(url);
  await check(first);
  const probe = createServer().listen(+port, '127.0.0.1');
  await once(probe, 'listening');
  await new Promise(resolve => probe.close(resolve));
  console.log('Push committed and listener released');
  const cdp = await context.newCDPSession(page);
  await cdp.send('Network.enable');
  await cdp.send('Network.clearBrowserCache');
  const next = page.waitForEvent('load');
  await cdp.send('Page.reload');
  await next;
  await ready(page);
  assert.equal(await page.evaluate(() => location.hash), hash);
  assert.equal(await page.evaluate(() => document.querySelector('#styleChoice').value), 'chip.styles.json');
  const state = await exec('state');
  assert.equal(state.shell, 'panel');
  assert.equal(state.design.entryFile, 'chosen.lyk');
  assert.ok(state.minimal && state.design.readonly && state.layers.entries.length);
  assert.ok((await exec('commands')).some(c => c.id === 'export-png'));
  console.log('Offline reload restored Wasm scene, styles and commands');
  const duplicate = await context.newPage();
  await duplicate.goto(url);
  await ready(duplicate);
  await exec('set-view', '--json', 'factor=1.25');
  await exec('set-layer', '--json', 'entryIndex=0', '--json', 'visible=false');
  assert.equal((await exec('state')).layers.entries[0].visible, false);
  await exec('set-layer', '--json', 'entryIndex=0', '--json', 'visible=true');
  await exec('go-cell', '--arg', 'name=Contact');
  assert.equal((await exec('state')).hierarchy.path.at(-1), 'Contact');
  const shot = join(dir, 'shot.png');
  const exported = await check(launch('exec', '--out', shot, 'export-png'));
  const png = readFileSync(shot);
  assert.equal(exported.bytes, png.length);
  const colors = await page.evaluate(async data => {
    const img = new Image();
    img.src = 'data:image/png;base64,' + data;
    await img.decode();
    const canvas = document.createElement('canvas');
    canvas.width = img.width; canvas.height = img.height;
    const ctx = canvas.getContext('2d');
    ctx.drawImage(img, 0, 0);
    const pixels = new Uint32Array(ctx.getImageData(0, 0, img.width, img.height).data.buffer);
    const background = pixels[0];
    let foreground = 0;
    for (const p of pixels) if (p !== background) foreground++;
    return { distinct: new Set(pixels).size, coverage: foreground / pixels.length };
  }, png.toString('base64'));
  assert.ok(colors.distinct > 1 && colors.coverage > 0.01 && colors.coverage < 0.98, JSON.stringify(colors));
  console.log('Duplicate-tab command sequence, PNG bytes and colors', png.length, colors);
  await duplicate.close();
  await page.reload();
  await ready(page);
  const before = (await exec('state')).hierarchy.path;
  assert.equal(before.at(-1), 'Contact');
  // Hold an offline poll open until the interactive change has finished.
  const poll = Promise.withResolvers();
  await page.route('**/panel/job', poll.resolve, { times: 1 });
  const route = await poll.promise;
  const path = await page.evaluate(async () => {
    const { snapshotStorageKey } = await import('/assets/render/panel-protocol.js');
    const channel = new BroadcastChannel(await snapshotStorageKey(location.hash.slice(3)));
    channel.onmessage = ({ data }) => {
      if (data === 'snapshot') {
        window.ascentSaved = true;
        channel.close();
      }
    };
    const reply = await laylarkViewer.run('ascend');
    if (!reply.ok) throw Error(reply.message);
    return laylarkViewer.state().hierarchy.path;
  });
  assert.deepEqual(path, before.slice(0, -1));
  await route.abort('connectionrefused');
  await page.waitForFunction(() => window.ascentSaved);
  await page.reload();
  await ready(page);
  assert.deepEqual((await exec('state')).hierarchy.path, path);
  console.log('Interactive ascent during an offline poll survived reload');
  assert.ok(await page.evaluate(async () => {
    const { createSnapshotStore } = await import('/assets/render/panel-protocol.js');
    const store = await createSnapshotStore('revision-check');
    const first = await store.write({ revision: 0, bytes: new Uint8Array([255]) });
    try {
      await store.write({ revision: 0 });
      return false;
    } catch (e) {
      const saved = await store.read();
      return first.revision === saved.revision && saved.bytes[0] === 255 && /conflict/.test(e.message);
    } finally { store.close(); }
  }));
  assert.deepEqual(await check(launch('pull')), { ok: true, op: 'pull', pendingCount: 0, summary: null, files: [] });
  const empty = join(dir, 'empty');
  await check(launch('pull', '--out', empty));
  assert.ok(!existsSync(empty));
  assert.equal((await push('unsupported.gds').done).code, 'unsupported');
  const netlistEntry = join(dir, 'netlist.lyk');
  writeFileSync(join(dir, 'ota.spi'), readFileSync('site/src/cases/app/ota.spi'));
  writeFileSync(netlistEntry, sample
    .replace('@entry(', '@entry(netlists={"sch": {"path": "ota.spi", "format": "spice"}}, ')
    .replace('def main():', 'def ota():\n    sch = netlist("sch").subckts["ota"]'));
  await check(push(netlistEntry));
  await ready(page);
  const ota = await page.evaluate(() => laylarkViewer.state());
  assert.equal(ota.design.entryName, 'ota');
  assert.ok(ota.layers.visibleCount > 0);
  console.log('Rendered a loose workspace with implicit ota.spi');
  const cfg = { schema: 'laylark.eval_config', schema_version: '0.2', roots: { app: { path: 'src' } },
    entry_root: 'app', entry_file: 'main.lyk', entry_name: 'main' };
  const src = join(dir, 'src');
  mkdirSync(src);
  writeFileSync(join(src, 'main.lyk'), sample);
  const envelope = join(dir, 'envelope.json');
  writeFileSync(envelope, JSON.stringify({ schema: 'laylark.workspace_envelope', schema_version: '0.1',
    eval_config: JSON.stringify(cfg), directories: { src: { path: src, allow: {
      'main.lyk': { size: Buffer.byteLength(sample), sha256: createHash('sha256').update(sample).digest('hex') }
    } } } }));
  assert.match((await push('--entry', 'alt', envelope).done).error, /cannot override --entry/);
  await check(push('--allow', src, envelope));
  mkdirSync(join(dir, 'lib'));
  writeFileSync(join(dir, 'lib', 'auxiliary.lyk'), sample);
  cfg.roots.lib = { path: 'lib' };
  writeFileSync(join(dir, 'eval-config.json'), JSON.stringify(cfg));
  await check(push(dir));
  assert.equal((await exec('state')).design.evalConfig, 'eval-config.json');
  // A successful evaluation is insufficient if offline storage cannot commit.
  await page.evaluate(() => {
    const original = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (...args) {
      if (this.name !== 'snapshots') return original.apply(this, args);
      IDBObjectStore.prototype.put = original;
      throw new DOMException('Snapshot quota exceeded', 'QuotaExceededError');
    };
  });
  const failed = await push(file, '--cell', 'Contact').done;
  assert.equal(failed.ok, false);
  assert.match(failed.error, /quota exceeded/);
  assert.equal((await exec('state')).design.evalConfig, 'eval-config.json');
  for (const [lang, label] of [['zh', '立即检查'], ['en', 'Check now']]) {
    await exec('set-setting', '--arg', 'name=language', '--arg', 'value=' + lang);
    assert.equal(await page.locator('#panel-status button').textContent(), label);
  }
  await exec('set-style', '--arg', 'name=stipple');
  await exec('set-layer', '--json', 'entryIndex=0', '--json', 'visible=false');
  await exec('set-depth', '--json', 'depth=1');
  async function checkVisualState() {
    const state = await page.evaluate(() => laylarkViewer.state());
    assert.equal(state.design.evalConfig, 'eval-config.json');
    assert.equal(state.layers.entries[0].visible, false);
    assert.equal(state.hierarchy.maxDepth, 1);
    assert.equal(await page.locator('#styleChoice').inputValue(), '__auto:stipple');
  }
  assert.equal((await push(join(dir, 'main.lyk')).done).ok, false);
  await checkVisualState();
  const badRuntime = join(dir, 'empty.wasm');
  writeFileSync(badRuntime, new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
  assert.match((await push(file, '--wasm', badRuntime).done).error, /Incompatible panel Wasm runtime/);
  await checkVisualState();
  await cdp.send('Network.clearBrowserCache');
  await page.reload();
  await page.waitForRequest('**/panel/job');
  await ready(page);
  await checkVisualState();
  await exec('set-layer', '--json', 'entryIndex=1', '--json', 'solo=true');
  await page.reload();
  await ready(page);
  assert.equal((await exec('state')).layers.entries[1].solo, true);
  console.log('Invalid source and Wasm rollback preserved visual state through offline reload');
  await page.evaluate(async () => {
    const { createSnapshotStore, snapshotStorageKey } = await import('/assets/render/panel-protocol.js');
    const store = await createSnapshotStore(await snapshotStorageKey(location.hash.slice(3)));
    const saved = await store.read();
    saved.files['src/main.lyk'] = 'invalid';
    await store.write(saved);
    store.close();
  });
  await page.reload();
  await page.waitForRequest('**/panel/job');
  assert.equal(await page.evaluate(() => laylarkViewer.state().design.loaded), false);
  await check(push(file));
  await ready(page);
  assert.equal((await exec('state')).design.entryFile, 'chosen.lyk');
  console.log('A fresh push recovered after failed startup restore');
} finally {
  for (const child of children) child.kill();
  await browser.close();
  rmSync(dir, { recursive: true, force: true });
}
