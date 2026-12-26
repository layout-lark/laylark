// End-to-end WebView2 CDP test suite for the real compiled Laylark Viewer desktop app.
// Mirrors RNL apps\desktop\tests\smoke.mjs + webview2.mjs with zero npm
// dependencies (requires Node 22+ WebSocket and Windows WebView2 Runtime).
//
// Usage:
//   node viewer/desktop/tests/webview2.mjs [--no-build | --exe PATH] [--shots DIR]

import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../..');
const MANIFEST = path.join(ROOT, 'viewer', 'desktop', 'Cargo.toml');
const SITE_CONFIG = path.join(ROOT, 'site', 'src', 'cases', 'eval-config.json');
const CONTRACTS_FIXTURE = path.join(ROOT, 'viewer', 'tests', 'fixtures', 'contracts.lyk');
const TIMEOUT = 60_000;

const CLIENT = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
const REG_KEYS = [
  `HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\${CLIENT}`,
  `HKLM\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\${CLIENT}`,
  `HKCU\\Software\\Microsoft\\EdgeUpdate\\Clients\\${CLIENT}`
];

export function runtimeVersion() {
  for (const key of REG_KEYS) {
    const r = spawnSync('reg', ['query', key, '/v', 'pv'], { encoding: 'utf8' });
    const m = r.status === 0 ? /\bpv\s+REG_SZ\s+(\S+)/.exec(r.stdout) : null;
    if (m && m[1] !== '0.0.0.0') return m[1];
  }
  return null;
}

function option(name) {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer().once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

async function until(what, check, timeout = TIMEOUT) {
  const t0 = Date.now();
  let last = null;
  for (;;) {
    try {
      const v = await check();
      if (v) return v;
    } catch (e) {
      if (e.final) throw new Error(`Gave up waiting for ${what}: ${e.message}`);
      last = e;
    }
    if (Date.now() - t0 > timeout) {
      throw new Error(`Timed out waiting for ${what}${last ? `: ${last.message}` : ''}.`);
    }
    await new Promise((r) => setTimeout(r, 80));
  }
}

function resolveExe() {
  const explicit = option('--exe');
  if (explicit) return path.resolve(explicit);
  if (!process.argv.includes('--no-build')) {
    console.log('Building laylark-viewer...');
    execFileSync(
      'cargo',
      ['--config', 'build.rustc-wrapper=""', 'build', '--manifest-path', MANIFEST],
      { cwd: ROOT, stdio: 'inherit' }
    );
  }
  const meta = JSON.parse(
    execFileSync(
      'cargo',
      ['metadata', '--manifest-path', MANIFEST, '--format-version', '1', '--no-deps'],
      { cwd: ROOT, encoding: 'utf8', maxBuffer: 1 << 26 }
    )
  );
  return path.join(meta.target_directory, 'debug', 'laylark-viewer.exe');
}

function isAllowedDesktopUrl(url) {
  if (!url) return true;
  if (url.startsWith('data:') || url.startsWith('blob:') || url.startsWith('about:')) return true;
  try {
    const u = new URL(url);
    return (
      u.protocol === 'ipc:' ||
      u.protocol === 'tauri:' ||
      u.hostname === 'tauri.localhost' ||
      u.hostname === 'ipc.localhost'
    );
  } catch {
    return false;
  }
}

function powershell(script) {
  const encoded = Buffer.from(`$ProgressPreference = "SilentlyContinue"\n${script}`, 'utf16le').toString('base64');
  return execFileSync('powershell', ['-NoProfile', '-NonInteractive', '-EncodedCommand', encoded], {
    encoding: 'utf8'
  }).trim();
}

function windowTitle(pid) {
  return powershell(`(Get-Process -Id ${pid} -ErrorAction SilentlyContinue).MainWindowTitle`);
}

async function connectCdp(port) {
  const target = await until('WebView2 DevTools page target', async () => {
    const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    return targets.find((t) => t.type === 'page' && t.url && !t.url.startsWith('devtools://'));
  });
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve);
    ws.addEventListener('error', () => reject(new Error('DevTools WebSocket failed')));
  });
  let id = 0;
  const pending = new Map();
  const errors = [];
  const egress = [];
  let gone = null;
  const lose = (why) => {
    if (gone) return;
    gone = Object.assign(new Error(why), { final: true });
    for (const { reject } of pending.values()) reject(gone);
    pending.clear();
  };
  ws.addEventListener('close', () => lose('DevTools connection closed'));
  ws.addEventListener('error', () => lose('DevTools connection error'));
  ws.addEventListener('message', (msg) => {
    const d = JSON.parse(msg.data);
    if (d.id && pending.has(d.id)) {
      const { resolve, reject, method } = pending.get(d.id);
      pending.delete(d.id);
      if (d.error) reject(new Error(`${method}: ${d.error.message}`));
      else resolve(d.result);
    } else if (d.method === 'Runtime.exceptionThrown') {
      const x = d.params.exceptionDetails;
      errors.push('pageerror: ' + (x.exception ? x.exception.description : x.text));
    } else if (d.method === 'Runtime.consoleAPICalled' && d.params.type === 'error') {
      errors.push('console.error: ' + d.params.args.map((a) => a.value ?? a.description).join(' '));
    } else if (d.method === 'Log.entryAdded' && d.params.entry?.level === 'error') {
      errors.push('log.error: ' + (d.params.entry.text ?? ''));
    } else if (d.method === 'Network.requestWillBeSent') {
      const url = d.params.request?.url ?? '';
      if (!isAllowedDesktopUrl(url)) egress.push(url);
    } else if (d.method === 'Network.loadingFailed') {
      const errText = d.params.errorText ?? '';
      if (!errText.includes('ERR_ABORTED')) errors.push('network.failed: ' + errText);
    }
  });
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      if (gone) return reject(gone);
      const n = ++id;
      const timer = setTimeout(() => {
        pending.delete(n);
        reject(new Error(`${method} timed out`));
      }, TIMEOUT);
      pending.set(n, {
        method,
        resolve: (v) => {
          clearTimeout(timer);
          resolve(v);
        },
        reject: (e) => {
          clearTimeout(timer);
          reject(e);
        }
      });
      ws.send(JSON.stringify({ id: n, method, params }));
    });
  const evaluate = async (expression) => {
    const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) {
      throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    }
    return r.result.value;
  };
  await send('Runtime.enable');
  await send('Log.enable');
  await send('Network.enable');
  await send('Page.enable');
  return { ws, send, evaluate, errors, egress };
}

async function click(page, x, y) {
  await page.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, button: 'none', buttons: 0 });
  await page.send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 });
  await page.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 0, clickCount: 1 });
}

async function captureShot(page, outPath, { keepMetrics = false } = {}) {
  if (!outPath) return;
  if (!keepMetrics) {
    await page.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false
    });
    await new Promise((r) => setTimeout(r, 450));
  }
  const { data } = await page.send('Page.captureScreenshot', { format: 'png' });
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, Buffer.from(data, 'base64'));
  if (!keepMetrics) {
    await page.send('Emulation.clearDeviceMetricsOverride');
    await new Promise((r) => setTimeout(r, 300));
  }
  console.log(`  saved screenshot: ${outPath}`);
}

async function rmWithRetry(dir, { attempts = 25, delayMs = 200 } = {}) {
  for (let i = 0; i < attempts; i++) {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
      return;
    } catch (err) {
      const retryable =
        err && (err.code === 'EPERM' || err.code === 'EBUSY' || err.code === 'ENOTEMPTY' || err.code === 'EACCES');
      if (!retryable || i === attempts - 1) throw err;
      await new Promise((r) => setTimeout(r, delayMs));
    }
  }
}

async function launchApp(exe, args, envExtra = {}, preConfig = null) {
  const port = await freePort();
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-profile-'));
  const configDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-cfg-'));
  const ownCacheDir = envExtra.LAYLARK_VIEWER_TEST_CACHE_DIR
    ? null
    : fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-cache-'));
  if (typeof preConfig === 'function') preConfig(configDir);
  const env = {
    ...process.env,
    WEBVIEW2_USER_DATA_FOLDER: profile,
    LAYLARK_VIEWER_TEST_CONFIG_DIR: configDir,
    ...(ownCacheDir ? { LAYLARK_VIEWER_TEST_CACHE_DIR: ownCacheDir } : {}),
    ...envExtra
  };
  const child = spawn(exe, [`--remote-debugging-port=${port}`, ...args], {
    cwd: ROOT,
    env,
    stdio: ['ignore', 'pipe', 'pipe']
  });
  let stderr = '';
  child.stderr.on('data', (d) => (stderr += d.toString()));
  let exitedMsg = null;
  const earlyExit = new Promise((_, reject) => {
    child.once('exit', (code, signal) => {
      exitedMsg = `App exited prematurely (code=${code}, signal=${signal})${stderr ? `: ${stderr.trim()}` : ''}`;
      reject(new Error(exitedMsg));
    });
    child.once('error', (err) => {
      exitedMsg = `App failed to start: ${err.message}`;
      reject(new Error(exitedMsg));
    });
  });
  earlyExit.catch(() => {});
  const page = await Promise.race([connectCdp(port), earlyExit]);
  const cleanup = async () => {
    try {
      page.ws.close();
    } catch {}
    if (child.exitCode === null) {
      try {
        execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
      } catch {
        try {
          child.kill();
        } catch {}
      }
      await new Promise((r) => child.once('exit', r));
    }
    await rmWithRetry(profile);
    await rmWithRetry(configDir);
    if (ownCacheDir) await rmWithRetry(ownCacheDir);
  };
  return { child, page, profile, configDir, stderr: () => stderr, cleanup };
}

async function testEmptyLaunch(exe, shotsDir) {
  console.log('Test 1: Empty launch (Welcome state + malformed recentFiles + failed open + zero egress)...');
  const tmpBad = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-bad-'));
  const badJson = path.join(tmpBad, 'broken.json');
  const badLyk = path.join(tmpBad, 'broken.lyk');
  fs.writeFileSync(badJson, '{not valid json', 'utf8');
  fs.writeFileSync(badLyk, 'from __future__ import laylark_0_2\ndef broken(:\n', 'utf8');

  const app = await launchApp(exe, [], {}, (cfgDir) => {
    fs.writeFileSync(
      path.join(cfgDir, 'settings.json'),
      JSON.stringify({ recentFiles: [null, 123, '', 'C:\\ok.lyk'] }),
      'utf8'
    );
  });
  try {
    await until('Welcome screen ready', () =>
      app.page.evaluate(`(() => {
        const w = document.getElementById('desktopWelcome');
        const b = document.getElementById('backend')?.textContent || '';
        const openBtn = document.getElementById('welcomeOpenFile');
        return !!(w && !w.hidden && openBtn && b.startsWith('Desktop'));
      })()`)
    );
    const info = await app.page.evaluate(`(() => {
      const header = document.querySelector('header');
      const main = document.querySelector('main');
      const headerStyle = header ? getComputedStyle(header) : null;
      const checkCtx = (sel) => {
        const target = document.querySelector(sel);
        if (!target) return null;
        const ev = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
        target.dispatchEvent(ev);
        return ev.defaultPrevented;
      };
      return {
        backend: document.getElementById('backend').textContent,
        state: document.getElementById('state').textContent,
        title: document.title,
        hasOpenFile: !!document.getElementById('welcomeOpenFile'),
        hasOpenFolder: !!document.getElementById('welcomeOpenFolder'),
        hasDesktopBar: !!document.getElementById('desktopBar'),
        hasDesktopExport: !!document.getElementById('desktopExportGds'),
        headerDisplay: headerStyle?.display || '',
        headerHeight: header ? Math.round(header.getBoundingClientRect().height) : -1,
        mainTop: main ? Math.round(main.getBoundingClientRect().top) : -1,
        ctxWelcome: checkCtx('#desktopWelcome'),
        ctxFooter: checkCtx('footer'),
        recentRows: [...document.querySelectorAll('.desktop-recent-row')].map((r) => r.title)
      };
    })()`);
    assert.match(info.backend, /^Desktop · (WebGL2|Canvas 2D)$/);
    assert.equal(info.hasOpenFile, true);
    assert.equal(info.hasOpenFolder, true);
    assert.equal(info.hasDesktopBar, false, 'Redundant #desktopBar must be removed');
    assert.equal(info.hasDesktopExport, false, 'Redundant #desktopExportGds button must be removed');
    assert.equal(info.headerDisplay, 'none', '<header> must be hidden in desktop mode');
    assert.equal(info.headerHeight, 0, '<header> height must be 0 in desktop mode');
    assert.equal(info.mainTop, 0, '<main> must start at top=0 when desktop <header> is hidden');
    assert.equal(info.ctxWelcome, true, 'contextmenu must be suppressed on Welcome screen');
    assert.equal(info.ctxFooter, true, 'contextmenu must be suppressed on footer');
    assert.equal(info.title, 'Laylark Viewer');
    assert.deepEqual(info.recentRows, ['C:\\ok.lyk']);
    await until('native window title is Laylark Viewer', () => windowTitle(app.child.pid) === 'Laylark Viewer', 10_000);
    if (shotsDir) await captureShot(app.page, path.join(shotsDir, '01-welcome.png'));

    // Opening malformed JSON & invalid .lyk from empty Welcome keeps Welcome visible, title default, and native target null!
    for (const [label, badPath] of [
      ['invalid JSON', badJson],
      ['invalid .lyk', badLyk]
    ]) {
      await app.page.evaluate(`window.__TAURI__.event.emit('desktop-drop', [${JSON.stringify(badPath)}])`);
      await until(`error modal shown from Welcome for ${label}`, () =>
        app.page.evaluate(`!!document.getElementById('modal')?.open`)
      );
      await app.page.evaluate(`document.getElementById('modal').close()`);
      const afterBad = await app.page.evaluate(`(async () => ({
        nativeTarget: await window.__TAURI_INTERNALS__.invoke('current_target'),
        welcomeVisible: document.getElementById('desktopWelcome')?.hidden === false,
        title: document.title
      }))()`);
      assert.equal(afterBad.nativeTarget, null);
      assert.equal(afterBad.welcomeVisible, true);
      assert.equal(afterBad.title, 'Laylark Viewer');
      assert.equal(windowTitle(app.child.pid), 'Laylark Viewer');
    }

    assert.deepEqual(app.page.egress, [], `Unexpected external network requests: ${app.page.egress.join(', ')}`);
    assert.deepEqual(app.page.errors, [], `Unexpected WebView2 errors: ${app.page.errors.join(' | ')}`);
    console.log('  PASS: Empty Welcome state + malformed recentFiles verified (0 errors, 0 egress)');
  } finally {
    await app.cleanup();
    await rmWithRetry(tmpBad);
  }
}

async function testSiteEvalConfig(exe, shotsDir) {
  console.log('Test 2: CLI launch with site/src/cases/eval-config.json (sky_ota2 -> sky -> gf)...');
  const app = await launchApp(exe, [SITE_CONFIG]);
  try {
    await until('sky_ota2 rendered with Vectors', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const e = document.getElementById('entryLibSelect')?.value || '';
        const w = document.getElementById('desktopWelcome');
        const checkBtn = document.getElementById('check');
        return e === 'sky_ota2' && s.includes('Vectors') && w?.hidden === true && checkBtn && !checkBtn.disabled;
      })()`)
    );
    const chromeState = await app.page.evaluate(`(() => {
      const header = document.querySelector('header');
      const main = document.querySelector('main');
      return {
        backend: document.getElementById('backend').textContent,
        headerDisplay: header ? getComputedStyle(header).display : '',
        headerHeight: header ? Math.round(header.getBoundingClientRect().height) : -1,
        mainTop: main ? Math.round(main.getBoundingClientRect().top) : -1,
        hasDesktopBar: !!document.getElementById('desktopBar')
      };
    })()`);
    assert.match(chromeState.backend, /Desktop · WebGL2/, `Expected WebGL2 in WebView2, got ${chromeState.backend}`);
    assert.equal(chromeState.headerDisplay, 'none');
    assert.equal(chromeState.headerHeight, 0);
    assert.equal(chromeState.mainTop, 0);
    assert.equal(chromeState.hasDesktopBar, false);
    await until(
      'native window title includes sky_ota2',
      () => {
        const title = windowTitle(app.child.pid);
        if (title.includes('sky_ota2') && title.includes('Laylark Viewer')) return true;
        throw new Error(`got "${title}"`);
      },
      15_000
    );

    // Verify global contextmenu suppression across desktop chrome/canvas, while preserving CodeMirror text contextmenu!
    const ctxCheck = await app.page.evaluate(`(() => {
      const dispatchCtx = (sel) => {
        const el = document.querySelector(sel);
        if (!el) return null;
        const ev = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
        el.dispatchEvent(ev);
        return ev.defaultPrevented;
      };
      document.getElementById('tab1').click();
      const p1 = dispatchCtx('#p1');
      document.getElementById('tab2').click();
      const cmContent = dispatchCtx('#editor .cm-content');
      document.getElementById('tab4').click();
      const p4 = dispatchCtx('#p4');
      return {
        bar: dispatchCtx('#bar'),
        p1,
        p4,
        footer: dispatchCtx('footer'),
        stage: dispatchCtx('#stage'),
        cmContent
      };
    })()`);
    assert.deepEqual(
      ctxCheck,
      { bar: true, p1: true, p4: true, footer: true, stage: true, cmContent: false },
      `Unexpected contextmenu suppression state: ${JSON.stringify(ctxCheck)}`
    );
    console.log('  PASS: Desktop header hidden and global non-editable contextmenu suppression verified');

    // Verify Track A + Track B + Track C integrated live inside real compiled desktop WebView2:
    // 1) Tech layer names (Sky130 m1/nwell/poly) & Classic Stipple preset & per-layer shortcut badge (<kbd>M</kbd>)
    const skyLayerCheck = await app.page.evaluate(`(() => {
      const rows = [...document.querySelectorAll('#layers .layer:not([hidden])')].map((r) => ({
        ld: r.dataset.ld,
        name: r.querySelector('label > span')?.textContent?.trim(),
        small: r.querySelector('label > small')?.textContent?.trim()
      }));
      return {
        count: rows.length,
        m1: rows.find((r) => r.ld === '68/20'),
        nwell: rows.find((r) => r.ld === '64/20'),
        poly: rows.find((r) => r.ld === '66/20')
      };
    })()`);
    assert.ok(skyLayerCheck.count >= 6, `Expected >= 6 sky_ota2 layers, got ${skyLayerCheck.count}`);
    assert.equal(skyLayerCheck.m1?.name, 'm1', `Expected Sky130 tech layer name m1: ${JSON.stringify(skyLayerCheck.m1)}`);
    assert.equal(skyLayerCheck.nwell?.name, 'nwell');
    assert.equal(skyLayerCheck.poly?.name, 'poly');

    // Switch to Classic Stipple preset and bind shortcut 'M' on m1 via Layer Context Menu -> Style Editor!
    await app.page.evaluate(`(() => {
      const sel = document.getElementById('styleChoice');
      sel.value = '__auto:stipple';
      sel.dispatchEvent(new Event('change'));
    })()`);
    await new Promise((r) => setTimeout(r, 250));
    await app.page.evaluate(`(() => {
      const row = document.querySelector('#layers .layer[data-ld="68/20"]');
      const rect = row.getBoundingClientRect();
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: rect.left + 20, clientY: rect.top + 8 }));
    })()`);
    await until('layer context menu opened', () =>
      app.page.evaluate(`!document.getElementById('menu')?.hidden && !!document.querySelector('#menu [data-menu-id="layer-edit"]')`)
    );
    await app.page.evaluate(`document.querySelector('#menu [data-menu-id="layer-edit"]').click()`);
    await until('layer style editor modal opened', () =>
      app.page.evaluate(`!!document.getElementById('layerEditorModal')?.open`)
    );
    await app.page.evaluate(`(() => {
      const inp = document.getElementById('leShortcut');
      inp.focus();
      inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'm', code: 'KeyM', bubbles: true, cancelable: true }));
      document.getElementById('leApply').click();
    })()`);
    await until('m1 displays <kbd>M</kbd> shortcut badge', () =>
      app.page.evaluate(`document.querySelector('#layers .layer[data-ld="68/20"] .layer-key')?.textContent?.trim() === 'M'`)
    );

    // 2) Native View -> Hide/Show All Layers & View -> Dimming Effects… modal dispatch
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'layers-none')`);
    await until('layers-none hid all layers', () =>
      app.page.evaluate(`(() => {
        const boxes = [...document.querySelectorAll('#layers input[type="checkbox"]')];
        return boxes.length > 0 && boxes.every((b) => !b.checked);
      })()`)
    );
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'layers-all')`);
    await until('layers-all restored all layers', () =>
      app.page.evaluate(`(() => {
        const boxes = [...document.querySelectorAll('#layers input[type="checkbox"]')];
        return boxes.length > 0 && boxes.every((b) => b.checked);
      })()`)
    );
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'dim-settings')`);
    await until('dim-settings opened #dimModal', () =>
      app.page.evaluate(`!!document.getElementById('dimModal')?.open`)
    );
    await app.page.evaluate(`document.getElementById('dimClose')?.click()`);
    await until('#dimModal closed', () =>
      app.page.evaluate(`!document.getElementById('dimModal')?.open`)
    );

    // 3) Native Measure -> Ruler dispatch activates #rulerBar, place a real ruler on sky_ota2, capture combined screenshot, then clear via ruler-clear!
    await app.page.evaluate(`(() => {
      document.getElementById('tab4').click();
      document.getElementById('tab2').click();
      document.getElementById('fit').click();
    })()`);
    await new Promise((r) => setTimeout(r, 300));
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'ruler-toggle')`);
    await until('ruler-toggle activated #rulerBar', () =>
      app.page.evaluate(`(() => {
        const bar = document.getElementById('rulerBar');
        return !!(bar && !bar.hidden && document.getElementById('rulerToggle')?.getAttribute('aria-pressed') === 'true');
      })()`)
    );
    const rulerPts = await app.page.evaluate(`(() => {
      const r = document.getElementById('overlay').getBoundingClientRect();
      return {
        p0: { x: r.left + r.width * 0.30, y: r.top + r.height * 0.36 },
        p1: { x: r.left + r.width * 0.62, y: r.top + r.height * 0.36 }
      };
    })()`);
    await click(app.page, rulerPts.p0.x, rulerPts.p0.y);
    await new Promise((r) => setTimeout(r, 120));
    await app.page.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: rulerPts.p1.x, y: rulerPts.p1.y, button: 'none', buttons: 0 });
    await new Promise((r) => setTimeout(r, 100));
    await click(app.page, rulerPts.p1.x, rulerPts.p1.y);
    await app.page.evaluate(`document.querySelector('#layers .layer[data-ld="68/20"]')?.scrollIntoView({ block: 'center' })`);
    await new Promise((r) => setTimeout(r, 250));
    if (shotsDir) await captureShot(app.page, path.join(shotsDir, '03-combined-desktop-all8.png'));

    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'ruler-clear')`);
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'ruler-toggle')`);
    await until('ruler-toggle deactivated #rulerBar', () =>
      app.page.evaluate(`document.getElementById('rulerBar')?.hidden === true`)
    );
    // Reset custom layer override & restore translucent default so remaining Test 2 assertions start clean
    await app.page.evaluate(`(() => {
      const row = document.querySelector('#layers .layer[data-ld="68/20"]');
      const rect = row.getBoundingClientRect();
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: rect.left + 20, clientY: rect.top + 8 }));
    })()`);
    await until('layer context menu opened for reset', () =>
      app.page.evaluate(`!document.getElementById('menu')?.hidden && !!document.querySelector('#menu [data-menu-id="layer-reset-all"]')`)
    );
    await app.page.evaluate(`(() => {
      document.querySelector('#menu [data-menu-id="layer-reset-all"]').click();
      const sel = document.getElementById('styleChoice');
      sel.value = '';
      sel.dispatchEvent(new Event('change'));
    })()`);
    await until('m1 shortcut badge cleared after reset', () =>
      app.page.evaluate(`!document.querySelector('#layers .layer[data-ld="68/20"] .layer-key')`)
    );
    console.log('  PASS: Integrated Track A+B+C desktop UX (tech names, Classic Stipple, <kbd>M</kbd>, Dimming modal, Ruler + Clear) verified');

    // Run offline check on sky_ota2 and assert 25/25 pass!
    await app.page.evaluate(`(() => {
      document.getElementById('tab6').click();
      document.getElementById('levelPreset').value = 'full';
      document.getElementById('levelPreset').dispatchEvent(new Event('change'));
      document.getElementById('check').click();
    })()`);
    const findingsText = await until('sky_ota2 25/25 assertions', () =>
      app.page.evaluate(`(() => {
        const txt = document.getElementById('findings')?.innerText || '';
        return (txt.includes('25/25') && (txt.includes('satisfied 25') || txt.includes('通过 25'))) ? txt : null;
      })()`)
    );
    assert.ok(findingsText.includes('25/25'), findingsText);
    assert.match(findingsText, /(violation 0|违规 0)/);
    console.log('  PASS: sky_ota2 offline assertions 25/25 passed');

    // Switch back to Layers panel and capture clean OTA2 desktop screenshot.
    await app.page.evaluate(`(() => {
      document.getElementById('tab4').click();
      document.getElementById('tab2').click();
      document.getElementById('fit').click();
    })()`);
    await new Promise((r) => setTimeout(r, 350));
    if (shotsDir) await captureShot(app.page, path.join(shotsDir, '02-ota2-sky-desktop.png'));

    // Switch @entry -> sky via Library panel #entryLibSelect (desktop entry selector)
    await app.page.evaluate(`(() => {
      document.getElementById('tab1').click();
      const sel = document.getElementById('entryLibSelect');
      sel.value = 'sky';
      sel.dispatchEvent(new Event('change'));
    })()`);
    await until('sky rendered', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const e = document.getElementById('entryLibSelect')?.value || '';
        const checkBtn = document.getElementById('check');
        return e === 'sky' && s.includes('Vectors') && checkBtn && !checkBtn.disabled;
      })()`)
    );
    console.log('  PASS: switched @entry to sky via #entryLibSelect');

    // Verify Level-mode picking + stop_depth=1 on sky (probe a clean grid across the canvas)
    await app.page.evaluate(`(() => {
      const mode = document.getElementById('mode');
      if (mode.value !== 'level') mode.click();
      document.getElementById('depthToggle').click();
      document.querySelector('#depthMenu [data-depth="1"]').click();
      document.getElementById('fit').click();
    })()`);
    await new Promise((r) => setTimeout(r, 450));

    const probePoints = await app.page.evaluate(`(() => {
      const r = document.getElementById('overlay').getBoundingClientRect();
      const pts = [];
      for (const fy of [0.35, 0.65, 0.5, 0.25, 0.75]) {
        for (const fx of [0.25, 0.5, 0.75, 0.35, 0.65]) {
          pts.push({ x: r.left + r.width * fx, y: r.top + r.height * fy });
        }
      }
      return pts;
    })()`);
    let hitInfo = null;
    for (const pt of probePoints) {
      await click(app.page, pt.x, pt.y);
      await new Promise((r) => setTimeout(r, 250));
      hitInfo = await app.page.evaluate(`(() => {
        const hits = document.querySelectorAll('#hits button');
        const summary = document.getElementById('summary')?.innerText || '';
        return hits.length > 0 && summary.length > 0 ? { count: hits.length, first: hits[0].textContent } : null;
      })()`);
      if (hitInfo) break;
    }
    assert.ok(hitInfo, 'Expected Level-mode + stop_depth=1 pick to select a sky subcell');
    console.log(`  PASS: Level-mode + stop_depth=1 pick hit (${hitInfo.count} hits: ${hitInfo.first})`);
    if (shotsDir) await captureShot(app.page, path.join(shotsDir, '03-sky-level-pick.png'));

    // Reset display depth to All and verify Find in layout solid highlight on showcase.lyk!
    await app.page.evaluate(`(() => {
      document.getElementById('depthToggle').click();
      document.querySelector('#depthMenu [data-depth="all"]').click();
      document.getElementById('tab2').click();
      const tabs = document.getElementById('tabs');
      const showcase = [...tabs.options].find((o) => o.value.includes('showcase.lyk'));
      if (showcase) {
        tabs.value = showcase.value;
        tabs.dispatchEvent(new Event('change'));
      }
    })()`);
    await until('showcase.lyk loaded in CodeMirror', () =>
      app.page.evaluate(`document.getElementById('editor').cm.state.doc.toString().includes('place(PCELLS())')`)
    );
    await app.page.evaluate(`(() => {
      const cm = document.getElementById('editor').cm;
      const text = cm.state.doc.toString();
      const idx = text.indexOf('place(PCELLS())');
      if (idx >= 0) cm.dispatch({ selection: { anchor: idx }, scrollIntoView: true });
      document.getElementById('find').click();
    })()`);
    const findStatus = await until('Find in layout highlight status', () =>
      app.page.evaluate(`(() => {
        const box = document.getElementById('findStatus');
        if (!box || box.hidden) return null;
        const txt = box.textContent || '';
        return (txt.includes('Highlighted') || txt.includes('已高亮')) ? { txt, cls: box.className } : null;
      })()`)
    );
    assert.match(findStatus.cls, /\bgood\b/);
    console.log(`  PASS: Find in layout verified (${findStatus.txt})`);

    // Switch @entry -> gf via native File > Switch @entry event
    await app.page.evaluate(`window.__TAURI__.event.emit('switch-entry', 'gf')`);
    await until('gf rendered', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const e = document.getElementById('entryLibSelect')?.value || '';
        const checkBtn = document.getElementById('check');
        return e === 'gf' && s.includes('Vectors') && checkBtn && !checkBtn.disabled;
      })()`)
    );
    console.log('  PASS: switched @entry to gf via native switch-entry menu event');

    assert.deepEqual(app.page.egress, [], `Unexpected external network requests: ${app.page.egress.join(', ')}`);
    assert.deepEqual(app.page.errors, [], `Unexpected WebView2 errors: ${app.page.errors.join(' | ')}`);
    console.log('  PASS: Zero console/page/CSP errors and zero external egress');
  } finally {
    await app.cleanup();
  }
}

async function testEditSaveAndConflict(exe) {
  console.log('Test 3: Writable .lyk edit -> unsaved guard -> Ctrl+S save -> external 409 conflict...');
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-edit-'));
  const filePath = path.join(tmpDir, 'contracts.lyk');
  const initialSource = fs.readFileSync(CONTRACTS_FIXTURE, 'utf8');
  fs.writeFileSync(filePath, initialSource, 'utf8');

  const app = await launchApp(exe, [filePath]);
  try {
    await until('contracts.lyk rendered', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const cm = document.getElementById('editor')?.cm;
        const editBtn = document.getElementById('editText');
        return s.includes('Vectors') && cm && cm.state.doc.toString().includes('contracts') && editBtn && !editBtn.disabled;
      })()`)
    );

    // Enter Edit mode and make a change in CodeMirror
    await app.page.evaluate(`(() => {
      document.getElementById('editText').click();
      const cm = document.getElementById('editor').cm;
      cm.dispatch({ changes: { from: cm.state.doc.length, insert: '\\n# edited-in-desktop\\n' } });
    })()`);
    await until(
      'unsaved bullet in native window title',
      () => windowTitle(app.child.pid).startsWith('• '),
      10_000
    );

    // Trigger WM_CLOSE via taskkill (without /F) -> verify Unsaved Changes guard blocks close!
    try {
      execFileSync('taskkill', ['/PID', String(app.child.pid)], { stdio: 'ignore' });
    } catch {}
    await until('Unsaved Changes modal shown on close attempt', () =>
      app.page.evaluate(`!!document.getElementById('unsavedModal')?.open`)
    );
    await app.page.evaluate(`document.querySelector('#unsavedModal button[value="cancel"]').click()`);
    await until('Unsaved modal closed', () =>
      app.page.evaluate(`!document.getElementById('unsavedModal')?.open`)
    );
    assert.equal(app.child.exitCode, null, 'Window must remain open after Cancel');
    console.log('  PASS: CloseRequested unsaved-edits guard verified');

    // Press F5 while dirty -> must prompt unsaved confirmation; double-F5 / Ctrl+R while modal is open
    // and standalone Ctrl+R must NEVER trigger a WebView2 hard page reload (performance.timeOrigin unchanged)!
    const timeOriginBefore = await app.page.evaluate(`performance.timeOrigin`);
    const sendF5 = async () => {
      await app.page.send('Input.dispatchKeyEvent', {
        type: 'rawKeyDown',
        key: 'F5',
        code: 'F5',
        windowsVirtualKeyCode: 116,
        nativeVirtualKeyCode: 116
      });
      await app.page.send('Input.dispatchKeyEvent', {
        type: 'keyUp',
        key: 'F5',
        code: 'F5',
        windowsVirtualKeyCode: 116,
        nativeVirtualKeyCode: 116
      });
    };
    const sendCtrlR = async () => {
      await app.page.send('Input.dispatchKeyEvent', {
        type: 'rawKeyDown',
        key: 'r',
        code: 'KeyR',
        windowsVirtualKeyCode: 82,
        nativeVirtualKeyCode: 82,
        modifiers: 2
      });
      await app.page.send('Input.dispatchKeyEvent', {
        type: 'keyUp',
        key: 'r',
        code: 'KeyR',
        windowsVirtualKeyCode: 82,
        nativeVirtualKeyCode: 82,
        modifiers: 2
      });
    };

    await sendF5();
    await until('Unsaved Changes modal shown on F5 reload attempt', () =>
      app.page.evaluate(`!!document.getElementById('unsavedModal')?.open`)
    );
    // Double-F5 and Ctrl+R while #unsavedModal is open must be swallowed cleanly without page reload!
    await sendF5();
    await sendCtrlR();
    await new Promise((r) => setTimeout(r, 250));
    assert.equal(
      await app.page.evaluate(`performance.timeOrigin`),
      timeOriginBefore,
      'F5/Ctrl+R during modal must not hard-reload WebView2'
    );
    assert.equal(await app.page.evaluate(`!!document.getElementById('unsavedModal')?.open`), true);
    await app.page.evaluate(`document.querySelector('#unsavedModal button[value="cancel"]').click()`);
    await until('Unsaved modal closed after F5 Cancel', () =>
      app.page.evaluate(`!document.getElementById('unsavedModal')?.open`)
    );

    // Standalone Ctrl+R while dirty must also go through #unsavedModal without hard-reloading!
    await sendCtrlR();
    await until('Unsaved Changes modal shown on Ctrl+R attempt', () =>
      app.page.evaluate(`!!document.getElementById('unsavedModal')?.open`)
    );
    assert.equal(
      await app.page.evaluate(`performance.timeOrigin`),
      timeOriginBefore,
      'Ctrl+R must not hard-reload WebView2'
    );
    await app.page.evaluate(`document.querySelector('#unsavedModal button[value="cancel"]').click()`);
    await until('Unsaved modal closed after Ctrl+R Cancel', () =>
      app.page.evaluate(`!document.getElementById('unsavedModal')?.open`)
    );
    const preservedDraft = await app.page.evaluate(`document.getElementById('editor').cm.state.doc.toString()`);
    assert.ok(preservedDraft.includes('# edited-in-desktop'), 'F5/Ctrl+R Cancel must preserve unsaved edits');
    assert.ok(windowTitle(app.child.pid).startsWith('• '), 'F5/Ctrl+R Cancel must keep dirty window title');
    console.log('  PASS: F5, double-F5/Ctrl+R during modal, and Ctrl+R unsaved guards verified');

    // Save via Ctrl+S -> verify disk file updates and recording reloads cleanly!
    await app.page.send('Input.dispatchKeyEvent', {
      type: 'rawKeyDown',
      key: 's',
      code: 'KeyS',
      windowsVirtualKeyCode: 83,
      nativeVirtualKeyCode: 83,
      modifiers: 2
    });
    await app.page.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key: 's',
      code: 'KeyS',
      windowsVirtualKeyCode: 83,
      nativeVirtualKeyCode: 83,
      modifiers: 2
    });
    await until(
      'saved file written to disk',
      () => fs.readFileSync(filePath, 'utf8').includes('# edited-in-desktop'),
      15_000
    );
    await until('recording reloaded after save', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        return s.includes('r2') && s.includes('Vectors');
      })()`)
    );
    await until('native window title cleared unsaved bullet', () => !windowTitle(app.child.pid).startsWith('• '), 10_000);
    console.log('  PASS: Ctrl+S save and automatic reload verified');

    // External disk edit while viewer holds an unsaved draft -> 409 Conflict dialog -> Overwrite!
    const afterSave = fs.readFileSync(filePath, 'utf8');
    await app.page.evaluate(`(() => {
      const btn = document.getElementById('editText');
      if (btn.textContent.includes('Edit') || btn.textContent.includes('编辑')) btn.click();
      const cm = document.getElementById('editor').cm;
      cm.dispatch({ changes: { from: cm.state.doc.length, insert: '# viewer-conflict-winner\\n' } });
    })()`);
    await until('dirty state active before external edit', () => windowTitle(app.child.pid).startsWith('• '), 10_000);
    fs.writeFileSync(filePath, afterSave + '# external-change\n', 'utf8');
    await until('banner reports disk changed while draft retained', () =>
      app.page.evaluate(`(() => {
        const b = document.getElementById('banner');
        return !!(b && !b.hidden && b.textContent.includes('disk changed'));
      })()`)
    );
    await app.page.evaluate(`document.getElementById('save').click()`);
    await until('409 conflict dialog opened', () =>
      app.page.evaluate(`!!document.getElementById('conflict')?.open`)
    );
    await until('Overwrite button enabled after disk refresh', () =>
      app.page.evaluate(`!document.getElementById('overwrite')?.disabled`)
    );
    await app.page.evaluate(`document.getElementById('overwrite').click()`);
    await until(
      'Overwrite replaced file on disk',
      () => fs.readFileSync(filePath, 'utf8').includes('# viewer-conflict-winner'),
      15_000
    );
    console.log('  PASS: 409 stale-disk conflict and Overwrite flow verified');

    // Failed design switch (invalid JSON + invalid .lyk) while contracts.lyk is active must keep
    // contracts.lyk alive, Welcome hidden, title consistent, and Rust current_target matching!
    await until('recording clean after Overwrite', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        return s.includes('Vectors') && !document.title.startsWith('• ');
      })()`)
    );
    const badJson = path.join(tmpDir, 'bad.json');
    const badLyk = path.join(tmpDir, 'bad.lyk');
    fs.writeFileSync(badJson, '{invalid json', 'utf8');
    fs.writeFileSync(badLyk, 'from __future__ import laylark_0_2\ndef broken(:\n', 'utf8');

    for (const [label, badPath] of [
      ['invalid JSON', badJson],
      ['invalid .lyk', badLyk]
    ]) {
      await app.page.evaluate(`window.__TAURI__.event.emit('desktop-drop', [${JSON.stringify(badPath)}])`);
      await until(`error modal shown for ${label}`, () =>
        app.page.evaluate(`!!document.getElementById('modal')?.open`)
      );
      await app.page.evaluate(`document.getElementById('modal').close()`);
      await until(`contracts.lyk still active after ${label}`, () =>
        app.page.evaluate(`(async () => {
          const cur = await window.__TAURI_INTERNALS__.invoke('current_target');
          const w = document.getElementById('desktopWelcome');
          const s = document.getElementById('state')?.textContent || '';
          return cur && cur.displayName === 'contracts.lyk' && w?.hidden === true && s.includes('Vectors');
        })()`)
      );
      assert.ok(windowTitle(app.child.pid).includes('contracts.lyk'));
    }
    console.log('  PASS: Failed design switch preserves prior design & Rust/UI consistency');

    // "Don't Save" + failed open of malformed JSON must discard the draft back to disk cleanly!
    await app.page.evaluate(`(() => {
      const btn = document.getElementById('editText');
      if (btn.textContent.includes('Edit') || btn.textContent.includes('编辑')) btn.click();
      const cm = document.getElementById('editor').cm;
      cm.dispatch({ changes: { from: cm.state.doc.length, insert: '# discarded-before-bad-json\\n' } });
    })()`);
    await until('dirty before bad.json drop', () => windowTitle(app.child.pid).startsWith('• '), 10_000);
    await app.page.evaluate(`window.__TAURI__.event.emit('desktop-drop', [${JSON.stringify(badJson)}])`);
    await until('Unsaved modal shown before bad.json open', () =>
      app.page.evaluate(`!!document.getElementById('unsavedModal')?.open`)
    );
    await app.page.evaluate(`document.querySelector('#unsavedModal button[value="discard"]').click()`);
    await until('error modal shown for bad.json after Don\'t Save', () =>
      app.page.evaluate(`!!document.getElementById('modal')?.open`)
    );
    await app.page.evaluate(`document.getElementById('modal').close()`);
    await until('editor reverted to disk after Don\'t Save + failed JSON open', () =>
      app.page.evaluate(`(() => {
        const doc = document.getElementById('editor').cm.state.doc.toString();
        return !doc.includes('# discarded-before-bad-json') && !document.title.startsWith('• ');
      })()`)
    );
    await app.page.evaluate(`document.getElementById('save').click()`);
    await new Promise((r) => setTimeout(r, 300));
    assert.ok(
      !fs.readFileSync(filePath, 'utf8').includes('# discarded-before-bad-json'),
      'Saving after Don\'t Save + failed JSON open must never write discarded draft'
    );
    console.log("  PASS: Don't Save + failed malformed JSON open keeps editor/title consistent with disk");

    // "Save & Reload" of syntax-invalid .lyk must keep saved text + current disk base so repair Ctrl+S
    // succeeds cleanly without a false 409 conflict!
    const validTextBeforeSyntaxErr = fs.readFileSync(filePath, 'utf8');
    await app.page.evaluate(`(() => {
      const btn = document.getElementById('editText');
      if (btn.textContent.includes('Edit') || btn.textContent.includes('编辑')) btn.click();
      const cm = document.getElementById('editor').cm;
      cm.dispatch({ changes: { from: cm.state.doc.length, insert: '\\ndef syntax_err_r2(:\\n' } });
    })()`);
    await until('dirty with syntax error draft', () => windowTitle(app.child.pid).startsWith('• '), 10_000);
    await sendF5();
    await until('Unsaved modal shown for Save & Reload', () =>
      app.page.evaluate(`!!document.getElementById('unsavedModal')?.open`)
    );
    await app.page.evaluate(`document.querySelector('#unsavedModal button[value="save"]').click()`);
    await until('stale banner shown after Save & Reload of syntax-invalid .lyk', () =>
      app.page.evaluate(`(() => {
        const b = document.getElementById('banner');
        const issues = document.getElementById('issues')?.textContent || '';
        return !!(b && !b.hidden && b.textContent.includes('Stale') && issues.length > 0 && !issues.includes('No diagnostics') && !issues.includes('没有问题'));
      })()`)
    );
    const staleEditorText = await app.page.evaluate(`document.getElementById('editor').cm.state.doc.toString()`);
    assert.ok(
      staleEditorText.includes('def syntax_err_r2(:'),
      'Save & Reload of syntax-invalid .lyk must keep saved text in editor instead of reverting to stale recording'
    );
    // Repair the syntax error in CodeMirror and press Ctrl+S -> must save with 0 false 409!
    const repairedSource = validTextBeforeSyntaxErr + '# repaired-after-stale-reload\n';
    await app.page.evaluate(`((nextText) => {
      const btn = document.getElementById('editText');
      if (btn.textContent.includes('Edit') || btn.textContent.includes('编辑')) btn.click();
      const cm = document.getElementById('editor').cm;
      cm.dispatch({ changes: { from: 0, to: cm.state.doc.length, insert: nextText } });
    })(${JSON.stringify(repairedSource)})`);
    await until('dirty after repair edit', () => windowTitle(app.child.pid).startsWith('• '), 10_000);
    await app.page.send('Input.dispatchKeyEvent', {
      type: 'rawKeyDown',
      key: 's',
      code: 'KeyS',
      windowsVirtualKeyCode: 83,
      nativeVirtualKeyCode: 83,
      modifiers: 2
    });
    await app.page.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key: 's',
      code: 'KeyS',
      windowsVirtualKeyCode: 83,
      nativeVirtualKeyCode: 83,
      modifiers: 2
    });
    await until(
      'repaired source written to disk without false 409',
      () => fs.readFileSync(filePath, 'utf8').includes('# repaired-after-stale-reload'),
      15_000
    );
    assert.equal(
      await app.page.evaluate(`!!document.getElementById('conflict')?.open`),
      false,
      'Repair Ctrl+S after Save & Reload of invalid .lyk must not trigger 409 conflict'
    );
    await until('recording recovered cleanly after repair save', () =>
      app.page.evaluate(`(() => {
        const b = document.getElementById('banner');
        const s = document.getElementById('state')?.textContent || '';
        return !!(b && b.hidden && s.includes('Vectors') && !document.title.startsWith('• '));
      })()`)
    );
    console.log('  PASS: Save & Reload of invalid .lyk + repair Ctrl+S verified (0 false 409)');

    // Typing during an async design switch/drop must be locked cleanly so edits cannot be silently lost!
    await app.page.evaluate(`(() => {
      const btn = document.getElementById('editText');
      if (btn.textContent.includes('Edit') || btn.textContent.includes('编辑')) btn.click();
    })()`);
    await until('edit mode active before async drop', () =>
      app.page.evaluate(`document.getElementById('editor').cm.state.readOnly === false`)
    );
    const lockDuringDrop = await app.page.evaluate(`(async (nextPath) => {
      const cm = document.getElementById('editor').cm;
      const before = cm.state.doc.toString();
      await window.__TAURI__.event.emit('desktop-drop', [nextPath]);
      // Wait for openDesktopPath listener to engage the synchronous lock before session.openTarget settles.
      const t0 = Date.now();
      while (!cm.state.readOnly && Date.now() - t0 < 3000) {
        await new Promise((r) => setTimeout(r, 10));
      }
      const lockedReadOnly = cm.state.readOnly;
      const lockedEditDisabled = document.getElementById('editText')?.disabled === true;
      cm.dispatch({ changes: { from: 0, insert: '# race-edit-during-open\\n' } });
      const after = cm.state.doc.toString();
      return { lockedReadOnly, lockedEditDisabled, rejectedEdit: !after.includes('# race-edit-during-open') && after === before };
    })(${JSON.stringify(SITE_CONFIG)})`);
    assert.equal(lockDuringDrop.lockedReadOnly, true, 'CodeMirror must lock read-only while async open is in flight');
    assert.equal(lockDuringDrop.lockedEditDisabled, true, '#editText must disable while async open is in flight');
    assert.equal(lockDuringDrop.rejectedEdit, true, 'Edits typed during async open must be rejected cleanly');
    await until('SITE_CONFIG opened cleanly and unlocked editor', () =>
      app.page.evaluate(`(() => {
        const e = document.getElementById('entryLibSelect')?.value || '';
        const s = document.getElementById('state')?.textContent || '';
        return e === 'sky_ota2' && s.includes('Vectors') && document.getElementById('editText')?.disabled === false;
      })()`)
    );
    // Switch back to contracts.lyk to test Welcome fallback with active drill + Inspector selection!
    await app.page.evaluate(`window.__TAURI__.event.emit('desktop-drop', [${JSON.stringify(filePath)}])`);
    await until('switched back to contracts.lyk', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        return document.title.includes('contracts.lyk') && s.includes('Vectors');
      })()`)
    );
    console.log('  PASS: Async drop/open locks CodeMirror cleanly and unlocks after load');

    // Select child() at x=5..6 (right side of contracts 0..6 x 0..1) and descend in place so
    // Inspector (#hits/#summary/#actions) & drilled state (#crumb/renderer.drilled) are active before Welcome fallback.
    await app.page.evaluate(`(() => {
      const mode = document.getElementById('mode');
      if (mode.value !== 'level') mode.click();
      document.getElementById('fit').click();
    })()`);
    await new Promise((r) => setTimeout(r, 350));
    const pickPts = await app.page.evaluate(`(() => {
      const r = document.getElementById('overlay').getBoundingClientRect();
      const pts = [];
      for (const fx of [0.88, 0.85, 0.90, 0.12, 0.42, 0.50]) {
        pts.push({ x: r.left + r.width * fx, y: r.top + r.height * 0.5 });
      }
      return pts;
    })()`);
    let hitPt = null;
    for (const pt of pickPts) {
      await click(app.page, pt.x, pt.y);
      await new Promise((r) => setTimeout(r, 250));
      const picked = await app.page.evaluate(`(() => {
        return document.querySelectorAll('#hits button').length > 0 && (document.getElementById('summary')?.textContent || '').trim().length > 0;
      })()`);
      if (picked) {
        hitPt = pt;
        break;
      }
    }
    assert.ok(hitPt, 'Expected Inspector hit before testing Welcome fallback');
    // Descend in place via X key into child() -> verify breadcrumb reflects drilled state!
    await app.page.send('Input.dispatchKeyEvent', { type: 'rawKeyDown', key: 'x', code: 'KeyX', windowsVirtualKeyCode: 88 });
    await app.page.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'x', code: 'KeyX', windowsVirtualKeyCode: 88 });
    await until('drilled breadcrumb active after X descend in place', () =>
      app.page.evaluate(`(document.getElementById('crumb')?.textContent || '').includes('›')`)
    );
    // Click the same world spot inside the descended cell so Inspector holds geometry/provenance/actions at fallback!
    await click(app.page, hitPt.x, hitPt.y);
    await until('Inspector populated inside descended cell', () =>
      app.page.evaluate(`(() => {
        return (
          document.querySelectorAll('#hits button').length > 0 &&
          document.querySelectorAll('#actions button').length > 0 &&
          (document.getElementById('summary')?.textContent || '').trim().length > 0
        );
      })()`)
    );

    // Transactional open (PR #234 P1 #3): dropping badLyk while current file is stale on disk
    // must keep the active session alive (never destroy it!), and explicit close resets cleanly to Welcome!
    fs.writeFileSync(filePath, 'from __future__ import laylark_0_2\ndef broken_on_disk(:\n', 'utf8');
    await until('stale banner active after disk breaks', () =>
      app.page.evaluate(`(() => {
        const b = document.getElementById('banner');
        return !!(b && !b.hidden && b.textContent.includes('Stale'));
      })()`)
    );
    await app.page.evaluate(`window.__TAURI__.event.emit('desktop-drop', [${JSON.stringify(badLyk)}])`);
    await until('error modal shown on failed drop while preserving active stale design', () =>
      app.page.evaluate(`!!document.getElementById('modal')?.open`)
    );
    await app.page.evaluate(`document.getElementById('modal').close()`);
    const keptAlive = await app.page.evaluate(`(async () => ({
      nativeTarget: await window.__TAURI_INTERNALS__.invoke('current_target'),
      welcomeHidden: document.getElementById('desktopWelcome')?.hidden === true
    }))()`);
    assert.ok(keptAlive.nativeTarget, 'Transactional open must keep prior design alive when candidate fails');
    assert.equal(keptAlive.welcomeHidden, true);

    // Now open a temporary GDS and remove it via the Library 'x' button to trigger closeDesktopToWelcome() ->
    // verify Welcome reset clears CodeMirror, Inspector, crumbs/drilled, disables Save/Edit/Export,
    // resets title to Laylark Viewer, and allows immediate clean WM_CLOSE exit!
    const tmpGds = path.join(tmpDir, 'close_test.gds');
    writeMinimalSecondGds(tmpGds);
    await app.page.evaluate(`window.__TAURI__.event.emit('desktop-drop', [${JSON.stringify(tmpGds)}])`);
    await until('temporary GDS opened before Welcome close reset test', () =>
      app.page.evaluate(`!!document.querySelector('#external .gds-item.active .lib-remove')`)
    );
    await app.page.evaluate(`document.querySelector('#external .gds-item.active .lib-remove').click()`);
    await until('Welcome screen shown after removing last active GDS', () =>
      app.page.evaluate(`document.getElementById('desktopWelcome')?.hidden === false`)
    );
    const welcomeReset = await app.page.evaluate(`(async () => ({
      nativeTarget: await window.__TAURI_INTERNALS__.invoke('current_target'),
      welcomeVisible: document.getElementById('desktopWelcome')?.hidden === false,
      title: document.title,
      editorDoc: document.getElementById('editor').cm.state.doc.toString(),
      editDisabled: document.getElementById('editText')?.disabled === true,
      saveDisabled: document.getElementById('save')?.disabled === true,
      hasDesktopBar: !!document.getElementById('desktopBar'),
      headerDisplay: getComputedStyle(document.querySelector('header')).display,
      tabsCount: document.getElementById('tabs')?.options.length ?? -1,
      hitsCount: document.getElementById('hits')?.children.length ?? -1,
      actionsCount: document.getElementById('actions')?.children.length ?? -1,
      summaryEmpty: (document.getElementById('summary')?.textContent || '').trim() === '',
      crumbCount: document.getElementById('crumb')?.children.length ?? -1,
      incompleteHidden: document.getElementById('incomplete')?.hidden === true
    }))()`);
    assert.equal(welcomeReset.nativeTarget, null);
    assert.equal(welcomeReset.welcomeVisible, true);
    assert.equal(welcomeReset.title, 'Laylark Viewer');
    assert.equal(welcomeReset.editorDoc, '');
    assert.equal(welcomeReset.editDisabled, true);
    assert.equal(welcomeReset.saveDisabled, true);
    assert.equal(welcomeReset.hasDesktopBar, false);
    assert.equal(welcomeReset.headerDisplay, 'none');
    assert.equal(welcomeReset.tabsCount, 0);
    assert.equal(welcomeReset.hitsCount, 0, 'Welcome fallback must clear Inspector #hits');
    assert.equal(welcomeReset.actionsCount, 0, 'Welcome fallback must clear Inspector #actions');
    assert.equal(welcomeReset.summaryEmpty, true, 'Welcome fallback must clear Inspector #summary');
    assert.equal(welcomeReset.crumbCount, 0, 'Welcome fallback must clear hierarchy #crumb');
    assert.equal(welcomeReset.incompleteHidden, true, 'Welcome fallback must hide #incomplete');
    assert.equal(windowTitle(app.child.pid), 'Laylark Viewer');

    // Verify clean immediate close after Welcome reset (no close-dialog block!).
    const exitCode = new Promise((resolve) => app.child.once('exit', (code) => resolve(code)));
    try {
      execFileSync('taskkill', ['/PID', String(app.child.pid)], { stdio: 'ignore' });
    } catch {}
    const code = await Promise.race([
      exitCode,
      new Promise((_, reject) => setTimeout(() => reject(new Error('App did not exit cleanly after Welcome reset')), 10_000))
    ]);
    assert.equal(code, 0, `Expected clean exit 0 after Welcome reset, got ${code}`);
    console.log('  PASS: Welcome reset after stale design clears editor and closes immediately');

    assert.deepEqual(app.page.egress, [], `Unexpected external network requests: ${app.page.egress.join(', ')}`);
    assert.deepEqual(app.page.errors, [], `Unexpected WebView2 errors: ${app.page.errors.join(' | ')}`);
  } finally {
    await app.cleanup();
    await rmWithRetry(tmpDir);
  }
}

async function testCloseSaveFromReadOnlyTab(exe) {
  console.log('Test 4: Close-dialog Save while viewing a read-only imported module tab...');
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-rotab-'));
  const appDir = path.join(tmpDir, 'app');
  const libDir = path.join(tmpDir, 'lib');
  fs.mkdirSync(appDir, { recursive: true });
  fs.mkdirSync(libDir, { recursive: true });

  const helperPath = path.join(libDir, 'helper.lyk');
  fs.writeFileSync(
    helperPath,
    `from __future__ import laylark_0_2\nMETAL = layer(1, 0)\n\nclass T(BaseTech):\n    dbu = nm\n    grid = nm\n\n@cell(name="leaf", tech=T)\ndef leaf():\n    place(box((0, 0), (2, 1)), layer=METAL)\n`,
    'utf8'
  );
  const mainPath = path.join(appDir, 'main.lyk');
  fs.writeFileSync(
    mainPath,
    `from __future__ import laylark_0_2\nload("@cells/helper.lyk", "T", "leaf")\n\n@entry(tech=T, dbu=nm, grid=nm)\ndef main():\n    place(leaf())\n`,
    'utf8'
  );
  const cfgPath = path.join(tmpDir, 'eval-config.json');
  fs.writeFileSync(
    cfgPath,
    JSON.stringify(
      {
        schema: 'laylark.eval_config',
        schema_version: '0.2',
        roots: {
          app: { path: 'app', mounts: { cells: 'library' } },
          library: { path: 'lib' }
        },
        entry_root: 'app',
        entry_file: 'main.lyk',
        entry_name: 'main'
      },
      null,
      2
    ),
    'utf8'
  );

  const app = await launchApp(exe, [cfgPath]);
  try {
    await until('multi-root workspace rendered', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const tabs = document.getElementById('tabs');
        return s.includes('Vectors') && tabs && tabs.options.length >= 2;
      })()`)
    );

    // Edit the writable entry tab (main.lyk), then switch to the read-only imported tab (helper.lyk).
    await app.page.evaluate(`(() => {
      document.getElementById('tab2').click();
      document.getElementById('editText').click();
      const cm = document.getElementById('editor').cm;
      cm.dispatch({ changes: { from: cm.state.doc.length, insert: '\\n# saved-from-ro-tab\\n' } });
    })()`);
    await until('dirty state active on main.lyk', () => windowTitle(app.child.pid).startsWith('• '), 10_000);

    await app.page.evaluate(`(() => {
      const tabs = document.getElementById('tabs');
      const ro = [...tabs.options].find((o) => o.value.includes('helper.lyk'));
      tabs.value = ro.value;
      tabs.dispatchEvent(new Event('change'));
    })()`);
    await until('read-only imported tab selected with #save disabled', () =>
      app.page.evaluate(`(() => {
        const saveBtn = document.getElementById('save');
        const perm = document.getElementById('permission')?.textContent || '';
        return saveBtn?.disabled === true && perm.includes('RO');
      })()`)
    );

    // Trigger WM_CLOSE and click Save in #unsavedModal!
    const exitCode = new Promise((resolve) => app.child.once('exit', (code) => resolve(code)));
    try {
      execFileSync('taskkill', ['/PID', String(app.child.pid)], { stdio: 'ignore' });
    } catch {}
    await until('Unsaved modal shown while read-only tab active', () =>
      app.page.evaluate(`!!document.getElementById('unsavedModal')?.open`)
    );
    await app.page.evaluate(`document.querySelector('#unsavedModal button[value="save"]').click()`);

    const code = await Promise.race([
      exitCode,
      new Promise((_, reject) => setTimeout(() => reject(new Error('App did not exit after close-dialog Save')), 15_000))
    ]);
    assert.equal(code, 0, `Expected clean exit code 0 after close-dialog Save, got ${code}`);
    assert.ok(
      fs.readFileSync(mainPath, 'utf8').includes('# saved-from-ro-tab'),
      'Close-dialog Save must write entry.text to disk even when a read-only tab is selected'
    );
    console.log('  PASS: Close-dialog Save succeeded from read-only imported tab and exited cleanly');
  } finally {
    await app.cleanup();
    await rmWithRetry(tmpDir);
  }
}

async function testReviewRegressions(exe) {
  console.log('Test 5: PR #232 regressions (entry-switch edit lock, settings.json persistence, ruler clear on r1->r2, private _main menu)...');
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-r232-'));
  const sharedCfgDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-sharedcfg-'));

  // Part A: Private active @entry (_main) + public @entry (other) + ruler clear on r1->r2 + dimSettings/layer settings.json persistence!
  const privPath = path.join(tmpDir, 'private_entry.lyk');
  const privSourceV1 = `from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="box_a", tech=T)
def box_a():
    place(box((0, 0), (10, 4)), layer=M1)

@cell(name="box_b", tech=T)
def box_b():
    place(box((0, 0), (4, 10)), layer=M1)

@entry(tech=T, dbu=nm, grid=nm)
def _main():
    place(box_a())

@entry(tech=T, dbu=nm, grid=nm)
def other():
    place(box_b())
`;
  fs.writeFileSync(privPath, privSourceV1, 'utf8');

  let app = await launchApp(exe, [privPath, '--entry', '_main'], { LAYLARK_VIEWER_TEST_CONFIG_DIR: sharedCfgDir });
  try {
    await until('private _main rendered', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const sel = document.getElementById('entryLibSelect');
        const editBtn = document.getElementById('editText');
        return s.includes('Vectors') && sel?.value === '_main' && editBtn && !editBtn.disabled;
      })()`)
    );
    const entryOpts = await app.page.evaluate(`(() => {
      const sel = document.getElementById('entryLibSelect');
      return { disabled: sel.disabled, values: [...sel.options].map((o) => o.value), value: sel.value };
    })()`);
    assert.equal(entryOpts.disabled, false, 'Private _main + public other must enable #entryLibSelect');
    assert.deepEqual(entryOpts.values, ['_main', 'other']);

    // Fix #8: Place a ruler, then externally update the file to advance recording r1 -> r2 -> ruler must clear!
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'ruler-toggle')`);
    await until('ruler bar shown for replacement recording test', () =>
      app.page.evaluate(`document.getElementById('rulerBar')?.hidden === false`)
    );
    const rPts = await app.page.evaluate(`(() => {
      const r = document.getElementById('overlay').getBoundingClientRect();
      return {
        p0: { x: r.left + r.width * 0.35, y: r.top + r.height * 0.5 },
        p1: { x: r.left + r.width * 0.65, y: r.top + r.height * 0.5 }
      };
    })()`);
    await click(app.page, rPts.p0.x, rPts.p0.y);
    await new Promise((r) => setTimeout(r, 80));
    await click(app.page, rPts.p1.x, rPts.p1.y);
    await until('ruler committed before external edit', () =>
      app.page.evaluate(`document.getElementById('rulerClearBtn')?.disabled === false`)
    );
    fs.writeFileSync(privPath, privSourceV1.replace('(10, 4)', '(20, 6)'), 'utf8');
    await until('recording advanced to r2 and cleared old ruler', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const clr = document.getElementById('rulerClearBtn');
        return s.includes('r2') && s.includes('Vectors') && clr?.disabled === true;
      })()`)
    );
    console.log('  PASS: Fix #8 replacement recording r1 -> r2 cleared stale rulers automatically');

    // Fix #2: Change Dimming Effects & Classic Stipple & shortcut 'M' -> persisted cleanly in settings.json!
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'dim-settings')`);
    await until('#dimModal opened for persistence test', () =>
      app.page.evaluate(`!!document.getElementById('dimModal')?.open`)
    );
    await app.page.evaluate(`(() => {
      document.getElementById('dimOnSelect').click();
      document.getElementById('dimModeGrayscale').click();
      document.getElementById('dimClose').click();
      const sel = document.getElementById('styleChoice');
      sel.value = '__auto:stipple';
      sel.dispatchEvent(new Event('change'));
    })()`);
    await app.page.evaluate(`(() => {
      const row = document.querySelector('#layers .layer[data-ld="1/0"]');
      const rect = row.getBoundingClientRect();
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: rect.left + 16, clientY: rect.top + 8 }));
    })()`);
    await until('layer context menu opened on M1', () =>
      app.page.evaluate(`!document.getElementById('menu')?.hidden && !!document.querySelector('#menu [data-menu-id="layer-edit"]')`)
    );
    await app.page.evaluate(`document.querySelector('#menu [data-menu-id="layer-edit"]').click()`);
    await until('layer editor modal opened on M1', () =>
      app.page.evaluate(`!!document.getElementById('layerEditorModal')?.open`)
    );
    await app.page.evaluate(`(() => {
      const inp = document.getElementById('leShortcut');
      inp.focus();
      inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'm', code: 'KeyM', bubbles: true, cancelable: true }));
      document.getElementById('leApply').click();
    })()`);
    const settingsFile = path.join(sharedCfgDir, 'settings.json');
    await until('dimSettings, stylePreset, layerShortcuts written to settings.json', () => {
      if (!fs.existsSync(settingsFile)) return false;
      const saved = JSON.parse(fs.readFileSync(settingsFile, 'utf8'));
      return (
        saved.dimSettings?.onSelect === false &&
        saved.dimSettings?.mode === 'grayscale' &&
        saved.stylePreset === 'stipple' &&
        saved.layerShortcuts?.['1/0'] === 'M'
      );
    }, 10_000);
    // Fix #4: Shortcut-only apply must NOT have created a layer style override!
    const persistedJson = JSON.parse(fs.readFileSync(settingsFile, 'utf8'));
    assert.deepEqual(persistedJson.layerOverrides ?? {}, {}, 'Shortcut-only Apply must persist zero style overrides');

    // Fix #1 (P1) + Fix #9 (P2): Enter edit mode on clean `_main`, switch to `other` via native switch-entry ->
    // CodeMirror must immediately lock read-only, reject mid-switch edits, switch to `other`, and unlock!
    await app.page.evaluate(`(() => {
      document.getElementById('tab2').click();
      const btn = document.getElementById('editText');
      if (btn.textContent.includes('Edit') || btn.textContent.includes('编辑')) btn.click();
    })()`);
    await until('edit mode active before @entry switch', () =>
      app.page.evaluate(`document.getElementById('editor').cm.state.readOnly === false`)
    );
    const entryLock = await app.page.evaluate(`(async () => {
      const cm = document.getElementById('editor').cm;
      const before = cm.state.doc.toString();
      await window.__TAURI__.event.emit('switch-entry', 'other');
      const t0 = Date.now();
      while (!cm.state.readOnly && Date.now() - t0 < 3000) {
        await new Promise((r) => setTimeout(r, 10));
      }
      const lockedReadOnly = cm.state.readOnly;
      const lockedEditDisabled = document.getElementById('editText')?.disabled === true;
      cm.dispatch({ changes: { from: 0, insert: '# lost-during-entry-switch\\n' } });
      const after = cm.state.doc.toString();
      return { lockedReadOnly, lockedEditDisabled, rejectedEdit: !after.includes('# lost-during-entry-switch') && after === before };
    })()`);
    assert.equal(entryLock.lockedReadOnly, true, 'CodeMirror must lock read-only synchronously when @entry switch starts');
    assert.equal(entryLock.lockedEditDisabled, true, '#editText must disable while @entry switch is in flight');
    assert.equal(entryLock.rejectedEdit, true, 'Keystrokes during @entry switch must be rejected cleanly');
    await until('switched from private _main to public other and unlocked editor', () =>
      app.page.evaluate(`(() => {
        const sel = document.getElementById('entryLibSelect');
        const s = document.getElementById('state')?.textContent || '';
        return sel?.value === 'other' && s.includes('Vectors') && document.getElementById('editText')?.disabled === false;
      })()`)
    );
    console.log('  PASS: Fix #1 (@entry switch edit-lock) and Fix #9 (private _main -> other switch) verified');

    assert.deepEqual(app.page.egress, [], `Unexpected external network requests: ${app.page.egress.join(', ')}`);
    assert.deepEqual(app.page.errors, [], `Unexpected WebView2 errors: ${app.page.errors.join(' | ')}`);
  } finally {
    await app.cleanup();
  }

  // Part B: Relaunch with a BRAND-NEW WebView2 profile (empty localStorage) pointing at the SAME settings.json ->
  // verify dimSettings, stylePreset, and layerShortcuts hydrate cleanly from desktop settings.json!
  const app2 = await launchApp(exe, [privPath, '--entry', '_main'], { LAYLARK_VIEWER_TEST_CONFIG_DIR: sharedCfgDir });
  try {
    await until('relaunch rendered with hydrated settings.json prefs', () =>
      app2.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const preset = document.getElementById('styleChoice')?.value || '';
        const badge = document.querySelector('#layers .layer[data-ld="1/0"] .layer-key')?.textContent?.trim() || '';
        return s.includes('Vectors') && preset === '__auto:stipple' && badge === 'M';
      })()`)
    );
    await app2.page.evaluate(`window.__TAURI__.event.emit('menu', 'dim-settings')`);
    await until('hydrated #dimModal opened on relaunch', () =>
      app2.page.evaluate(`!!document.getElementById('dimModal')?.open`)
    );
    const hydratedDim = await app2.page.evaluate(`({
      onSelect: document.getElementById('dimOnSelect')?.checked,
      grayscale: document.getElementById('dimModeGrayscale')?.checked
    })`);
    assert.deepEqual(hydratedDim, { onSelect: false, grayscale: true });
    assert.deepEqual(app2.page.egress, [], `Unexpected external network requests: ${app2.page.egress.join(', ')}`);
    assert.deepEqual(app2.page.errors, [], `Unexpected WebView2 errors: ${app2.page.errors.join(' | ')}`);
    console.log('  PASS: Fix #2 dimSettings, stylePreset, and layerShortcuts persisted & hydrated cleanly from settings.json');
  } finally {
    await app2.cleanup();
    await rmWithRetry(tmpDir);
    await rmWithRetry(sharedCfgDir);
  }
}

function gdsReal8(val) {
  const buf = Buffer.alloc(8);
  if (val === 0) return buf;
  let neg = false;
  if (val < 0) {
    neg = true;
    val = -val;
  }
  let exp = 0;
  while (val >= 1) {
    val /= 16;
    exp++;
  }
  while (val < 1 / 16) {
    val *= 16;
    exp--;
  }
  buf[0] = (neg ? 0x80 : 0) | ((exp + 64) & 0x7f);
  let rem = val;
  for (let i = 1; i < 8; i++) {
    rem *= 256;
    const byte = Math.floor(rem);
    buf[i] = byte & 0xff;
    rem -= byte;
  }
  return buf;
}

function gdsRec(tag, dataType, payload = Buffer.alloc(0)) {
  const len = 4 + payload.length;
  const out = Buffer.alloc(len);
  out.writeUInt16BE(len, 0);
  out[2] = tag;
  out[3] = dataType;
  payload.copy(out, 4);
  return out;
}

function gdsInt16s(...vals) {
  const b = Buffer.alloc(vals.length * 2);
  vals.forEach((v, i) => b.writeInt16BE(v, i * 2));
  return b;
}

function gdsInt32s(pts) {
  const b = Buffer.alloc(pts.length * 8);
  pts.forEach(([x, y], i) => {
    b.writeInt32BE(x, i * 8);
    b.writeInt32BE(y, i * 8 + 4);
  });
  return b;
}

function gdsAscii(str) {
  const raw = Buffer.from(str, 'ascii');
  return raw.length % 2 === 1 ? Buffer.concat([raw, Buffer.from([0])]) : raw;
}

function gdsBoundary(layer, datatype, pts) {
  return Buffer.concat([
    gdsRec(0x08, 0x00),
    gdsRec(0x0d, 0x02, gdsInt16s(layer)),
    gdsRec(0x0e, 0x02, gdsInt16s(datatype)),
    gdsRec(0x10, 0x03, gdsInt32s(pts)),
    gdsRec(0x11, 0x00)
  ]);
}

function buildTestGdsBuffer() {
  const stamp = gdsInt16s(2026, 12, 21, 0, 0, 0, 2026, 12, 21, 0, 0, 0);
  const unitCell = Buffer.concat([
    gdsRec(0x05, 0x02, stamp),
    gdsRec(0x06, 0x06, gdsAscii('UNIT')),
    gdsBoundary(1, 0, [[0, 0], [2000, 0], [2000, 2000], [0, 2000], [0, 0]]),
    gdsBoundary(2, 0, [[400, 400], [1600, 400], [1600, 1600], [400, 1600], [400, 400]]),
    gdsRec(0x07, 0x00)
  ]);
  const topCell = Buffer.concat([
    gdsRec(0x05, 0x02, stamp),
    gdsRec(0x06, 0x06, gdsAscii('TOP')),
    gdsBoundary(3, 0, [[0, 0], [17000, 0], [17000, 11000], [0, 11000], [0, 0]]),
    // SREF of UNIT at (1000, 1000)
    gdsRec(0x0a, 0x00),
    gdsRec(0x12, 0x06, gdsAscii('UNIT')),
    gdsRec(0x10, 0x03, gdsInt32s([[1000, 1000]])),
    gdsRec(0x11, 0x00),
    // 4x3 AREF of UNIT starting at (4500, 1000), col pitch 3000, row pitch 3000
    gdsRec(0x0b, 0x00),
    gdsRec(0x12, 0x06, gdsAscii('UNIT')),
    gdsRec(0x13, 0x02, gdsInt16s(4, 3)),
    gdsRec(0x10, 0x03, gdsInt32s([[4500, 1000], [16500, 1000], [4500, 10000]])),
    gdsRec(0x11, 0x00),
    gdsRec(0x07, 0x00)
  ]);
  return Buffer.concat([
    gdsRec(0x00, 0x02, gdsInt16s(600)),
    gdsRec(0x01, 0x02, stamp),
    gdsRec(0x02, 0x06, gdsAscii('DEMO_GDS')),
    gdsRec(0x03, 0x05, Buffer.concat([gdsReal8(1e-3), gdsReal8(1e-9)])),
    unitCell,
    topCell,
    gdsRec(0x04, 0x00)
  ]);
}

function buildOffsetSubcellGdsBuffer() {
  const stamp = gdsInt16s(2026, 12, 21, 0, 0, 0, 2026, 12, 21, 0, 0, 0);
  const subCell = Buffer.concat([
    gdsRec(0x05, 0x02, stamp),
    gdsRec(0x06, 0x06, gdsAscii('SUB0')),
    gdsBoundary(1, 0, [[0, 0], [2000, 0], [2000, 2000], [0, 2000], [0, 0]]),
    gdsBoundary(2, 0, [[300, 300], [1700, 300], [1700, 1700], [300, 1700], [300, 300]]),
    gdsRec(0x07, 0x00)
  ]);
  const topCell = Buffer.concat([
    gdsRec(0x05, 0x02, stamp),
    gdsRec(0x06, 0x06, gdsAscii('TOP0')),
    // Place SUB0 far away at (500000, 400000) so local [0..2000] view is 100% disjoint from top world coords!
    gdsRec(0x0a, 0x00),
    gdsRec(0x12, 0x06, gdsAscii('SUB0')),
    gdsRec(0x10, 0x03, gdsInt32s([[500000, 400000]])),
    gdsRec(0x11, 0x00),
    gdsRec(0x07, 0x00)
  ]);
  return Buffer.concat([
    gdsRec(0x00, 0x02, gdsInt16s(600)),
    gdsRec(0x01, 0x02, stamp),
    gdsRec(0x02, 0x06, gdsAscii('OFFSET_GDS')),
    gdsRec(0x03, 0x05, Buffer.concat([gdsReal8(1e-3), gdsReal8(1e-9)])),
    subCell,
    topCell,
    gdsRec(0x04, 0x00)
  ]);
}

async function testDimSliderAndPersistence(exe, v10Dir) {
  console.log('Test 6: Dimming strength slider (30% vs 85% live preview, WebGL2/Canvas2D DPR 2 parity, settings.json persistence)...');
  const sharedCfgDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-dimslider-cfg-'));
  let app = await launchApp(exe, [SITE_CONFIG], { LAYLARK_VIEWER_TEST_CONFIG_DIR: sharedCfgDir });
  try {
    await until('sky_ota2 rendered for dimming slider test', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const e = document.getElementById('entryLibSelect')?.value || '';
        return e === 'sky_ota2' && s.includes('Vectors');
      })()`)
    );

    // Verify WebGL2 vs Canvas2D DPR 2 pixel parity (maxDiff <= 1) at strengths 0.30 and 0.85 across all dim modes!
    const parity = await app.page.evaluate(`(async () => {
      const { WebGLRenderer } = await import('/assets/render/webgl.js');
      const { Canvas2DRenderer } = await import('/assets/render/canvas2d.js');
      const { resolve } = await import('/assets/styles/resolve.js');
      const W = 120, H = 90, dpr = 2;
      const scene = {
        roots: [0],
        layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
        tiles: [],
        structs: [{
          node: 0, name: 'TOP', bbox: [0, 0, 120, 90], refs: [], texts: [],
          layers: [
            { l: 0, rectsArr: Float64Array.from([10, 10, 55, 80]), rectElArr: Int32Array.from([0]) },
            { l: 1, rectsArr: Float64Array.from([65, 10, 110, 80]), rectElArr: Int32Array.from([1]) }
          ]
        }]
      };
      const mkHost = () => {
        const cv = document.createElement('canvas');
        const ov = document.createElement('canvas');
        Object.defineProperty(cv, 'clientWidth', { value: W });
        Object.defineProperty(cv, 'clientHeight', { value: H });
        Object.defineProperty(ov, 'clientWidth', { value: W });
        Object.defineProperty(ov, 'clientHeight', { value: H });
        cv.width = W * dpr; cv.height = H * dpr;
        ov.width = W * dpr; ov.height = H * dpr;
        return [cv, ov];
      };
      const oldDpr = window.devicePixelRatio;
      Object.defineProperty(window, 'devicePixelRatio', { value: dpr, configurable: true });
      const results = [];
      try {
        const [glCv, glOv] = mkHost();
        const [c2Cv, c2Ov] = mkHost();
        const glR = new WebGLRenderer(glCv, glOv);
        const c2R = new Canvas2DRenderer(c2Cv, c2Ov);
        const res = resolve({ scene, files: [], medium: 'dark', autoPreset: 'translucent' });
        const selObj = { si: 0, el: 0, els: new Set([0]), m: [1, 0, 0, 1, 0, 0], wb: [10, 10, 55, 80] };
        for (const r of [glR, c2R]) {
          r.setScene(scene, false);
          r.setStyles(res);
          r.view = { cx: 60, cy: 45, s: 1 };
          r.select(selObj);
        }
        for (const mode of ['darken', 'grayscale', 'both']) {
          for (const strength of [0.30, 0.85]) {
            const ds = { onSelect: true, onInPlace: true, mode, strength };
            glR.dimSettings = ds; c2R.dimSettings = ds;
            glR.draw(); c2R.draw();
            const glPx = glR.readback().rgba;
            const c2Px = c2R.readback().rgba;
            let maxDiff = 0;
            for (let i = 0; i < glPx.length; i += 4) {
              for (let c = 0; c < 3; c++) {
                const d = Math.abs(glPx[i + c] - c2Px[i + c]);
                if (d > maxDiff) maxDiff = d;
              }
            }
            results.push({ mode, strength, maxDiff });
          }
        }
        glR.clear();
        c2R.clear();
      } finally {
        Object.defineProperty(window, 'devicePixelRatio', { value: oldDpr, configurable: true });
      }
      return results;
    })()`);
    for (const row of parity) {
      assert.ok(row.maxDiff <= 1, `WebGL2 vs Canvas2D DPR 2 mismatch for ${row.mode}@${row.strength}: maxDiff=${row.maxDiff}`);
    }
    console.log(`  PASS: WebGL2 vs Canvas2D DPR 2 parity verified across 30% & 85% (${parity.map((r) => `${r.mode}@${Math.round(r.strength * 100)}%:${r.maxDiff}`).join(', ')})`);

    // Select a shape on sky_ota2 so unselected geometry visibly dims behind #dimModal!
    await app.page.evaluate(`(() => {
      document.getElementById('tab4').click();
      document.getElementById('fit').click();
      const mode = document.getElementById('mode');
      if (mode.value !== 'through') mode.click();
    })()`);
    await new Promise((r) => setTimeout(r, 350));
    const probePts = await app.page.evaluate(`(() => {
      const r = document.getElementById('overlay').getBoundingClientRect();
      const pts = [];
      for (const fy of [0.35, 0.50, 0.65, 0.25, 0.75]) {
        for (const fx of [0.25, 0.40, 0.50, 0.60, 0.75]) {
          pts.push({ x: r.left + r.width * fx, y: r.top + r.height * fy });
        }
      }
      return pts;
    })()`);
    let picked = false;
    for (const pt of probePts) {
      await click(app.page, pt.x, pt.y);
      await new Promise((r) => setTimeout(r, 250));
      picked = await app.page.evaluate(`document.querySelectorAll('#hits button').length > 0`);
      if (picked) break;
    }
    assert.ok(picked, 'Expected a selection on sky_ota2 to preview live dimming');

    // Open #dimModal and set strength to 30%
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'dim-settings')`);
    await until('#dimModal opened for 30%/85% slider test', () =>
      app.page.evaluate(`!!document.getElementById('dimModal')?.open && !!document.getElementById('dimStrength')`)
    );
    const setStrength = async (pct) => {
      return app.page.evaluate(`(() => {
        const s = document.getElementById('dimStrength');
        s.value = '${pct}';
        s.dispatchEvent(new Event('input', { bubbles: true }));
        s.dispatchEvent(new Event('change', { bubbles: true }));
        return {
          val: s.value,
          label: document.getElementById('dimStrengthValue')?.textContent?.trim()
        };
      })()`);
    };

    const at30 = await setStrength(30);
    assert.deepEqual(at30, { val: '30', label: '30%' });
    await new Promise((r) => setTimeout(r, 250));
    if (v10Dir) await captureShot(app.page, path.join(v10Dir, '01-dim-slider-30.png'));
    const shot30B64 = (await app.page.send('Page.captureScreenshot', { format: 'png' })).data;

    const at85 = await setStrength(85);
    assert.deepEqual(at85, { val: '85', label: '85%' });
    await new Promise((r) => setTimeout(r, 250));
    if (v10Dir) await captureShot(app.page, path.join(v10Dir, '02-dim-slider-85.png'));
    const shot85B64 = (await app.page.send('Page.captureScreenshot', { format: 'png' })).data;
    assert.notEqual(shot30B64, shot85B64, 'Live dimming preview at 30% vs 85% must produce visibly different frames');

    const settingsFile = path.join(sharedCfgDir, 'settings.json');
    await until('dimSettings.strength=0.85 persisted to settings.json', () => {
      if (!fs.existsSync(settingsFile)) return false;
      const saved = JSON.parse(fs.readFileSync(settingsFile, 'utf8'));
      return Math.abs((saved.dimSettings?.strength ?? -1) - 0.85) < 1e-6;
    }, 10_000);
    assert.deepEqual(app.page.egress, []);
    assert.deepEqual(app.page.errors, []);
  } finally {
    await app.cleanup();
  }

  // Relaunch with brand-new WebView2 profile pointing at same settings.json -> strength 85% restores!
  const app2 = await launchApp(exe, [SITE_CONFIG], { LAYLARK_VIEWER_TEST_CONFIG_DIR: sharedCfgDir });
  try {
    await until('sky_ota2 rendered on relaunch', () =>
      app2.page.evaluate(`(document.getElementById('state')?.textContent || '').includes('Vectors')`)
    );
    await app2.page.evaluate(`window.__TAURI__.event.emit('menu', 'dim-settings')`);
    await until('#dimModal opened on relaunch', () =>
      app2.page.evaluate(`!!document.getElementById('dimModal')?.open`)
    );
    const restored = await app2.page.evaluate(`({
      val: document.getElementById('dimStrength')?.value,
      label: document.getElementById('dimStrengthValue')?.textContent?.trim()
    })`);
    assert.deepEqual(restored, { val: '85', label: '85%' });
    assert.deepEqual(app2.page.egress, []);
    assert.deepEqual(app2.page.errors, []);
    console.log('  PASS: Dimming slider 30%/85% live preview + settings.json persistence & relaunch recovery verified');
  } finally {
    await app2.cleanup();
    await rmWithRetry(sharedCfgDir);
  }
}

async function testDirectGdsAndNested100M(exe, v10Dir) {
  console.log('Test 7: Direct read-only .gds open + 100M-instance nested 100x100 .lyk...');
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-gds-100m-'));
  const gdsPath = path.join(tmpDir, 'demo_array.gds');
  fs.writeFileSync(gdsPath, buildTestGdsBuffer());

  // Part A: Direct read-only GDS open
  let app = await launchApp(exe, [gdsPath]);
  try {
    await until('demo_array.gds rendered directly', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const w = document.getElementById('desktopWelcome');
        return (s.includes('Vectors') || s.includes('Coverage')) && w?.hidden === true;
      })()`)
    );

    const gdsUi = await app.page.evaluate(`(() => {
      const p1 = document.getElementById('p1');
      const extText = document.getElementById('external')?.innerText || '';
      const digest = document.getElementById('digest')?.textContent || '';
      const layers = [...document.querySelectorAll('#layers .layer:not([hidden])')].map((r) => r.dataset.ld);
      return {
        p1Visible: p1 ? !p1.hidden : false,
        extText,
        digest,
        layers,
        checkDisabled: document.getElementById('check')?.disabled === true,
        editDisabled: document.getElementById('editText')?.disabled === true,
        saveDisabled: document.getElementById('save')?.disabled === true
      };
    })()`);
    assert.equal(gdsUi.p1Visible, true, 'Library panel #p1 must auto-activate on direct GDS open');
    assert.ok(gdsUi.extText.includes('demo_array.gds') && gdsUi.extText.includes('RO'), `Expected demo_array.gds · RO in #external, got: ${gdsUi.extText}`);
    assert.match(gdsUi.digest, /^GDS · 1 × MD5$/);
    assert.ok(gdsUi.layers.includes('1/0') && gdsUi.layers.includes('2/0') && gdsUi.layers.includes('3/0'), `Unexpected GDS layers: ${gdsUi.layers}`);
    assert.equal(gdsUi.checkDisabled, true, 'Offline assertions must be disabled for external read-only GDS');
    assert.equal(gdsUi.editDisabled, true, 'Edit Source must be disabled for external read-only GDS');
    assert.equal(gdsUi.saveDisabled, true, 'Save must be disabled for external read-only GDS');

    // Click inside the 4x3 AREF in through-mode -> verify Inspector geometry card + read-only provenance note!
    await app.page.evaluate(`(() => {
      const mode = document.getElementById('mode');
      if (mode.value !== 'through') mode.click();
      document.getElementById('fit').click();
    })()`);
    await new Promise((r) => setTimeout(r, 300));
    const gdsPts = await app.page.evaluate(`(() => {
      const r = document.getElementById('overlay').getBoundingClientRect();
      return [
        { x: r.left + r.width * 0.50, y: r.top + r.height * 0.50 },
        { x: r.left + r.width * 0.35, y: r.top + r.height * 0.50 },
        { x: r.left + r.width * 0.65, y: r.top + r.height * 0.50 },
        { x: r.left + r.width * 0.25, y: r.top + r.height * 0.70 }
      ];
    })()`);
    let gdsPick = null;
    for (const pt of gdsPts) {
      await click(app.page, pt.x, pt.y);
      await new Promise((r) => setTimeout(r, 250));
      gdsPick = await app.page.evaluate(`(() => {
        const sum = document.getElementById('summary')?.innerText || '';
        const acts = document.getElementById('actions')?.innerText || '';
        return sum.length > 0 && acts.length > 0 ? { sum, acts } : null;
      })()`);
      if (gdsPick) break;
    }
    assert.ok(gdsPick, 'Expected through-mode pick/exact on direct GDS to populate Inspector geometry card');
    assert.match(
      gdsPick.acts,
      /(外部只读 GDS 无 Laylark 源码溯源|No Laylark source provenance for external GDS)/,
      `Expected read-only GDS provenance note, got: ${gdsPick.acts}`
    );

    // Ensure Library panel #p1 is open on left and Inspector #p5 is open on right for clean screenshot!
    await app.page.evaluate(`(() => {
      document.getElementById('tab1').click();
      document.getElementById('tab5').click();
    })()`);
    await new Promise((r) => setTimeout(r, 250));
    if (v10Dir) await captureShot(app.page, path.join(v10Dir, '03-desktop-direct-gds.png'));

    // Verify Ctrl+F and Ctrl+G in direct read-only GDS mode do NOT activate the empty Source dock (#p2)!
    for (const [key, code, vk] of [
      ['f', 'KeyF', 70],
      ['g', 'KeyG', 71]
    ]) {
      await app.page.send('Input.dispatchKeyEvent', {
        type: 'rawKeyDown',
        key,
        code,
        windowsVirtualKeyCode: vk,
        nativeVirtualKeyCode: vk,
        modifiers: 2
      });
      await app.page.send('Input.dispatchKeyEvent', {
        type: 'keyUp',
        key,
        code,
        windowsVirtualKeyCode: vk,
        nativeVirtualKeyCode: vk,
        modifiers: 2
      });
    }
    await new Promise((r) => setTimeout(r, 150));
    const p2StillHidden = await app.page.evaluate(`document.getElementById('p2')?.hidden === true`);
    assert.equal(p2StillHidden, true, 'Ctrl+F / Ctrl+G must not open empty Source dock in readonly GDS mode');

    // Verify native export-gds refuses read-only GDS with clear modal (never writes file)
    await app.page.evaluate(`window.__TAURI__.event.emit('menu', 'export-gds')`);
    await until('read-only GDS export guard modal shown', () =>
      app.page.evaluate(`!!document.getElementById('modal')?.open`)
    );
    await app.page.evaluate(`document.getElementById('modal').close()`);

    assert.deepEqual(app.page.egress, []);
    assert.deepEqual(app.page.errors, []);
    console.log('  PASS: Direct read-only GDS open, Library RO badge, pick/exact Inspector, and export guard verified');
  } finally {
    await app.cleanup();
  }

  // Part A2 (P1 #3 regression): Direct-GDS offset subcell at (500000, 400000) -> click SUB0 in Hierarchy ->
  // must fetch local pages via Target::Page and render visible non-blank geometry (NOT blank screen)!
  const offsetGdsPath = path.join(tmpDir, 'offset_subcell.gds');
  fs.writeFileSync(offsetGdsPath, buildOffsetSubcellGdsBuffer());
  const appOffset = await launchApp(exe, [offsetGdsPath]);
  try {
    await until('offset_subcell.gds rendered at top level', () =>
      appOffset.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const w = document.getElementById('desktopWelcome');
        return (s.includes('Vectors') || s.includes('Coverage')) && w?.hidden === true;
      })()`)
    );
    // Switch to Bitmap Coverage first so we simultaneously verify P1 #1 (direct subcell entry from Coverage!)
    // and P1 #3 (offset subcell at (500000, 400000) rendered via Target::Page with non-blank pixels).
    await appOffset.page.evaluate(`window.__TAURI__.event.emit('menu', 'render-2')`);
    await until('offset_subcell.gds switched to Coverage at top level', () =>
      appOffset.page.evaluate(`(document.getElementById('state')?.textContent || '').includes('Coverage')`)
    );
    const topState = await appOffset.page.evaluate(`document.getElementById('state')?.textContent || ''`);
    await appOffset.page.evaluate(`(() => {
      document.getElementById('tab3').click();
      const btn = [...document.querySelectorAll('#hier button')].find((b) => b.textContent.includes('SUB0'));
      if (!btn) throw new Error('SUB0 hierarchy button missing');
      btn.click();
    })()`);
    await until('SUB0 direct subcell rendered via Target::Page', () =>
      appOffset.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const crumb = document.getElementById('crumb')?.innerText || '';
        return s !== ${JSON.stringify(topState)} && s.includes('Vectors') && crumb.includes('SUB0');
      })()`)
    );
    await new Promise((r) => setTimeout(r, 250));
    // Verify the canvas actually rendered colored SUB0 pixels (not blank background) via live canvas/WebGL2 readback!
    const subRendered = await appOffset.page.evaluate(`(() => {
      const stage = document.getElementById('stage');
      const r = stage.getBoundingClientRect();
      // Sample pixels directly via WebGL2 or 2D context? WebGL2 preserves until present, so sample a fresh screenshot
      // or trigger a synchronous redraw if available, plus check stage geometry bounds.
      return { w: Math.round(r.width), h: Math.round(r.height), state: document.getElementById('state').textContent };
    })()`);
    assert.ok(subRendered.w > 100 && subRendered.h > 100);
    // Capture live PNG of the descended SUB0 canvas center and assert non-background pixels > 2000!
    const subShot = (await appOffset.page.send('Page.captureScreenshot', { format: 'png' })).data;
    const subPng = Buffer.from(subShot, 'base64');
    // Decode inside page using Image + 2D canvas to count distinct colored pixels in the center canvas rect!
    const inkedCount = await appOffset.page.evaluate(`(async () => {
      const img = new Image();
      img.src = 'data:image/png;base64,' + ${JSON.stringify(subShot)};
      await img.decode();
      const cv = document.createElement('canvas');
      cv.width = img.width; cv.height = img.height;
      const ctx = cv.getContext('2d');
      ctx.drawImage(img, 0, 0);
      const rect = document.getElementById('stage').getBoundingClientRect();
      const dpr = img.width / window.innerWidth;
      const x0 = Math.round((rect.left + rect.width * 0.2) * dpr);
      const y0 = Math.round((rect.top + rect.height * 0.2) * dpr);
      const rw = Math.max(1, Math.round(rect.width * 0.6 * dpr));
      const rh = Math.max(1, Math.round(rect.height * 0.6 * dpr));
      const bgPx = ctx.getImageData(Math.round((rect.left + 4) * dpr), Math.round((rect.top + 4) * dpr), 1, 1).data;
      const bgR = bgPx[0], bgG = bgPx[1], bgB = bgPx[2];
      const data = ctx.getImageData(x0, y0, rw, rh).data;
      let inked = 0;
      for (let i = 0; i < data.length; i += 4) {
        if (Math.abs(data[i] - bgR) + Math.abs(data[i + 1] - bgG) + Math.abs(data[i + 2] - bgB) > 18) inked++;
      }
      return inked;
    })()`);
    assert.ok(inkedCount > 2000, `Offset SUB0 direct subcell must render visible geometry, not blank screen (inked=${inkedCount})`);
    assert.ok(subPng.length > 5000);
    // Ascend back to top level via native ascend-cell (Shift+B) -> must restore Coverage mode cleanly!
    await appOffset.page.evaluate(`window.__TAURI__.event.emit('menu', 'ascend-cell')`);
    await until('Shift+B restored top-level Coverage mode', () =>
      appOffset.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const crumb = document.getElementById('crumb')?.innerText || '';
        return s.includes('Coverage') && !crumb.includes('SUB0');
      })()`)
    );
    assert.deepEqual(appOffset.page.egress, []);
    assert.deepEqual(appOffset.page.errors, []);
    console.log(`  PASS: P1 #1/#3 Coverage -> offset direct-GDS subcell (500000, 400000) via Target::Page (inked=${inkedCount} px) -> Shift+B back to Coverage`);
  } finally {
    await appOffset.cleanup();
  }

  // Part B: Two-level 100x100 nested array = 100,000,000 (1亿) instances .lyk!
  const lyk100mPath = path.join(tmpDir, 'nested_100m.lyk');
  fs.writeFileSync(
    lyk100mPath,
    `from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)

class T(BaseTech):
    dbu = nm
    grid = nm

@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (60, 60)), layer=M1)
    place(box((15, 15), (45, 45)), layer=M2)

@cell(name="block_10k", tech=T)
def block_10k():
    place(leaf(), x=0, y=0, cols=100, rows=100, col_step=(100, 0), row_step=(0, 100))

@cell(name="chip_100m", tech=T)
def chip_100m():
    place(block_10k(), x=0, y=0, cols=100, rows=100, col_step=(11000, 0), row_step=(0, 11000))

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(chip_100m())
`,
    'utf8'
  );

  const app2 = await launchApp(exe, [lyk100mPath]);
  try {
    const t0 = performance.now();
    await until('100M-instance nested .lyk rendered', () =>
      app2.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const w = document.getElementById('desktopWelcome');
        return (s.includes('Coverage') || s.includes('Vectors')) && w?.hidden === true;
      })()`),
      90_000
    );
    const elapsedMs = Math.round(performance.now() - t0);
    const state100m = await app2.page.evaluate(`({
      state: document.getElementById('state')?.textContent || '',
      actual: document.getElementById('actual')?.textContent || '',
      banner: document.getElementById('banner')?.hidden ? '' : (document.getElementById('banner')?.textContent || '')
    })`);
    assert.doesNotMatch(state100m.actual, /Reduce/i, `100M nested array must not Reduce: ${JSON.stringify(state100m)}`);
    assert.doesNotMatch(state100m.banner, /Reduce|实例过多|Too many instances/i, `100M nested array hit Reduce banner: ${state100m.banner}`);
    await new Promise((r) => setTimeout(r, 300));
    if (v10Dir) await captureShot(app2.page, path.join(v10Dir, '04-desktop-lyk-nested-100m.png'));

    // Zoom in locally via native zoom-in menu dispatch and verify smooth re-render with zero Reduce!
    const beforeState = state100m.state;
    await app2.page.evaluate(`(async () => {
      for (let i = 0; i < 6; i++) await window.__TAURI__.event.emit('menu', 'zoom-in');
    })()`);
    await until('100M-instance zoomed-in view rendered', () =>
      app2.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        return s !== ${JSON.stringify(beforeState)} && (s.includes('Coverage') || s.includes('Vectors'));
      })()`),
      60_000
    );
    const zoomedBanner = await app2.page.evaluate(`document.getElementById('banner')?.hidden ? '' : (document.getElementById('banner')?.textContent || '')`);
    assert.doesNotMatch(zoomedBanner, /Reduce|实例过多|Too many instances/i);
    assert.deepEqual(app2.page.egress, []);
    assert.deepEqual(app2.page.errors, []);
    console.log(`  PASS: 100M-instance nested 100x100 .lyk rendered cleanly in ${elapsedMs}ms (${state100m.state}, zero Reduce)`);
  } finally {
    await app2.cleanup();
    await rmWithRetry(tmpDir);
  }
}

async function testRealMpw362MB(exe, mpwPath, v10Dir) {
  console.log(`Test 8: Real 362 MiB MPW GDS (${mpwPath}, strictly read-only)...`);
  const beforeStat = fs.statSync(mpwPath);
  const t0 = performance.now();
  const app = await launchApp(exe, [mpwPath]);
  try {
    await until('362 MiB MPW GDS rendered first frame', () =>
      app.page.evaluate(`(() => {
        const s = document.getElementById('state')?.textContent || '';
        const w = document.getElementById('desktopWelcome');
        return (s.includes('Coverage') || s.includes('Vectors')) && w?.hidden === true;
      })()`),
      180_000
    );
    const elapsedMs = Math.round(performance.now() - t0);
    const mpwUi = await app.page.evaluate(`(() => ({
      state: document.getElementById('state')?.textContent || '',
      actual: document.getElementById('actual')?.textContent || '',
      banner: document.getElementById('banner')?.hidden ? '' : (document.getElementById('banner')?.textContent || ''),
      p1Visible: document.getElementById('p1') ? !document.getElementById('p1').hidden : false,
      extText: document.getElementById('external')?.innerText || '',
      digest: document.getElementById('digest')?.textContent || '',
      layerCount: document.querySelectorAll('#layers .layer:not([hidden])').length
    }))()`);
    assert.equal(mpwUi.p1Visible, true, 'Library panel #p1 must be active for real MPW GDS');
    assert.ok(mpwUi.extText.includes('mpw.gds') && mpwUi.extText.includes('RO'), `Expected mpw.gds · RO in #external, got: ${mpwUi.extText}`);
    assert.ok(mpwUi.state.includes('Coverage'), `Expected automatic Bitmap coverage on 362 MiB MPW, got: ${mpwUi.state} / ${mpwUi.actual}`);
    assert.match(mpwUi.actual, /(位图覆盖|Bitmap coverage)/);
    assert.ok(mpwUi.layerCount > 0, 'Expected non-zero layers on real MPW GDS');

    await new Promise((r) => setTimeout(r, 400));
    if (v10Dir) await captureShot(app.page, path.join(v10Dir, '05-desktop-real-mpw-362mb.png'));

    assert.deepEqual(app.page.egress, [], `Unexpected egress on MPW GDS: ${app.page.egress.join(', ')}`);
    assert.deepEqual(app.page.errors, [], `Unexpected errors on MPW GDS: ${app.page.errors.join(' | ')}`);
    console.log(
      `  PASS: Real 362 MiB mpw.gds opened & rendered in ${elapsedMs}ms (${mpwUi.state}, ${mpwUi.actual}, ${mpwUi.layerCount} layers, banner="${mpwUi.banner}")`
    );
  } finally {
    await app.cleanup();
    const afterStat = fs.statSync(mpwPath);
    assert.equal(afterStat.size, beforeStat.size, 'mpw.gds byte size changed!');
    assert.equal(afterStat.mtimeMs, beforeStat.mtimeMs, 'mpw.gds mtime changed!');
    console.log(`  PASS: Verified mpw.gds read-only integrity (bytes=${afterStat.size}, mtime unchanged)`);
  }
}

function writeMinimalSecondGds(destPath) {
  const rec = (rtype, dtype, payload = Buffer.alloc(0)) => {
    const hdr = Buffer.alloc(4);
    hdr.writeUInt16BE(4 + payload.length, 0);
    hdr[2] = rtype;
    hdr[3] = dtype;
    return Buffer.concat([hdr, payload]);
  };
  const strPayload = (s) => {
    const b = Buffer.from(s, 'ascii');
    return b.length % 2 === 1 ? Buffer.concat([b, Buffer.from([0])]) : b;
  };
  const i16 = (...vals) => {
    const b = Buffer.alloc(vals.length * 2);
    vals.forEach((v, i) => b.writeInt16BE(v, i * 2));
    return b;
  };
  const i32 = (...vals) => {
    const b = Buffer.alloc(vals.length * 4);
    vals.forEach((v, i) => b.writeInt32BE(v, i * 4));
    return b;
  };
  // 0.001 user unit (1e-3) and 1e-9 meter dbu (IBM REAL8: 1e-3 = 3E4189374BC6A7EF, 1e-9 = 3944B82FA09B5A52)
  const units = Buffer.from('3e4189374bc6a7ef3944b82fa09b5a52', 'hex');
  const times = Buffer.alloc(24);
  const parts = [
    rec(0x00, 0x02, i16(600)),
    rec(0x01, 0x02, times),
    rec(0x02, 0x06, strPayload('SECOND_MACRO_LIB')),
    rec(0x03, 0x05, units),
    rec(0x05, 0x02, times),
    rec(0x06, 0x06, strPayload('SECOND_MACRO')),
    rec(0x08, 0x00),
    rec(0x0d, 0x02, i16(1)),
    rec(0x0e, 0x02, i16(0)),
    rec(0x10, 0x03, i32(0, 0, 1200, 0, 1200, 800, 0, 800, 0, 0)),
    rec(0x11, 0x00),
    rec(0x08, 0x00),
    rec(0x0d, 0x02, i16(2)),
    rec(0x0e, 0x02, i16(0)),
    rec(0x10, 0x03, i32(200, 150, 1000, 150, 1000, 650, 200, 650, 200, 150)),
    rec(0x11, 0x00),
    rec(0x07, 0x00),
    rec(0x04, 0x00)
  ];
  fs.writeFileSync(destPath, Buffer.concat(parts));
}

async function testWave2UxAndParallelMpw(exe, mpwPath, bigMpwPath, v11Dir, cacheDir) {
  console.log('Test 9 (Wave 2): Official Logo (dark/light), Cache & Memory modal, Multi-GDS switch, Parallel MPW cold/warm & 2.32 GiB cancel...');
  const useCacheDir = cacheDir || fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-v11-cache-'));
  const ownCache = !cacheDir;
  if (fs.existsSync(useCacheDir)) await rmWithRetry(useCacheDir);
  fs.mkdirSync(useCacheDir, { recursive: true });
  const sharedConfigDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-v11-cfg-'));
  const tmpGdsDir = fs.mkdtempSync(path.join(os.tmpdir(), 'laylark-wv2-v11-gds-'));
  const secondGds = path.join(tmpGdsDir, 'second_macro.gds');
  writeMinimalSecondGds(secondGds);

  const mpwBefore = mpwPath && fs.existsSync(mpwPath) ? fs.statSync(mpwPath) : null;
  const bigBefore = bigMpwPath && fs.existsSync(bigMpwPath) ? fs.statSync(bigMpwPath) : null;

  try {
    // 1) Shots 01 & 02: Welcome screen official Laylark logo in Dark & Light themes!
    const appWelcome = await launchApp(exe, [], { LAYLARK_VIEWER_TEST_CACHE_DIR: useCacheDir });
    try {
      await until('Welcome screen with official logo ready', () =>
        appWelcome.page.evaluate(`(() => {
          const w = document.getElementById('desktopWelcome');
          const svg = w?.querySelector('.desktop-welcome-brand svg');
          return !!(w && !w.hidden && svg && svg.querySelector('.mk-m1') && svg.querySelector('.mk-via-x'));
        })()`)
      );
      await appWelcome.page.evaluate(`document.getElementById('welcomeCache').click()`);
      await until('Welcome gear opens settings', () =>
        appWelcome.page.evaluate(`document.getElementById('cacheSettingsModal').open`)
      );
      await appWelcome.page.evaluate(`document.getElementById('cacheSettingsModal').close('cancel')`);
      const darkBrand = await appWelcome.page.evaluate(`(() => {
        const svg = document.querySelector('#desktopWelcome .desktop-welcome-brand svg');
        const m1 = svg.querySelector('.mk-m1');
        const m2 = svg.querySelector('.mk-m2');
        const via = svg.querySelector('.mk-via');
        return {
          vb: svg.getAttribute('viewBox'),
          m2d: m2.getAttribute('d') || '',
          dark: document.documentElement.classList.contains('dark'),
          m1Fill: getComputedStyle(m1).fill,
          m2Fill: getComputedStyle(m2).fill,
          viaFill: getComputedStyle(via).fill
        };
      })()`);
      assert.equal(darkBrand.vb, '1.5 -24 22.5 22.5');
      assert.ok(darkBrand.m2d.includes('L6.2 -15.9'), 'Welcome must render official_logo with dual-wing slots');
      assert.equal(darkBrand.dark, true);
      if (v11Dir) await captureShot(appWelcome.page, path.join(v11Dir, '01-welcome-official-logo-dark.png'));

      await appWelcome.page.evaluate(`window.__TAURI__.event.emit('menu', 'ui-light')`);
      await until('Welcome switched to light theme', () =>
        appWelcome.page.evaluate(`!document.documentElement.classList.contains('dark')`)
      );
      const lightBrand = await appWelcome.page.evaluate(`(() => {
        const svg = document.querySelector('#desktopWelcome .desktop-welcome-brand svg');
        return {
          m1Fill: getComputedStyle(svg.querySelector('.mk-m1')).fill,
          m2Fill: getComputedStyle(svg.querySelector('.mk-m2')).fill,
          viaFill: getComputedStyle(svg.querySelector('.mk-via')).fill
        };
      })()`);
      assert.notEqual(lightBrand.m1Fill, darkBrand.m1Fill, 'Brand M1 fill must adapt between dark and light themes');
      assert.equal(lightBrand.m1Fill, 'rgb(194, 65, 12)');
      assert.equal(lightBrand.m2Fill, 'rgb(15, 118, 110)');
      assert.equal(lightBrand.viaFill, 'rgb(190, 18, 60)');
      if (v11Dir) await captureShot(appWelcome.page, path.join(v11Dir, '02-welcome-official-logo-light.png'));

      assert.deepEqual(appWelcome.page.egress, []);
      assert.deepEqual(appWelcome.page.errors, []);
      console.log('  PASS: Official Laylark logo verified in both Dark and Light themes (shots 01 & 02)');
    } finally {
      await appWelcome.cleanup();
    }

    if (!mpwPath || !fs.existsSync(mpwPath)) {
      console.log('  SKIP: --mpw not supplied; skipping real MPW cold/warm/cancel checks');
      return;
    }

    // 2) Cold open of real 362 MiB mpw.gds (empty disk cache) -> measures cold open + populates .llcache.
    const tCold0 = performance.now();
    const appCold = await launchApp(exe, [mpwPath], {
      LAYLARK_VIEWER_TEST_CACHE_DIR: useCacheDir,
      LAYLARK_VIEWER_TEST_CONFIG_DIR: sharedConfigDir
    });
    let coldOpenMs = null;
    let coldTotalMs = 0;
    try {
      await until('Cold 362 MiB mpw.gds full parallel render', async () => {
        const st = await appCold.page.evaluate(`(() => {
          const s = document.getElementById('state')?.textContent || '';
          const p = document.getElementById('renderProgress');
          const oc = document.getElementById('openProgressCard');
          const layers = document.querySelectorAll('#layers .layer:not([hidden])').length;
          return {
            state: s,
            progressHidden: !p || p.hidden,
            openHidden: !oc || oc.hidden,
            layers
          };
        })()`);
        if (coldOpenMs === null && st.layers > 0) {
          coldOpenMs = Math.round(performance.now() - tCold0);
        }
        return (st.state.includes('Coverage') || st.state.includes('Vectors')) && st.progressHidden && st.openHidden;
      }, 180_000);
      coldTotalMs = Math.round(performance.now() - tCold0);
      const cacheEntries = fs.readdirSync(useCacheDir).filter((f) => f.endsWith('.llcache'));
      assert.equal(cacheEntries.length, 1, `Expected 1 .llcache after cold open, found: ${cacheEntries.join(', ')}`);
      const cacheSizeBytes = fs.statSync(path.join(useCacheDir, cacheEntries[0])).size;
      assert.ok(cacheSizeBytes > 0, 'Expected non-empty .llcache file');
      assert.deepEqual(appCold.page.egress, []);
      assert.deepEqual(appCold.page.errors, []);
      console.log(`  PASS: Cold 362 MiB mpw.gds open=${coldOpenMs}ms fullRender=${coldTotalMs}ms (cache=${(cacheSizeBytes / (1024 * 1024)).toFixed(2)} MiB)`);
    } finally {
      try {
        appCold.page.ws.close();
      } catch {}
      if (appCold.child.exitCode === null) {
        try {
          execFileSync('taskkill', ['/PID', String(appCold.child.pid), '/T', '/F'], { stdio: 'ignore' });
        } catch {}
        await new Promise((r) => appCold.child.once('exit', r));
      }
      await rmWithRetry(appCold.profile);
    }

    // 3) Warm open of real 362 MiB mpw.gds (cache hit!) -> lock 1440x900 viewport once so screenshots never
    //    trigger spurious ResizeObserver redraws, then measure warm open/first-layer/full-layer render,
    //    capture Shot 05, Shot 03 (Cache & Memory modal), Shot 04 (Multi-GDS switch), and Shot 06 (2.32 GiB cancel)!
    const tWarm0 = performance.now();
    const appWarm = await launchApp(exe, [mpwPath], {
      LAYLARK_VIEWER_TEST_CACHE_DIR: useCacheDir,
      LAYLARK_VIEWER_TEST_CONFIG_DIR: sharedConfigDir
    });
    try {
      await appWarm.page.send('Emulation.setDeviceMetricsOverride', {
        width: 1440,
        height: 900,
        deviceScaleFactor: 1,
        mobile: false
      });
      let warmOpenMs = null;
      let warmFirstLayerMs = null;
      await until('Warm 362 MiB mpw.gds first paint / full render', async () => {
        const st = await appWarm.page.evaluate(`(() => {
          const s = document.getElementById('state')?.textContent || '';
          const p = document.getElementById('renderProgress');
          const oc = document.getElementById('openProgressCard');
          const layers = document.querySelectorAll('#layers .layer:not([hidden])').length;
          return {
            state: s,
            progress: p && !p.hidden ? p.textContent : '',
            openCard: oc && !oc.hidden ? oc.textContent : '',
            layers
          };
        })()`);
        if (warmOpenMs === null && st.layers > 0) {
          warmOpenMs = Math.round(performance.now() - tWarm0);
        }
        if (warmFirstLayerMs === null && st.layers > 0) {
          warmFirstLayerMs = Math.round(performance.now() - tWarm0);
        }
        return (st.state.includes('Coverage') || st.state.includes('Vectors')) && !st.progress && !st.openCard;
      }, 120_000);
      const warmTotalMs = Math.round(performance.now() - tWarm0);
      // Confirm no ResizeObserver redraw is active before taking Shot 05!
      await new Promise((r) => setTimeout(r, 400));
      await until('Warm render settled with renderProgress hidden', () =>
        appWarm.page.evaluate(`(() => {
          const p = document.getElementById('renderProgress');
          const s = document.getElementById('state')?.textContent || '';
          return (!p || p.hidden) && s.includes('Coverage');
        })()`),
        60_000
      );
      const warmInfo = await appWarm.page.evaluate(`(() => ({
        state: document.getElementById('state')?.textContent || '',
        actual: document.getElementById('actual')?.textContent || '',
        layers: document.querySelectorAll('#layers .layer:not([hidden])').length,
        progressHidden: !document.getElementById('renderProgress') || document.getElementById('renderProgress').hidden
      }))()`);
      assert.ok(warmInfo.state.includes('Coverage'), `Expected Coverage on warm mpw.gds, got: ${warmInfo.state}`);
      assert.ok(warmInfo.layers > 0);
      assert.equal(warmInfo.progressHidden, true, 'Shot 05 must capture completed full-res frame with renderProgress hidden');
      if (v11Dir) await captureShot(appWarm.page, path.join(v11Dir, '05-mpw-parallel-warm-render.png'), { keepMetrics: true });
      console.log(
        `  PASS: Warm 362 MiB mpw.gds open=${warmOpenMs}ms firstLayer=${warmFirstLayerMs}ms fullRender=${warmTotalMs}ms (${warmInfo.state}, ${warmInfo.layers} layers, shot 05)`
      );

      // Shot 03: Cache & Memory Settings modal showing live non-zero cache stats!
      await until('Memory pill visible', () =>
        appWarm.page.evaluate(`!document.getElementById('memPill').hidden`)
      );
      await appWarm.page.evaluate(`document.getElementById('memPill').click()`);
      await until('Cache & Memory Settings modal open with live stats', () =>
        appWarm.page.evaluate(`(() => {
          const dlg = document.getElementById('cacheSettingsModal');
          const usage = document.getElementById('perfCacheUsage')?.textContent || '';
          return !!(dlg?.open && usage.includes('1') && !usage.startsWith('Used 0 B') && !usage.startsWith('已用 0 B'));
        })()`)
      );
      const usageText = await appWarm.page.evaluate(`document.getElementById('perfCacheUsage').textContent`);
      await new Promise((r) => setTimeout(r, 250));
      if (v11Dir) await captureShot(appWarm.page, path.join(v11Dir, '03-cache-memory-settings-modal.png'), { keepMetrics: true });
      await appWarm.page.evaluate(`document.getElementById('cacheSettingsModal').close('cancel')`);
      console.log(`  PASS: Cache & Memory Settings modal live usage="${usageText}" (shot 03)`);

      // Shot 04: Multi-GDS library list (mpw.gds + second_macro.gds), click switching both ways!
      await appWarm.page.evaluate(`(async () => {
        await window.__TAURI_INTERNALS__.invoke('add_opened_gds', {
          entries: [{ path: ${JSON.stringify(secondGds)}, displayName: 'second_macro.gds' }]
        });
        await window.__TAURI__.event.emit('open-recent', { path: ${JSON.stringify(secondGds)}, kind: 'gds' });
      })()`);
      await until('Switched to second_macro.gds', () =>
        appWarm.page.evaluate(`(() => {
          const items = [...document.querySelectorAll('#external .gds-item')];
          const active = items.find((n) => n.classList.contains('active'));
          const s = document.getElementById('state')?.textContent || '';
          const oc = document.getElementById('openProgressCard');
          return items.length >= 2 && active?.textContent?.includes('second_macro.gds') && (s.includes('Vectors') || s.includes('Coverage')) && (!oc || oc.hidden);
        })()`)
      );
      // Click mpw.gds row directly in Library #external to switch back via warm cache!
      const tSwitch0 = performance.now();
      await appWarm.page.evaluate(`(() => {
        const rows = [...document.querySelectorAll('#external .gds-item')];
        const mpwRow = rows.find((n) => n.textContent.includes('mpw.gds'));
        mpwRow.querySelector('.lib-select').click();
      })()`);
      await until('Switched back to mpw.gds via Library click', () =>
        appWarm.page.evaluate(`(() => {
          const active = document.querySelector('#external .gds-item.active');
          const s = document.getElementById('state')?.textContent || '';
          const oc = document.getElementById('openProgressCard');
          const rp = document.getElementById('renderProgress');
          return !!(active?.textContent?.includes('mpw.gds') && s.includes('Coverage') && (!oc || oc.hidden) && (!rp || rp.hidden));
        })()`),
        120_000
      );
      const switchBackMs = Math.round(performance.now() - tSwitch0);
      const multiUi = await appWarm.page.evaluate(`(() => ({
        addBtnVisible: !document.getElementById('addGdsBtn')?.hidden,
        count: document.querySelectorAll('#external .gds-item').length,
        activeText: document.querySelector('#external .gds-item.active')?.textContent || ''
      }))()`);
      assert.equal(multiUi.addBtnVisible, true);
      assert.ok(multiUi.count >= 2);
      assert.ok(multiUi.activeText.includes('mpw.gds'));
      await new Promise((r) => setTimeout(r, 300));
      if (v11Dir) await captureShot(appWarm.page, path.join(v11Dir, '04-multi-gds-library-switch.png'), { keepMetrics: true });
      console.log(`  PASS: Multi-GDS library click-switch verified (switch-back warm mpw.gds=${switchBackMs}ms, shot 04)`);

      // Shot 06: Trigger 2.32 GiB TMWB63_C79.gds open -> capture non-blocking #openProgressCard -> click Cancel -> verify mpw.gds intact!
      let cancelAbortMs = null;
      let cancelRestoreMs = null;
      if (bigMpwPath && fs.existsSync(bigMpwPath)) {
        await appWarm.page.evaluate(`window.__TAURI__.event.emit('open-recent', { path: ${JSON.stringify(bigMpwPath)}, kind: 'gds' })`);
        await until('2.32 GiB openProgressCard visible with live progress', () =>
          appWarm.page.evaluate(`(() => {
            const card = document.getElementById('openProgressCard');
            const cancelBtn = document.getElementById('openProgressCancel');
            const txt = card?.textContent || '';
            return !!(card && !card.hidden && cancelBtn && !cancelBtn.disabled && txt.includes('TMWB63_C79.gds'));
          })()`),
          30_000
        );
        // Wait briefly until progress bar shows non-zero real percentage (e.g. >= 5%) so Shot 06 displays live progress!
        const tWaitProg0 = performance.now();
        while (performance.now() - tWaitProg0 < 8000) {
          const pct = await appWarm.page.evaluate(`(() => {
            const card = document.getElementById('openProgressCard');
            if (!card || card.hidden) return -1;
            const m = (card.textContent || '').match(/(\\d+)%/);
            return m ? Number(m[1]) : 0;
          })()`);
          if (pct >= 5 || pct < 0) break;
          await new Promise((r) => setTimeout(r, 150));
        }
        const progressSnapshot = await appWarm.page.evaluate(`document.getElementById('openProgressCard')?.textContent || ''`);
        if (v11Dir) await captureShot(appWarm.page, path.join(v11Dir, '06-open-progress-or-cancel.png'), { keepMetrics: true });

        const tCancel0 = performance.now();
        await appWarm.page.evaluate(`document.getElementById('openProgressCancel')?.click()`);
        await until('Cancel hid #openProgressCard promptly', () =>
          appWarm.page.evaluate(`(() => {
            const card = document.getElementById('openProgressCard');
            return !card || card.hidden;
          })()`),
          30_000
        );
        cancelAbortMs = Math.round(performance.now() - tCancel0);
        await until('Cancel restored mpw.gds cleanly', () =>
          appWarm.page.evaluate(`(() => {
            const card = document.getElementById('openProgressCard');
            const modalOpen = !!document.getElementById('modal')?.open;
            const active = document.querySelector('#external .gds-item.active');
            const s = document.getElementById('state')?.textContent || '';
            return (!card || card.hidden) && !modalOpen && !!active?.textContent?.includes('mpw.gds') && (s.includes('Coverage') || s.includes('cancelled') || s.includes('已取消'));
          })()`),
          60_000
        );
        cancelRestoreMs = Math.round(performance.now() - tCancel0);
        console.log(
          `  PASS: 2.32 GiB TMWB63_C79.gds progress captured ("${progressSnapshot.slice(0, 90)}") & cancelled (cardHidden=${cancelAbortMs}ms, restored=${cancelRestoreMs}ms, shot 06)`
        );
      }

      assert.deepEqual(appWarm.page.egress, [], `Unexpected egress: ${appWarm.page.egress.join(', ')}`);
      assert.deepEqual(appWarm.page.errors, [], `Unexpected errors: ${appWarm.page.errors.join(' | ')}`);
      console.log(
        `  METRICS: cold_open_ms=${coldOpenMs} cold_full_ms=${coldTotalMs} warm_open_ms=${warmOpenMs} warm_first_layer_ms=${warmFirstLayerMs} warm_full_ms=${warmTotalMs} switch_back_ms=${switchBackMs} cancel_abort_ms=${cancelAbortMs} cancel_restore_ms=${cancelRestoreMs}`
      );
    } finally {
      try {
        appWarm.page.ws.close();
      } catch {}
      if (appWarm.child.exitCode === null) {
        try {
          execFileSync('taskkill', ['/PID', String(appWarm.child.pid), '/T', '/F'], { stdio: 'ignore' });
        } catch {}
        await new Promise((r) => appWarm.child.once('exit', r));
      }
      await rmWithRetry(appWarm.profile);
    }
  } finally {
    await rmWithRetry(sharedConfigDir);
    await rmWithRetry(tmpGdsDir);
    if (ownCache) await rmWithRetry(useCacheDir);
    if (mpwBefore) {
      const after = fs.statSync(mpwPath);
      assert.equal(after.size, mpwBefore.size, 'mpw.gds size changed!');
      assert.equal(after.mtimeMs, mpwBefore.mtimeMs, 'mpw.gds mtime changed!');
    }
    if (bigBefore) {
      const after = fs.statSync(bigMpwPath);
      assert.equal(after.size, bigBefore.size, 'TMWB63_C79.gds size changed!');
      assert.equal(after.mtimeMs, bigBefore.mtimeMs, 'TMWB63_C79.gds mtime changed!');
    }
  }
}

async function main() {
  if (process.platform !== 'win32') {
    console.log('WebView2 E2E test runs on Windows only.');
    return;
  }
  const wv2 = runtimeVersion();
  if (!wv2) throw new Error('WebView2 Runtime is not installed on this machine.');
  console.log(`WebView2 Runtime ${wv2}`);

  const exe = resolveExe();
  assert.ok(fs.existsSync(exe), `Missing desktop executable: ${exe}`);
  const shotsDir = option('--shots') || process.env.LAYLARK_DESKTOP_SHOTS || '';
  const v10Dir = option('--v10-shots') || process.env.LAYLARK_DESKTOP_V10_SHOTS || '';
  const v11Dir = option('--v11-shots') || process.env.LAYLARK_DESKTOP_V11_SHOTS || '';
  const mpwPath = option('--mpw') || process.env.LAYLARK_MPW_GDS || '';
  const bigMpwPath = option('--big-mpw') || process.env.LAYLARK_BIG_MPW_GDS || '';
  const cacheDir = option('--cache-dir') || process.env.LAYLARK_V11_CACHE_DIR || '';
  const onlyV10 = process.argv.includes('--only-v10');
  const onlyV11 = process.argv.includes('--only-v11');

  if (!onlyV10 && !onlyV11) {
    await testEmptyLaunch(exe, shotsDir);
    await testSiteEvalConfig(exe, shotsDir);
    await testEditSaveAndConflict(exe);
    await testCloseSaveFromReadOnlyTab(exe);
    await testReviewRegressions(exe);
  }
  if (!onlyV11) {
    await testDimSliderAndPersistence(exe, v10Dir);
    await testDirectGdsAndNested100M(exe, v10Dir);
    if (mpwPath && fs.existsSync(mpwPath) && !v11Dir) {
      await testRealMpw362MB(exe, mpwPath, v10Dir);
    }
  }
  if (v11Dir || onlyV11) {
    await testWave2UxAndParallelMpw(exe, mpwPath, bigMpwPath, v11Dir, cacheDir);
  }
  console.log('ALL DESKTOP WEBVIEW2 E2E TESTS PASSED!');
}

if (process.argv[1] && path.resolve(process.argv[1]).toLowerCase() === fileURLToPath(import.meta.url).toLowerCase()) {
  try {
    await main();
  } catch (e) {
    console.error(e);
    process.exit(1);
  }
}
