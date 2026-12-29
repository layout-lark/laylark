// Real-browser mobile touch gesture & narrow-screen responsive UI verification.
// Run from repository root with Playwright (e.g. NODE_PATH=... LAYLARK_WASM=... node viewer/tests/mobile-browser.mjs [--shots-dir <dir>]).
import { createRequire } from 'node:module';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { readFileSync, mkdirSync, existsSync } from 'node:fs';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import { sample as demoContacts } from '../ui/shells/wasm.js';

function loadPlaywright() {
  const req = createRequire(import.meta.url);
  for (const candidate of ['playwright-core', 'playwright']) {
    try {
      return req(candidate);
    } catch {}
  }
  throw new Error('playwright-core is not resolvable; set NODE_PATH to a directory containing playwright-core.');
}

function parseArgs(argv) {
  const opts = { shotsDir: null };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--shots-dir' && argv[i + 1]) {
      opts.shotsDir = resolve(argv[++i]);
    }
  }
  return opts;
}

function findWasmPath() {
  if (process.env.LAYLARK_WASM && existsSync(process.env.LAYLARK_WASM)) return process.env.LAYLARK_WASM;
  const candidates = [
    'impl/target/wasm32-unknown-unknown/wasm/laylark_wasm.wasm',
    '../laylark-dev/impl/target/wasm32-unknown-unknown/wasm/laylark_wasm.wasm',
    'D:/repositories/laylark-dev/impl/target/wasm32-unknown-unknown/wasm/laylark_wasm.wasm'
  ];
  for (const c of candidates) {
    if (existsSync(c)) return resolve(c);
  }
  throw new Error('LAYLARK_WASM not found; pass LAYLARK_WASM=/path/to/laylark_wasm.wasm');
}

const opts = parseArgs(process.argv.slice(2));
if (opts.shotsDir) mkdirSync(opts.shotsDir, { recursive: true });
const wasmPath = findWasmPath();
const { chromium } = loadPlaywright();

const errors = [];
const server = createServer((req, res) => {
  const path = new URL(req.url, 'http://localhost').pathname;
  const file =
    path === '/'
      ? 'viewer/ui/index.html'
      : path === '/assets/laylark_wasm.wasm'
        ? wasmPath
        : path.startsWith('/assets/')
          ? 'viewer/ui/' + path.slice(8)
          : path.startsWith('/packages/')
            ? path.slice(1)
            : null;
  const type =
    {
      svg: 'image/svg+xml',
      png: 'image/png',
      woff2: 'font/woff2',
      json: 'application/json',
      js: 'text/javascript',
      css: 'text/css',
      wasm: 'application/wasm'
    }[path.split('.').pop()] ?? 'text/html';
  res.setHeader('Content-Type', type + '; charset=utf-8');
  res.setHeader(
    'Content-Security-Policy',
    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; worker-src 'self'; connect-src 'self'; img-src 'self' blob:; frame-src 'self'"
  );
  if (path === '/host') return res.end('<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><style>html,body{margin:0;height:100%;background:#111;display:grid;place-items:center;}</style><title>Embed Host</title>');
  if (path === '/favicon.ico') return res.writeHead(204).end();
  if (!file || !/^[\w./:-]+$/.test(path)) return res.writeHead(404).end();
  try {
    res.end(readFileSync(file));
  } catch {
    res.writeHead(404).end();
  }
});

server.listen(0, '127.0.0.1');
await once(server, 'listening');
const site = 'http://127.0.0.1:' + server.address().port;

const browser = await chromium.launch({
  channel: 'chrome',
  args: ['--enable-unsafe-swiftshader']
});

async function snap(target, name) {
  if (!opts.shotsDir) return;
  const out = join(opts.shotsDir, name);
  await target.screenshot({ path: out });
  console.log('SHOT', out);
}

function attachGuards(page) {
  page.setDefaultTimeout(20000);
  page.on('pageerror', (e) => errors.push('pageerror: ' + e.message));
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push('console: ' + m.text());
  });
  page.on('requestfailed', (r) => errors.push('requestfailed: ' + r.failure()?.errorText + ' ' + r.url()));
  page.on('response', (r) => {
    if (r.status() >= 400) errors.push('http ' + r.status() + ': ' + r.url());
  });
}

async function openSample(page, src = demoContacts) {
  await page.waitForSelector('#desktopWelcome:not([hidden])');
  await page.setInputFiles('#files', {
    name: 'contacts.lyk',
    mimeType: 'text/plain',
    buffer: Buffer.from(src, 'utf8')
  });
  try {
    await page.waitForFunction(
      () =>
        !document.getElementById('startup') &&
        document.getElementById('state')?.textContent?.includes('Vectors') &&
        window.laylarkViewer?.state?.()?.view?.s > 0
    );
  } catch (err) {
    const diag = await page.evaluate(() => ({
      startup: document.getElementById('startup')?.textContent ?? null,
      state: document.getElementById('state')?.textContent ?? null,
      actual: document.getElementById('actual')?.textContent ?? null,
      banner: document.getElementById('banner')?.textContent ?? null,
      view: window.laylarkViewer?.state?.()?.view ?? null
    }));
    console.error('openSample timeout diag:', diag, 'errors:', errors);
    throw err;
  }
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
}

async function cdpTouch(cdp, type, points) {
  await cdp.send('Input.dispatchTouchEvent', {
    type,
    touchPoints: points.map((p) => ({
      x: Math.round(p.x),
      y: Math.round(p.y),
      id: p.id,
      radiusX: 8,
      radiusY: 8,
      force: type === 'touchEnd' ? 0 : 1
    }))
  });
}

async function cdpPinchAndPan(cdp, f1Start, f2Start, f1End, f2End, steps = 8) {
  await cdpTouch(cdp, 'touchStart', [{ ...f1Start, id: 1 }]);
  await cdpTouch(cdp, 'touchStart', [
    { ...f1Start, id: 1 },
    { ...f2Start, id: 2 }
  ]);
  for (let i = 1; i <= steps; i++) {
    const t = i / steps;
    const p1 = { x: f1Start.x + (f1End.x - f1Start.x) * t, y: f1Start.y + (f1End.y - f1Start.y) * t, id: 1 };
    const p2 = { x: f2Start.x + (f2End.x - f2Start.x) * t, y: f2Start.y + (f2End.y - f2Start.y) * t, id: 2 };
    await cdpTouch(cdp, 'touchMove', [p1, p2]);
  }
  await cdpTouch(cdp, 'touchEnd', [{ ...f1End, id: 1 }]);
  await cdpTouch(cdp, 'touchEnd', []);
}

async function cdpDrag(cdp, from, to, steps = 6) {
  await cdpTouch(cdp, 'touchStart', [{ ...from, id: 1 }]);
  for (let i = 1; i <= steps; i++) {
    const t = i / steps;
    await cdpTouch(cdp, 'touchMove', [{ x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t, id: 1 }]);
  }
  await cdpTouch(cdp, 'touchEnd', []);
}

async function waitFrames(page, n = 3) {
  await page.evaluate(
    (count) =>
      new Promise((resolve) => {
        let left = count;
        const step = () => (--left <= 0 ? resolve() : requestAnimationFrame(step));
        requestAnimationFrame(step);
      }),
    n
  );
}

try {
  // 1. Phone portrait (390x844, touch) — layout, drawers, Light/Dark, real CDP touch gestures
  {
    const ctx = await browser.newContext({
      viewport: { width: 390, height: 844 },
      hasTouch: true,
      isMobile: true,
      deviceScaleFactor: 2
    });
    const page = await ctx.newPage();
    attachGuards(page);
    await page.goto(site + '/?lang=en');
    await openSample(page);

    const layout = await page.evaluate(() => {
      const ov = document.getElementById('overlay').getBoundingClientRect();
      const hdrBtns = [...document.querySelectorAll('header > button')].map((b) => ({
        id: b.id,
        r: b.getBoundingClientRect()
      }));
      const narrowBtns = [...document.querySelectorAll('.narrow-docks button')].map((b) => ({
        id: b.id,
        r: b.getBoundingClientRect()
      }));
      const upBtn = { id: 'up', r: document.getElementById('up').getBoundingClientRect() };
      const toolBtns = [...document.querySelectorAll('#tools > button, #tools #depthToggle')]
        .filter((b) => getComputedStyle(b).display !== 'none' && !b.hidden)
        .map((b) => ({ id: b.id, r: b.getBoundingClientRect() }));
      return {
        noL: document.body.classList.contains('noL'),
        noR: document.body.classList.contains('noR'),
        backdropHidden: document.getElementById('dockBackdrop').hidden,
        overflowX: document.documentElement.scrollWidth > window.innerWidth,
        canvasRatio: (ov.width * ov.height) / (window.innerWidth * window.innerHeight),
        ov: { x: ov.x, y: ov.y, width: ov.width, height: ov.height },
        hdrBtns,
        narrowBtns,
        upBtn,
        toolBtns
      };
    });

    assert.equal(layout.noL, true, 'phone startup must collapse left dock');
    assert.equal(layout.noR, true, 'phone startup must collapse right dock');
    assert.equal(layout.backdropHidden, true);
    assert.equal(layout.overflowX, false, 'phone must have zero horizontal overflow');
    assert.equal(layout.narrowBtns.length, 1, 'narrow #bar must show strictly 1 unified Panels button');
    assert.equal(layout.narrowBtns[0].id, 'narrowPanels');
    assert.ok(layout.canvasRatio >= 0.78, `phone canvas area ratio expected >= 0.78, got ${layout.canvasRatio.toFixed(3)}`);
    for (const b of [...layout.hdrBtns, ...layout.narrowBtns, layout.upBtn, ...layout.toolBtns]) {
      assert.ok(b.r.height >= 36, `phone button #${b.id} height >= 36, got ${b.r.height}`);
      assert.ok(b.r.left >= -1 && b.r.right <= 391, `phone button #${b.id} within horizontal bounds`);
      assert.ok(b.r.top >= -1 && b.r.bottom <= 845, `phone button #${b.id} within vertical bounds`);
    }

    await snap(page, '01-phone-390x844-dark-default.png');

    // Open unified Panels bottom-sheet drawer -> overlay dimensions MUST NOT change!
    await page.click('#narrowPanels');
    await waitFrames(page);
    const drawerState = await page.evaluate(() => {
      const ov = document.getElementById('overlay').getBoundingClientRect();
      const right = document.getElementById('right').getBoundingClientRect();
      const backdrop = document.getElementById('dockBackdrop');
      const tabs = [...document.querySelectorAll('#dock1 [role="tab"]')].map((b) => Number(b.dataset.tab));
      const activeTab = Number(document.querySelector('#dock1 [role="tab"][aria-selected="true"]')?.dataset.tab);
      return {
        noL: document.body.classList.contains('noL'),
        noR: document.body.classList.contains('noR'),
        backdropHidden: backdrop.hidden,
        backdropDisplay: getComputedStyle(backdrop).display,
        tabs,
        activeTab,
        rightRect: { top: right.top, bottom: right.bottom, width: right.width, height: right.height },
        ov: { x: ov.x, y: ov.y, width: ov.width, height: ov.height }
      };
    });
    assert.equal(drawerState.noL, true);
    assert.equal(drawerState.noR, false);
    assert.equal(drawerState.backdropHidden, false);
    assert.equal(drawerState.backdropDisplay, 'block');
    assert.deepEqual(drawerState.tabs, [4, 3, 2, 1, 5, 6], 'unified drawer must contain all 6 tabs');
    assert.equal(drawerState.activeTab, 4, 'unified drawer must default to Layers (4)');
    assert.ok(drawerState.rightRect.top > 100 && Math.abs(drawerState.rightRect.bottom - 844) <= 2, 'phone drawer should render as bottom sheet');
    assert.deepEqual(drawerState.ov, layout.ov, 'opening overlay drawer must not resize or shift underlying canvas');

    await snap(page, '02-phone-390x844-dark-panels-layers.png');

    // Switch freely across former-left (Source, Hierarchy) and former-right (Inspector, Layers) tabs inside the same drawer
    await page.click('#tab2');
    await waitFrames(page);
    const sourceCheck = await page.evaluate(() => {
      const p2 = document.getElementById('p2');
      const cm = document.querySelector('#editor .cm-content');
      const prob = document.getElementById('problems').getBoundingClientRect();
      return {
        p2Visible: !p2.hidden && p2.parentElement.id === 'right',
        hasCode: !!cm && cm.textContent.includes('Contact'),
        probHeight: prob.height
      };
    });
    assert.equal(sourceCheck.p2Visible, true);
    assert.equal(sourceCheck.hasCode, true, 'Source CodeMirror must remain intact inside unified drawer');
    assert.ok(sourceCheck.probHeight >= 30, 'Problems panel must remain visible inside unified drawer');
    await snap(page, '03-phone-390x844-dark-panels-source.png');

    await page.click('#tab3');
    await waitFrames(page);
    assert.equal(await page.evaluate(() => !document.getElementById('p3').hidden && document.getElementById('hier').textContent.includes('Contact')), true);

    await page.click('#tab5');
    await waitFrames(page);
    assert.equal(await page.evaluate(() => !document.getElementById('p5').hidden), true);

    await page.click('#tab4');
    await waitFrames(page);
    assert.equal(await page.evaluate(() => !document.getElementById('p4').hidden), true);

    // Dismiss via backdrop tap
    await page.mouse.click(195, 160);
    await waitFrames(page);
    assert.equal(await page.evaluate(() => document.body.classList.contains('noR') && document.getElementById('dockBackdrop').hidden), true);

    // Re-open unified drawer and close via × button
    await page.click('#narrowPanels');
    await waitFrames(page);
    assert.equal(await page.evaluate(() => !document.body.classList.contains('noR') && document.body.classList.contains('noL')), true);
    await page.click('#dock1 .drawer-close');
    await waitFrames(page);
    assert.equal(await page.evaluate(() => document.body.classList.contains('noR') && document.getElementById('dockBackdrop').hidden), true);

    // Real CDP touch gestures on phone canvas
    const cdp = await ctx.newCDPSession(page);
    const cx = layout.ov.x + layout.ov.width / 2;
    const cy = layout.ov.y + layout.ov.height / 2;

    // 1-finger pan
    const view0 = await page.evaluate(() => window.laylarkViewer.state().view);
    await cdpDrag(cdp, { x: cx, y: cy }, { x: cx + 70, y: cy + 50 });
    await waitFrames(page);
    const viewAfterPan = await page.evaluate(() => window.laylarkViewer.state().view);
    assert.ok(Math.abs(viewAfterPan.s - view0.s) < 1e-6, '1-finger pan must preserve scale');
    assert.ok(viewAfterPan.cx < view0.cx && viewAfterPan.cy > view0.cy, '1-finger pan must move view center');
    assert.equal(await page.evaluate(() => document.getElementById('hits').children.length), 0, '1-finger pan must not pick');

    // 2-finger pinch-out + simultaneous pan
    const viewBeforePinch = await page.evaluate(() => window.laylarkViewer.state().view);
    await cdpPinchAndPan(
      cdp,
      { x: cx - 50, y: cy },
      { x: cx + 50, y: cy },
      { x: cx - 90, y: cy + 30 },
      { x: cx + 110, y: cy + 30 }
    );
    await waitFrames(page);
    const viewAfterPinch = await page.evaluate(() => window.laylarkViewer.state().view);
    assert.ok(viewAfterPinch.s > viewBeforePinch.s * 1.7, `2-finger pinch-out must zoom in (~2x), got ${(viewAfterPinch.s / viewBeforePinch.s).toFixed(2)}x`);
    assert.equal(await page.evaluate(() => document.getElementById('hits').children.length), 0, '2-finger pinch must never pick');

    // 1 -> 2 -> 1 -> 0 transition + touchCancel resilience
    await cdpTouch(cdp, 'touchStart', [{ x: cx, y: cy, id: 1 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: cx + 25, y: cy, id: 1 }]);
    await cdpTouch(cdp, 'touchStart', [{ x: cx + 25, y: cy, id: 1 }, { x: cx + 105, y: cy, id: 2 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: cx + 5, y: cy, id: 1 }, { x: cx + 125, y: cy, id: 2 }]);
    await cdpTouch(cdp, 'touchEnd', [{ x: cx + 5, y: cy, id: 1 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: cx + 35, y: cy, id: 1 }]);
    await cdpTouch(cdp, 'touchEnd', []);
    await waitFrames(page);
    assert.equal(await page.evaluate(() => document.getElementById('hits').children.length), 0, '1->2->1 transition must never pick');

    // touchCancel mid-pinch must cleanly recover
    await cdpTouch(cdp, 'touchStart', [{ x: cx - 30, y: cy, id: 3 }]);
    await cdpTouch(cdp, 'touchStart', [{ x: cx - 30, y: cy, id: 3 }, { x: cx + 30, y: cy, id: 4 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: cx - 60, y: cy, id: 3 }, { x: cx + 60, y: cy, id: 4 }]);
    await cdpTouch(cdp, 'touchCancel', []);
    await waitFrames(page);
    const beforePostCancel = await page.evaluate(() => window.laylarkViewer.state().view);
    await cdpDrag(cdp, { x: cx, y: cy }, { x: cx - 50, y: cy });
    await waitFrames(page);
    const afterPostCancel = await page.evaluate(() => window.laylarkViewer.state().view);
    assert.ok(afterPostCancel.cx > beforePostCancel.cx, 'pan must still work cleanly after touchCancel');

    // Fit back and test real CDP two-stage touch aiming ruler + capture Stage 1 / Stage 2 / Committed shots!
    await page.click('#fit');
    await waitFrames(page);
    await page.click('#rulerToggle');
    await waitFrames(page);

    const rulerBarCheck = await page.evaluate(() => {
      const overlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
      const bar = document.getElementById('rulerBar').getBoundingClientRect();
      const tools = document.getElementById('tools').getBoundingClientRect();
      const hdrBar = document.getElementById('bar').getBoundingClientRect();
      return {
        visible: !document.getElementById('rulerBar').hidden,
        inBounds: bar.left >= 0 && bar.right <= window.innerWidth + 1 && bar.top >= 0,
        overlapTools: overlap(bar, tools),
        overlapHdrBar: overlap(bar, hdrBar),
        undoDisabled: document.getElementById('rulerUndoBtn').disabled,
        doneHidden: document.getElementById('rulerDoneBtn').hidden
      };
    });
    assert.equal(rulerBarCheck.visible, true);
    assert.equal(rulerBarCheck.inBounds, true, 'phone #rulerBar must stay within horizontal viewport bounds');
    assert.equal(rulerBarCheck.overlapTools, false, 'phone #rulerBar must not overlap #tools');
    assert.equal(rulerBarCheck.overlapHdrBar, false, 'phone #rulerBar must not overlap #bar');
    assert.equal(rulerBarCheck.undoDisabled, true);
    assert.equal(rulerBarCheck.doneHidden, true);

    // Compute exact screen positions of real metal corners in demoContacts:
    // Strip 0 top-left = (0, 5000) dbu; Strip 3 top-right = (7000, 5000) dbu
    const rulerPts = await page.evaluate(() => {
      const v = window.laylarkViewer.state().view;
      const ov = document.getElementById('overlay').getBoundingClientRect();
      const toClient = (wx, wy) => ({
        x: ov.left + ov.width / 2 + (wx - v.cx) * v.s,
        y: ov.top + ov.height / 2 - (wy - v.cy) * v.s
      });
      return {
        p0: toClient(0, 5000),
        p1: toClient(7000, 5000),
        p2: toClient(7000, 0),
        view: v
      };
    });

    // Stage 1: single-finger drag aiming (finger 50px below p0) -> must NOT pan, shows offset crosshair + yellow snap box!
    await cdpTouch(cdp, 'touchStart', [{ x: rulerPts.p0.x - 18, y: rulerPts.p0.y + 50, id: 20 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: rulerPts.p0.x - 9, y: rulerPts.p0.y + 50, id: 20 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: rulerPts.p0.x + 4, y: rulerPts.p0.y + 50, id: 20 }]);
    await waitFrames(page, 3);
    const viewDuringStage1 = await page.evaluate(() => window.laylarkViewer.state().view);
    assert.ok(Math.abs(viewDuringStage1.cx - rulerPts.view.cx) < 1e-6, 'Stage 1 touch aim must not pan canvas');
    await snap(page, '10-phone-390x844-ruler-stage1-aim.png');

    // Release Stage 1 -> locks start point and enables Undo
    await cdpTouch(cdp, 'touchEnd', []);
    await waitFrames(page, 2);
    assert.equal(await page.evaluate(() => document.getElementById('rulerUndoBtn').disabled), false);

    // Mid-measurement 2-finger pinch-out (preserves start point!)
    const beforeMidPinch = await page.evaluate(() => window.laylarkViewer.state().view);
    await cdpPinchAndPan(
      cdp,
      { x: cx - 45, y: cy + 40 },
      { x: cx + 45, y: cy + 40 },
      { x: cx - 55, y: cy + 40 },
      { x: cx + 55, y: cy + 40 },
      5
    );
    await waitFrames(page, 3);
    const afterMidPinch = await page.evaluate(() => window.laylarkViewer.state().view);
    assert.ok(afterMidPinch.s > beforeMidPinch.s * 1.15, '2-finger pinch between ruler stages must zoom canvas');
    assert.equal(await page.evaluate(() => document.getElementById('rulerUndoBtn').disabled), false, '2-finger zoom must keep Stage 1 start point');

    // Fit back cleanly so p0 and p1 are both nicely framed for Stage 2 screenshot, then aim Stage 2 endpoint
    await page.click('#fit');
    await waitFrames(page, 2);
    await cdpTouch(cdp, 'touchStart', [{ x: rulerPts.p1.x - 22, y: rulerPts.p1.y + 50, id: 21 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: rulerPts.p1.x - 10, y: rulerPts.p1.y + 50, id: 21 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: rulerPts.p1.x - 3, y: rulerPts.p1.y + 50, id: 21 }]);
    await waitFrames(page, 3);
    await snap(page, '11-phone-390x844-ruler-stage2-aim.png');

    // Release Stage 2 -> commits crisp single ruler and clears aiming crosshair!
    await cdpTouch(cdp, 'touchEnd', []);
    await waitFrames(page, 3);
    assert.equal(await page.evaluate(() => document.getElementById('rulerUndoBtn').disabled), true);
    assert.equal(await page.evaluate(() => document.getElementById('rulerClearBtn').disabled), false);
    await snap(page, '12-phone-390x844-ruler-committed.png');

    // Verify polyline mode + Done & Undo + 2nd-finger mid-aim interrupt cleanly
    await page.click('#rulerBar [data-ruler-mode="polyline"]');
    await cdpTouch(cdp, 'touchStart', [{ x: rulerPts.p0.x, y: rulerPts.p0.y, id: 22 }]);
    await cdpTouch(cdp, 'touchEnd', []);
    await waitFrames(page, 2);
    assert.equal(await page.evaluate(() => !document.getElementById('rulerUndoBtn').disabled && document.getElementById('rulerDoneBtn').hidden), true);

    // Begin Stage 2 aiming, then drop 2nd finger mid-aim -> cancels aiming without adding vertex!
    await cdpTouch(cdp, 'touchStart', [{ x: rulerPts.p1.x - 12, y: rulerPts.p1.y + 50, id: 23 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: rulerPts.p1.x, y: rulerPts.p1.y + 50, id: 23 }]);
    await cdpTouch(cdp, 'touchStart', [{ x: rulerPts.p1.x, y: rulerPts.p1.y + 50, id: 23 }, { x: rulerPts.p1.x - 80, y: rulerPts.p1.y + 50, id: 24 }]);
    await cdpTouch(cdp, 'touchMove', [{ x: rulerPts.p1.x + 10, y: rulerPts.p1.y + 50, id: 23 }, { x: rulerPts.p1.x - 90, y: rulerPts.p1.y + 50, id: 24 }]);
    await cdpTouch(cdp, 'touchEnd', [{ x: rulerPts.p1.x + 10, y: rulerPts.p1.y + 50, id: 23 }]);
    await cdpTouch(cdp, 'touchEnd', []);
    await waitFrames(page, 2);
    assert.equal(await page.evaluate(() => document.getElementById('rulerDoneBtn').hidden), true, '2nd-finger cancel must not append polyline vertex');

    // Add 2nd polyline point -> Done appears, tap Done commits!
    await page.click('#fit');
    await waitFrames(page, 2);
    await cdpTouch(cdp, 'touchStart', [{ x: rulerPts.p1.x, y: rulerPts.p1.y, id: 25 }]);
    await cdpTouch(cdp, 'touchEnd', []);
    await waitFrames(page, 2);
    assert.equal(await page.evaluate(() => !document.getElementById('rulerDoneBtn').hidden), true);
    await page.click('#rulerDoneBtn');
    await waitFrames(page, 2);
    assert.equal(await page.evaluate(() => document.getElementById('rulerDoneBtn').hidden && document.getElementById('rulerUndoBtn').disabled), true);

    // Clear rulers and exit ruler mode before Light theme shots
    await page.click('#rulerClearBtn');
    await page.click('#rulerExitBtn');
    await waitFrames(page);

    // Switch to Light UI + Light Canvas via inline mobile submenu!
    await page.click('#fit');
    await waitFrames(page);
    await page.click('#viewMenu');
    const uiThemeTrigger = page.locator('#menu .opens').filter({ hasText: 'UI Theme' }).first();
    await uiThemeTrigger.click();
    assert.equal(await page.locator('#menu .submenu.inline:not([hidden])').count(), 1, 'narrow menu must expand submenu inline');
    await page.locator('#menu [data-menu-id="ui-light"]').click();
    await page.click('#canvasBg');
    await waitFrames(page);
    assert.equal(await page.evaluate(() => document.documentElement.classList.contains('light')), true);
    await snap(page, '04-phone-390x844-light-default.png');
    await page.click('#narrowPanels');
    await waitFrames(page);
    await snap(page, '05-phone-390x844-light-panels-layers.png');

    await ctx.close();
    console.log('Phone 390x844 (single Panels button, unified 6-tab bottom sheet, Source/Hierarchy/Layers, inline submenu, Light/Dark, CDP touch) passed');
  }

  // 2. Narrow Tablet (768x1024, touch) — canvas-first + unified right-side overlay drawer
  {
    const ctx = await browser.newContext({
      viewport: { width: 768, height: 1024 },
      hasTouch: true,
      deviceScaleFactor: 2
    });
    const page = await ctx.newPage();
    attachGuards(page);
    await page.goto(site + '/?lang=en');
    await openSample(page);

    const before = await page.evaluate(() => {
      const ov = document.getElementById('overlay').getBoundingClientRect();
      return {
        noL: document.body.classList.contains('noL'),
        noR: document.body.classList.contains('noR'),
        narrowBtnCount: document.querySelectorAll('.narrow-docks button').length,
        overflowX: document.documentElement.scrollWidth > window.innerWidth,
        canvasRatio: (ov.width * ov.height) / (window.innerWidth * window.innerHeight),
        ov: { x: ov.x, y: ov.y, width: ov.width, height: ov.height }
      };
    });
    assert.equal(before.noL, true);
    assert.equal(before.noR, true);
    assert.equal(before.narrowBtnCount, 1);
    assert.equal(before.overflowX, false);
    assert.ok(before.canvasRatio >= 0.85, `tablet canvas ratio expected >= 0.85, got ${before.canvasRatio.toFixed(3)}`);

    await page.click('#narrowPanels');
    await waitFrames(page);
    const opened = await page.evaluate(() => {
      const ov = document.getElementById('overlay').getBoundingClientRect();
      const right = document.getElementById('right').getBoundingClientRect();
      const tabs = [...document.querySelectorAll('#dock1 [role="tab"]')].map((b) => Number(b.dataset.tab));
      return {
        backdropVisible: !document.getElementById('dockBackdrop').hidden,
        tabs,
        rightWidth: right.width,
        rightRight: right.right,
        ov: { x: ov.x, y: ov.y, width: ov.width, height: ov.height }
      };
    });
    assert.equal(opened.backdropVisible, true);
    assert.deepEqual(opened.tabs, [4, 3, 2, 1, 5, 6], 'tablet unified drawer must show all 6 tabs');
    assert.ok(opened.rightWidth <= 362 && Math.abs(opened.rightRight - 768) <= 2, 'tablet drawer must be right-side overlay');
    assert.deepEqual(opened.ov, before.ov, 'tablet overlay drawer must not shift canvas');
    await snap(page, '06-tablet-768x1024-dark-panels-drawer.png');

    await ctx.close();
    console.log('Narrow tablet 768x1024 (canvas-first, unified right overlay drawer, zero jitter) passed');
  }

  // 3. Mobile Embed (360x300 & 360x320 iframe, touch) — zero FOUC, compact #tools, CDP pinch+pan
  {
    const ctx = await browser.newContext({
      viewport: { width: 390, height: 600 },
      hasTouch: true,
      isMobile: true,
      deviceScaleFactor: 2
    });
    const page = await ctx.newPage();
    attachGuards(page);
    await page.goto(site + '/host');
    await page.evaluate(async () => {
      const { mount } = await import('/packages/viewer/index.js');
      window.received = [];
      window.controller = mount(document.body, location.origin + '/?lang=en', (e) => window.received.push(e));
      window.controller.frame.id = 'embedFrame';
      window.controller.frame.width = 360;
      window.controller.frame.height = 300;
      window.controller.frame.style.border = '1px solid #333';
      window.controller.frame.style.display = 'block';
    });

    await page.waitForFunction(() => window.received.some((m) => m.type === 'ready'));
    const frameObj = page.frames().find((f) => f !== page.mainFrame());
    assert.equal(await frameObj.locator('#startup').count(), 0, 'embed must clear #startup cleanly without FOUC');
    assert.equal(await frameObj.evaluate(() => document.body.classList.contains('starting')), false);
    await page.evaluate((source) => window.controller.send({ type: 'load', data: { source } }), demoContacts);
    await page.waitForFunction(() => window.received.some((m) => m.type === 'status' && m.data?.view?.s > 0));
    const frame = page.frameLocator('#embedFrame');
    await waitFrames(page, 4);

    const embedCheck = await frameObj.evaluate(() => {
      const overlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
      const inBounds = (r) => r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
      const ov = document.getElementById('overlay').getBoundingClientRect();
      const tools = document.getElementById('tools').getBoundingClientRect();
      const path = document.getElementById('minimal-path').getBoundingClientRect();
      return {
        startupGone: !document.getElementById('startup'),
        overflowX: document.documentElement.scrollWidth > window.innerWidth,
        canvasFull: Math.round(ov.width) === 360 && Math.round(ov.height) === 300,
        toolsInBounds: inBounds(tools),
        pathInBounds: inBounds(path),
        overlapPathTools: overlap(path, tools)
      };
    });
    assert.equal(embedCheck.startupGone, true);
    assert.equal(embedCheck.overflowX, false);
    assert.equal(embedCheck.canvasFull, true);
    assert.equal(embedCheck.toolsInBounds, true, '360x300 embed #tools must fit inside bounds');
    assert.equal(embedCheck.pathInBounds, true, '360x300 embed #minimal-path must fit inside bounds');
    assert.equal(embedCheck.overlapPathTools, false, '360x300 embed #minimal-path and #tools must not overlap');

    const frameEl = page.locator('#embedFrame');
    await snap(frameEl, '07-mobile-embed-360x300-dark.png');

    // Quick Layers popover stays in bounds on 360x300
    await frame.locator('#minimal-layers').click();
    await waitFrames(page);
    const qlInBounds = await frameObj.evaluate(() => {
      const r = document.getElementById('quick-layers').getBoundingClientRect();
      return r.left >= 0 && r.top >= 0 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
    });
    assert.equal(qlInBounds, true, '360x300 Quick Layers popover must stay inside iframe bounds');
    await frame.locator('#minimal-layers').click();
    await waitFrames(page);

    // Resize embed to 360x320 and run real CDP 2-finger pinch + 1-finger pan
    await page.evaluate(() => {
      document.getElementById('embedFrame').height = 320;
    });
    await waitFrames(page, 4);
    const box = await frameEl.boundingBox();
    const beforeView = await page.evaluate(() => window.received.filter((m) => m.type === 'status').at(-1).data.view);
    const cdp = await ctx.newCDPSession(page);
    const fcx = box.x + box.width * 0.42;
    const fcy = box.y + box.height * 0.5;
    await cdpPinchAndPan(
      cdp,
      { x: fcx - 40, y: fcy },
      { x: fcx + 40, y: fcy },
      { x: fcx - 80, y: fcy + 15 },
      { x: fcx + 80, y: fcy + 15 }
    );
    await page.waitForFunction(
      (prevS) => {
        const last = window.received.filter((m) => m.type === 'status').at(-1);
        return last?.data?.view?.s > prevS * 1.6;
      },
      beforeView.s
    );
    await snap(frameEl, '08-mobile-embed-360x320-pinched.png');

    await ctx.close();
    console.log('Mobile embed 360x300 / 360x320 (zero FOUC, compact #tools, Quick Layers, CDP pinch+pan) passed');
  }

  // 4. Desktop (1440x900, fine pointer) — 0 regression check + narrow round-trip preservation
  {
    const ctx = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      hasTouch: false,
      deviceScaleFactor: 1
    });
    const page = await ctx.newPage();
    attachGuards(page);
    await page.goto(site + '/?lang=en');
    await openSample(page);

    const desk = await page.evaluate(() => {
      const narrowDisplay = getComputedStyle(document.querySelector('.narrow-docks')).display;
      const toolBtns = [...document.querySelectorAll('#tools > button, #tools #depthToggle')]
        .filter((b) => getComputedStyle(b).display !== 'none' && !b.hidden)
        .map((b) => [b.id, Math.round(b.getBoundingClientRect().width), Math.round(b.getBoundingClientRect().height)]);
      return {
        noL: document.body.classList.contains('noL'),
        noR: document.body.classList.contains('noR'),
        narrowDisplay,
        headerForbidden: document.querySelectorAll('header svg, header strong').length,
        overflowX: document.documentElement.scrollWidth > window.innerWidth,
        toolBtns
      };
    });
    assert.equal(desk.noL, false);
    assert.equal(desk.noR, false);
    assert.equal(desk.narrowDisplay, 'none');
    assert.equal(desk.headerForbidden, 0);
    assert.equal(desk.overflowX, false);
    for (const [id, w, h] of desk.toolBtns) {
      assert.deepEqual([w, h], [29, 29], `desktop #tools ${id} must remain 29x29`);
    }

    await snap(page, '09-desktop-1440x900-dark.png');

    // Desktop mouse drag + wheel non-regression
    const ov = await page.locator('#overlay').boundingBox();
    const v0 = await page.evaluate(() => window.laylarkViewer.state().view);
    await page.mouse.move(ov.x + ov.width / 2, ov.y + ov.height / 2);
    await page.mouse.down();
    await page.mouse.move(ov.x + ov.width / 2 + 60, ov.y + ov.height / 2 + 40, { steps: 4 });
    await page.mouse.up();
    await page.mouse.wheel(0, -180);
    await waitFrames(page);
    const v1 = await page.evaluate(() => window.laylarkViewer.state().view);
    assert.ok(v1.cx < v0.cx && v1.s > v0.s, 'desktop mouse drag + wheel must remain intact');

    // Resize desktop -> narrow (open unified drawer, switch to Source) -> desktop restores left & right docks completely!
    await page.setViewportSize({ width: 390, height: 844 });
    await waitFrames(page);
    assert.equal(await page.evaluate(() => document.body.classList.contains('noL') && document.body.classList.contains('noR')), true);
    await page.click('#narrowPanels');
    await page.click('#tab2');
    await waitFrames(page);
    assert.equal(await page.evaluate(() => document.getElementById('p2').parentElement.id === 'right' && !document.getElementById('p2').hidden), true);

    await page.setViewportSize({ width: 1440, height: 900 });
    await waitFrames(page);
    const restored = await page.evaluate(() => ({
      noL: document.body.classList.contains('noL'),
      noR: document.body.classList.contains('noR'),
      leftPanels: [1, 2, 3].every((i) => document.getElementById('p' + i).parentElement.id === 'left'),
      rightPanels: [4, 5, 6].every((i) => document.getElementById('p' + i).parentElement.id === 'right'),
      sourceIntact: document.querySelector('#left #editor .cm-content')?.textContent?.includes('Contact') ?? false,
      layersIntact: !document.getElementById('p4').hidden && document.getElementById('p4').parentElement.id === 'right'
    }));
    assert.deepEqual(restored, {
      noL: false,
      noR: false,
      leftPanels: true,
      rightPanels: true,
      sourceIntact: true,
      layersIntact: true
    });

    await ctx.close();
    console.log('Desktop 1440x900 (0-regression, 29x29 tools, mouse+wheel, narrow round-trip) passed');
  }

  assert.deepEqual(errors, [], 'expected zero console/page/network errors');
  console.log('ALL MOBILE BROWSER CHECKS PASSED');
} finally {
  await browser.close();
  server.close();
}
