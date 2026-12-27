import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { join } from 'node:path';
import assert from 'node:assert/strict';
import { sample as demoContacts } from '../ui/shells/wasm.js';

const demoBus = demoContacts.replace('range(6)', 'range(16)').replace('(1, 5)', '(1, 12)');

async function openFixture(page, text, name = 'main.lyk') {
  await page.setInputFiles('#files', { name, mimeType: 'text/plain', buffer: Buffer.from(text) });
}

export async function selectDepth(page, value) {
  await page.click('#depthToggle');
  await page.click(`#depthMenu [data-depth="${value}"]`);
}

export async function editorSetText(page, text) {
  await page.evaluate((next) => {
    const cm = editor.cm;
    cm.dispatch({ changes: { from: 0, to: cm.state.doc.length, insert: next } });
  }, text);
}

export async function editorGetText(page) {
  return page.evaluate(() => editor.cm.state.doc.toString());
}

export async function editorSelection(page) {
  return page.evaluate(() => {
    const st = editor.cm.state;
    const sel = st.selection.main;
    return st.sliceDoc(sel.from, sel.to);
  });
}

export async function editorIsReadOnly(page) {
  return page.evaluate(() => editor.cm.state.readOnly);
}

export async function editorSetCursor(page, needle) {
  await page.evaluate((s) => {
    const cm = editor.cm;
    const idx = cm.state.doc.toString().indexOf(s);
    if (idx >= 0) {
      cm.dispatch({ selection: { anchor: idx }, scrollIntoView: true });
      cm.scrollDOM.scrollLeft = 0;
    }
  }, needle);
}

export async function chooseSubmenu(page, menuBtn, subLabel, itemId) {
  await page.click(menuBtn);
  const trigger = page.locator('#menu > .menu-sub > button.opens').filter({ hasText: subLabel }).first();
  await trigger.hover();
  await trigger.click();
  const target = page.locator(`.submenu [data-menu-id="${itemId}"]`);
  await target.waitFor({ state: 'visible' });
  await target.click();
}

async function setLanguage(page, code) {
  const label = code === 'zh' ? /Language|语言/ : /语言|Language/;
  await chooseSubmenu(page, '#viewMenu', label, 'lang-' + code);
}

async function setUiTheme(page, mode) {
  await chooseSubmenu(page, '#viewMenu', /UI Theme|界面主题/, 'ui-' + mode);
}

async function setCanvasBg(page, mode) {
  await chooseSubmenu(page, '#viewMenu', /Canvas Background|画布背景/, 'canvas-' + mode);
}

async function snap(page, name) {
  if (!process.env.VIEWER_SHOTS) return;
  await page.waitForTimeout(300);
  await page.screenshot({ path: join(process.env.VIEWER_SHOTS, name + '.png') });
}

async function snapV3(page, name) {
  if (!process.env.VIEWER_SHOTS_V3) return;
  await page.waitForTimeout(260);
  await page.screenshot({ path: join(process.env.VIEWER_SHOTS_V3, name + '.png') });
}

async function snapV6(page, name) {
  if (!process.env.VIEWER_SHOTS_V6) return;
  const { mkdirSync } = await import('node:fs');
  mkdirSync(process.env.VIEWER_SHOTS_V6, { recursive: true });
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  await page.screenshot({ path: join(process.env.VIEWER_SHOTS_V6, name + '.png') });
}

async function exerciseHierarchy(page, native) {
  for (const [selector, name] of [
    ['#hier', 'child #0'],
    ['#index', 'child']
  ]) {
    await page.click('#tab3');
    const before = await page.textContent('#state');
    await page.locator(selector).getByRole('button', { name, exact: true }).click();
    await page.waitForFunction((old) => state.textContent !== old && crumb.textContent.includes('› child'), before);
    await page.click('#overlay');
    await page.click('#tab5');
    await page.waitForSelector('#actions button');
    await page.click('#tab2');
    await page.locator('#actions button').first().click();
    assert.match(await page.innerText('#position'), /Ln 10,/);
    assert.match(await editorSelection(page), /^place\(box/);
    await setLanguage(page, 'zh');
    assert.match(await page.innerText('#summary'), /几何/);
    assert.equal(await page.locator('#actions button').last().innerText(), '重放元素');
    await setLanguage(page, 'en');
    assert.match(await page.innerText('#summary'), /Geometry/);
    await page.getByRole('button', { name: 'Replay element' }).click();
    await page.waitForSelector('#actions .replay-status');
    assert.ok(Number(await page.locator('#actions .replay-status').getAttribute('data-verified-bytes')) > 0);
    assert.equal(await page.locator('#actions .replay-status').getAttribute('data-complete-status'), 'ok');
  }
  console.log(native ? 'Native' : 'Worker', 'tree + index: child line 10, translated cards and replay');
  if (!native) return;
  await page.click('#precisionToggle');
  await page.click('[data-engine="direct"]');
  await page.waitForFunction(() => state.textContent.includes('Coverage'));
  assert.equal(await page.locator('#hits button,#actions button,#summary .card').count(), 0);
  assert.doesNotMatch(await page.textContent('#crumb'), /› child/);
  assert.match(await page.textContent('#banner'), /Returning to the top/);
  console.log('Native coverage return cleared child Inspector');

  // R2 #3: Rejected native-Coverage Level double-click shows restriction banner while keeping Source & Replay live!
  await page.evaluate(async () => {
    const { Renderer } = await import('/assets/render/renderer.js');
    const orig = Renderer.prototype.draw;
    Renderer.prototype.draw = function () {
      window.__covRenderer = this;
      orig.call(this);
    };
    document.querySelector('#fit').click();
  });
  await page.waitForFunction(() => window.__covRenderer);
  const childCovPt = await page.evaluate(() => {
    const { cx, cy, s } = window.__covRenderer.view;
    const b = overlay.getBoundingClientRect();
    return [b.x + b.width / 2 + (5500 - cx) * s, b.y + b.height / 2 - (500 - cy) * s];
  });
  await page.focus('#overlay');
  await page.keyboard.press('h');
  await page.waitForFunction(() => document.querySelector('#mode').getAttribute('aria-pressed') === 'true');
  await page.mouse.click(childCovPt[0], childCovPt[1]);
  await page.waitForFunction(() => actions.querySelectorAll('button').length >= 2);
  await page.waitForTimeout(400);
  await page.mouse.click(childCovPt[0], childCovPt[1]);
  await page.waitForTimeout(100);
  await page.mouse.click(childCovPt[0], childCovPt[1]);
  await page.waitForFunction(() => /Native coverage is limited|本机位图覆盖仅支持/.test(banner.textContent));
  assert.doesNotMatch(await page.textContent('#crumb'), /› child/);
  await page.locator('#actions button').first().click();
  await page.waitForFunction(() => !document.querySelector('#p2').hidden && /Ln 15,/.test(position.textContent));
  await page.click('#tab5');
  await page.getByRole('button', { name: 'Replay element' }).click();
  await page.waitForSelector('#actions .replay-status');
  assert.ok(Number(await page.locator('#actions .replay-status').getAttribute('data-verified-bytes')) > 0);
  assert.equal(await page.locator('#actions .replay-status').getAttribute('data-complete-status'), 'ok');
  await page.focus('#overlay');
  await page.keyboard.press('h');
  await page.click('#precisionToggle');
  await page.click('[data-engine="auto"]');
  await page.waitForFunction(() => state.textContent.includes('Vectors'));
  console.log('R2 #3 native Coverage rejected double-click kept Source & Replay live');
}

async function resizeDocks(page) {
  await page.setViewportSize({ width: 1920, height: 900 });
  await page.waitForFunction(() => left.offsetWidth === 396 && right.offsetWidth === 360);
  for (const [selector, x] of [
    ['#ls', 726],
    ['#rs', 1260]
  ]) {
    const b = await page.locator(selector).boundingBox();
    await page.mouse.move(b.x + 0.5, b.y + 100);
    await page.mouse.down();
    await page.mouse.move(x, b.y + 100, { steps: 4 });
    await page.mouse.up();
  }
  assert.deepEqual(await page.evaluate(() => [left.offsetWidth, right.offsetWidth]), [726, 660]);
  await page.setViewportSize({ width: 1140, height: 800 });
  await page.waitForFunction(() => document.documentElement.scrollWidth <= 1140 && overlay.clientWidth >= 263);
  for (const id of ['#left', '#right', '#helpMenu']) {
    const b = await page.locator(id).boundingBox();
    assert.ok(b && b.x >= 0 && b.x + b.width <= 1140 && b.y >= 0 && b.y + b.height <= 800, id);
  }
  await page.setViewportSize({ width: 1920, height: 900 });
  await page.waitForFunction(() => left.offsetWidth === 726 && right.offsetWidth === 660);
  console.log('1920 → 1140 → 1920: canvas, docks and menus in bounds');
}

export async function hierarchyPaths({ pageAt, ready, site, source, fixture }) {
  const child = spawn(process.env.LAYLARK_CLI, ['serve', '--ui-dir', 'viewer/ui', fixture], {
    stdio: ['ignore', 'pipe', 'inherit']
  });
  let page;
  try {
    page = await pageAt((await createInterface({ input: child.stdout })[Symbol.asyncIterator]().next()).value);
    await ready(page);
    await exerciseHierarchy(page, true);
    await resizeDocks(page);
  } finally {
    await page?.close();
    child.kill();
  }
  page = await pageAt(site);
  try {
    await page.waitForSelector('#desktopWelcome:not([hidden])');
    await openFixture(page, demoContacts);
    await ready(page);
    await page.click('#none');
    assert.equal(await page.locator('#layers input:checked').count(), 0);
    await page.setInputFiles('#files', {
      name: 'contracts.lyk',
      mimeType: 'text/plain',
      buffer: Buffer.from(source)
    });
    await page.waitForFunction(() => tops.options.length === 3);
    await ready(page);
    assert.ok((await page.locator('#layers input:checked').count()) > 0);
    await exerciseHierarchy(page, false);
  } finally {
    await page.close();
  }
}

export async function nativeOTA({ pageAt, ready }) {
  const service = spawn(
    process.env.LAYLARK_CLI,
    ['serve', '--ui-dir', 'viewer/ui', '--config', 'site/src/cases/eval-config.json'],
    { stdio: ['ignore', 'pipe', 'inherit'] }
  );
  let page;
  try {
    const url = new URL((await createInterface({ input: service.stdout })[Symbol.asyncIterator]().next()).value);
    page = await pageAt(url.href);
    await ready(page);
    assert.match(await page.innerText('#backend'), /WebGL2/);

    // Verify clean 4-menu chrome: no logo/brand/Shutdown, no tab 7, no Raw JSON, no §17.6.1 prose.
    assert.equal(await page.locator('#showLeft,#showRight,#language,#theme,#tab7,#p7,#details,#intent,#pin,#renderMenu,#stop,header svg,header strong').count(), 0);
    assert.equal(await page.locator('#fileMenu,#editMenu,#viewMenu,#measureMenu,#helpMenu').count(), 5);
    assert.equal(await page.locator('style:not(#startup-style)').count(), 0);
    assert.equal(await page.locator('#startup').count(), 0);

    // Load SKY130 display styles and switch to ZH + Light UI while keeping Black canvas decoupled!
    await page.setInputFiles('#styleFile', 'examples/open-pdk/sky130/sky130_opdk/display/sky130.styles.json');
    await page.waitForFunction(() => styleChoice.value.includes('sky130'));
    await setLanguage(page, 'zh');
    await setUiTheme(page, 'light');
    assert.equal(await page.evaluate(() => document.documentElement.classList.contains('light')), true);
    assert.equal(await page.evaluate(() => document.documentElement.dataset.canvas), 'dark');

    // Hook renderer for world/pixel inspection + measure guard-ring click responsiveness (Fix #1)
    const beforeFit = await page.innerText('#state');
    await page.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await page.waitForFunction((old) => window.renderer && state.textContent !== old, beforeFit);
    await page.waitForTimeout(150);

    // Instrument rAF gaps & count tx_begin calls during guard-ring click
    let txDuringClick = 0;
    const countTx = (req) => {
      if (new URL(req.url()).pathname === '/control' && (req.postData() || '').includes('"tx_begin"')) txDuringClick++;
    };
    page.on('request', countTx);
    await page.evaluate(() => {
      window.maxGap = 0;
      let last = performance.now();
      window._stopRaf = false;
      const tick = () => {
        const now = performance.now();
        window.maxGap = Math.max(window.maxGap, now - last);
        last = now;
        if (!window._stopRaf) requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    });

    const ringPt = await page.evaluate(() => {
      const { cx, cy, s } = renderer.view;
      const b = overlay.getBoundingClientRect();
      return [b.x + b.width / 2 + (-7250 - cx) * s, b.y + b.height / 2 - (5000 - cy) * s];
    });
    const t0 = performance.now();
    await page.mouse.click(ringPt[0], ringPt[1]);
    await page.waitForFunction(() => tabs.value === 'library/sky130.lyk' && actions.childElementCount > 0);
    const clickMs = Math.round(performance.now() - t0);
    const maxGap = await page.evaluate(() => {
      window._stopRaf = true;
      return Math.round(window.maxGap);
    });
    page.off('request', countTx);
    assert.equal(txDuringClick, 0, 'guard-ring click must not trigger spurious 25-layer redraw');
    assert.ok(maxGap < 80, 'guard-ring click main-thread stall too high: ' + maxGap + 'ms');
    console.log(`Guard-ring click on sky130.lyk: ${clickMs}ms end-to-end, max rAF gap ${maxGap}ms, 0 spurious redraws`);

    // Fix #2: Verify CodeMirror 6 line ~1000 alignment (0 px drift), zero scrollbar overlap, Python tokens, Ctrl+F, 0 <style> tags!
    await page.evaluate(() => {
      const cm = editor.cm;
      const line = cm.state.doc.line(1000);
      cm.dispatch({ selection: { anchor: line.to, head: line.from }, scrollIntoView: true });
      cm.scrollDOM.scrollLeft = 0;
      cm.requestMeasure();
    });
    await page.waitForTimeout(200);
    const cmMetrics = await page.evaluate(() => {
      const activeLine = document.querySelector('#editor .cm-activeLine');
      const gutterEl = document.querySelector('#editor .cm-activeLineGutter');
      const scroller = document.querySelector('#editor .cm-scroller');
      const content = document.querySelector('#editor .cm-content');
      const ar = activeLine?.getBoundingClientRect();
      const gr = gutterEl?.getBoundingClientRect();
      const sr = scroller?.getBoundingClientRect();
      const cr = content?.getBoundingClientRect();
      return {
        pos: position.textContent,
        driftPx: ar && gr ? Math.abs(ar.top - gr.top) : 999,
        activeText: activeLine?.textContent?.trim() ?? '',
        gutterText: gutterEl?.textContent?.trim() ?? '',
        tokens: document.querySelectorAll('#editor .tok-keyword, #editor .tok-string, #editor .tok-comment').length,
        styleTags: document.querySelectorAll('style:not(#startup-style)').length,
        scrollbarWidth: scroller ? scroller.offsetWidth - scroller.clientWidth : 0,
        contentPadRight: content ? parseFloat(getComputedStyle(content).paddingRight) : 0,
        activeFitsInScroller: !!(ar && sr && ar.top >= sr.top - 2 && ar.bottom <= sr.bottom + 2),
        hasContent: !!(cr && cr.width > 100)
      };
    });
    assert.match(cmMetrics.pos, /Ln 1000/);
    assert.equal(cmMetrics.gutterText, '1000');
    assert.ok(cmMetrics.driftPx <= 1.5, 'Line 1000 highlight drift: ' + cmMetrics.driftPx);
    assert.ok(cmMetrics.tokens > 5, 'Expected Python syntax tokens');
    assert.equal(cmMetrics.styleTags, 0, 'Zero runtime <style> tags allowed under CSP');
    assert.ok(cmMetrics.contentPadRight >= cmMetrics.scrollbarWidth, 'Scrollbar must not overlap code text');
    assert.equal(cmMetrics.activeFitsInScroller, true);

    // Test built-in Ctrl+F inside CodeMirror
    await page.locator('#editor .cm-content').click();
    await page.keyboard.press('Control+f');
    await page.waitForSelector('#editor .cm-panel.cm-search');
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('#editor .cm-panel.cm-search').count(), 0);

    // Re-position CodeMirror cleanly at line 1000 (col 1) for crisp Shot 1!
    await page.evaluate(() => {
      const cm = editor.cm;
      const line = cm.state.doc.line(1000);
      cm.dispatch({ selection: { anchor: line.from }, scrollIntoView: true });
      cm.scrollDOM.scrollLeft = 0;
      cm.requestMeasure();
    });
    await page.waitForTimeout(120);

    // Fix #10: Turn on Grid (dots on dark canvas + Light UI) and capture Shot 1!
    await page.click('#tab4');
    await page.click('#gridToggle');
    assert.equal(await page.getAttribute('#gridToggle', 'aria-pressed'), 'true');
    const darkBgWithGrid = await page.evaluate(() => {
      renderer.draw();
      const bg = renderer.readback().rgba;
      const ov = overlay.getContext('2d').getImageData(0, 0, overlay.width, overlay.height).data;
      let gridPx = 0;
      for (let i = 3; i < ov.length; i += 4) if (ov[i] > 0) gridPx++;
      return { bg0: [bg[0], bg[1], bg[2]], gridPx };
    });
    assert.deepEqual(darkBgWithGrid.bg0, [9, 15, 23]);
    assert.ok(darkBgWithGrid.gridPx > 100, 'Expected visible grid dots on dark canvas');
    await snap(page, '01-light-ui-dark-canvas-grid');

    // Fix #9: Toggle Canvas Background independently to Light via floating button, verify white canvas + Light UI!
    await page.click('#canvasBg');
    assert.equal(await page.evaluate(() => document.documentElement.dataset.canvas), 'light');
    const lightBgWithGrid = await page.evaluate(() => {
      renderer.draw();
      const bg = renderer.readback().rgba;
      const ov = overlay.getContext('2d').getImageData(0, 0, overlay.width, overlay.height).data;
      let gridPx = 0;
      for (let i = 3; i < ov.length; i += 4) if (ov[i] > 0) gridPx++;
      return { bg0: [bg[0], bg[1], bg[2]], gridPx };
    });
    assert.deepEqual(lightBgWithGrid.bg0, [255, 255, 255]);
    assert.ok(lightBgWithGrid.gridPx > 100, 'Expected visible grid dots on light canvas');

    // Fix #5: Verify Native File > Open File dialog + Run Summary modal
    await page.click('#fileMenu');
    await page.locator('#menu [data-menu-id="open-file"]').click();
    await page.waitForSelector('#modal[open]');
    assert.match(await page.innerText('#message'), /laylark view/);
    await page.locator('#modal button').click();

    await page.click('#fileMenu');
    await page.locator('#menu [data-menu-id="run-summary"]').click();
    await page.waitForSelector('#summaryModal[open]');
    assert.match(await page.innerText('#record'), /logical_roots/);
    await page.click('#evidence');
    assert.match(await page.innerText('#record'), /effective_grid_um/);
    await page.locator('#summaryModal form button').click();

    // Fix #9: Collapse right sidebar -> verify edge expand rail -> open View cascading submenu -> capture Shot 2!
    await page.keyboard.press('Control+Shift+B');
    assert.equal(await page.isVisible('#railR'), true);
    await page.click('#viewMenu');
    const bgTrigger = page.locator('#menu > .menu-sub > button.opens').filter({ hasText: '画布背景' }).first();
    await bgTrigger.hover();
    await page.waitForSelector('.submenu:not([hidden])');
    await snap(page, '02-view-submenus-and-collapsed-rail');
    await page.keyboard.press('Escape');
    // Click collapsed edge rail to re-expand right sidebar and wait for ResizeObserver redraw to settle!
    const beforeRail = await page.innerText('#state');
    await page.click('#railR');
    assert.equal(await page.isVisible('#right'), true);
    assert.equal(await page.isVisible('#railR'), false);
    await page.waitForFunction((old) => state.innerText !== old, beforeRail);
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));

    // Fix #6 & #7: Run real 25/25 Assertions (clean without §17.6.1 prose) + check clean Inspector (without Raw JSON) -> Shot 3!
    await page.click('#tab6');
    await page.selectOption('#levelPreset', 'full');
    const reply = page.waitForResponse((r) => r.url().endsWith('/check'));
    await page.click('#check');
    const report = await (await reply).json();
    assert.equal(report.completed, true);
    assert.equal(Number(report.tops[0].summary.state_counts.satisfied), 25);
    await page.waitForFunction(() => findings.textContent.includes('25'));
    // Move tab 5 to left dock temporarily so Shot 3 shows BOTH clean Assertions (right) and clean Inspector (left)!
    await page.click('#tab5');
    await page.click('#right .move');
    await page.click('#tab6');
    await page.mouse.click(ringPt[0], ringPt[1]);
    await page.waitForFunction(() => summary.querySelectorAll('.card').length >= 2 && actions.childElementCount > 0);
    await snap(page, '03-assertions-and-inspector-clean');
    // Move tab 5 back to right dock
    await page.click('#left .move');

    // Fix #3: Find in layout on app/main.lyk (empty_emitted), library/ota2.lyk (placements), library/sky130.lyk (shapes), comment (unexecuted)!
    await page.click('#tab2');
    await page.selectOption('#tabs', 'app/main.lyk');
    await page.waitForFunction(()=>editor.cm.state.doc.toString().includes('place(OTA2'));
    await editorSetCursor(page, 'place(OTA2');
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /未直接生成版图图形/.test(findStatus.textContent));

    await page.selectOption('#tabs', 'library/ota2.lyk');
    await page.waitForFunction(()=>editor.cm.state.doc.toString().includes('# Matched'));
    await editorSetCursor(page, '# Matched');
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /未在本次求值中执行/.test(findStatus.textContent));

    await editorSetCursor(page, 'place(v12_vh');
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /已高亮/.test(findStatus.textContent) && renderer.lineHl?.refs.size > 0);

    // Fix #10: Test Grid Settings dialog (5 nm grid + 1 nm dbu, switch grid to Lines & enable dbu) -> Shot 4!
    await chooseSubmenu(page, '#viewMenu', '网格与原点', 'grid-settings');
    await page.waitForSelector('#gridModal[open]');
    assert.match(await page.innerText('#gridPitch'), /5 nm/);
    assert.match(await page.innerText('#dbuPitch'), /1 nm/);
    await page.click('#gridMfgLines');
    await page.click('#gridDbuOn');
    await snap(page, '04-grid-settings-and-find');
    await page.locator('#gridModal form button').click();

    // Zoom in to >= 10 px/dbu so dbu grid renders crisply (using unified --grid-color) and verify dbu toggle adds pixels!
    const countGridPx = () =>
      page.evaluate(() => {
        renderer.draw();
        const ov = overlay.getContext('2d').getImageData(0, 0, overlay.width, overlay.height).data;
        let px = 0;
        for (let i = 3; i < ov.length; i += 4) if (ov[i] > 0) px++;
        return px;
      });
    await page.evaluate(() => {
      renderer.view = { cx: 0, cy: 0, s: 12 };
    });
    const withDbu = await countGridPx();
    await page.evaluate(() => {
      renderer.gridSettings.dbu.enabled = false;
    });
    const withoutDbu = await countGridPx();
    assert.ok(withDbu > withoutDbu + 500, `Expected visible dbu grid at 12 px/dbu (${withDbu} vs ${withoutDbu})`);

    console.log('OTA2 native WebGL2: 25 satisfied, CodeMirror 6 + Grid + Find + decoupled Canvas BG verified');
  } finally {
    await page?.close();
    service.kill();
  }
}

export async function gallery(pageAt, url) {
  const page = await pageAt(url, 'zh-CN');
  try {
    await page.locator('[data-viewer] iframe').waitFor();
    let frame = null;
    for (let i = 0; i < 60 && !frame; i++) {
      frame = page.frames().find((f) => f.url().includes('embed=1')) || null;
      if (!frame) await page.waitForTimeout(50);
    }
    assert.ok(frame);
    await frame.waitForFunction(
      () =>
        document.body.classList.contains('embed') &&
        state.textContent.startsWith('r') &&
        !document.querySelector('#check').disabled,
      null,
      { timeout: 30000 }
    );
    assert.equal(await frame.locator('aside:visible').count(), 0);
    assert.equal(await frame.locator('.edge-rail:visible').count(), 0);
    assert.equal(await frame.locator('#intent,#pin').count(), 0);
    assert.match(await frame.textContent('#backend'), /Worker/);
    await page
      .locator('[data-viewer]')
      .evaluate((n) => window.scrollBy({ top: n.getBoundingClientRect().top - 100, behavior: 'instant' }));
    await snap(page, '05-site-gallery-embed');
    assert.equal(await frame.isVisible('#marks'), false);
    assert.equal(await frame.isVisible('#p6'), false);
    assert.equal(await frame.locator('aside:visible').count(), 0);
    console.log('Embedded gallery compact chrome (#marks/#p6 hidden) verified');
    console.log('Built zh/gallery.html · Worker embed', await frame.textContent('#state'));
  } finally {
    await page.close();
  }
}

export async function interactions({ site, source, pageAt, ready }) {
  const page = await pageAt(site);
  try {
    await page.waitForSelector('#desktopWelcome:not([hidden])');
    await openFixture(page, demoContacts);
    await ready(page);
    // 6 permanent numbered tabs (1-6); no tab 7.
    for (let n = 1; n <= 6; n++) {
      await page.keyboard.press(String(n));
      assert.ok(await page.isVisible('#p' + n));
    }
    assert.equal(await page.locator('#tab7,#p7,#local').count(), 0);

    // Collapsed sidebars show clickable edge expand rails
    await page.keyboard.press('Control+b');
    await page.keyboard.press('Control+Shift+B');
    assert.equal(await page.locator('aside:visible').count(), 0);
    assert.equal(await page.isVisible('#railL'), true);
    assert.equal(await page.isVisible('#railR'), true);
    await page.click('#railL');
    await page.click('#railR');
    assert.equal(await page.locator('aside:visible').count(), 2);

    // Fix #4: Single-clicking a file in Library stays in Library (never switches to Source)!
    await page.keyboard.press('1');
    await page.keyboard.press('4');
    await page.locator('#workspace .lib-select').first().click();
    assert.equal(await page.isVisible('#left #p1'), true);
    assert.equal(await page.isVisible('#p2'), false);
    // Explicit open-in-source button activates Source (tab 2)
    await page.locator('#workspace .lib-open').first().click();
    assert.equal(await page.isVisible('#left #p2'), true);

    // Drag tab 1 to right dock: single-clicking file updates opposite Source live without switching tab!
    await page.dragAndDrop('#tab1', '#dock1');
    assert.ok(await page.isVisible('#right #p1'));
    await page.locator('#workspace .lib-select').first().click();
    assert.ok((await page.isVisible('#left #p2')) && (await page.isVisible('#right #p1')));
    await page.click('#right .move');
    assert.ok(await page.isVisible('#left #p1'));

    // Fix #5: File menu in Worker mode exposes Open submenu (File/Folder/Manifest/URL/Clipboard) and removes Built-in Examples.
    await page.click('#fileMenu');
    assert.equal(await page.locator('#menu .menu-item', { hasText: 'Built-in Examples' }).count(), 0);
    const openSub = page.locator('#menu .menu-item', { hasText: 'Open' }).first();
    await openSub.hover();
    await page.waitForSelector('.submenu');
    const openIds = await page.locator('.submenu [data-menu-id]').evaluateAll((els) => els.map((e) => e.dataset.menuId));
    assert.deepEqual(openIds, ['open-file', 'open-folder', 'open-manifest', 'open-url', 'open-clipboard']);
    await page.keyboard.press('Escape');
    await openFixture(page, demoBus, 'bus.lyk');
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('range(16)'));
    await ready(page);
    await openFixture(page, demoContacts, 'contacts.lyk');
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('range(6)'));
    await ready(page);

    // Fix #8: When legacy Bitmap coverage hits Reduce / transformed-instance unavailability,
    // viewer stays cleanly on Vectors with a calm localized notice (never cryptic Reduce prose).
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      window._origRgbaStreamDesc = Object.getOwnPropertyDescriptor(Wasm.prototype, 'supportsRgbaStream');
      Object.defineProperty(Wasm.prototype, 'supportsRgbaStream', { get: () => false, configurable: true });
      const orig = Wasm.prototype.render;
      Wasm.prototype.render = function (begin, scene, bitmap) {
        if (begin.target === 'tiles') {
          Wasm.prototype.render = orig;
          throw Error('Transformed coverage unavailable');
        }
        return orig.call(this, begin, scene, bitmap);
      };
    });
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await page.waitForFunction(() => !banner.hidden && /scaled or non-orthogonal instance transforms/i.test(banner.textContent));
    assert.doesNotMatch(await page.innerText('#banner'), /Try a smaller design/);
    assert.match(await page.innerText('#actual'), /Vectors/);
    // Also verify non-transformed bitmap limit (Reduce) notice stays calm and truthful
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.render;
      Wasm.prototype.render = function (begin, scene, bitmap) {
        if (begin.target === 'tiles') {
          Wasm.prototype.render = orig;
          return { error: 'Reduce' };
        }
        return orig.call(this, begin, scene, bitmap);
      };
    });
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await page.waitForFunction(() => !banner.hidden && /^Bitmap coverage is unavailable/i.test(banner.textContent));
    assert.doesNotMatch(await page.innerText('#banner'), /Try a smaller design/);
    assert.match(await page.innerText('#actual'), /Vectors/);
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      if (window._origRgbaStreamDesc) {
        Object.defineProperty(Wasm.prototype, 'supportsRgbaStream', window._origRgbaStreamDesc);
        delete window._origRgbaStreamDesc;
      }
    });

    // Recovery affects the current frame, not the next recording's preference.
    assert.equal(await page.evaluate(()=>laylarkViewer.state().render.mode),'coverage');
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-0');
    await ready(page);
    await page.click('#tab2');
    const split = async (id, target, dy = 0) => {
      const p = page.locator('#' + target),
        bar = await page.locator('#' + id).boundingBox(),
        dim = dy ? 'height' : 'width';
      const size = (await p.boundingBox())[dim],
        x = bar.x + bar.width / 2,
        y = bar.y + bar.height / 2;
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + (dy ? 0 : 18), y + dy);
      await page.mouse.up();
      assert.notEqual((await p.boundingBox())[dim], size);
    };
    await split('ls', 'left');
    await split('rs', 'right');
    await split('hsplit', 'problems', -22);
    await page.click('#fold');
    assert.ok(!(await page.isVisible('#issues')));
    await page.click('#fold');
    await page.click('#tab3');
    await split('isplit', 'cells', -20);
    await page.fill('#filter', 'Contact');
    assert.ok((await page.locator('#index button').count()) > 0);
    await page.click('#tab2');
    await page.click('#tab4');
    await page.click('#none');
    assert.equal(await page.locator('#layers input:checked').count(), 0);
    await page.click('#all');
    await page.locator('.solo').first().click();
    assert.equal(await page.locator('#layers input:checked').count(), 1);
    await page.locator('.solo').first().click();
    const many = source.replace('    place(child(), x=5)', '    place(child())\n'.repeat(16).trimEnd());
    await page.setInputFiles('#files', { name: 'many.lyk', mimeType: 'text/plain', buffer: Buffer.from(many) });
    await page.waitForFunction(() => tops.options.length === 3);
    await ready(page);
    await page.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await page.waitForFunction(() => window.renderer);
    const box = await page.locator('#overlay').boundingBox();
    const world = () =>
      page.evaluate(() => {
        const { cx, cy, s } = renderer.view,
          b = overlay.getBoundingClientRect();
        return [b.x + b.width / 2 + (500 - cx) * s, b.y + b.height / 2 - (500 - cy) * s];
      });
    const [x, y] = await world();
    const cursor = () => page.locator('#overlay').evaluate((c) => getComputedStyle(c).cursor);
    assert.equal(await cursor(), 'default');
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 20, y);
    assert.equal(await cursor(), 'default');
    await page.mouse.up();
    assert.ok(Math.abs((await world())[0] - x - 20) < 1);
    assert.equal(await page.locator('#hits button').count(), 0);
    const scale = await page.evaluate(() => renderer.view.s);
    await page.mouse.move(box.x + 55, box.y + 40);
    await page.mouse.down({ button: 'right' });
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.waitForFunction(() => renderer.rubber);
    await page.mouse.up({ button: 'right' });
    assert.ok(await page.evaluate((old) => !renderer.rubber && renderer.view.s > old, scale));
    const beforeFit = await page.innerText('#state');
    await page.click('#fit');
    await page.waitForFunction((old) => renderer.scene.tileView.s === renderer.view.s && state.innerText !== old, beforeFit);
    // Force one protocol-level Reduce and allow the real Worker to finish the retry.
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js'),
        send = Wasm.prototype.control;
      Wasm.prototype.control = function (request) {
        if (request.op !== 'pick') return send.call(this, request);
        Wasm.prototype.control = send;
        return { ...request, op: 'reply', reason: 'reduce' };
      };
    });
    await page.mouse.click(x, y);
    await page.waitForSelector('#hits button', { state: 'attached' });
    assert.ok(await page.isVisible('#right #p4'));
    assert.match(await page.innerText('#banner'), /Reduce/);
    assert.ok((await page.locator('#hits button[data-kind=el]').count()) >= 6);
    assert.ok(await page.isVisible('#tools #mode'));
    await page.keyboard.press('h');
    assert.equal(await page.getAttribute('#mode', 'aria-pressed'), 'true');
    const context = async () => {
      await page.mouse.click(x, y, { button: 'right' });
      await page.waitForSelector('#menu button');
    };
    await context();
    assert.equal(await page.locator('#menu button').count(), 6);
    // Opening the overlapping-hit popup must NOT overwrite #hits (cleared by `h`) before a choice is made.
    assert.equal(await page.locator('#hits button').count(), 0);
    await page.keyboard.press('Escape');
    await page.waitForSelector('#menu', { state: 'hidden' });
    assert.equal(await page.locator('#hits button').count(), 0);
    await context();
    await page.click('#project');
    await page.waitForSelector('#menu', { state: 'hidden' });
    await context();
    await page.mouse.move(x - 10, y);
    await page.mouse.wheel(0, 40);
    await page.waitForSelector('#menu', { state: 'hidden' });
    await page.click('#fit');
    await page.waitForTimeout(250);
    await context();
    await page.locator('#menu button').filter({ hasText: 'child' }).first().click();
    await page.waitForFunction(() => renderer.sel?.path?.length);
    assert.ok((await page.locator('#hits button[data-kind=inst]').count()) >= 6);
    assert.ok(await page.isVisible('#right #p4'));
    await page.keyboard.press('5');
    assert.ok(await page.isVisible('#right #p5'));
    await page.click('#right .move');
    await page.keyboard.press('Control+b');
    await page.waitForFunction(() => renderer.scene.tileView.W === Math.round(overlay.clientWidth * devicePixelRatio) && overlay.width > 1000);
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await ready(page, true);
    const beforeMore = await page.evaluateHandle(() => renderer.scene.tileView);
    const [X, Y] = await world();
    await page.focus('#overlay');
    await page.keyboard.press('Escape');
    await page.mouse.click(X, Y);
    await page.waitForFunction(() => renderer.sel && hits.querySelector('button') && summary.querySelector('.card'));
    assert.ok(await page.isVisible('#railL'));
    await page.mouse.click(X, Y, { button: 'right' });
    await page.waitForSelector('#menu button');
    await page.getByRole('menuitem', { name: 'More…' }).click();
    assert.ok(await page.isVisible('#left #p5'));
    assert.equal(await page.evaluate(() => document.activeElement.id), 'hits');
    await page.waitForTimeout(250); // Let the resize debounce finish.
    assert.ok(await page.evaluate(async (grid) => {
      if (renderer.scene.rgbaMode) return !!renderer.scene.centerDone && !!renderer.rgbaSurface?.surface;
      const { containsGrid } = await import('/assets/render/progressive.js');
      return renderer.scene.tileView === grid && grid.W > Math.round(overlay.clientWidth * devicePixelRatio) &&
        containsGrid(grid, { ...renderer.view, dpr: devicePixelRatio, width: overlay.clientWidth, height: overlay.clientHeight });
    }, beforeMore));
    for (const label of ['More…', '更多…']) {
      if (label === '更多…') await setLanguage(page, 'zh');
      assert.equal(await page.locator('#hits button').count(), 18);
      assert.ok(
        await page.locator('#hits').evaluate((n) => {
          n.scrollTop = n.scrollHeight;
          return n.scrollTop > 0;
        })
      );
      const [px, py] = await world();
      await page.mouse.click(px, py, { button: 'right' });
      await page.getByRole('menuitem', { name: label }).click();
      assert.equal(await page.evaluate(() => document.activeElement.id), 'hits');
    }
    await setLanguage(page, 'en');
    console.log('Scrolled 18 hits → first right-click reopens More in EN and ZH');
    console.log('Docking, rails, Library single-click, File open, Render Mode, Grid, primary pan, right zoom, 5+More and bitmap passed');
  } finally {
    await page.close();
  }
}

export async function reviewFixes({ pageAt, site, source, ready }) {
  const page = await pageAt(site + '/?lang=en');
  try {
    await page.waitForSelector('#desktopWelcome:not([hidden])');
    await openFixture(page, demoContacts);
    await ready(page);
    await page.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await page.waitForFunction(() => window.renderer);

    // Fix #4 (P2): Ctrl+Enter exits edit mode without inserting a newline into untouched source.
    const untouched = await editorGetText(page);
    await page.click('#editText');
    assert.equal(await editorIsReadOnly(page), false);
    await page.locator('#editor .cm-content').click();
    await page.keyboard.press('Control+Enter');
    assert.equal(await editorIsReadOnly(page), true);
    assert.equal(await editorGetText(page), untouched);
    console.log('Ctrl+Enter exited edit mode cleanly with byte-identical source');

    // Fix #8 (P2): Cascading menus support full keyboard navigation (Enter/ArrowDown/ArrowRight/Home/End/ArrowLeft/Escape).
    await page.mouse.move(1400, 880);
    await page.focus('#viewMenu');
    await page.keyboard.press('Enter');
    await page.waitForSelector('#menu button');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.menuId), 'fit');
    for (let i = 0; i < 12; i++) {
      if ((await page.evaluate(() => document.activeElement?.textContent))?.includes('Render Mode')) break;
      await page.keyboard.press('ArrowDown');
    }
    assert.match(await page.evaluate(() => document.activeElement?.textContent ?? ''), /Render Mode/);
    await page.keyboard.press('ArrowRight');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.menuId), 'render-0');
    await page.keyboard.press('ArrowDown');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.menuId), 'render-1');
    await page.keyboard.press('End');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.menuId), 'render-2');
    await page.keyboard.press('Home');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.menuId), 'render-0');
    await page.keyboard.press('ArrowLeft');
    assert.match(await page.evaluate(() => document.activeElement?.textContent ?? ''), /Render Mode/);
    await page.keyboard.press('Escape');
    await page.waitForSelector('#menu', { state: 'hidden' });
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'viewMenu');

    // Fix #6 (Round 2 P2): Tab / Shift+Tab from open menu AND cascading submenu advance cleanly to adjacent controls.
    await page.focus('#viewMenu');
    await page.keyboard.press('Enter');
    await page.waitForSelector('#menu button');
    await page.keyboard.press('Tab');
    await page.waitForSelector('#menu', { state: 'hidden' });
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'measureMenu');
    await page.focus('#viewMenu');
    await page.keyboard.press('Enter');
    await page.waitForSelector('#menu button');
    await page.keyboard.press('Shift+Tab');
    await page.waitForSelector('#menu', { state: 'hidden' });
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'editMenu');
    for (const [key, expectedId] of [
      ['Tab', 'measureMenu'],
      ['Shift+Tab', 'editMenu']
    ]) {
      await page.focus('#viewMenu');
      await page.keyboard.press('Enter');
      await page.waitForSelector('#menu button');
      await page.keyboard.press('End');
      await page.keyboard.press('ArrowRight');
      await page.waitForSelector('.submenu:not([hidden])');
      await page.keyboard.press(key);
      await page.waitForSelector('#menu', { state: 'hidden' });
      assert.equal(await page.evaluate(() => document.activeElement?.id), expectedId);
    }
    console.log('Cascading menu keyboard navigation + Tab/Shift+Tab verified');

    // Real D4 rotated & mirrored SREF/AREF design renders cleanly in BOTH Worker Vectors and Worker Bitmap coverage,
    // with exact matrix decoding and verified device-space coverage pixels, while genuine non-D4 (angle=45) and >256-page
    // designs degrade calmly to Vectors with truthful localized notices.
    const d4Rotated = `from __future__ import laylark_0_2

METAL = layer(1, 0)
VIA = layer(2, 0)

class Tech(BaseTech):
    dbu = nm
    grid = nm

@cell(name="LShape", tech=Tech)
def lshape():
    place(box((0, 0), (4, 1)), layer=METAL)
    place(box((0, 0), (1, 3)), layer=METAL)
    place(box((3, 0.2), (3.8, 0.8)), layer=VIA)
    place(box((0.2, 2.2), (0.8, 2.8)), layer=VIA)

@cell(name="Quad", tech=Tech)
def quad():
    place(lshape(), x=1, y=1, orient="R0")
    place(lshape(), x=-1, y=1, orient="R90")
    place(lshape(), x=-1, y=-1, orient="R180")
    place(lshape(), x=1, y=-1, orient="MX")

@cell(name="D4Top", tech=Tech)
def d4_top():
    place(quad(), x=6, y=6, orient="R90")
    place(lshape(), x=15, y=1, orient="R90")
    place(lshape(), x=24, y=2, orient="MY", cols=2, rows=2, col_step=(6, 0), row_step=(0, 5))
    place(lshape(), x=20, y=-4, orient="MXR90")
    place(lshape(), x=28, y=-1, orient="MYR90")

@entry(tech=Tech, dbu=nm, grid=nm)
def main():
    place(d4_top())
`;
    await page.setInputFiles('#files', { name: 'd4-rot.lyk', mimeType: 'text/plain', buffer: Buffer.from(d4Rotated) });
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('D4Top'));
    await ready(page);
    assert.match(await page.innerText('#actual'), /Vectors/);
    const rotInfo = await page.evaluate(() => {
      const refs = renderer.scene.structs.flatMap((s) => s?.refs ?? []);
      const r90 = refs.find((x) => x.transformed && x.m[0] === 0 && x.m[1] === 1 && x.m[2] === -1 && x.m[3] === 0);
      const anyUnsupported = refs.some((x) => x.unsupportedBitmap);
      return { foundR90: !!r90, m: r90?.m ?? null, anyUnsupported };
    });
    assert.equal(rotInfo.foundR90, true);
    assert.equal(rotInfo.anyUnsupported, false);
    assert.deepEqual(rotInfo.m.slice(0, 4), [0, 1, -1, 0]);

    // Requesting Bitmap on D4 rotated/mirrored SREF + AREF succeeds with real Worker Wasm coverage tiles!
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await ready(page, true);
    assert.match(await page.innerText('#actual'), /Bitmap coverage/i);
    assert.equal(await page.evaluate(() => banner.hidden), true);
    assert.ok(await page.evaluate(() => renderer.scene.rgbaMode ? renderer.scene.centerDone : renderer.scene.tiles.length > 0));
    await page.click('#fit');
    await page.waitForFunction(() => renderer.scene.rgbaMode
      ? renderer.scene.centerDone && renderer.rgbaSurface?.surface?.s === renderer.view.s
      : renderer.scene.tiles.length > 0 && renderer.scene.tileView?.s === renderer.view.s);

    // Verify exact pixel placement on rotated nested Quad, direct R90 SREF, mirrored 2x2 AREF, and MYR90 SREF!
    const sampleInk = (wx, wy) =>
      page.evaluate(
        ([x, y]) => {
          const { cx, cy, s } = renderer.view;
          const dpr = window.devicePixelRatio || 1;
          const W = overlay.clientWidth,
            H = overlay.clientHeight;
          const px = Math.round(((x - cx) * s + W / 2) * dpr);
          const py = Math.round((H / 2 - (y - cy) * s) * dpr);
          renderer.draw();
          const { rgba, w } = renderer.readback();
          let contrast = 0;
          for (let j = py - 1; j <= py + 1; j++) for (let i = px - 1; i <= px + 1; i++) {
            const p = 4 * (j * w + i);
            for (let ch = 0; ch < 3; ch++) contrast = Math.max(contrast, Math.abs(rgba[p+ch] - rgba[ch]));
          }
          return contrast;
        },
        [wx, wy]
      );
    for (const [label, wx, wy, filled] of [
      ['nested R90*R0 long arm', 4500, 10400, true],
      ['nested R90*R0 empty corner', 2500, 10400, false],
      ['direct R90 long arm', 14500, 4400, true],
      ['direct R90 short arm', 12500, 1500, true],
      ['direct R90 unrotated ghost', 18400, 1500, false],
      ['mirrored MY AREF (1,1) long arm', 26600, 7500, true],
      ['mirrored MY AREF (1,1) short arm', 29500, 9500, true],
      ['mirrored MY AREF unmirrored ghost', 33400, 7500, false],
      ['direct MYR90 long arm', 27500, -4400, true]
    ]) {
      const a = await sampleInk(wx, wy);
      assert.equal(a > 0, filled, `D4 bitmap parity failed for ${label} at (${wx}, ${wy}): contrast=${a}`);
    }
    await snapV6(page, '01-wasm-rotated-bitmap-coverage');

    // Switching from active Bitmap coverage (Contacts) to D4 rotated design stays cleanly in Bitmap coverage!
    await openFixture(page, demoContacts, 'contacts.lyk');
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('range(6)'));
    await ready(page, true);
    await page.setInputFiles('#files', { name: 'd4-rot2.lyk', mimeType: 'text/plain', buffer: Buffer.from(d4Rotated) });
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('D4Top') && (state.textContent.includes('RGBA') || state.textContent.includes('Coverage')));
    assert.match(await page.innerText('#actual'), /Bitmap coverage/i);
    assert.equal(await page.evaluate(() => banner.hidden && (renderer.scene.rgbaMode ? renderer.scene.centerDone : renderer.scene.tiles.length > 0)), true);

    // Genuine non-D4 transform (angle=45) falls back calmly to Vectors with scaled/non-orthogonal notice.
    const nonD4 = `from __future__ import laylark_0_2
METAL = layer(1, 0)
class Tech(BaseTech):
    dbu = nm
    grid = nm
@cell(name="Unit", tech=Tech)
def unit():
    place(box((0, 0), (3, 1)), layer=METAL)
@cell(name="Top45", tech=Tech)
def top45():
    place(unit(), x=2, y=2, angle=45)
@entry(tech=Tech, dbu=nm, grid=nm)
def main():
    place(top45())
`;
    await page.setInputFiles('#files', { name: 'rot45.lyk', mimeType: 'text/plain', buffer: Buffer.from(nonD4) });
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('Top45') && state.textContent.includes('Vectors'));
    assert.match(await page.innerText('#actual'), /Vectors/);
    assert.equal(await page.locator('#check').isDisabled(), false);
    assert.match(await page.innerText('#banner'), /scaled or non-orthogonal instance transforms/i);

    // D4-only designs exceeding Wasm's 64 KiB control limit (14x16=224 pages, 69 KiB) or 256-page limit (17x16=272)
    // both load in Vectors and switch to a bounded bitmap overview.
    for (const [cols, name] of [[14, 'Arr224'], [17, 'Arr272'], [3162,'LargeArray']]) {
      await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-1');
      await ready(page);
      const over = `from __future__ import laylark_0_2
METAL = layer(1, 0)
class Tech(BaseTech):
    dbu = nm
    grid = nm
@cell(name="Unit", tech=Tech)
def unit():
    place(box((0, 0), (1, 2)), layer=METAL)
@cell(name="${name}", tech=Tech)
def arr():
    place(unit(), x=0, y=0, orient="R90", cols=${cols}, rows=${cols===3162?3162:16}, col_step=(3, 0), row_step=(0, 3))
@entry(tech=Tech, dbu=nm, grid=nm)
def main():
    place(arr())
`;
      await page.setInputFiles('#files', { name: name.toLowerCase() + '.lyk', mimeType: 'text/plain', buffer: Buffer.from(over) });
      await page.waitForFunction((tag) => editor.cm.state.doc.toString().includes(tag) && state.textContent.includes('Vectors'), name);
      await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
      await page.waitForFunction(() =>
        (renderer.scene.rgbaMode && renderer.scene.centerDone) ||
        (renderer.scene.simplified && renderer.scene.tiles.length > 0)
      );
      if (cols===3162) {
        const ok=await page.evaluate(async()=> (await laylarkViewer.run('set-view',{bounds:[0,0,8000,8000]})).ok);
        assert.equal(ok,true);
        await page.waitForFunction(()=>renderer.scene.coverage && !renderer.scene.simplified &&
          (renderer.scene.rgbaMode ? renderer.scene.centerDone : renderer.scene.tiles.length>0));
      }
      assert.doesNotMatch(await page.innerText('#banner'), /Reduce instance count/i);
    }

    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-1');
    await ready(page);
    // abs_angle=True under R90, mirrored MX, and multi-level nesting (R90 -> MX -> abs_angle=0 -> R90):
    // Fit bbox, WebGL2 vectors, and Worker Wasm Bitmap coverage agree pixel-for-pixel.
    const absDesign = `from __future__ import laylark_0_2

METAL = layer(1, 0)

class Tech(BaseTech):
    dbu = nm
    grid = nm

@cell(name="Leaf", tech=Tech)
def leaf():
    place(box((10, 0), (14, 1)), layer=METAL)

@cell(name="MidAbs0", tech=Tech)
def mid_abs0():
    place(leaf(), x=0, y=0, angle=0, abs_angle=True)

@cell(name="MidAbs90", tech=Tech)
def mid_abs90():
    place(leaf(), x=0, y=0, angle=90, abs_angle=True)

@cell(name="MidNestLeaf", tech=Tech)
def mid_nest_leaf():
    place(leaf(), x=0, y=0, orient="R90")

@cell(name="MidNestAbs", tech=Tech)
def mid_nest_abs():
    place(mid_nest_leaf(), x=0, y=0, angle=0, abs_angle=True)

@cell(name="MidNestMX", tech=Tech)
def mid_nest_mx():
    place(mid_nest_abs(), x=0, y=0, orient="MX")

@cell(name="AbsTop", tech=Tech)
def abs_top():
    place(mid_abs0(), x=0, y=0, orient="R90")
    place(mid_abs90(), x=0, y=6, orient="MX")
    place(mid_nest_mx(), x=20, y=0, orient="R90")

@entry(tech=Tech, dbu=nm, grid=nm)
def main():
    place(abs_top())
`;
    const priorRevision = await page.evaluate(() => renderer.scene.revision);
    await page.setInputFiles('#files', { name: 'abs-angle.lyk', mimeType: 'text/plain', buffer: Buffer.from(absDesign) });
    await page.waitForFunction(previous => renderer.scene && renderer.scene.revision !== previous &&
      editor.cm.state.doc.toString().includes('AbsTop') && state.textContent.includes('Vectors'), priorRevision);
    await page.click('#fit');
    const absBounds = await page.evaluate(() => renderer.bounds());
    assert.deepEqual(absBounds, [0, -14000, 20000, 20000]);
    const absProbes = [
      ['abs_angle=0 under R90 true', 12000, 500, true],
      ['abs_angle=0 under R90 broken ghost', -500, 12000, false],
      ['abs_angle=90 under MX true', 500, 18000, true],
      ['abs_angle=90 under MX wrong sign', -500, 18000, false],
      ['nested R90->MX->abs0->R90 true', 19500, -12000, true],
      ['nested R90->MX->abs0->R90 ghost', 32000, -500, false]
    ];
    // Sample WebGL2 vector pixels at the exact same world coordinates before switching to Bitmap coverage.
    const vecInked = await page.evaluate((probes) => {
      renderer.draw();
      const { rgba, w, h } = renderer.readback();
      const bgR = rgba[0], bgG = rgba[1], bgB = rgba[2];
      const { cx, cy, s } = renderer.view;
      const dpr = window.devicePixelRatio || 1;
      const W = overlay.clientWidth, H = overlay.clientHeight;
      return probes.map(([, wx, wy]) => {
        const px = Math.round(((wx - cx) * s + W / 2) * dpr);
        const py = Math.round((H / 2 - (wy - cy) * s) * dpr);
        if (px < 1 || py < 1 || px >= w - 1 || py >= h - 1) return false;
        for (let dy = -1; dy <= 1; dy++) {
          for (let dx = -1; dx <= 1; dx++) {
            const idx = ((py + dy) * w + (px + dx)) * 4;
            if (Math.abs(rgba[idx] - bgR) + Math.abs(rgba[idx + 1] - bgG) + Math.abs(rgba[idx + 2] - bgB) > 12) return true;
          }
        }
        return false;
      });
    }, absProbes);
    for (let i = 0; i < absProbes.length; i++) {
      assert.equal(vecInked[i], absProbes[i][3], `WebGL2 vector abs_angle mismatch for ${absProbes[i][0]}`);
    }
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await ready(page, true);
    assert.match(await page.innerText('#actual'), /Bitmap coverage/i);
    assert.equal(await page.evaluate(() => banner.hidden && (renderer.scene.rgbaMode ? renderer.scene.centerDone : renderer.scene.tiles.length > 0)), true);
    for (let i = 0; i < absProbes.length; i++) {
      const [label, wx, wy, filled] = absProbes[i];
      const a = await sampleInk(wx, wy);
      assert.equal(a > 0, filled, `Worker bitmap abs_angle mismatch for ${label}: contrast=${a}`);
      assert.equal(a > 0, vecInked[i], `WebGL2 vector vs Worker bitmap disagreement for ${label}`);
    }
    // Reset Render Mode back to Auto so subsequent tests start cleanly in Vectors.
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-0');
    await ready(page);
    console.log('Real D4 + abs_angle WebGL2/Wasm bitmap parity + 64 KiB (14x16) / >256-page / non-D4 fallbacks verified');

    // Fix #3 (P1): Bitmap Reduce failure during replacement retries same inventory in Vectors (no stale rev mismatch),
    // and a delayed Bitmap failure never overwrites a subsequent Auto selection.
    await openFixture(page, demoContacts, 'contacts.lyk');
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('range(6)'));
    await ready(page);
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await ready(page, true);
    const revBeforeSwitch = await page.evaluate(() => renderer.scene.revision);
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const origRgba = Wasm.prototype.renderRgba;
      Wasm.prototype.renderRgba = async function (req, consume) {
        if (req.stage !== 'center') return origRgba.call(this, req, consume);
        Wasm.prototype.renderRgba = origRgba;
        return { cancelled: false, unsupported: true, degradedLayers: [], activeEngine: 'direct', maskCacheBytes: 0, foldedCount: 0, elapsedMs: 0 };
      };
      const orig = Wasm.prototype.render;
      Wasm.prototype.render = function (begin, scene, bitmap) {
        if (begin.target === 'tiles') {
          Wasm.prototype.render = orig;
          return { error: 'Reduce' };
        }
        return orig.call(this, begin, scene, bitmap);
      };
    });
    await openFixture(page, demoBus, 'bus.lyk');
    await page.waitForFunction(
      (prev) =>
        editor.cm.state.doc.toString().includes('range(16)') &&
        renderer.scene &&
        renderer.scene.revision !== prev &&
        state.textContent.includes('Vectors'),
      revBeforeSwitch
    );
    assert.equal(await page.locator('#check').isDisabled(), false);
    assert.match(await page.innerText('#actual'), /Vectors/);
    // Verify Find works on the newly committed replacement revision!
    await editorSetCursor(page, 'place(box((0, 0), (1, 12))');
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /Highlighted \d+/.test(findStatus.textContent));

    // Delayed Bitmap failure must not overwrite a subsequent Auto selection.
    const stateBeforeAuto = await page.innerText('#state');
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const origRgba = Wasm.prototype.renderRgba;
      const orig = Wasm.prototype.render;
      window.releaseDelayedBitmap = null;
      Wasm.prototype.renderRgba = async function (req, consume) {
        if (req.stage !== 'center') return origRgba.call(this, req, consume);
        Wasm.prototype.renderRgba = origRgba;
        await new Promise((r) => (window.releaseDelayedBitmap = r));
        return { cancelled: false, unsupported: true, degradedLayers: [], activeEngine: 'direct', maskCacheBytes: 0, foldedCount: 0, elapsedMs: 0 };
      };
      Wasm.prototype.render = async function (begin, scene, bitmap) {
        if (begin.target === 'tiles') {
          Wasm.prototype.render = orig;
          await new Promise((r) => (window.releaseDelayedBitmap = r));
          return { error: 'Reduce' };
        }
        return orig.call(this, begin, scene, bitmap);
      };
    });
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await page.waitForFunction(() => typeof window.releaseDelayedBitmap === 'function');
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-0');
    await page.evaluate(() => window.releaseDelayedBitmap());
    await page.waitForFunction(
      (prev) => state.textContent !== prev && state.textContent.includes('Vectors'),
      stateBeforeAuto
    );
    await page.click('#viewMenu');
    await page.locator('#menu button.opens').filter({ hasText: 'Render Mode' }).first().hover();
    await page.waitForSelector('.submenu:not([hidden])');
    assert.equal(await page.locator('.submenu:not([hidden]) [data-menu-id="render-0"]').getAttribute('aria-checked'), 'true');
    await page.keyboard.press('Escape');
    console.log('Bitmap replacement vector retry and delayed-failure Auto preservation verified');

    // Fix #5 (P2): Find checks individual occurrence boxes; offscreen-gap viewport focuses a real occurrence.
    await page.setInputFiles('#files', { name: 'contracts.lyk', mimeType: 'text/plain', buffer: Buffer.from(source) });
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('assert_width(A, 2, name="width")'));
    await ready(page);
    await page.evaluate(() => {
      renderer.view = { cx: 3000, cy: 500, s: 2 };
      renderer.frame();
    });
    await editorSetCursor(page, 'place(box((0, 0), (1, 1)), layer=A)');
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /focused/i.test(findStatus.textContent));
    const hasVisibleBox = await page.evaluate(() => {
      const va = renderer.viewArea(overlay.clientWidth, overlay.clientHeight);
      const scan = renderer.inspectHighlight(va, { cx: renderer.view.cx, cy: renderer.view.cy });
      const all = renderer.inspectHighlight(null, { cx: renderer.view.cx, cy: renderer.view.cy });
      return scan.inScopeCount >= 1 && scan.anyVisible && all.inScopeCount >= 2;
    });
    assert.equal(hasVisibleBox, true);
    console.log('Find offscreen-gap individual-occurrence focus verified');

    // Fix #5 (Round 2 P2): Find on a parent-only line while drilled into a child reports out-of-scope honestly.
    await page.click('#tab3');
    await page.locator('#hier button').filter({ hasText: 'child #0' }).first().click();
    await page.waitForFunction(() => renderer.root !== null && crumb.textContent.includes('child'));
    await page.click('#tab2');
    await editorSetCursor(page, 'place(box((0, 0), (1, 1)), x=2, layer=A)');
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /outside the current drilled cell/i.test(findStatus.textContent));
    assert.doesNotMatch(await page.innerText('#findStatus'), /Highlighted/);
    await page.locator('#crumb button').first().click();
    await page.waitForFunction(() => renderer.root === 0 || !crumb.textContent.includes('›'));
    const beforeFit = await page.innerText('#state');
    await page.click('#fit');
    await page.waitForFunction((old) => renderer.scene.tileView.s === renderer.view.s && state.innerText !== old, beforeFit);
    console.log('Drilled-cell out-of-scope Find notice verified');

    // Fix #4 (Round 2 P2): Delayed Find cancelled when switching source files (never publishes onto another file).
    const multiFiles = [
      {
        name: 'main.lyk',
        mimeType: 'text/plain',
        buffer: Buffer.from(
          'from __future__ import laylark_0_2\nload("a.lyk", "T", "A", "unit")\n@entry(tech=T, dbu=nm, grid=nm)\ndef main():\n    place(unit())\n'
        )
      },
      {
        name: 'a.lyk',
        mimeType: 'text/plain',
        buffer: Buffer.from(
          'from __future__ import laylark_0_2\nA = layer(1, 0)\nclass T(BaseTech):\n    dbu = nm\n    grid = nm\n@cell(name="unit", tech=T)\ndef unit():\n    place(box((0, 0), (1, 1)), layer=A)\n'
        )
      }
    ];
    await page.setInputFiles('#files', multiFiles);
    await page.waitForFunction(() => tabs.options.length >= 2 && state.textContent.includes('Vectors'));
    await page.click('#tab2');
    await editorSetCursor(page, 'place(unit())');
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'search') {
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 420));
        }
        return orig.call(this, op, args, current);
      };
    });
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /Searching layout/.test(findStatus.textContent));
    const otherTab = await page.evaluate(() => [...tabs.options].find((o) => o.value.endsWith('/a.lyk'))?.value);
    assert.ok(otherTab);
    await page.selectOption('#tabs', otherTab);
    await page.waitForFunction(() => findStatus.hidden && findStatus.textContent === '');
    await page.waitForTimeout(500);
    assert.equal(
      await page.evaluate((v) => tabs.value === v && findStatus.hidden && findStatus.textContent === '', otherTab),
      true
    );
    console.log('File switch cancelled delayed Find cleanly');

    // Reload contracts.lyk for delayed search, rapid hit switch, and slow-query checks.
    await page.setInputFiles('#files', { name: 'contracts.lyk', mimeType: 'text/plain', buffer: Buffer.from(source) });
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('assert_width(A, 2, name="width")'));
    await ready(page);
    await page.click('#tab2');
    await editorSetCursor(page, 'place(box((0, 0), (1, 1)), layer=A)');

    // Fix #6 (P2): Cancelled delayed search clears "Searching layout…" cleanly and does not stay stuck.
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'search') {
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 480));
        }
        return orig.call(this, op, args, current);
      };
    });
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /Searching layout/.test(findStatus.textContent));
    await page.click('#fit');
    await page.waitForFunction(() => findStatus.hidden && findStatus.textContent === '');
    await page.waitForTimeout(550);
    assert.equal(await page.evaluate(() => findStatus.hidden && findStatus.textContent === ''), true);
    console.log('Cancelled delayed search cleared Searching layout cleanly');

    // Fix #7 (P2): Slow-query cue is visible (non-zero rect) while Layers tab is active (Inspector hidden),
    // covering both delayed pick AND delayed source lookup.
    await page.click('#tab4');
    assert.equal(await page.isVisible('#p5'), false);
    const clickBox = await page.evaluate(() => {
      const { cx, cy, s } = renderer.view,
        b = overlay.getBoundingClientRect();
      return [b.x + b.width / 2 + (500 - cx) * s, b.y + b.height / 2 - (500 - cy) * s];
    });
    for (const slowOp of ['pick', 'source']) {
      await page.click('#tab4');
      assert.equal(await page.isVisible('#p5'), false);
      await page.evaluate(async (targetOp) => {
        const { Wasm } = await import('/assets/shells/wasm.js');
        const orig = Wasm.prototype.query;
        Wasm.prototype.query = async function (op, args, current) {
          if (op === targetOp) {
            Wasm.prototype.query = orig;
            await new Promise((r) => setTimeout(r, 650));
          }
          return orig.call(this, op, args, current);
        };
      }, slowOp);
      await page.mouse.click(clickBox[0], clickBox[1]);
      await page.waitForFunction(() => {
        const n = document.getElementById('queryStatus');
        if (!n || n.hidden) return false;
        const r = n.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && /Querying|查询中/.test(n.textContent);
      }, null, { timeout: 5000 });
      await page.waitForFunction(() => document.getElementById('queryStatus')?.hidden === true, null, { timeout: 5000 });
    }
    console.log('Always-visible slow-query cue verified for both pick and source while Inspector is hidden');
    await page.click('#tab5');

    // Fix #3 (Round 2 P2): Rapid Inspector hit switching with delayed source lookup never mixes stale actions.
    const overlapSrc =
      'from __future__ import laylark_0_2\nA = layer(1, 0)\nB = layer(2, 0)\nclass T(BaseTech):\n    dbu = nm\n    grid = nm\n@cell(name="Pair", tech=T)\ndef pair():\n    place(box((0, 0), (2, 2)), layer=A)\n    place(box((0, 0), (2, 2)), layer=B)\n@entry(tech=T, dbu=nm, grid=nm)\ndef main():\n    place(pair())\n';
    const prevOverlapRev = await page.evaluate(() => renderer.scene.revision);
    await page.setInputFiles('#files', { name: 'overlap.lyk', mimeType: 'text/plain', buffer: Buffer.from(overlapSrc) });
    await page.waitForFunction(
      (prev) => renderer.scene && renderer.scene.revision !== prev && state.textContent.includes('Vectors'),
      prevOverlapRev
    );
    const mid = await page.evaluate(() => {
      const { cx, cy, s } = renderer.view,
        b = overlay.getBoundingClientRect();
      return [b.x + b.width / 2 + (1000 - cx) * s, b.y + b.height / 2 - (1000 - cy) * s];
    });
    await page.mouse.click(mid[0], mid[1]);
    await page.waitForFunction(() => hits.querySelectorAll('button').length >= 2 && actions.querySelectorAll('button').length >= 1);
    const firstSourceLabel = await page.locator('#actions button').first().innerText();
    const otherSourceLabel = firstSourceLabel.includes('· 9') ? 'overlap.lyk · 10' : 'overlap.lyk · 9';
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      let delayed = false;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'source' && !delayed) {
          delayed = true;
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 460));
        }
        return orig.call(this, op, args, current);
      };
    });
    await page.locator('#hits button').nth(0).click();
    await page.waitForTimeout(30);
    await page.locator('#hits button').nth(1).click();
    await page.waitForFunction((expected) => actions.textContent.includes(expected), otherSourceLabel);
    await page.waitForTimeout(550);
    const actText = await page.innerText('#actions');
    assert.ok(actText.includes(otherSourceLabel), `Expected ${otherSourceLabel} in ${actText}`);
    assert.ok(!actText.includes(firstSourceLabel), `Unexpected stale ${firstSourceLabel} in ${actText}`);
    assert.equal(await page.locator('#actions button').filter({ hasText: /overlap\.lyk/ }).count(), 1);
    console.log('Rapid Inspector hit switching dropped stale delayed source/replay actions');

    // Fix #5 (Round 3 P2): Delayed REJECTED source and replay queries from superseded hits never overwrite newer selection status.
    const goodState = await page.innerText('#state');
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      let tripped = false;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'source' && !tripped) {
          tripped = true;
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 380));
          throw Error('Injected stale source rejection');
        }
        return orig.call(this, op, args, current);
      };
    });
    await page.locator('#hits button').nth(0).click();
    await page.waitForTimeout(30);
    await page.locator('#hits button').nth(1).click();
    await page.waitForFunction((expected) => actions.textContent.includes(expected), otherSourceLabel);
    await page.waitForTimeout(480);
    assert.equal(await page.innerText('#state'), goodState);
    assert.ok((await page.innerText('#actions')).includes(otherSourceLabel));

    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.replay;
      Wasm.prototype.replay = async function () {
        Wasm.prototype.replay = orig;
        await new Promise((r) => setTimeout(r, 380));
        throw Error('Injected stale replay rejection');
      };
    });
    await page.locator('#actions button').filter({ hasText: 'Replay element' }).click();
    await page.waitForTimeout(30);
    await page.locator('#hits button').nth(0).click();
    await page.waitForFunction((expected) => actions.textContent.includes(expected), firstSourceLabel);
    await page.waitForTimeout(480);
    assert.equal(await page.innerText('#state'), goodState);

    // Delayed REJECTED complete-source (tier: 'complete') query during Replay while switching hits.
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'source' && args?.tier === 'complete') {
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 380));
          throw Error('Injected stale complete-source rejection');
        }
        return orig.call(this, op, args, current);
      };
    });
    await page.locator('#actions button').filter({ hasText: 'Replay element' }).click();
    await page.waitForTimeout(30);
    await page.locator('#hits button').nth(1).click();
    await page.waitForFunction((expected) => actions.textContent.includes(expected), otherSourceLabel);
    await page.waitForTimeout(480);
    assert.equal(await page.innerText('#state'), goodState);
    console.log('Rejected stale source, replay, and complete-source requests dropped cleanly');

    // Fix #2 (Round 3 P2): Top-level Find with tight/truncated scan budget never falsely claims
    // "outside the current drilled cell" and still focuses cleanly.
    await page.evaluate(() => {
      const orig = renderer.inspectHighlight.bind(renderer);
      renderer.inspectHighlight = (area, opts = {}) => orig(area, { ...opts, maxBoxes: 1 });
      renderer.view = { cx: 50000, cy: 50000, s: 2 };
      renderer.frame();
    });
    await page.click('#tab2');
    await editorSetCursor(page, 'layer=A');
    await page.click('#find');
    await page.waitForFunction(() => !findStatus.hidden && /Highlighted 1 shape.*focused/i.test(findStatus.textContent));
    assert.doesNotMatch(await page.innerText('#findStatus'), /outside the current drilled cell/i);
    await page.evaluate(() => {
      delete renderer.inspectHighlight;
    });
    console.log('Top-level truncated Find focused cleanly without false out-of-scope notice');

    // Fix #2 & #8 (Round 2) + Fix #4 (Round 3 P2): Dual failure cleanup + live-updating already-open Run Summary modal.
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await ready(page, true);
    // Open Run Summary BEFORE dual failure and keep it open across failure -> recovery!
    const revBeforeFail = await page.evaluate(() => renderer.scene.revision);
    await page.click('#fileMenu');
    await page.locator('#menu [data-menu-id="run-summary"]').click();
    await page.waitForSelector('#summaryModal[open]');
    assert.match(await page.innerText('#record'), new RegExp(`"revision":\\s*"${revBeforeFail}"`));
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const origRender = Wasm.prototype.render;
      const origRgba = Wasm.prototype.renderRgba;
      let left = 2;
      Wasm.prototype.renderRgba = async function (req, consume) {
        if (req.stage === 'center' && left > 0) {
          left--;
          if (left === 0) Wasm.prototype.renderRgba = origRgba;
          return { cancelled: false, unsupported: true, degradedLayers: [], activeEngine: 'direct', maskCacheBytes: 0, foldedCount: 0, elapsedMs: 0 };
        }
        return origRgba.call(this, req, consume);
      };
      Wasm.prototype.render = function (begin, scene, bitmap) {
        if (left-- > 0) {
          if (left === 0) {
            Wasm.prototype.render = origRender;
            Wasm.prototype.renderRgba = origRgba;
          }
          return { error: 'Reduce' };
        }
        Wasm.prototype.render = origRender;
        return origRender.call(this, begin, scene, bitmap);
      };
    });
    await openFixture(page, demoContacts, 'contacts-fail.lyk');
    await page.waitForFunction(() => state.textContent === 'Recording unavailable');
    assert.equal(await page.evaluate(() => renderer.scene), null);
    assert.equal(await page.innerText('#actual'), '');
    assert.equal(await page.locator('#hier button').count(), 0);
    assert.equal(await page.locator('#index button').count(), 0);
    // Already-open Run Summary modal immediately clears stale rev and disables tabs
    assert.equal(await page.evaluate(() => summaryModal.open), true);
    assert.match(await page.innerText('#record'), /No recording summary available/i);
    assert.equal(await page.locator('#manifest').isDisabled(), true);
    assert.equal(await page.locator('#evidence').isDisabled(), true);
    // Recover while Run Summary modal is STILL open -> re-enables tabs and updates live to new revision!
    await openFixture(page, demoBus, 'bus-recover.lyk');
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('range(16)') && (state.textContent.includes('RGBA') || state.textContent.includes('Coverage')));
    assert.equal(await page.evaluate(()=>laylarkViewer.state().render.mode),'coverage');
    assert.equal(await page.evaluate(() => summaryModal.open), true);
    assert.equal(await page.locator('#manifest').isDisabled(), false);
    assert.equal(await page.locator('#evidence').isDisabled(), false);
    const revAfterRecover = await page.evaluate(() => renderer.scene.revision);
    assert.notEqual(revAfterRecover, revBeforeFail);
    assert.match(await page.innerText('#record'), new RegExp(`"revision":\\s*"${revAfterRecover}"`));
    await page.locator('#summaryModal form button').click();
    assert.equal(await page.evaluate(() => banner.hidden), true);
    assert.ok((await page.locator('#hier button').count()) > 0);
    // The recovered recording kept the user's bitmap preference.
    // Also verify Grid Settings shows Unavailable when scene is cleared on dual failure.
    await ready(page, true);
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const origRender = Wasm.prototype.render;
      const origRgba = Wasm.prototype.renderRgba;
      let left = 2;
      Wasm.prototype.renderRgba = async function (req, consume) {
        if (req.stage === 'center' && left > 0) {
          left--;
          if (left === 0) Wasm.prototype.renderRgba = origRgba;
          return { cancelled: false, unsupported: true, degradedLayers: [], activeEngine: 'direct', maskCacheBytes: 0, foldedCount: 0, elapsedMs: 0 };
        }
        return origRgba.call(this, req, consume);
      };
      Wasm.prototype.render = function (begin, scene, bitmap) {
        if (left-- > 0) {
          if (left === 0) {
            Wasm.prototype.render = origRender;
            Wasm.prototype.renderRgba = origRgba;
          }
          return { error: 'Reduce' };
        }
        Wasm.prototype.render = origRender;
        return origRender.call(this, begin, scene, bitmap);
      };
    });
    await openFixture(page, demoContacts, 'contacts-fail2.lyk');
    await page.waitForFunction(() => state.textContent === 'Recording unavailable');
    await page.click('#tab3');
    await page.fill('#filter', 'main');
    assert.equal(await page.locator('#index button').count(), 0);
    await chooseSubmenu(page, '#viewMenu', 'Grid & Origin', 'grid-settings');
    await page.waitForSelector('#gridModal[open]');
    assert.equal(await page.innerText('#gridPitch'), 'Unavailable');
    assert.equal(await page.innerText('#dbuPitch'), 'Unavailable');
    await page.locator('#gridModal button').click();
    console.log('Dual failure cleanup (Hierarchy, live open Run Summary, Grid Unavailable, repaired banner clear) verified');
  } finally {
    await page.close();
  }
}

// End-to-end verification + 6 real 1440x900 screenshots for all 12 Viewer Polish v2 features.
export async function polishV2({ pageAt, ready, site }) {
  // 1) Native SKY130 OTA2 session: covers items #1-#12 & captures all 6 v3 screenshots.
  const service = spawn(
    process.env.LAYLARK_CLI,
    ['serve', '--ui-dir', 'viewer/ui', '--config', 'site/src/cases/eval-config.json'],
    { stdio: ['ignore', 'pipe', 'inherit'] }
  );
  let page;
  try {
    const url = new URL((await createInterface({ input: service.stdout })[Symbol.asyncIterator]().next()).value);
    page = await pageAt(url.href);
    await ready(page);
    await page.setInputFiles('#styleFile', 'examples/open-pdk/sky130/sky130_opdk/display/sky130.styles.json');
    await page.waitForFunction(() => styleChoice.value.includes('sky130'));
    await setLanguage(page, 'zh');
    await setUiTheme(page, 'light');
    await page.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await page.waitForFunction(() => window.renderer);

    // Clean 5-menu header (no logo SVG, no Laylark brand, no Shutdown button)
    assert.equal(await page.locator('header svg, header strong, #stop').count(), 0);
    assert.deepEqual(
      await page.locator('header > button').allInnerTexts(),
      ['文件', '编辑', '视图', '测量', '帮助']
    );

    // #10: Active @entry displayed in header & Library with all 8 entries from app/main.lyk
    assert.equal(await page.isVisible('#entryWrap'), true);
    assert.equal(await page.locator('#entrySelect option').count(), 8);
    assert.equal(await page.inputValue('#entrySelect'), 'sky_ota2');
    assert.equal(await page.inputValue('#entryLibSelect'), 'sky_ota2');

    // #3: Footer cursor displays µm (not dbu)
    const stageBox = await page.locator('#overlay').boundingBox();
    await page.mouse.move(stageBox.x + stageBox.width * 0.45, stageBox.y + stageBox.height * 0.45);
    await page.waitForFunction(() => cursor.textContent.includes('µm'));
    assert.doesNotMatch(await page.innerText('#cursor'), /dbu/);

    // Show clean source file + layers for Shot 1
    await page.click('#tab2');
    await page.click('#tab4');
    await snapV3(page, '01-clean-4menu-entry-and-um');

    // #1: High zoom stays on GPU (no needsDouble fallback) & enforces zoom-in/zoom-out bounds!
    const zoomStats = await page.evaluate(async () => {
      const { needsDouble } = await import('/assets/render/webgl.js');
      const [minS, maxS] = renderer.scaleBounds();
      renderer.zoomAt(1e6, overlay.clientWidth / 2, overlay.clientHeight / 2);
      const clampedMax = renderer.view.s;
      renderer.draw();
      const gpuAtMax = !needsDouble(renderer.scene.structs, renderer.lastFrame);
      renderer.zoomAt(1e-9, overlay.clientWidth / 2, overlay.clientHeight / 2);
      const clampedMin = renderer.view.s;
      renderer.fit();
      renderer.draw();
      return { minS, maxS, clampedMax, clampedMin, gpuAtMax };
    });
    assert.equal(zoomStats.clampedMax, zoomStats.maxS);
    assert.equal(zoomStats.clampedMin, zoomStats.minS);
    assert.equal(zoomStats.gpuAtMax, true);

    // #2 & #5: Level pick selects an OTA2 cell -> grayscale-dims background, renders selected cell vivid,
    // highlights its place(...) source line with .cm-hl-line, and displays µm geometry in Inspector!
    await page.click('#mode');
    assert.equal(await page.getAttribute('#mode', 'aria-pressed'), 'true');
    const baselineShot = await page.evaluate(() => {
      renderer.draw();
      const d = renderer.readback().rgba;
      let sat = 0;
      for (let i = 0; i < d.length; i += 4) if (Math.max(d[i], d[i + 1], d[i + 2]) - Math.min(d[i], d[i + 1], d[i + 2]) > 40) sat++;
      return sat;
    });
    const cellPt = await page.evaluate(() => {
      const { cx, cy, s } = renderer.view;
      const b = overlay.getBoundingClientRect();
      return [b.x + b.width / 2 + (-7250 - cx) * s, b.y + b.height / 2 - (5000 - cy) * s];
    });
    await page.mouse.click(cellPt[0], cellPt[1]);
    await page.waitForFunction(
      () => renderer.sel && hits.querySelector('button[data-kind="inst"]') && summary.textContent.includes('µm')
    );
    // Click an SREF cell placement hit to verify vivid whole-cell highlight (reusing this.geo)
    // AND placement place(...) source-line jump!
    await page.click('#tab5');
    await page.locator('#hits button[data-kind="inst"]').first().click();
    await page.waitForFunction(
      () =>
        renderer.sel?.kind === 'inst' &&
        document.querySelectorAll('#editor .cm-hl-line').length > 0 &&
        actions.childElementCount > 0
    );
    const dimmedShot = await page.evaluate(() => {
      renderer.draw();
      const d = renderer.readback().rgba;
      let sat = 0;
      for (let i = 0; i < d.length; i += 4) if (Math.max(d[i], d[i + 1], d[i + 2]) - Math.min(d[i], d[i + 1], d[i + 2]) > 40) sat++;
      return sat;
    });
    assert.ok(dimmedShot > 0 && dimmedShot < baselineShot, `Expected dimmed grayscale background (${dimmedShot} < ${baselineShot})`);
    assert.doesNotMatch(await page.innerText('#summary'), /\bdbu\b/);
    assert.match(await page.innerText('#hits'), /µm/);
    await snapV3(page, '02-dimmed-highlight-and-cell-source');

    // #6: Pressing Esc clears BOTH canvas selection AND CodeMirror .cm-hl-line highlight!
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !renderer.sel && document.querySelectorAll('#editor .cm-hl-line').length === 0);
    await page.click('#mode'); // back to Through pick

    // #8: Non-edit CodeMirror focus must NOT block global shortcuts (1-6, F, G, H, Esc) while keeping search working!
    await page.click('#tab2');
    await page.locator('#editor .cm-content').click();
    await page.keyboard.press('4');
    assert.equal(await page.isVisible('#p4'), true);
    await page.keyboard.press('1');
    assert.equal(await page.isVisible('#p1'), true);
    await page.keyboard.press('2');
    assert.equal(await page.isVisible('#p2'), true);
    await page.locator('#editor .cm-content').click();
    await page.keyboard.press('g');
    assert.equal(await page.getAttribute('#gridToggle', 'aria-pressed'), 'true');
    await page.keyboard.press('g');
    assert.equal(await page.getAttribute('#gridToggle', 'aria-pressed'), 'false');
    await page.keyboard.press('h');
    assert.equal(await page.getAttribute('#mode', 'aria-pressed'), 'true');
    await page.keyboard.press('h');
    assert.equal(await page.getAttribute('#mode', 'aria-pressed'), 'false');
    // Ctrl+F search input still accepts '1' and 'f' normally!
    await page.keyboard.press('Control+f');
    await page.waitForSelector('#editor .cm-panel.cm-search input');
    await page.keyboard.type('1f');
    assert.equal(await page.isVisible('#p2'), true);
    await page.keyboard.press('Escape');

    // #4: Origin marker (circle-x) & Coordinate axes visible even when grid is OFF + Shot 3!
    await chooseSubmenu(page, '#viewMenu', '网格与原点', 'grid-settings');
    await page.waitForSelector('#gridModal[open]');
    assert.doesNotMatch(await page.innerText('#gridPitch'), /\bdbu\b/);
    await page.click('#originOn');
    await page.click('#originCircleX');
    await page.click('#axesOn');
    const originPx = await page.evaluate(() => {
      renderer.draw();
      const ov = overlay.getContext('2d').getImageData(0, 0, overlay.width, overlay.height).data;
      let count = 0;
      for (let i = 3; i < ov.length; i += 4) if (ov[i] > 0) count++;
      return count;
    });
    assert.ok(originPx > 100, 'Expected visible origin marker and coordinate axes');
    await snapV3(page, '03-grid-origin-axes-modal');
    await page.locator('#gridModal form button').click();

    // #7: RNL-style Color Scheme live preview, Cancel revert, Save persist, Restore Defaults + Shot 4!
    const origKw = await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--code-keyword').trim());
    await page.click('#viewMenu');
    await page.locator('#menu [data-menu-id="color-scheme"]').click();
    await page.waitForSelector('#colorSchemeModal[open]');
    await page.fill('#cs-keyword', '#D90429');
    assert.equal(
      await page.evaluate(() => document.documentElement.style.getPropertyValue('--code-keyword').trim()),
      '#D90429'
    );
    await snapV3(page, '04-color-scheme-modal');
    await page.click('#csCancel');
    await page.waitForSelector('#colorSchemeModal', { state: 'hidden' });
    await page.waitForFunction(
      (want) => getComputedStyle(document.documentElement).getPropertyValue('--code-keyword').trim().toLowerCase() === want,
      origKw.toLowerCase()
    );
    await page.click('#viewMenu');
    await page.locator('#menu [data-menu-id="color-scheme"]').click();
    await page.waitForSelector('#colorSchemeModal[open]');
    await page.fill('#cs-keyword', '#0077CC');
    await page.click('#csSave');
    assert.equal(
      await page.evaluate(() => document.documentElement.style.getPropertyValue('--code-keyword').trim()),
      '#0077CC'
    );
    await page.click('#viewMenu');
    await page.locator('#menu [data-menu-id="color-scheme"]').click();
    await page.waitForSelector('#colorSchemeModal[open]');
    await page.click('#csReset');
    await page.click('#csSave');

    // #9: Display Hierarchy Depth = 1 via floating #depthToggle/#depthMenu renders crisp bbox frames + cell name labels + Shot 5!
    assert.equal(await page.locator('#depthSelect').count(), 0);
    await selectDepth(page, '1');
    const depthCount = await page.evaluate(() => {
      renderer.draw();
      return renderer.lastFrame.frameBoxes.length;
    });
    assert.ok(depthCount > 0, 'Expected depth=1 collapsed child boxes');
    await snapV3(page, '05-hierarchy-depth-boxes');
    await selectDepth(page, 'all');
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));

    // #11 & #12: Translated 检查深度 real <select>, Edit menu (Find / Goto Line), Help > About + Shot 6!
    await page.click('#tab6');
    assert.match(await page.innerText('#checks'), /检查深度/);
    assert.doesNotMatch(await page.innerText('#checks'), /check_level/);
    await page.selectOption('#levelPreset', 'custom');
    assert.equal(await page.isVisible('#level'), true);
    await page.selectOption('#levelPreset', 'full');
    assert.equal(await page.isVisible('#level'), false);
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
    await page.click('#check');
    await page.waitForFunction(() => findings.textContent.includes('25'));
    await page.click('#editMenu');
    await page.waitForSelector('#menu [data-menu-id="goto-line"]');
    await snapV3(page, '06-edit-help-menus-and-assertions');
    await page.locator('#menu [data-menu-id="goto-line"]').click();
    await page.waitForSelector('#editor .cm-dialog input');
    await page.keyboard.press('Escape');
    await page.click('#helpMenu');
    await page.locator('#menu [data-menu-id="about"]').click();
    await page.waitForSelector('#aboutModal[open]');
    assert.match(await page.innerText('#aboutModal'), /Laylark Viewer/);
    await page.locator('#aboutModal form button').click();

    console.log('Polish v2 Native OTA2 checks + 6 screenshots verified');
  } finally {
    await page?.close();
    service.kill();
  }

  // 2) Worker multi-@entry live switching (#10)
  const wpage = await pageAt(site);
  try {
    await wpage.waitForSelector('#desktopWelcome:not([hidden])');
    const multiEntry = `from __future__ import laylark_0_2
A = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="Alpha", tech=T)
def alpha():
    place(box((0,0),(1,1)), layer=A)
@cell(name="Beta", tech=T)
def beta():
    place(box((0,0),(3,2)), layer=A)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(alpha())
@entry(tech=T, dbu=nm, grid=nm)
def alt():
    place(beta())
`;
    await wpage.setInputFiles('#files', { name: 'multi.lyk', mimeType: 'text/plain', buffer: Buffer.from(multiEntry) });
    await wpage.waitForFunction(() => entrySelect.options.length === 2 && crumb.textContent.includes('Alpha'));
    assert.equal(await wpage.inputValue('#entrySelect'), 'main');
    await wpage.selectOption('#entrySelect', 'alt');
    await wpage.waitForFunction(() => crumb.textContent.includes('Beta') && state.textContent.includes('Vectors'));
    assert.equal(await wpage.inputValue('#entryLibSelect'), 'alt');
    console.log('Worker multi-@entry switching (main -> alt) verified');
  } finally {
    await wpage.close();
  }
}

export async function nativeRepairSave({ pageAt, source, ready }) {
  const { mkdtempSync, writeFileSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const dir = mkdtempSync(join(tmpdir(), 'viewer-repair-save-'));
  const entry = join(dir, 'repair.lyk');
  writeFileSync(entry, source.replaceAll('\r\n', '\n'));
  const child = spawn(process.env.LAYLARK_CLI, ['serve', '--ui-dir', 'viewer/ui', entry], {
    stdio: ['ignore', 'pipe', 'inherit']
  });
  let page;
  try {
    const url = new URL((await createInterface({ input: child.stdout })[Symbol.asyncIterator]().next()).value);
    page = await pageAt(url.href);
    await ready(page);
    await page.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await page.waitForFunction(() => window.renderer);
    // Switch to Bitmap then force dual failure on next reload so scene becomes null.
    await chooseSubmenu(page, '#viewMenu', 'Render Mode', 'render-2');
    await ready(page, true);
    await page.evaluate(async () => {
      const { Serve } = await import('/assets/shells/serve.js');
      const orig = Serve.prototype.render;
      let left = 2;
      Serve.prototype.render = function (begin, scene) {
        if (left-- > 0) {
          if (left === 0) Serve.prototype.render = orig;
          return { error: 'Reduce' };
        }
        return orig.call(this, begin, scene);
      };
    });
    // Trigger disk change to force Native reload hitting the injected dual failure.
    writeFileSync(entry, source.replaceAll('\r\n', '\n') + '\n# trigger dual failure\n');
    await page.waitForFunction(() => state.textContent === 'Recording unavailable', null, { timeout: 15000 });
    assert.equal(await page.evaluate(() => renderer.scene), null);
    // Edit and click Save while scene === null -> must NOT throw TypeError on scene.recordedBase!
    await page.click('#tab2');
    await page.click('#editText');
    await editorSetText(page, source.replaceAll('\r\n', '\n') + '\n# repaired save\n');
    await page.click('#save');
    await page.waitForFunction(
      () => state.textContent.includes('Saved') || state.textContent.includes('Coverage'),
      null,
      { timeout: 15000 }
    );
    await page.waitForFunction(() => renderer.scene !== null && state.textContent.includes('Coverage'), null, {
      timeout: 15000
    });
    assert.ok(await page.evaluate(()=>renderer.scene.coverage && laylarkViewer.state().render.mode==='coverage'));
    console.log('Native repair Save succeeded cleanly after dual rendering failure cleared scene');
  } finally {
    await page?.close();
    child.kill();
    rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  }
}

export async function polishV2ReviewFixes({ pageAt, ready, site }) {
  const { mkdtempSync, writeFileSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');

  const multiEntry = `from __future__ import laylark_0_2
A = layer(1, 0)
B = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="Leaf", tech=T)
def leaf():
    place(box((0, 0), (1, 1)), layer=A)
@cell(name="Mid", tech=T)
def mid():
    place(box((0, 0), (4, 4)), layer=B)
    place(leaf(), x=1, y=1)
@cell(name="NearTop", tech=T)
def near_top():
    place(mid(), x=0, y=0)
    place(mid(), x=10, y=0, cols=2, rows=2, col_step=(6, 0), row_step=(0, 6))
@cell(name="FarTop", tech=T)
def far_top():
    place(box((500, 500), (504, 504)), layer=A)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(near_top())
@entry(tech=T, dbu=nm, grid=nm)
def far():
    place(far_top())
@entry(tech=T, dbu=nm, grid=nm)
def broken():
    place(box((0, 0), (0, 0)), layer=A)
`;

  // 1) Native entry-switch guards: pre-#222 legacy detection, Route 1 single-cell disable,
  // unsaved-edit confirmation (Cancel vs Discard), viewport fit, and 422 structured diagnostics (#1, #3, #4, #5).
  const dir = mkdtempSync(join(tmpdir(), 'viewer-entry-guards-'));
  const entryFile = join(dir, 'multi.lyk');
  const cfgFile = join(dir, 'eval-config.json');
  writeFileSync(entryFile, multiEntry);
  writeFileSync(
    cfgFile,
    JSON.stringify({
      schema: 'laylark.eval_config',
      schema_version: '0.2',
      entry_root: 'app',
      entry_file: 'multi.lyk',
      entry_name: 'main',
      roots: { app: { path: '.' } }
    })
  );
  const child = spawn(process.env.LAYLARK_CLI, ['serve', '--ui-dir', 'viewer/ui', '--config', cfgFile], {
    stdio: ['ignore', 'pipe', 'inherit']
  });
  let npage;
  try {
    const url = new URL((await createInterface({ input: child.stdout })[Symbol.asyncIterator]().next()).value);
    npage = await pageAt(url.href);
    await ready(npage);
    const beforeFit = await npage.innerText('#state');
    await npage.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await npage.waitForFunction((old) => window.renderer && state.innerText !== old, beforeFit);

    // (a) Real live Native POST /entry (HTTP 200) against current laylark serve binary (#222):
    // switches main -> far (refitting viewport to offset FarTop) and back to main!
    assert.equal(await npage.inputValue('#entrySelect'), 'main');
    const liveNearCx = await npage.evaluate(() => renderer.view.cx);
    const entryResp = npage.waitForResponse((r) => r.url().endsWith('/entry') && r.request().method() === 'POST');
    await npage.selectOption('#entrySelect', 'far');
    assert.equal((await entryResp).status(), 200);
    await npage.waitForFunction(
      () => entrySelect.value === 'far' && crumb.textContent.includes('FarTop') && state.textContent.includes('Vectors')
    );
    const liveFarCx = await npage.evaluate(() => renderer.view.cx);
    assert.ok(liveFarCx > 400000 && Math.abs(liveFarCx - liveNearCx) > 400000, `Expected live Native viewport fit (${liveNearCx} -> ${liveFarCx})`);
    const backResp = npage.waitForResponse((r) => r.url().endsWith('/entry') && r.request().method() === 'POST');
    await npage.selectOption('#entrySelect', 'main');
    assert.equal((await backResp).status(), 200);
    await npage.waitForFunction(
      () => entrySelect.value === 'main' && crumb.textContent.includes('NearTop') && state.textContent.includes('Vectors')
    );

    // (b) Native unsaved-edit confirmation guard with live POST /entry spy:
    // Cancel preserves edit & calls 0 POST /entry; Confirm discards edit and performs real POST /entry -> far!
    await npage.evaluate(async () => {
      const { Serve } = await import('/assets/shells/serve.js');
      const origSnap = Serve.prototype.snapshot;
      const origEntry = Serve.prototype.entry;
      window.__mockEntryMode = null;
      window.__snapCount = 0;
      window.__entryCalls = [];
      Serve.prototype.snapshot = async function () {
        const res = await origSnap.call(this);
        window.__snapCount++;
        if (window.__mockEntryMode === 'legacy') delete res.load.entry_name;
        else if (window.__mockEntryMode === 'single') res.load.entry_name = null;
        return res;
      };
      Serve.prototype.entry = async function (name) {
        window.__entryCalls.push(name);
        if (name === 'broken') {
          throw Object.assign(Error('entry · HTTP 422'), {
            status: 422,
            error: 'Entry broken failed evaluation',
            diagnostics: [
              { code: 'E2-BROKEN', message: 'Zero-area box in broken entry', loc: { root: 'app', file: 'multi.lyk', line: 29, col: 5 } }
            ]
          });
        }
        return origEntry.call(this, name);
      };
    });
    await npage.click('#tab2');
    await npage.click('#editText');
    const unsavedText = multiEntry + '\n# unsaved user draft\n';
    await editorSetText(npage, unsavedText);
    await npage.selectOption('#entrySelect', 'far');
    await npage.waitForSelector('#entryConfirmModal[open]');
    await npage.click('#entryConfirmModal button[value="cancel"]');
    await npage.waitForSelector('#entryConfirmModal', { state: 'hidden' });
    assert.equal(await npage.inputValue('#entrySelect'), 'main');
    assert.equal(await editorGetText(npage), unsavedText);
    assert.deepEqual(await npage.evaluate(() => window.__entryCalls), []);

    await npage.selectOption('#entrySelect', 'far');
    await npage.waitForSelector('#entryConfirmModal[open]');
    await npage.click('#entryConfirmModal button[value="discard"]');
    await npage.waitForFunction(
      () => entrySelect.value === 'far' && crumb.textContent.includes('FarTop') && !document.querySelector('#check').disabled
    );
    assert.deepEqual(await npage.evaluate(() => window.__entryCalls), ['far']);

    // (c) Native 422 structured diagnostics keep prior active entry & recording intact.
    await npage.selectOption('#entrySelect', 'broken');
    await npage.waitForFunction(() => issues.textContent.includes('E2-BROKEN') && banner.textContent.includes('Entry broken failed'));
    assert.equal(await npage.inputValue('#entrySelect'), 'far');
    assert.equal(await npage.inputValue('#entryLibSelect'), 'far');
    assert.equal(await npage.isDisabled('#check'), false);

    // (d) Simulated pre-#222 legacy binary (load omits entry_name): switching shows calm upgrade notice without HTTP error.
    const snapBeforeLegacy = await npage.evaluate(() => {
      window.__mockEntryMode = 'legacy';
      return window.__snapCount;
    });
    const stateBeforeLegacy = await npage.innerText('#state');
    await npage.keyboard.press('F5');
    await npage.waitForFunction(
      ([n, prev]) => window.__snapCount > n && state.textContent !== prev && state.textContent.includes('Vectors'),
      [snapBeforeLegacy, stateBeforeLegacy]
    );
    await npage.selectOption('#entrySelect', 'main');
    await npage.waitForFunction(() => !banner.hidden && /laylark serve|upgrade CLI/i.test(banner.textContent));
    assert.equal(await npage.inputValue('#entrySelect'), 'far');

    // (e) Route 1 single-cell (load.entry_name === null): both entry selectors disabled with single-cell label.
    await npage.evaluate(() => {
      window.__mockEntryMode = 'single';
    });
    await npage.keyboard.press('F5');
    await npage.waitForFunction(() => entrySelect.disabled && entryLibSelect.disabled);
    assert.match(await npage.innerText('#entrySelect'), /Single-cell|单单元模式/);
    console.log('Native entry guards (live 200, unsaved confirm, 422 diagnostics, legacy pre-#222, Route 1 single-cell) verified');
  } finally {
    await npage?.close();
    child.kill();
    rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  }

  // 2) Worker regressions: Discard baseline across project switch + auto-reeval (#2),
  // Worker entry viewport fit + failing-entry revert (#5), AREF vivid Find + maxDepth + bitmap suppression (#6, #7),
  // Ctrl+G / Esc CodeMirror panel ownership (#9).
  const wpage = await pageAt(site);
  try {
    await wpage.waitForSelector('#desktopWelcome:not([hidden])');
    await openFixture(wpage, demoContacts);
    await ready(wpage);
    await wpage.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await wpage.waitForFunction(() => window.renderer);

    // (#2a) Auto-reeval must NOT disable Discard in Worker mode.
    const sample1 = await editorGetText(wpage);
    await wpage.click('#editText');
    await editorSetText(wpage, sample1 + '\n# live edited\n');
    await wpage.waitForFunction(() => state.textContent.includes('r2') && state.textContent.includes('Vectors'));
    await wpage.click('#editMenu');
    assert.equal(await wpage.locator('#menu [data-menu-id="discard-changes"]').isDisabled(), false);
    await wpage.locator('#menu [data-menu-id="discard-changes"]').click();
    await wpage.waitForFunction((orig) => editor.cm.state.doc.toString() === orig, sample1);

    // (#2b) Opening a broken project resets Discard baseline to THAT project (never restoring sample 1!).
    const brokenProj = 'broken_project_b !!!';
    await wpage.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(brokenProj) });
    await wpage.waitForFunction(
      (orig) => state.textContent === 'Recording unavailable' && editor.cm.state.doc.toString() === orig,
      brokenProj
    );
    await wpage.click('#editText');
    await editorSetText(wpage, brokenProj + '\n# extra edit');
    await wpage.keyboard.press('Control+Shift+Backspace');
    await wpage.waitForFunction((orig) => editor.cm.state.doc.toString() === orig, brokenProj);

    // (#5) Worker @entry switch fits viewport for offset layout AND reverts selector on failing entry!
    await wpage.setInputFiles('#files', { name: 'multi.lyk', mimeType: 'text/plain', buffer: Buffer.from(multiEntry) });
    await wpage.waitForFunction(() => entrySelect.options.length === 3 && crumb.textContent.includes('NearTop') && state.textContent.includes('Vectors'));
    const nearCx = await wpage.evaluate(() => renderer.view.cx);
    await wpage.selectOption('#entrySelect', 'far');
    await wpage.waitForFunction(() => crumb.textContent.includes('FarTop') && state.textContent.includes('Vectors'));
    const farCx = await wpage.evaluate(() => renderer.view.cx);
    assert.ok(farCx > 400000 && Math.abs(farCx - nearCx) > 400000, `Expected viewport fit to far entry (near=${nearCx}, far=${farCx})`);

    await wpage.selectOption('#entrySelect', 'broken');
    await wpage.waitForFunction(() => !banner.hidden && entrySelect.value === 'far' && entryLibSelect.value === 'far');
    assert.equal(await wpage.isDisabled('#check'), false);

    // Switch back to main (NearTop) for AREF vivid Find (#6), depth+bitmap (#7), and Ctrl+G/Esc (#9).
    await wpage.selectOption('#entrySelect', 'main');
    await wpage.waitForFunction(() => crumb.textContent.includes('NearTop') && state.textContent.includes('Vectors'));

    // (#6) Find on 2x2 AREF line populates hlRefInst with 4 Mid + 4 Leaf instances; maxDepth=2 hides Leaf!
    await wpage.click('#tab2');
    await editorSetCursor(wpage, 'cols=2, rows=2');
    await wpage.click('#find');
    await wpage.waitForFunction(() => {
      const midSi = renderer.scene.structs.findIndex((s) => s?.name === 'Mid');
      const leafSi = renderer.scene.structs.findIndex((s) => s?.name === 'Leaf');
      return renderer.lastFrame?.hlRefInst?.get(midSi)?.length === 4 && renderer.lastFrame?.hlRefInst?.get(leafSi)?.length === 4;
    });
    await selectDepth(wpage, '2');
    await wpage.evaluate(() => renderer.draw());
    assert.deepEqual(
      await wpage.evaluate(() => {
        const midSi = renderer.scene.structs.findIndex((s) => s?.name === 'Mid');
        const leafSi = renderer.scene.structs.findIndex((s) => s?.name === 'Leaf');
        return [renderer.lastFrame.hlRefInst?.get(midSi)?.length ?? 0, renderer.lastFrame.hlRefInst?.get(leafSi)?.length ?? 0];
      }),
      [4, 0]
    );
    await selectDepth(wpage, '1');
    await wpage.evaluate(() => renderer.draw());
    assert.equal(await wpage.evaluate(() => renderer.lastFrame.hlRefInst), null);
    await selectDepth(wpage, 'all');
    await wpage.keyboard.press('Escape');

    // (#7) Bitmap coverage suppressed when maxDepth=0 truncates the root.
    await chooseSubmenu(wpage, '#viewMenu', 'Render Mode', 'render-2');
    await ready(wpage, true);
    const covBefore = await wpage.evaluate(() => {
      renderer.draw();
      const d = renderer.readback().rgba;
      let nonZero = 0;
      for (let i = 0; i < d.length; i += 4)
        if (d[i] !== d[0] || d[i+1] !== d[1] || d[i+2] !== d[2]) nonZero++;
      return nonZero;
    });
    assert.ok(covBefore > 100);
    await selectDepth(wpage, '0');
    const covAtDepth0 = await wpage.evaluate(() => {
      renderer.draw();
      return renderer.lastFrame.frameBoxes.length;
    });
    assert.equal(covAtDepth0, 1);
    await selectDepth(wpage, 'all');
    await chooseSubmenu(wpage, '#viewMenu', 'Render Mode', 'render-0');
    await ready(wpage, false);

    // (#9) Read-only Ctrl+G opens ONLY Go to Line (never Search), and Esc inside Go to Line / Search
    // closes ONLY the panel without clearing canvas selection or .cm-hl-line!
    const pickPt = await wpage.evaluate(() => {
      const { cx, cy, s } = renderer.view;
      const b = overlay.getBoundingClientRect();
      return [b.x + b.width / 2 + (1500 - cx) * s, b.y + b.height / 2 - (1500 - cy) * s];
    });
    await wpage.mouse.click(pickPt[0], pickPt[1]);
    await wpage.waitForFunction(() => renderer.sel && document.querySelectorAll('#editor .cm-hl-line').length > 0);
    await wpage.locator('#editor .cm-content').click();
    await wpage.keyboard.press('Control+g');
    await wpage.waitForSelector('#editor .cm-dialog input');
    assert.equal(await wpage.locator('#editor .cm-search').count(), 0);
    await wpage.keyboard.press('Escape');
    await wpage.waitForSelector('#editor .cm-dialog', { state: 'detached' });
    assert.ok(await wpage.evaluate(() => !!renderer.sel && document.querySelectorAll('#editor .cm-hl-line').length > 0));

    await wpage.locator('#editor .cm-content').click();
    await wpage.keyboard.press('Control+f');
    await wpage.waitForSelector('#editor .cm-search input');
    await wpage.keyboard.press('Escape');
    await wpage.waitForSelector('#editor .cm-search', { state: 'detached' });
    assert.ok(await wpage.evaluate(() => !!renderer.sel && document.querySelectorAll('#editor .cm-hl-line').length > 0));

    await wpage.keyboard.press('Escape');
    await wpage.waitForFunction(() => !renderer.sel && document.querySelectorAll('#editor .cm-hl-line').length === 0);

    // Opening a broken project after a multi-@entry project clears and disables both entry selectors!
    await wpage.setInputFiles('#files', { name: 'other.lyk', mimeType: 'text/plain', buffer: Buffer.from('broken_other !!!') });
    await wpage.waitForFunction(() => state.textContent === 'Recording unavailable');
    assert.deepEqual(
      await wpage.evaluate(() => [
        entrySelect.options.length,
        entrySelect.disabled,
        entryWrap.hidden,
        entryLibSelect.options.length,
        entryLibSelect.disabled
      ]),
      [0, true, true, 0, true]
    );
    console.log('Worker Discard baseline, @entry fit/revert/reset, AREF/maxDepth/bitmap, Ctrl+G/Esc verified');

    // (#10) WebGL2 vs Canvas2D highlight parity on Dark and Light canvases at DPR 2 with an actual selected shape!
    const dpr2 = await wpage.context().browser().newPage({ viewport: { width: 960, height: 640 }, deviceScaleFactor: 2 });
    try {
      await dpr2.goto(site);
      await dpr2.waitForSelector('#desktopWelcome:not([hidden])');
      await openFixture(dpr2, demoContacts);
      await ready(dpr2);
      const parity = await dpr2.evaluate(async () => {
        const { Renderer } = await import('/assets/render/renderer.js');
        const { Canvas2DRenderer } = await import('/assets/render/canvas2d.js');
        let r;
        const orig = Renderer.prototype.draw;
        Renderer.prototype.draw = function () {
          r = this;
          window.__dpr2Renderer = this;
          orig.call(this);
        };
        document.querySelector('#fit').click();
        await new Promise((k) => setTimeout(k, 80));
        // Find an actual rendered shape's world center so r.pick() is guaranteed to select real geometry!
        const firstRectBox = (s) => {
          const rArr = s?.layers?.find((l) => l.rectsArr?.length >= 4)?.rectsArr;
          return rArr ? [rArr[0], rArr[1], rArr[2], rArr[3]] : null;
        };
        const root = r.scene.structs[r.scene.roots[0]];
        const targetBox =
          root.elements?.[0]?.bbox ??
          r.scene.structs.find((s) => s?.elements?.length)?.elements[0]?.bbox ??
          firstRectBox(root) ??
          r.scene.structs.map(firstRectBox).find(Boolean) ??
          root.bbox;
        const wx = (targetBox[0] + targetBox[2]) / 2,
          wy = (targetBox[1] + targetBox[3]) / 2;
        const sx = overlay.clientWidth / 2 + (wx - r.view.cx) * r.view.s;
        const sy = overlay.clientHeight / 2 - (wy - r.view.cy) * r.view.s;
        const hits = r.pick(sx, sy, 'deep');
        if (hits.length) r.select(hits[0]);
        const compare = (bg) => {
          document.documentElement.dataset.canvas = bg;
          r.draw();
          const gl = r.readback().rgba;
          const cv = document.createElement('canvas');
          cv.width = overlay.width;
          cv.height = overlay.height;
          const cpu = new Canvas2DRenderer(cv, document.createElement('canvas'));
          Object.assign(cpu, { scene: r.scene, res: r.res, entryVis: r.entryVis, vis: r.vis, sel: r.sel, lineHl: r.lineHl });
          cpu.paint(r.lastFrame);
          const ref = cpu.readback().rgba;
          let maxDiff = 0,
            over1 = 0,
            inked = 0;
          for (let i = 0; i < gl.length; i += 4) {
            const d = Math.max(Math.abs(gl[i] - ref[i]), Math.abs(gl[i + 1] - ref[i + 1]), Math.abs(gl[i + 2] - ref[i + 2]));
            if (d > maxDiff) maxDiff = d;
            if (d > 1) over1++;
            if (ref[i] !== ref[0] || ref[i + 1] !== ref[1] || ref[i + 2] !== ref[2]) inked++;
          }
          return { maxDiff, over1, inked };
        };
        return { selected: !!r.sel, selKind: r.sel?.kind ?? null, dark: compare('dark'), light: compare('light') };
      });
      assert.equal(parity.selected, true, 'Expected an actual shape to be selected for highlight parity check');
      assert.ok(parity.dark.inked > 0 && parity.light.inked > 0);
      assert.ok(parity.dark.maxDiff <= 1 && parity.dark.over1 === 0, `WebGL2 vs Canvas2D dark highlight mismatch: ${JSON.stringify(parity.dark)}`);
      assert.ok(parity.light.maxDiff <= 1 && parity.light.over1 === 0, `WebGL2 vs Canvas2D light highlight mismatch: ${JSON.stringify(parity.light)}`);
      console.log('WebGL2 vs Canvas2D DPR 2 highlight parity verified:', JSON.stringify(parity));

      // Also verify DPR 2 in-place descend WebGL2 vs Canvas2D pixel parity (Pass 1 dimmed backdrop + Pass 2 vivid cell + inner highlight)!
      const inplaceSrc = `from __future__ import laylark_0_2
A = layer(1, 0)
B = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="child", tech=T)
def child():
    place(box((0, 0), (2, 2)), layer=A)
    place(box((0.5, 0.5), (1.5, 1.5)), layer=B)
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (6, 3)), layer=A)
    place(child(), x=3, y=0.5)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
`;
      await dpr2.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(inplaceSrc) });
      await dpr2.waitForFunction(() => crumb.textContent.includes('top') && state.textContent.includes('Vectors'));
      const inplaceParity = await dpr2.evaluate(async () => {
        const { Canvas2DRenderer } = await import('/assets/render/canvas2d.js');
        const { xbox } = await import('/assets/render/geometry.js');
        const r = window.__dpr2Renderer;
        document.querySelector('#fit').click();
        await new Promise((k) => setTimeout(k, 80));
        const rootSi = r.scene.roots[0];
        r.setContext([{ si: rootSi }, { si: rootSi, ri: 0 }]);
        const elRectBox = (s, ord) => {
          if (s?.elements?.[ord]?.bbox) return s.elements[ord].bbox;
          const want = String(ord);
          for (const l of s?.layers ?? []) {
            const els = l.rectElArr, a = l.rectsArr;
            if (!els || !a) continue;
            for (let i = 0; i < els.length; i++) {
              if (String(els[i]) === want) return [a[4 * i], a[4 * i + 1], a[4 * i + 2], a[4 * i + 3]];
            }
          }
          return s?.bbox;
        };
        const childElBox = xbox(r.context.m, elRectBox(r.scene.structs[r.context.si], 1));
        const cx = overlay.clientWidth / 2 + ((childElBox[0] + childElBox[2]) / 2 - r.view.cx) * r.view.s;
        const cy = overlay.clientHeight / 2 - ((childElBox[1] + childElBox[3]) / 2 - r.view.cy) * r.view.s;
        const hits = r.pick(cx, cy, 'deep');
        if (hits.length) r.select(hits[0]);
        const compare = (bg) => {
          document.documentElement.dataset.canvas = bg;
          r.draw();
          const gl = r.readback().rgba;
          const cv = document.createElement('canvas');
          cv.width = overlay.width;
          cv.height = overlay.height;
          const cpu = new Canvas2DRenderer(cv, document.createElement('canvas'));
          Object.assign(cpu, { scene: r.scene, res: r.res, entryVis: r.entryVis, vis: r.vis, sel: r.sel, lineHl: r.lineHl, context: r.context, dimSettings: r.dimSettings });
          cpu.paint(r.lastBgFrame, true);
          cpu.paint(r.lastFrame, false);
          const ref = cpu.readback().rgba;
          let maxDiff = 0,
            over1 = 0,
            inked = 0;
          for (let i = 0; i < gl.length; i += 4) {
            const d = Math.max(Math.abs(gl[i] - ref[i]), Math.abs(gl[i + 1] - ref[i + 1]), Math.abs(gl[i + 2] - ref[i + 2]));
            if (d > maxDiff) maxDiff = d;
            if (d > 1) over1++;
            if (ref[i] !== ref[0] || ref[i + 1] !== ref[1] || ref[i + 2] !== ref[2]) inked++;
          }
          return { maxDiff, over1, inked };
        };
        return { selected: !!r.sel, dark: compare('dark'), light: compare('light') };
      });
      assert.equal(inplaceParity.selected, true);
      assert.ok(inplaceParity.dark.inked > 0 && inplaceParity.light.inked > 0);
      assert.ok(inplaceParity.dark.maxDiff <= 1 && inplaceParity.dark.over1 === 0, `DPR 2 in-place dark mismatch: ${JSON.stringify(inplaceParity.dark)}`);
      assert.ok(inplaceParity.light.maxDiff <= 1 && inplaceParity.light.over1 === 0, `DPR 2 in-place light mismatch: ${JSON.stringify(inplaceParity.light)}`);
      console.log('WebGL2 vs Canvas2D DPR 2 in-place descend parity verified:', JSON.stringify(inplaceParity));
    } finally {
      await dpr2.close();
    }
  } finally {
    await wpage.close();
  }
}

async function snapV4(page, name) {
  if (!process.env.VIEWER_SHOTS_V4) return;
  const { mkdirSync } = await import('node:fs');
  mkdirSync(process.env.VIEWER_SHOTS_V4, { recursive: true });
  await page.screenshot({ path: join(process.env.VIEWER_SHOTS_V4, name + '.png') });
}

async function snapV5(page, name) {
  if (!process.env.VIEWER_SHOTS_V5) return;
  const { mkdirSync } = await import('node:fs');
  mkdirSync(process.env.VIEWER_SHOTS_V5, { recursive: true });
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  await page.screenshot({ path: join(process.env.VIEWER_SHOTS_V5, name + '.png') });
}

async function snapV7(page, name) {
  if (!process.env.VIEWER_SHOTS_V7) return;
  const { mkdirSync } = await import('node:fs');
  mkdirSync(process.env.VIEWER_SHOTS_V7, { recursive: true });
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  await page.screenshot({ path: join(process.env.VIEWER_SHOTS_V7, name + '.png') });
}

async function snapV8(page, name) {
  if (!process.env.VIEWER_SHOTS_V8) return;
  const { mkdirSync } = await import('node:fs');
  mkdirSync(process.env.VIEWER_SHOTS_V8, { recursive: true });
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const file = name.endsWith('.png') ? name : name + '.png';
  await page.screenshot({ path: join(process.env.VIEWER_SHOTS_V8, file) });
}

export async function polishV3({ pageAt, ready, site, source }) {
  // 1) Native OTA2: Fix #1 (All off + zoomed out draws 0 LOD boxes & 0 layout ink) +
  // Fix #4 (Unified Grid/Origin/Axes color following Dark=#FFFFFF / Light=#000000 canvas,
  // editable in Color Scheme with live preview, per-canvas decoupling, and Restore Defaults) + 2 v4 shots!
  const service = spawn(
    process.env.LAYLARK_CLI,
    ['serve', '--ui-dir', 'viewer/ui', '--config', 'site/src/cases/eval-config.json'],
    { stdio: ['ignore', 'pipe', 'inherit'] }
  );
  let page;
  try {
    const url = new URL((await createInterface({ input: service.stdout })[Symbol.asyncIterator]().next()).value);
    page = await pageAt(url.href);
    await ready(page);
    await page.setInputFiles('#styleFile', 'examples/open-pdk/sky130/sky130_opdk/display/sky130.styles.json');
    await page.waitForFunction(() => styleChoice.value.includes('sky130'));
    await setLanguage(page, 'zh');
    await setUiTheme(page, 'light');
    await page.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await page.waitForFunction(() => window.renderer);

    // Fix #1 (Round 2 P2): Soloing a visible, non-selectable layer (`via.drawing`, 68/44)
    // retains both LOD boxes and depth boxes even though `vis[]` (pickability) is false.
    await page.click('#tab4');
    const nonSelStats = await page.evaluate(() => {
      const li = renderer.scene.layers.findIndex((l) => l.ld[0] === 68 && l.ld[1] === 44);
      const ei = renderer.res.entries.findIndex((e) => e.layers.includes(li));
      const prevSel = renderer.res.entries[ei].selectable;
      renderer.res.entries[ei].selectable = false;
      for (let i = 0; i < renderer.entryVis.length; i++) renderer.setEntryVisible(i, i === ei);
      const [minS] = renderer.scaleBounds();
      const savedView = { ...renderer.view };
      const savedDepth = renderer.maxDepth;
      renderer.maxDepth = null;
      renderer.view = { cx: renderer.view.cx, cy: renderer.view.cy, s: minS * 1.8 };
      renderer.draw();
      const lodBoxes = renderer.lastFrame.boxes.length;
      renderer.maxDepth = 1;
      renderer.view = savedView;
      renderer.draw();
      const depthBoxes = renderer.lastFrame.frameBoxes.length;
      const pickable = renderer.vis[li];
      const drawn = renderer.entryVis[ei];
      renderer.maxDepth = savedDepth;
      renderer.res.entries[ei].selectable = prevSel;
      return { ei, li, pickable, drawn, lodBoxes, depthBoxes };
    });
    assert.ok(nonSelStats.ei >= 0 && nonSelStats.li >= 0, 'Expected via.drawing (68/44) in OTA2');
    assert.equal(nonSelStats.drawn, true);
    assert.equal(nonSelStats.pickable, false);
    assert.ok(nonSelStats.lodBoxes > 0, `Expected LOD boxes for visible non-selectable via.drawing, got ${nonSelStats.lodBoxes}`);
    assert.ok(nonSelStats.depthBoxes > 0, `Expected depth boxes for visible non-selectable via.drawing, got ${nonSelStats.depthBoxes}`);

    // Fix #1: Hide all layers (`All off`) and zoom far out -> ZERO LOD boxes, ZERO depth boxes, ZERO layout pixels!
    await page.click('#none');
    const allOffStats = await page.evaluate(() => {
      const [minS] = renderer.scaleBounds();
      renderer.view = { cx: renderer.view.cx, cy: renderer.view.cy, s: minS * 1.8 };
      renderer.draw();
      const d = renderer.readback().rgba;
      let nonBg = 0;
      for (let i = 0; i < d.length; i += 4) if (d[i] !== 9 || d[i + 1] !== 15 || d[i + 2] !== 23) nonBg++;
      return {
        boxes: renderer.lastFrame.boxes.length,
        depthBoxes: renderer.lastFrame.frameBoxes.length,
        nonBg
      };
    });
    assert.deepEqual(allOffStats, { boxes: 0, depthBoxes: 0, nonBg: 0 });

    // Fix #4 (Dark canvas): Unified Grid (Lines) + Axes + Origin all use #FFFFFF (no amber/blue!) -> Shot 1!
    await chooseSubmenu(page, '#viewMenu', '网格与原点', 'grid-settings');
    await page.waitForSelector('#gridModal[open]');
    await page.click('#gridMaster');
    await page.click('#gridMfgLines');
    await page.click('#originOn');
    await page.click('#originCircleX');
    await page.click('#axesOn');
    await page.locator('#gridModal form button').click();
    const darkGridStats = await page.evaluate(() => {
      renderer.draw();
      const prop = getComputedStyle(document.documentElement).getPropertyValue('--grid-color').trim().toLowerCase();
      const d = overlay.getContext('2d').getImageData(0, 0, overlay.width, overlay.height).data;
      let whitePx = 0,
        nonGrayPx = 0;
      for (let i = 0; i < d.length; i += 4) {
        if (!d[i + 3]) continue;
        if (Math.abs(d[i] - d[i + 1]) <= 2 && Math.abs(d[i + 1] - d[i + 2]) <= 2 && d[i] > 200) whitePx++;
        else nonGrayPx++;
      }
      return { prop, whitePx, nonGrayPx };
    });
    assert.equal(darkGridStats.prop, '#ffffff');
    assert.ok(darkGridStats.whitePx > 500, `Expected crisp white unified grid/axes/origin pixels, got ${darkGridStats.whitePx}`);
    assert.equal(darkGridStats.nonGrayPx, 0, `Expected unified grayscale/white grid+axes+origin with zero amber/blue, got ${darkGridStats.nonGrayPx}`);
    await snapV4(page, '01-dark-canvas-unified-grid-origin-all-off');

    // Fix #4 (Light canvas): Flip Canvas Background to Light -> --grid-color auto-flips to #000000 -> Shot 2!
    await page.click('#all');
    await page.click('#fit');
    await page.click('#canvasBg');
    await page.waitForFunction(() => document.documentElement.dataset.canvas === 'light');
    const lightGridProp = await page.evaluate(() => {
      renderer.draw();
      return getComputedStyle(document.documentElement).getPropertyValue('--grid-color').trim().toLowerCase();
    });
    assert.equal(lightGridProp, '#000000');

    await page.click('#viewMenu');
    await page.locator('#menu [data-menu-id="color-scheme"]').click();
    await page.waitForSelector('#colorSchemeModal[open]');
    assert.equal(await page.inputValue('#cs-grid'), '#000000');
    await snapV4(page, '02-light-canvas-color-scheme-grid-token');

    // Custom grid color live preview, Save, per-canvas decoupling (Dark stays #FFFFFF), and Restore Defaults!
    await page.fill('#cs-grid', '#2563EB');
    assert.equal(
      await page.evaluate(() => document.documentElement.style.getPropertyValue('--grid-color').trim().toUpperCase()),
      '#2563EB'
    );
    await page.click('#csSave');
    await page.waitForSelector('#colorSchemeModal', { state: 'hidden' });
    await page.click('#canvasBg');
    await page.waitForFunction(() => document.documentElement.dataset.canvas === 'dark');
    assert.equal(
      await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--grid-color').trim().toLowerCase()),
      '#ffffff'
    );
    await page.click('#canvasBg');
    await page.waitForFunction(() => document.documentElement.dataset.canvas === 'light');
    assert.equal(
      await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--grid-color').trim().toLowerCase()),
      '#2563eb'
    );
    await page.click('#viewMenu');
    await page.locator('#menu [data-menu-id="color-scheme"]').click();
    await page.waitForSelector('#colorSchemeModal[open]');
    await page.click('#csReset');
    assert.equal(await page.inputValue('#cs-grid'), '#000000');
    await page.click('#csSave');
    await page.waitForSelector('#colorSchemeModal', { state: 'hidden' });
    assert.equal(
      await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--grid-color').trim().toLowerCase()),
      '#000000'
    );
    console.log('Polish v3 OTA2 All-off zero LOD boxes + unified Dark/Light Grid/Origin/Axes Color Scheme + 2 v4 shots verified');

    // Live Backend E2E (PR #225): Display-depth-aware picking (`stop_depth`: 0, 1, 2, null) +
    // `sky` & `gf` Level-mode direct subcell picking + 2 v5 screenshots!
    await page.click('#canvasBg');
    await page.waitForFunction(() => document.documentElement.dataset.canvas === 'dark');
    if ((await page.getAttribute('#gridToggle', 'aria-pressed')) === 'true') await page.click('#gridToggle');

    // Switch live @entry to `sky` (`SHOWCASE -> PCELLS -> PCells, INV(1), INV(2), HVSET, MIXV`).
    const revBeforeSky = await page.evaluate(() => renderer.scene.revision);
    await page.selectOption('#entrySelect', 'sky');
    await page.waitForFunction(
      (prev) => renderer.scene?.revision !== prev && crumb.textContent.includes('showcase') && !document.querySelector('#check').disabled,
      revBeforeSky,
      { timeout: 30000 }
    );
    await page.click('#fit');

    // Helper: find deterministic screen pixel hitting real visible geometry inside a direct/nested subcell (and outside root).
    const sampleShowcasePoints = async () =>
      page.evaluate(async () => {
        const { mul, xbox, IDENT } = await import('/assets/render/geometry.js');
        const S = renderer.scene.structs;
        const rootSi = renderer.scene.roots[0];
        const rootS = S[rootSi];
        const visPairs = new Set(renderer.scene.layers.filter((_, i) => renderer.vis[i]).map((l) => String(l.ld)));
        const toScreen = (wx, wy) => {
          const { cx, cy, s } = renderer.view;
          const b = overlay.getBoundingClientRect();
          return [b.x + b.width / 2 + (wx - cx) * s, b.y + b.height / 2 - (wy - cy) * s];
        };
        const findLeafWorld = (si, m, depth = 0) => {
          const s = S[si];
          if (!s || depth > 12) return null;
          let best = null,
            bestArea = -1;
          for (const e of s.elements) {
            if (e?.bbox && visPairs.has(e.ld)) {
              const wb = xbox(m, e.bbox);
              const area = Math.max(0, wb[2] - wb[0]) * Math.max(0, wb[3] - wb[1]);
              if (area > bestArea) {
                bestArea = area;
                best = [(wb[0] + wb[2]) / 2, (wb[1] + wb[3]) / 2];
              }
            }
          }
          if (!best) {
            for (const l of s.layers ?? []) {
              const ld = String(renderer.scene.layers[l.l]?.ld ?? '');
              if (!visPairs.has(ld) || !l.rectsArr?.length) continue;
              const a = l.rectsArr;
              for (let i = 0; i < a.length; i += 4) {
                const wb = xbox(m, [a[i], a[i + 1], a[i + 2], a[i + 3]]);
                const area = Math.max(0, wb[2] - wb[0]) * Math.max(0, wb[3] - wb[1]);
                if (area > bestArea) {
                  bestArea = area;
                  best = [(wb[0] + wb[2]) / 2, (wb[1] + wb[3]) / 2];
                }
              }
            }
          }
          if (best) return best;
          for (const r of s.refs) {
            const pt = findLeafWorld(r.s, mul(m, r.m), depth + 1);
            if (pt) return pt;
          }
          return null;
        };
        const directRefs = rootS.refs.map((r) => {
          const child = S[r.s];
          const w = findLeafWorld(r.s, r.m) ?? (() => {
            const wb = xbox(r.m, child.bbox);
            return [(wb[0] + wb[2]) / 2, (wb[1] + wb[3]) / 2];
          })();
          return { name: child.name, si: r.s, ordinal: r.ordinal, pt: toScreen(w[0], w[1]) };
        });
        const pcellsRef = rootS.refs.find((r) => S[r.s]?.name === 'pcells');
        const pcellChildRef = pcellsRef ? S[pcellsRef.s].refs.find((r) => S[r.s]?.refs?.length || S[r.s]?.elements?.length || S[r.s]?.layers?.length) : null;
        let depth2 = null;
        if (pcellsRef && pcellChildRef) {
          const m2 = mul(pcellsRef.m, pcellChildRef.m);
          const w2 = findLeafWorld(pcellChildRef.s, m2);
          if (w2) depth2 = { name: S[pcellChildRef.s].name, si: pcellChildRef.s, pt: toScreen(w2[0], w2[1]) };
        }
        const ovRect = overlay.getBoundingClientRect();
        // Top-left corner of canvas is guaranteed inside #overlay and outside fit() 92% root bbox.
        const outsidePt = [ovRect.x + 8, ovRect.y + 8];
        return { rootName: rootS.name, directRefs, depth2, outsidePt };
      });

    // Shot 1 (v5): Find-in-Layout on `p = place(PCELLS())` in `library/showcase.lyk` renders crisp SOLID outline (0 dash, 0 wash)!
    await page.click('#tab2');
    const showcaseFile = await page.evaluate(() => [...tabs.options].find((o) => o.value.includes('showcase.lyk'))?.value);
    assert.ok(showcaseFile, 'Expected showcase.lyk in file selector');
    await page.selectOption('#tabs', showcaseFile);
    await page.waitForFunction(() => editor.cm.state.doc.toString().includes('place(PCELLS())'));
    await editorSetCursor(page, 'p = place(PCELLS())');
    await page.click('#find');
    await page.waitForFunction(() => renderer.lineHl?.refs.size > 0 && renderer.lastFrame?.hlInst?.size > 0 && !findStatus.hidden);
    const skyFindSolid = await page.evaluate(() => {
      const ctx = overlay.getContext('2d');
      const prevGrid = renderer.gridSettings;
      renderer.gridSettings = { shown: false, axes: { enabled: false }, origin: { enabled: false } };
      const origDash = ctx.setLineDash.bind(ctx);
      const origStroke = ctx.strokeRect.bind(ctx);
      const origFill = ctx.fillRect.bind(ctx);
      let dash = [];
      const strokes = [];
      const fills = [];
      ctx.setLineDash = (d) => {
        dash = [...d];
        return origDash(d);
      };
      ctx.strokeRect = (...a) => {
        strokes.push({ dash: [...dash], lw: ctx.lineWidth });
        return origStroke(...a);
      };
      ctx.fillRect = (...a) => {
        fills.push(ctx.globalAlpha);
        return origFill(...a);
      };
      try {
        renderer.draw();
      } finally {
        renderer.gridSettings = prevGrid;
        ctx.setLineDash = origDash;
        ctx.strokeRect = origStroke;
        ctx.fillRect = origFill;
      }
      return { strokes, fills };
    });
    assert.ok(skyFindSolid.strokes.length > 0 && skyFindSolid.strokes.every((s) => s.dash.length === 0 && s.lw === 2.5));
    assert.equal(skyFindSolid.fills.length, 0);
    await snapV5(page, '01-find-solid-highlight');
    await page.keyboard.press('Escape');

    // Display-depth-aware picking (`stop_depth`: 0, 1, 2, null) on live `sky`!
    const skyPts = await sampleShowcasePoints();
    assert.ok(skyPts.directRefs.length >= 5, `Expected 5 direct subcells in sky SHOWCASE, got ${skyPts.directRefs.length}`);
    assert.ok(skyPts.depth2, 'Expected depth-2 PCell inside sky PCELLS');
    const skyPcells = skyPts.directRefs.find((r) => r.name === 'pcells');
    assert.ok(skyPcells);

    // maxDepth = 0: first click a leaf shape (highlighting its source line), then switch Depth -> 0:
    // onDeselect clears the CodeMirror highlight, clicking inside root selects ONLY root cell box
    // (`kind === 'inst'`, `path: []`, `ordinal: null`) with 0 lingering highlight, and outside yields empty.
    await page.mouse.click(skyPts.depth2.pt[0], skyPts.depth2.pt[1]);
    await page.waitForFunction(() => renderer.sel?.kind === 'el' && document.querySelectorAll('#editor .cm-hl-line').length === 1);
    await selectDepth(page, '0');
    await page.waitForFunction(
      () => renderer.maxDepth === 0 && renderer.sel === null && document.querySelectorAll('#editor .cm-hl-line').length === 0
    );
    await page.mouse.click(skyPcells.pt[0], skyPcells.pt[1]);
    await page.waitForFunction(() => renderer.sel !== null && hits.querySelectorAll('button').length >= 1);
    const d0Hit = await page.evaluate(() => ({
      kind: renderer.sel.kind,
      el: renderer.sel.el,
      pathLen: renderer.sel.path.length,
      relDepth: renderer.sel.relDepth,
      name: renderer.scene.structs[renderer.sel.si]?.name,
      hitsText: hits.innerText,
      elButtons: hits.querySelectorAll('button[data-kind="el"]').length,
      hlLines: document.querySelectorAll('#editor .cm-hl-line').length
    }));
    assert.equal(d0Hit.kind, 'inst');
    assert.equal(d0Hit.el, null);
    assert.equal(d0Hit.pathLen, 0);
    assert.equal(d0Hit.relDepth, 0);
    assert.equal(d0Hit.name, 'showcase');
    assert.equal(d0Hit.elButtons, 0);
    assert.equal(d0Hit.hlLines, 0, 'Selecting Depth-0 root must not leave a lingering child source highlight');
    assert.doesNotMatch(d0Hit.hitsText, /unavailable/i);
    await page.mouse.click(skyPts.outsidePt[0], skyPts.outsidePt[1]);
    await page.waitForFunction(() => renderer.sel === null && hits.querySelectorAll('button').length === 0);

    // maxDepth = 1 (`through` mode): clicking PCELLS selects direct child `SREF` inst, never hidden internal shapes.
    await selectDepth(page, '1');
    await page.waitForFunction(() => renderer.maxDepth === 1);
    await page.mouse.click(skyPcells.pt[0], skyPcells.pt[1]);
    await page.waitForFunction(() => renderer.sel !== null && hits.querySelectorAll('button').length >= 1);
    const d1Hit = await page.evaluate(() => ({
      kind: renderer.sel.kind,
      el: renderer.sel.el,
      pathLen: renderer.sel.path.length,
      relDepth: renderer.sel.relDepth,
      name: renderer.scene.structs[renderer.sel.si]?.name,
      hitsText: hits.innerText,
      elButtons: hits.querySelectorAll('button[data-kind="el"]').length
    }));
    assert.equal(d1Hit.kind, 'inst');
    assert.equal(d1Hit.el, null);
    assert.equal(d1Hit.pathLen, 1);
    assert.equal(d1Hit.relDepth, 1);
    assert.equal(d1Hit.name, 'pcells');
    assert.equal(d1Hit.elButtons, 0);
    assert.match(d1Hit.hitsText, /SREF/);
    assert.doesNotMatch(d1Hit.hitsText, /unavailable/i);

    // maxDepth = 2 (`through` mode on `sky`): clicking inside PCELLS selects depth-2 PCell `inst` box, never deeper internal shapes.
    await selectDepth(page, '2');
    await page.waitForFunction(() => renderer.maxDepth === 2);
    await page.mouse.click(skyPts.depth2.pt[0], skyPts.depth2.pt[1]);
    await page.waitForFunction(() => renderer.sel?.path?.length === 2 && hits.querySelectorAll('button').length >= 1);
    const d2Hit = await page.evaluate(() => ({
      kind: renderer.sel.kind,
      el: renderer.sel.el,
      pathLen: renderer.sel.path.length,
      relDepth: renderer.sel.relDepth,
      name: renderer.scene.structs[renderer.sel.si]?.name,
      hitsText: hits.innerText,
      elButtons: hits.querySelectorAll('button[data-kind="el"]').length
    }));
    assert.equal(d2Hit.kind, 'inst');
    assert.equal(d2Hit.el, null);
    assert.equal(d2Hit.pathLen, 2);
    assert.equal(d2Hit.relDepth, 2);
    assert.equal(d2Hit.name, skyPts.depth2.name);
    assert.equal(d2Hit.elButtons, 0);
    assert.match(d2Hit.hitsText, /SREF|AREF/);
    assert.doesNotMatch(d2Hit.hitsText, /unavailable/i);

    // maxDepth = null (`all`, `through` mode): clicking exact same point selects internal leaf shape (`kind === 'el'`).
    await selectDepth(page, 'all');
    await page.waitForFunction(() => renderer.maxDepth === null);
    await page.mouse.click(skyPts.depth2.pt[0], skyPts.depth2.pt[1]);
    await page.waitForFunction(() => renderer.sel?.kind === 'el');
    const dAllHit = await page.evaluate(() => ({
      kind: renderer.sel.kind,
      el: renderer.sel.el,
      relDepth: renderer.sel.relDepth
    }));
    assert.equal(dAllHit.kind, 'el');
    assert.notEqual(dAllHit.el, null);
    assert.ok(dAllHit.relDepth >= 2);

    // Live `sky` Level-mode picking across direct subcells (PCELLS, INV, HVSET, MIXV) + source jump + Shot 2 (v5)!
    await page.keyboard.press('h');
    await page.waitForFunction(() => document.querySelector('#mode').getAttribute('aria-pressed') === 'true');
    for (const ref of skyPts.directRefs) {
      await page.mouse.click(ref.pt[0], ref.pt[1]);
      await page.waitForFunction(
        ([expectedName, expectedOrd]) =>
          renderer.sel?.kind === 'inst' &&
          renderer.scene.structs[renderer.sel.si]?.name === expectedName &&
          renderer.sel.path?.at(-1)?.element === expectedOrd &&
          actions.querySelectorAll('button').length >= 1,
        [ref.name, ref.ordinal]
      );
      const lvl = await page.evaluate(() => ({
        hitsText: hits.innerText,
        activeCount: hits.querySelectorAll('button.active[aria-current="true"]').length,
        actionText: actions.innerText
      }));
      assert.doesNotMatch(lvl.hitsText, /unavailable/i);
      assert.equal(lvl.activeCount, 1);
      assert.match(lvl.actionText, /showcase\.lyk/);
    }
    // Verify Inspector source jump on `sky` Level-mode pick and capture Shot 2 (v5) with active `.active` focus item in `#hits`!
    await page.click('#tab5');
    await page.locator('#actions button').nth(0).click();
    await page.waitForFunction(() => !document.querySelector('#p2').hidden && tabs.value.includes('showcase.lyk'));
    await page.click('#tab5');
    await snapV5(page, '02-sky-level-pick-and-cycle');

    // === v7 UX: In-place descend (X), multi-level X->X + Shift+B, Shift+X direct, removed E/Backspace,
    //            Level double-click, WebGL2/Canvas2D DPR 2 in-place parity, Atomic Inspector + 500ms slow cue ===
    const skyHvset = skyPts.directRefs.find((r) => r.name !== 'pcells');
    assert.ok(skyHvset, 'Expected a sibling direct cell besides pcells in sky SHOWCASE');
    // Select pcells in Level mode, confirm removed old shortcuts E / Enter do NOT descend!
    await page.mouse.click(skyPcells.pt[0], skyPcells.pt[1]);
    await page.waitForFunction(() => renderer.sel?.kind === 'inst' && renderer.scene.structs[renderer.sel.si]?.name === 'pcells');
    const pcellsSi = await page.evaluate(() => renderer.sel.si);
    const viewBeforeX = await page.evaluate(() => ({ ...renderer.view }));
    await page.focus('#overlay');
    await page.keyboard.press('e');
    await page.keyboard.press('Enter');
    await page.waitForTimeout(80);
    assert.equal(await page.evaluate(() => renderer.context === null && !renderer.drilled), true);

    // Press X -> In-place descend into pcells: view unchanged, outer showcase dimmed backdrop preserved, #inplaceBadge visible!
    await page.keyboard.press('x');
    await page.waitForFunction((si) => renderer.context?.si === si && renderer.root === null && !!document.getElementById('inplaceBadge'), pcellsSi);
    const viewAfterX = await page.evaluate(() => ({ ...renderer.view }));
    assert.deepEqual(viewAfterX, viewBeforeX, 'In-place descend (X) must NOT jump viewport');
    assert.match(await page.innerText('#inplaceBadge'), /In-place|原地/);

    // Pan/zoom redraw while in-place descended must PRESERVE renderer.context!
    await page.mouse.move(skyPcells.pt[0], skyPcells.pt[1]);
    await page.mouse.wheel(0, -120);
    await page.waitForTimeout(260);
    assert.equal(await page.evaluate((si) => renderer.context?.si === si && renderer.root === null, pcellsSi), true);
    // Restore exact full-showcase view so outer dimmed backdrop + full-color vivid pcells are clearly framed for v7 Shot 1!
    await page.evaluate((v) => {
      renderer.view = { ...v };
      renderer.frame();
    }, viewBeforeX);
    await page.waitForTimeout(180);
    await snapV7(page, '01-inplace-descend-sky');

    // Pick INSIDE pcells (in through mode) succeeds, renders on top of dimmed showcase backdrop,
    // and survives a subsequent redraw without losing renderer.sel!
    await page.keyboard.press('h');
    await page.waitForFunction(() => document.querySelector('#mode').getAttribute('aria-pressed') === 'false');
    await page.mouse.click(skyPts.depth2.pt[0], skyPts.depth2.pt[1]);
    await page.waitForFunction(
      (si) => renderer.sel !== null && renderer.sel.path?.[0]?.child === si && actions.querySelectorAll('button').length >= 1,
      pcellsSi
    );
    await page.click('#tab5');
    await page.waitForTimeout(180);
    assert.equal(await page.evaluate((si) => renderer.sel !== null && renderer.sel.path?.[0]?.child === si, pcellsSi), true, 'Inner selection must survive tab/redraw while in-place descended');

    // WebGL2 vs Canvas2D pixel parity for in-place descend (dimmed backdrop + vivid pcells + inner selection highlight)!
    const inplaceParity = await page.evaluate(async () => {
      const { Canvas2DRenderer } = await import('/assets/render/canvas2d.js');
      const r = window.renderer;
      const origCanvas = document.documentElement.dataset.canvas;
      const compare = (bg) => {
        document.documentElement.dataset.canvas = bg;
        r.draw();
        const gl = r.readback().rgba;
        const cv = document.createElement('canvas');
        cv.width = overlay.width;
        cv.height = overlay.height;
        const cpu = new Canvas2DRenderer(cv, document.createElement('canvas'));
        Object.assign(cpu, { scene: r.scene, res: r.res, entryVis: r.entryVis, vis: r.vis, sel: r.sel, lineHl: r.lineHl, context: r.context, dimSettings: r.dimSettings });
        cpu.paint(r.lastBgFrame, true);
        cpu.paint(r.lastFrame, false);
        const ref = cpu.readback().rgba;
        let maxDiff = 0,
          over1 = 0,
          inked = 0;
        for (let i = 0; i < gl.length; i += 4) {
          const d = Math.max(Math.abs(gl[i] - ref[i]), Math.abs(gl[i + 1] - ref[i + 1]), Math.abs(gl[i + 2] - ref[i + 2]));
          if (d > maxDiff) maxDiff = d;
          if (d > 1) over1++;
          if (ref[i] !== ref[0] || ref[i + 1] !== ref[1] || ref[i + 2] !== ref[2]) inked++;
        }
        return { maxDiff, over1, inked };
      };
      try {
        return { selected: !!r.sel, dark: compare('dark'), light: compare('light') };
      } finally {
        document.documentElement.dataset.canvas = origCanvas;
        r.draw();
      }
    });
    assert.equal(inplaceParity.selected, true, 'In-place WebGL2/Canvas2D parity must verify active inner selection');
    assert.ok(inplaceParity.dark.inked > 0 && inplaceParity.light.inked > 0);
    assert.ok(inplaceParity.dark.maxDiff <= 1 && inplaceParity.dark.over1 === 0, `In-place WebGL2/Canvas2D dark mismatch: ${JSON.stringify(inplaceParity.dark)}`);
    assert.ok(inplaceParity.light.maxDiff <= 1 && inplaceParity.light.over1 === 0, `In-place WebGL2/Canvas2D light mismatch: ${JSON.stringify(inplaceParity.light)}`);

    // Picking OUTSIDE pcells on the dimmed outer backdrop (hvset) must yield NO outer hit!
    await page.mouse.click(skyHvset.pt[0], skyHvset.pt[1]);
    await page.waitForFunction(() => renderer.sel === null && hits.querySelectorAll('button').length === 0);

    // Multi-level nested X -> X into depth-2 PCell inside pcells, then Shift+B step-by-step return (and verify Backspace is ignored)!
    await page.keyboard.press('h');
    await page.waitForFunction(() => document.querySelector('#mode').getAttribute('aria-pressed') === 'true');
    await page.mouse.click(skyPts.depth2.pt[0], skyPts.depth2.pt[1]);
    await page.waitForFunction(() => renderer.sel?.kind === 'inst' && renderer.sel.path?.length === 2);
    const innerSi = await page.evaluate(() => renderer.sel.si);
    await page.focus('#overlay');
    await page.keyboard.press('x');
    await page.waitForFunction((si) => renderer.context?.si === si && renderer.context.path.length === 3, innerSi);
    assert.deepEqual(await page.evaluate(() => ({ ...renderer.view })), viewBeforeX);
    // P2 #4: Clicking the already-active current leaf breadcrumb must be a no-op (preserving stack, context, badge, and view)!
    await page.locator('#crumb button').last().click();
    await page.waitForTimeout(80);
    assert.equal(
      await page.evaluate((si) => renderer.context?.si === si && renderer.context.path.length === 3 && !!document.getElementById('inplaceBadge'), innerSi),
      true,
      'Clicking current leaf breadcrumb must NOT destroy in-place navigation stack'
    );
    assert.deepEqual(await page.evaluate(() => ({ ...renderer.view })), viewBeforeX);
    await page.keyboard.press('Backspace');
    await page.waitForTimeout(80);
    assert.equal(await page.evaluate((si) => renderer.context?.si === si, innerSi), true, 'Old Backspace must NOT ascend');
    await page.keyboard.press('Shift+B');
    await page.waitForFunction((si) => renderer.context?.si === si && renderer.context.path.length === 2, pcellsSi);
    assert.deepEqual(await page.evaluate(() => ({ ...renderer.view })), viewBeforeX);
    await page.keyboard.press('Shift+B');
    await page.waitForFunction(() => renderer.context === null && !renderer.drilled && !document.getElementById('inplaceBadge'));
    assert.deepEqual(await page.evaluate(() => ({ ...renderer.view })), viewBeforeX);

    // Shift+X direct descend isolates pcells + fits view; P1 #2: selecting a child BEFORE the 100ms
    // scheduled draw finishes must survive setScene() (keeping subsequent X functional), and same after Shift+B!
    await page.mouse.click(skyPcells.pt[0], skyPcells.pt[1]);
    await page.waitForFunction((si) => renderer.sel?.si === si && renderer.sel.kind === 'inst', pcellsSi);
    await page.focus('#overlay');
    await page.keyboard.press('Shift+X');
    await page.waitForFunction((si) => renderer.root === si && renderer.context === null && renderer.drilled, pcellsSi);
    assert.ok((await page.evaluate((s0) => renderer.view.s > s0, viewBeforeX.s)), 'Shift+X direct descend should fit child');
    const pcellsChildPt = await page.evaluate(async () => {
      const { xbox } = await import('/assets/render/geometry.js');
      const S = renderer.scene.structs;
      const p = S[renderer.root];
      const r = p.refs[0];
      const rArr = S[r.s].layers?.find((l) => l.rectsArr?.length >= 4)?.rectsArr;
      const wb = xbox(r.m, S[r.s].elements?.[0]?.bbox ?? (rArr ? [rArr[0], rArr[1], rArr[2], rArr[3]] : S[r.s].bbox));
      const { cx, cy, s } = renderer.view;
      const b = overlay.getBoundingClientRect();
      return {
        si: r.s,
        pt: [b.x + b.width / 2 + ((wb[0] + wb[2]) / 2 - cx) * s, b.y + b.height / 2 - ((wb[1] + wb[3]) / 2 - cy) * s]
      };
    });
    await page.mouse.click(pcellsChildPt.pt[0], pcellsChildPt.pt[1]);
    await page.waitForFunction(
      ([rootSi, childSi]) => renderer.scene.displayRoot === rootSi && renderer.sel?.si === childSi,
      [pcellsSi, pcellsChildPt.si]
    );
    await page.focus('#overlay');
    await page.keyboard.press('x');
    await page.waitForFunction((si) => renderer.context?.si === si, pcellsChildPt.si);
    await page.keyboard.press('Shift+B');
    await page.waitForFunction((si) => renderer.root === si && renderer.context === null, pcellsSi);
    await page.keyboard.press('Shift+B');
    await page.waitForFunction(() => renderer.root === null && renderer.context === null && !renderer.drilled);
    assert.ok(Math.abs((await page.evaluate(() => renderer.view.s)) - viewBeforeX.s) < 1e-6, 'Shift+B must restore prior view after Shift+X');
    // Immediately select hvset right after Shift+B (before 100ms draw completes) and confirm it survives setScene!
    await page.mouse.click(skyHvset.pt[0], skyHvset.pt[1]);
    await page.waitForFunction(
      (name) =>
        renderer.scene.displayRoot === null &&
        renderer.scene.submission === null &&
        renderer.sel !== null &&
        renderer.scene.structs[renderer.sel.si]?.name === name,
      skyHvset.name
    );

    // Level-mode double-click on unselected cell (hvset) descends in place without jumping viewport!
    await page.mouse.dblclick(skyHvset.pt[0], skyHvset.pt[1]);
    await page.waitForFunction((name) => renderer.context && renderer.scene.structs[renderer.context.si]?.name === name, skyHvset.name);
    assert.deepEqual(await page.evaluate(() => ({ ...renderer.view })), viewBeforeX);
    await page.focus('#overlay');
    await page.keyboard.press('Shift+B');
    await page.waitForFunction(() => renderer.context === null && !renderer.drilled);

    // Atomic Inspector + 500ms delay check on live sky:
    // (a) fast query (200ms < 500ms) -> 0 loading cue flashes AND 0 intermediate Provenance wipes!
    // (b) slow query (750ms > 500ms) -> BOTH #queryStatus AND #inspectorStatus visible while prior Provenance stays intact (+ v7 Shot 2)!
    await page.mouse.click(skyPcells.pt[0], skyPcells.pt[1]);
    await page.waitForFunction(() => /Provenance|溯源信息/.test(summary.innerText) && actions.querySelectorAll('button').length >= 1);
    await page.click('#tab5');
    await page.evaluate(async () => {
      const { Serve } = await import('/assets/shells/serve.js');
      const orig = Serve.prototype.control;
      window.__atomicObs = { cueShown: 0, cueMutations: 0, provenanceLost: 0 };
      const check = (records) => {
        const q = document.getElementById('queryStatus');
        const i = document.getElementById('inspectorStatus');
        for (const rec of records ?? []) {
          if (rec.target === q || rec.target === i) window.__atomicObs.cueMutations++;
        }
        if ((q && !q.hidden) || (i && !i.hidden)) window.__atomicObs.cueShown++;
        if (!/Provenance|溯源信息/.test(document.getElementById('summary').innerText)) window.__atomicObs.provenanceLost++;
      };
      const mo = new MutationObserver(check);
      for (const id of ['summary', 'queryStatus', 'inspectorStatus']) {
        mo.observe(document.getElementById(id), { childList: true, subtree: true, attributes: true, characterData: true });
      }
      window.__stopAtomicObs = () => mo.disconnect();
      Serve.prototype.control = async function (req) {
        if (req.op === 'source') {
          Serve.prototype.control = orig;
          await new Promise((r) => setTimeout(r, 200));
        }
        return orig.call(this, req);
      };
    });
    await page.mouse.click(skyHvset.pt[0], skyHvset.pt[1]);
    await page.waitForFunction((name) => renderer.sel && renderer.scene.structs[renderer.sel.si]?.name === name, skyHvset.name);
    const fastObs = await page.evaluate(() => {
      window.__stopAtomicObs();
      return window.__atomicObs;
    });
    assert.equal(fastObs.cueShown, 0, `Fast 200ms query must NOT show loading cue: ${JSON.stringify(fastObs)}`);
    assert.equal(fastObs.cueMutations, 0, `Fast <500ms query must emit 0 spurious cue DOM mutations: ${JSON.stringify(fastObs)}`);
    assert.equal(fastObs.provenanceLost, 0, `Atomic Inspector must NEVER wipe Provenance mid-query: ${JSON.stringify(fastObs)}`);

    // Slow query (750ms > 500ms): verify both #queryStatus and #inspectorStatus appear while Provenance remains intact + Shot 2 (v7)!
    await page.evaluate(async () => {
      const { Serve } = await import('/assets/shells/serve.js');
      const orig = Serve.prototype.control;
      window.__releaseSlowSky = null;
      Serve.prototype.control = async function (req) {
        if (req.op === 'source') {
          Serve.prototype.control = orig;
          await new Promise((resolve) => {
            window.__releaseSlowSky = resolve;
          });
        }
        return orig.call(this, req);
      };
    });
    await page.mouse.click(skyPcells.pt[0], skyPcells.pt[1]);
    await page.waitForFunction(
      () => {
        const q = document.getElementById('queryStatus');
        const i = document.getElementById('inspectorStatus');
        return q && !q.hidden && i && !i.hidden && /Querying|查询中/.test(q.textContent) && /Querying|查询中/.test(i.textContent);
      },
      null,
      { timeout: 5000 }
    );
    assert.match(await page.innerText('#summary'), /Provenance|溯源信息/, 'Slow loading cue must NOT blank existing Provenance');
    await snapV7(page, '02-inspector-slow-loading');
    await page.evaluate(() => window.__releaseSlowSky?.());
    await page.waitForFunction(
      (si) =>
        renderer.sel?.si === si &&
        document.getElementById('queryStatus').hidden &&
        document.getElementById('inspectorStatus').hidden &&
        /Provenance|溯源信息/.test(summary.innerText),
      pcellsSi
    );
    // P2 #6: Wheel zoom during an active slow loading cue MUST immediately prune & hide both cues before RPC resolves!
    await page.evaluate(async () => {
      const { Serve } = await import('/assets/shells/serve.js');
      const orig = Serve.prototype.control;
      window.__releaseZoomSlow = null;
      Serve.prototype.control = async function (req) {
        if (req.op === 'source') {
          Serve.prototype.control = orig;
          await new Promise((resolve) => {
            window.__releaseZoomSlow = resolve;
          });
        }
        return orig.call(this, req);
      };
    });
    await page.mouse.click(skyHvset.pt[0], skyHvset.pt[1]);
    await page.waitForFunction(
      () => !document.getElementById('queryStatus').hidden && !document.getElementById('inspectorStatus').hidden,
      null,
      { timeout: 5000 }
    );
    await page.mouse.move(skyHvset.pt[0], skyHvset.pt[1]);
    await page.mouse.wheel(0, -120);
    await page.waitForFunction(
      () => document.getElementById('queryStatus').hidden && document.getElementById('inspectorStatus').hidden,
      null,
      { timeout: 1000 }
    );
    await page.evaluate(() => window.__releaseZoomSlow?.());
    await page.click('#fit');
    console.log('v7 In-place descend (X/Shift+X/Shift+B, multi-level, WebGL2/Canvas2D parity, Level dblclick, atomic Inspector + 500ms cue) verified');

    // === Track B v8 UX: Standalone Measure menu, Ruler tool (K/Shift+K/Esc, 4-way+Edge, 8-way+Point Polyline,
    //                    screen-invariance, non-selectable), & Unified Configurable Dimming Effects + DPR 2 parity ===
    // 1) Measure menu structure (6 entries: Ruler, Clear All Rulers, 4 disabled planned tools) & Shortcuts modal.
    await page.click('#measureMenu');
    await page.waitForSelector('#menu button');
    const measureMenuInfo = await page.evaluate(() => {
      const items = [...document.querySelectorAll('#menu button.menu-item')].map((b) => ({
        id: b.dataset.menuId,
        text: b.textContent,
        disabled: b.disabled,
        checked: b.getAttribute('aria-checked')
      }));
      const ids = [...document.querySelectorAll('header > button')].map((b) => b.id);
      return { items, headerOrder: ids };
    });
    assert.deepEqual(measureMenuInfo.headerOrder, ['fileMenu', 'editMenu', 'viewMenu', 'measureMenu', 'helpMenu']);
    assert.equal(measureMenuInfo.items.length, 6);
    assert.equal(measureMenuInfo.items[0].id, 'ruler-toggle');
    assert.equal(measureMenuInfo.items[0].disabled, false);
    assert.equal(measureMenuInfo.items[0].checked, 'false');
    assert.equal(measureMenuInfo.items[1].id, 'ruler-clear');
    assert.equal(measureMenuInfo.items[1].disabled, true);
    for (let i = 2; i < 6; i++) {
      assert.equal(measureMenuInfo.items[i].disabled, true, `Planned measure item ${i} must be disabled`);
      assert.match(measureMenuInfo.items[i].text, /未实现|Planned/);
    }
    await page.keyboard.press('Escape');
    await page.waitForSelector('#menu', { state: 'hidden' });

    // Shortcuts modal (?) documents K and Shift+K.
    await page.focus('#overlay');
    await page.keyboard.press('?');
    await page.waitForSelector('#modal[open]');
    const shortcutsText = await page.innerText('#message');
    assert.match(shortcutsText, /\bK\b/);
    assert.match(shortcutsText, /Shift\+K/);
    await page.locator('#modal button').click();
    await page.waitForSelector('#modal', { state: 'hidden' });

    // 2) Ruler tool on live `sky_ota2`: K enters Ruler mode, floating #rulerBar appears without overlapping #tools/#bar,
    //    4-Way + Edge Single ruler, 8-Way + Point Polyline ruler, snap indicator, zoom invariance, non-selectability, Shift+K!
    const revBeforeOta2 = await page.evaluate(() => renderer.scene.revision);
    await page.selectOption('#entrySelect', 'sky_ota2');
    await page.waitForFunction(
      (prev) => renderer.scene?.revision !== prev && !document.querySelector('#check').disabled,
      revBeforeOta2,
      { timeout: 30000 }
    );
    await page.click('#fit');
    await page.waitForTimeout(120);

    await page.focus('#overlay');
    await page.keyboard.press('k');
    await page.waitForSelector('#rulerBar:not([hidden])');
    assert.equal(await page.getAttribute('#rulerToggle', 'aria-pressed'), 'true');
    const barGeometry = await page.evaluate(() => {
      const br = document.getElementById('rulerBar').getBoundingClientRect();
      const tr = document.getElementById('tools').getBoundingClientRect();
      const hdr = document.getElementById('bar').getBoundingClientRect();
      const overlapTools = br.right > tr.left && br.left < tr.right && br.bottom > tr.top && br.top < tr.bottom;
      const overlapBar = br.top < hdr.bottom;
      const cursor = getComputedStyle(document.getElementById('overlay')).cursor;
      return { overlapTools, overlapBar, cursor };
    });
    assert.equal(barGeometry.overlapTools, false, 'Floating #rulerBar must never overlap #tools');
    assert.equal(barGeometry.overlapBar, false, 'Floating #rulerBar must never overlap #bar');
    assert.equal(barGeometry.cursor, 'crosshair');

    // Find real visible geometry corners & edges inside safe central canvas zone on `sky_ota2`.
    const otaTargets = await page.evaluate(async () => {
      const { apply } = await import('/assets/render/geometry.js');
      const S = renderer.scene.structs;
      const { cx, cy, s } = renderer.view;
      const b = overlay.getBoundingClientRect();
      const toScreen = (wx, wy) => [b.x + b.width / 2 + (wx - cx) * s, b.y + b.height / 2 - (wy - cy) * s];
      const safeMinX = b.x + 50, safeMaxX = b.right - 70, safeMinY = b.y + 84, safeMaxY = b.bottom - 50;
      const rects = [];
      for (const [si, ms] of renderer.lastFrame.inst) {
        const st = S[si];
        if (!st?.layers?.length) continue;
        for (const m of ms) {
          for (const l of st.layers) {
            if (!renderer.vis[l.l] || !l.rectsArr?.length) continue;
            for (let i = 0; i < l.rectsArr.length; i += 4) {
              const p0 = apply(m, l.rectsArr[i], l.rectsArr[i + 1]);
              const p1 = apply(m, l.rectsArr[i + 2], l.rectsArr[i + 3]);
              const x0 = Math.min(p0[0], p1[0]), x1 = Math.max(p0[0], p1[0]);
              const y0 = Math.min(p0[1], p1[1]), y1 = Math.max(p0[1], p1[1]);
              const s0 = toScreen(x0, y1), s1 = toScreen(x1, y0);
              const sw = s1[0] - s0[0], sh = s1[1] - s0[1];
              if (sw >= 36 && sh >= 14 && s0[0] >= safeMinX && s1[0] <= safeMaxX && s0[1] >= safeMinY && s1[1] <= safeMaxY) {
                rects.push({ x0, y0, x1, y1, sw, sh, cy: (s0[1] + s1[1]) / 2 });
              }
            }
          }
        }
      }
      rects.sort((a, b) => b.sw * b.sh - a.sw * a.sh);
      const r0 = rects[0];
      const r1 = rects.find((r) => Math.abs(r.cy - r0.cy) >= 70 && r.sw >= 40 && r.sh >= 20) || rects.find((r) => r !== r0) || r0;
      const edgeY = (r0.y0 + r0.y1) / 2;
      return {
        edgeStart: toScreen(r0.x0 + 2 / s, edgeY),
        edgeEnd: toScreen(r0.x1 - 2 / s, edgeY + 3 / s),
        polyP0: toScreen(r1.x0 + 1 / s, r1.y0 + 1 / s),
        polyP1: toScreen(r1.x1 - 1 / s, r1.y0 + 1 / s),
        polyP2: toScreen(r1.x1 - 1 / s, r1.y1 - 1 / s),
        snapHover: toScreen(r1.x0, r1.y1)
      };
    });

    // Place single-segment ruler with 4-Way + Edge snap (Point & Edge are independent toggles; default is Point ON)
    await page.click('#rulerBar [data-ruler-angle="4way"]');
    await page.click('#rulerBar [data-ruler-snap="edge"]');
    await page.click('#rulerBar [data-ruler-snap="point"]');
    await page.click('#rulerBar [data-ruler-mode="single"]');
    await page.mouse.move(otaTargets.edgeStart[0], otaTargets.edgeStart[1]);
    await page.mouse.click(otaTargets.edgeStart[0], otaTargets.edgeStart[1]);
    await page.mouse.move(otaTargets.edgeEnd[0], otaTargets.edgeEnd[1]);
    await page.mouse.click(otaTargets.edgeEnd[0], otaTargets.edgeEnd[1]);
    await page.waitForFunction(() => renderer.rulerState.rulers.length === 1);
    const rSingle = await page.evaluate(() => {
      const r = renderer.rulerState.rulers[0];
      return {
        pts: r.points,
        labels: renderer.rulerState.lastRendered?.segments?.map((s) => s.label) ?? []
      };
    });
    assert.ok(Math.abs(rSingle.pts[1][1] - rSingle.pts[0][1]) < 1e-6, '4-way edge ruler must stay strictly horizontal');
    assert.ok(rSingle.labels.some((l) => /µm/.test(l)), `Expected µm label on single ruler: ${JSON.stringify(rSingle.labels)}`);

    // Switch to 8-Way + Point + Polyline and place a 3-vertex polyline (finish with double-click)
    await page.click('#rulerBar [data-ruler-angle="8way"]');
    await page.click('#rulerBar [data-ruler-snap="point"]');
    await page.click('#rulerBar [data-ruler-snap="edge"]');
    await page.click('#rulerBar [data-ruler-mode="polyline"]');
    await page.mouse.move(otaTargets.polyP0[0], otaTargets.polyP0[1]);
    await page.mouse.click(otaTargets.polyP0[0], otaTargets.polyP0[1]);
    await page.mouse.move(otaTargets.polyP1[0], otaTargets.polyP1[1]);
    await page.mouse.click(otaTargets.polyP1[0], otaTargets.polyP1[1]);
    await page.mouse.move(otaTargets.polyP2[0], otaTargets.polyP2[1]);
    await page.mouse.dblclick(otaTargets.polyP2[0], otaTargets.polyP2[1]);
    await page.waitForFunction(() => renderer.rulerState.rulers.length === 2 && !renderer.rulerState.draft);

    // Hover a real vertex so snap reticle is visible -> capture v8 Shot 03!
    await page.mouse.move(otaTargets.snapHover[0], otaTargets.snapHover[1]);
    await page.waitForFunction(() => renderer.rulerState.hover?.snap?.kind && renderer.rulerState.hover.snap.kind !== 'none');
    const polyRender = await page.evaluate(() => ({
      count: renderer.rulerState.rulers.length,
      polyPts: renderer.rulerState.rulers[1].points.length,
      segments: renderer.rulerState.lastRendered?.segments ?? [],
      totals: renderer.rulerState.lastRendered?.totals ?? [],
      snap: renderer.rulerState.lastRendered?.snap ?? null,
      lineWidth: renderer.rulerState.lastRendered?.lineWidth,
      pillHeight: renderer.rulerState.lastRendered?.pillHeight
    }));
    assert.equal(polyRender.count, 2);
    assert.equal(polyRender.polyPts, 3);
    assert.ok(polyRender.totals.length >= 1 && /^Σ .*µm$/.test(polyRender.totals[0].label), `Expected Σ total badge: ${JSON.stringify(polyRender.totals)}`);
    assert.ok(polyRender.snap && polyRender.snap.kind !== 'none', 'Expected crisp snap reticle on vertex hover');
    await snapV8(page, '03-ruler-mode-polyline-and-bar');

    // Screen-invariance across zoom + left-drag pan does NOT add spurious ruler points
    const scaleBeforeZoom = await page.evaluate(() => renderer.view.s);
    await page.mouse.wheel(0, -320);
    await page.waitForFunction((s0) => renderer.view.s > s0 * 1.15, scaleBeforeZoom);
    const afterZoomMetrics = await page.evaluate(() => ({
      lineWidth: renderer.rulerState.lastRendered?.lineWidth,
      pillHeight: renderer.rulerState.lastRendered?.pillHeight,
      count: renderer.rulerState.rulers.length
    }));
    assert.equal(afterZoomMetrics.lineWidth, polyRender.lineWidth, 'Ruler line width must remain screen-invariant on zoom');
    assert.equal(afterZoomMetrics.pillHeight, polyRender.pillHeight, 'Ruler pill height must remain screen-invariant on zoom');
    assert.equal(afterZoomMetrics.count, 2);

    // Left-drag pan in Ruler mode must pan smoothly without placing a draft point
    const cxBeforePan = await page.evaluate(() => renderer.view.cx);
    await page.mouse.move(otaTargets.polyP0[0], otaTargets.polyP0[1]);
    await page.mouse.down();
    await page.mouse.move(otaTargets.polyP0[0] + 40, otaTargets.polyP0[1] + 10, { steps: 4 });
    await page.mouse.up();
    await page.waitForFunction((cx0) => Math.abs(renderer.view.cx - cx0) > 1, cxBeforePan);
    assert.equal(await page.evaluate(() => renderer.rulerState.draft === null && renderer.rulerState.rulers.length === 2), true);

    // Esc cancels single-point draft first, then exits Ruler mode on second Esc; rulers remain non-selectable!
    await page.mouse.click(otaTargets.polyP0[0], otaTargets.polyP0[1]);
    await page.waitForFunction(() => renderer.rulerState.draft?.points?.length === 1);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => renderer.rulerState.draft === null && renderer.rulerState.active === true);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => renderer.rulerState.active === false);
    await page.waitForSelector('#rulerBar', { state: 'hidden' });

    // Committed rulers remain visible after exiting Ruler mode and are non-selectable (never appear in #hits).
    const outsidePt = await page.evaluate(() => {
      const r = overlay.getBoundingClientRect();
      return [r.x + 12, r.y + 12];
    });
    await page.mouse.click(outsidePt[0], outsidePt[1]);
    await page.waitForTimeout(80);
    assert.equal(await page.evaluate(() => hits.querySelectorAll('button').length === 0 && renderer.rulerState.rulers.length === 2), true);

    // Measure menu Clear All Rulers is now enabled; Shift+K clears all rulers cleanly even outside Ruler mode!
    await page.click('#measureMenu');
    await page.waitForSelector('#menu [data-menu-id="ruler-clear"]');
    assert.equal(await page.isDisabled('#menu [data-menu-id="ruler-clear"]'), false);
    await page.keyboard.press('Escape');
    await page.waitForSelector('#menu', { state: 'hidden' });
    await page.focus('#overlay');
    await page.keyboard.press('Shift+K');
    await page.waitForFunction(() => renderer.rulerState.rulers.length === 0);

    // 2b) Independent Point/Edge snap toggles + Bitmap mode disables unselected snap, unlocks on selection, preserves preference, and restores on Vectors!
    await page.focus('#overlay');
    await page.keyboard.press('k');
    await page.waitForSelector('#rulerBar:not([hidden])');
    assert.equal(await page.$('#rulerBar [data-ruler-snap="off"]'), null, 'Off snap button must be removed');
    // Currently Point ON, Edge OFF -> enable Edge so both Point+Edge are ON
    await page.click('#rulerBar [data-ruler-snap="edge"]');
    assert.equal(await page.getAttribute('#rulerBar [data-ruler-snap="point"]', 'aria-pressed'), 'true');
    assert.equal(await page.getAttribute('#rulerBar [data-ruler-snap="edge"]', 'aria-pressed'), 'true');
    // Disable Point so Edge-only preference is active
    await page.click('#rulerBar [data-ruler-snap="point"]');
    assert.equal(await page.getAttribute('#rulerBar [data-ruler-snap="edge"]', 'aria-pressed'), 'true');
    await chooseSubmenu(page, '#viewMenu', /Render Mode|渲染模式/, 'render-2');
    await page.waitForFunction(() => !!renderer.scene?.coverage && document.querySelector('#rulerBar [data-ruler-snap="point"]')?.disabled === true);
    const bmpSnapUi = await page.evaluate(() => {
      const pt = document.querySelector('#rulerBar [data-ruler-snap="point"]');
      const ed = document.querySelector('#rulerBar [data-ruler-snap="edge"]');
      return {
        ptDisabled: pt.disabled,
        edDisabled: ed.disabled,
        ptPressed: pt.getAttribute('aria-pressed'),
        edPressed: ed.getAttribute('aria-pressed'),
        ptTip: pt.title,
        edTip: ed.title,
        pref: renderer.rulerState.snap
      };
    });
    assert.equal(bmpSnapUi.ptDisabled, true);
    assert.equal(bmpSnapUi.edDisabled, true);
    assert.equal(bmpSnapUi.ptPressed, 'false');
    assert.equal(bmpSnapUi.edPressed, 'false');
    assert.equal(bmpSnapUi.pref, 'edge', 'Bitmap mode must preserve user snap preference');
    assert.match(bmpSnapUi.ptTip, /bitmap mode|位图模式下未选中对象时无法吸附/i);
    assert.match(bmpSnapUi.edTip, /bitmap mode|位图模式下未选中对象时无法吸附/i);
    await page.mouse.move(otaTargets.snapHover[0], otaTargets.snapHover[1]);
    await page.waitForFunction(() => renderer.rulerState.hover?.snap?.kind === 'none');
    assert.equal(await page.evaluate(() => renderer.rulerState.lastRendered?.snap ?? null), null, 'Bitmap mode must not render snap reticle without selection');

    // Selecting an object in bitmap mode temporarily unlocks Point/Edge snap to that selection!
    await page.evaluate(() => {
      const s = renderer.scene;
      const root = s.structs[s.roots[0]];
      const wb = root.bbox ?? [0, 0, 100, 100];
      renderer.select({ kind: 'inst', si: s.roots[0], wb, path: [] });
    });
    await page.waitForFunction(() => document.querySelector('#rulerBar [data-ruler-snap="edge"]')?.disabled === false);
    const bmpSelUi = await page.evaluate(() => {
      const ed = document.querySelector('#rulerBar [data-ruler-snap="edge"]');
      return {
        edPressed: ed.getAttribute('aria-pressed'),
        edTip: ed.title
      };
    });
    assert.equal(bmpSelUi.edPressed, 'true', 'Selecting an object in bitmap mode must restore Edge preference');
    assert.match(bmpSelUi.edTip, /selected object|当前仅吸附到已选中对象/i);

    // Clearing selection re-locks snap buttons while preserving preference
    await page.evaluate(() => renderer.select(null));
    await page.waitForFunction(() => document.querySelector('#rulerBar [data-ruler-snap="edge"]')?.disabled === true);

    await chooseSubmenu(page, '#viewMenu', /Render Mode|渲染模式/, 'render-1');
    await page.waitForFunction(() => !renderer.scene?.coverage && document.querySelector('#rulerBar [data-ruler-snap="edge"]')?.disabled === false);
    assert.equal(await page.getAttribute('#rulerBar [data-ruler-snap="edge"]', 'aria-pressed'), 'true', 'Returning to Vectors must restore Edge snap');
    await page.keyboard.press('Escape');
    await page.waitForSelector('#rulerBar', { state: 'hidden' });
    await chooseSubmenu(page, '#viewMenu', /Render Mode|渲染模式/, 'render-0');
    await page.waitForFunction(() => !renderer.scene?.coverage && !window.laylarkViewer.state().busy);

    // 2d) 7-item Display Filter panel in #p4 below #layers, #marks sync, K ruler auto-enable, frame boxes, and Agent API!
    await page.click('#tab4');
    await page.waitForSelector('#displayFilter', { state: 'visible' });
    const dfChecks = await page.evaluate(async () => {
      const panel = document.querySelector('#displayFilter');
      const layersEl = document.querySelector('#layers');
      const belowLayers = !!(layersEl.compareDocumentPosition(panel) & Node.DOCUMENT_POSITION_FOLLOWING);
      const toggleBtn = (k) => panel.querySelector(`[data-filter-key="${k}"]:not([data-filter-val])`);
      const segBtn = (k, v) => panel.querySelector(`[data-filter-key="${k}"][data-filter-val="${v}"]`);
      // Assertions bidirectional sync with #marks
      const marksBtn = document.querySelector('#marks');
      toggleBtn('assertions').click();
      const afterOff = {
        dfPressed: toggleBtn('assertions').getAttribute('aria-pressed'),
        marksPressed: marksBtn.getAttribute('aria-pressed')
      };
      marksBtn.click();
      const afterMarksOn = {
        dfPressed: toggleBtn('assertions').getAttribute('aria-pressed'),
        marksPressed: marksBtn.getAttribute('aria-pressed')
      };
      // Rulers auto-enable when entering ruler mode via K / toggle-ruler,
      // and F12: turning Rulers OFF while active auto-exits ruler drawing mode so next K re-enables immediately!
      toggleBtn('rulers').click();
      const rulersOff = toggleBtn('rulers').getAttribute('aria-pressed');
      await window.laylarkViewer.run('toggle-ruler');
      const rulersAutoOn = toggleBtn('rulers').getAttribute('aria-pressed');
      const barShownOnEnter = !document.querySelector('#rulerBar').hidden;
      toggleBtn('rulers').click();
      const barHiddenAfterOff = document.querySelector('#rulerBar').hidden;
      await window.laylarkViewer.run('toggle-ruler');
      const barReenteredOnFirstPress = !document.querySelector('#rulerBar').hidden && toggleBtn('rulers').getAttribute('aria-pressed') === 'true';
      await window.laylarkViewer.run('toggle-ruler');
      // Agent API set-object-filter + cells=frame
      const apiRes = await window.laylarkViewer.run('set-object-filter', { cells: 'frame', text: false });
      const stateFilter = window.laylarkViewer.state().objectFilter;
      // Reset back to defaults
      await window.laylarkViewer.run('set-object-filter', { cells: 'full', text: true });
      return {
        belowLayers,
        hasAllControls: !!toggleBtn('shapes') && !!toggleBtn('text') && !!toggleBtn('pins') &&
          !!toggleBtn('rulers') && !!toggleBtn('assertions') &&
          !!segBtn('cells', 'frame') && !!segBtn('externalGds', 'hide'),
        afterOff,
        afterMarksOn,
        rulersOff,
        rulersAutoOn,
        barShownOnEnter,
        barHiddenAfterOff,
        barReenteredOnFirstPress,
        apiOk: apiRes.ok,
        stateFilter
      };
    });
    assert.equal(dfChecks.belowLayers, true, '#displayFilter must sit below #layers in #p4');
    assert.equal(dfChecks.hasAllControls, true, 'All 7 Display Filter controls must be rendered');
    assert.deepEqual(dfChecks.afterOff, { dfPressed: 'false', marksPressed: 'false' });
    assert.deepEqual(dfChecks.afterMarksOn, { dfPressed: 'true', marksPressed: 'true' });
    assert.equal(dfChecks.rulersOff, 'false');
    assert.equal(dfChecks.rulersAutoOn, 'true', 'Entering ruler mode must auto-enable Rulers filter');
    assert.equal(dfChecks.barShownOnEnter, true);
    assert.equal(dfChecks.barHiddenAfterOff, true, 'Turning Rulers off while active must exit ruler mode');
    assert.equal(dfChecks.barReenteredOnFirstPress, true, 'Next ruler toggle must immediately re-enter with Rulers on');
    assert.equal(dfChecks.apiOk, true);
    assert.equal(dfChecks.stateFilter.cells, 'frame');
    assert.equal(dfChecks.stateFilter.text, false);

    // F11: Non-RGBA Coverage switches cleanly to Vectors when an object-level filter (cells='frame') is enabled!
    await chooseSubmenu(page, '#viewMenu', /Render Mode|渲染模式/, 'render-2');
    await page.waitForFunction(() => !!renderer.scene?.coverage && !window.laylarkViewer.state().busy);
    await page.evaluate(() => window.laylarkViewer.run('set-object-filter', { cells: 'frame' }));
    await page.waitForFunction(() => !renderer.scene?.coverage && !window.laylarkViewer.state().busy);
    await page.evaluate(() => window.laylarkViewer.run('set-object-filter', { cells: 'full' }));
    await chooseSubmenu(page, '#viewMenu', /Render Mode|渲染模式/, 'render-0');
    await page.waitForFunction(() => !renderer.scene?.coverage && !window.laylarkViewer.state().busy);

    // 2c) Pick Layers tool: toolbar toggle, mutual exclusion with Ruler, left-click popup,
    // one-click Hide/Show undo, Shift+Right-click from normal mode, bitmap mode query, and Escape close!
    await page.focus('#overlay');
    await page.keyboard.press('k');
    await page.waitForSelector('#rulerBar:not([hidden])');
    await page.click('#layerPickToggle');
    await page.waitForFunction(() =>
      document.querySelector('#layerPickToggle').getAttribute('aria-pressed') === 'true' &&
      document.querySelector('#rulerBar').hidden === true &&
      document.querySelector('#stage').classList.contains('layer-pick-active')
    );
    const pickTarget = await page.evaluate(() => {
      const r = overlay.getBoundingClientRect();
      const s = renderer.scene;
      // Pick the center of a visible shape in the current view (walk top root + direct refs)
      const candidates = [];
      const visit = (si, ox, oy, depth) => {
        const st = s.structs[si];
        if (!st) return;
        for (const el of st.els ?? []) {
          if (el.b && el.b[2] > el.b[0] && el.b[3] > el.b[1]) {
            candidates.push([(el.b[0] + el.b[2]) / 2 + ox, (el.b[1] + el.b[3]) / 2 + oy]);
            if (candidates.length >= 12) return;
          }
        }
        if (depth > 4) return;
        for (const ref of st.refs ?? []) {
          if (ref.m === 1 && ref.a === 0 && !ref.x) {
            visit(ref.s, ox + ref.p[0], oy + ref.p[1], depth + 1);
            if (candidates.length >= 12) return;
          }
        }
      };
      for (const root of s.roots) visit(root, 0, 0, 0);
      const { cx, cy, s: scale } = renderer.view;
      for (const [wx, wy] of candidates) {
        const sx = r.x + r.width / 2 + (wx - cx) * scale;
        const sy = r.y + r.height / 2 - (wy - cy) * scale;
        if (sx > r.x + 20 && sx < r.x + r.width - 20 && sy > r.y + 20 && sy < r.y + r.height - 20) {
          return [sx, sy];
        }
      }
      return [r.x + r.width / 2, r.y + r.height / 2];
    });
    await page.mouse.click(pickTarget[0], pickTarget[1]);
    await page.waitForSelector('#layerPickPopup:not([hidden]) .layer-pick-row');
    const pickState = await page.evaluate(() => {
      const popup = document.querySelector('#layerPickPopup');
      const rows = [...popup.querySelectorAll('.layer-pick-row')];
      const first = rows[0];
      return {
        isDialog: popup.tagName === 'DIALOG',
        busy: window.laylarkViewer.state().busy,
        layerPickActive: window.laylarkViewer.state().settings?.layerPick,
        count: rows.length,
        firstEntryIndex: first ? Number(first.dataset.entryIndex) : -1,
        firstText: first?.textContent?.trim() ?? ''
      };
    });
    assert.equal(pickState.isDialog, false, 'Pick Layers popup must not use <dialog open>');
    assert.equal(pickState.busy, false, 'Pick Layers popup must not mark Agent API busy');
    assert.equal(pickState.layerPickActive, true);
    assert.ok(pickState.count >= 1, `Expected at least 1 layer at OTA geometry point, got ${pickState.count}`);
    assert.ok(pickState.firstEntryIndex >= 0, 'First picked layer must map to a resolved entryIndex');
    // Click Hide on the first picked layer and confirm sidebar layer entry updates, then undo via Show!
    await page.click('#layerPickPopup .layer-pick-row .layer-pick-eye-btn');
    await page.waitForFunction((idx) => {
      const row = document.querySelector(`#layerPickPopup .layer-pick-row[data-entry-index="${idx}"]`);
      const entry = window.laylarkViewer.state().layers.entries.find((e) => e.entryIndex === idx);
      return row?.classList.contains('is-hidden') && entry?.visible === false;
    }, pickState.firstEntryIndex);
    await page.click('#layerPickPopup .layer-pick-row .layer-pick-eye-btn');
    await page.waitForFunction((idx) => {
      const row = document.querySelector(`#layerPickPopup .layer-pick-row[data-entry-index="${idx}"]`);
      const entry = window.laylarkViewer.state().layers.entries.find((e) => e.entryIndex === idx);
      return !row?.classList.contains('is-hidden') && entry?.visible === true;
    }, pickState.firstEntryIndex);
    // First Escape closes popup; second Escape exits Pick Layers mode
    await page.keyboard.press('Escape');
    await page.waitForSelector('#layerPickPopup', { state: 'hidden' });
    assert.equal(await page.getAttribute('#layerPickToggle', 'aria-pressed'), 'true');
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => document.querySelector('#layerPickToggle').getAttribute('aria-pressed') === 'false');
    // Global Shift+Right-click from normal browsing mode opens Pick Layers directly!
    await page.keyboard.down('Shift');
    await page.mouse.click(pickTarget[0], pickTarget[1], { button: 'right' });
    await page.keyboard.up('Shift');
    await page.waitForSelector('#layerPickPopup:not([hidden]) .layer-pick-row');
    assert.ok((await page.locator('#layerPickPopup .layer-pick-row').count()) >= 1);
    await page.keyboard.press('Escape');
    await page.waitForSelector('#layerPickPopup', { state: 'hidden' });
    // Also works in Bitmap Coverage mode via Shift+Right-click
    await chooseSubmenu(page, '#viewMenu', /Render Mode|渲染模式/, 'render-2');
    await page.waitForFunction(() => !!renderer.scene?.coverage && !window.laylarkViewer.state().busy);
    await page.keyboard.down('Shift');
    await page.mouse.click(pickTarget[0], pickTarget[1], { button: 'right' });
    await page.keyboard.up('Shift');
    await page.waitForSelector('#layerPickPopup:not([hidden]) .layer-pick-row');
    assert.ok((await page.locator('#layerPickPopup .layer-pick-row').count()) >= 1, 'Bitmap mode Pick Layers must list layers');
    await page.keyboard.press('Escape');
    await page.waitForSelector('#layerPickPopup', { state: 'hidden' });
    await chooseSubmenu(page, '#viewMenu', /Render Mode|渲染模式/, 'render-0');
    await page.waitForFunction(() => !renderer.scene?.coverage && !window.laylarkViewer.state().busy);

    // 2d) Connect to Agent status pill is hidden on Web (desktop-only) and modal UI works end-to-end!
    assert.equal(await page.evaluate(() => document.querySelector('#agentPill')?.hidden === true), true, 'Agent pill must stay hidden on Web');
    const agentModalCheck = await page.evaluate(async () => {
      const { createAgentBridgeController } = await import('/assets/render/agent-bridge.js');
      let running = false;
      let seq = 0;
      const copied = [];
      const mockSession = {
        agentBridgeStatus: async () =>
          running
            ? { running: true, port: 47777, url: 'http://127.0.0.1:47777', key: 'cafebabe001122334455667' + seq }
            : { running: false, port: null, url: null, key: null },
        agentBridgeStart: async () => { running = true; seq++; return mockSession.agentBridgeStatus(); },
        agentBridgeStop: async () => { running = false; return mockSession.agentBridgeStatus(); },
        agentBridgeRotateKey: async () => { seq++; return mockSession.agentBridgeStatus(); },
        agentBridgeReply: async () => true
      };
      const pill = document.querySelector('#agentPill');
      const modal = document.querySelector('#agentBridgeModal');
      const ctl = createAgentBridgeController({
        session: mockSession,
        desktop: true,
        pillEl: pill,
        modalEl: modal,
        copy: async (txt) => { copied.push(txt); return true; }
      });
      const offText = pill.textContent;
      const offState = pill.dataset.state;
      await ctl.openDialog();
      const wasOpen = modal.open;
      await ctl.start();
      const onText = pill.textContent;
      const onState = pill.dataset.state;
      const maskedKey = modal.querySelector('[data-agent-field="key"]')?.textContent ?? '';
      modal.querySelector('[data-agent-action="toggle-key"]')?.click();
      const plainKey = modal.querySelector('[data-agent-field="key"]')?.textContent ?? '';
      await modal.querySelector('[data-agent-action="copy-cli"]')?.onclick();
      await modal.querySelector('[data-agent-action="copy-guide"]')?.onclick();
      await ctl.stop();
      const afterStopState = pill.dataset.state;
      modal.close();
      pill.hidden = true;
      return { offText, offState, wasOpen, onText, onState, maskedKey, plainKey, copied, afterStopState };
    });
    assert.equal(agentModalCheck.offText, 'Agent');
    assert.equal(agentModalCheck.offState, 'off');
    assert.equal(agentModalCheck.wasOpen, true);
    assert.equal(agentModalCheck.onText, 'Agent :47777');
    assert.equal(agentModalCheck.onState, 'on');
    assert.ok(agentModalCheck.maskedKey.startsWith('•'));
    assert.equal(agentModalCheck.plainKey, 'cafebabe0011223344556671');
    assert.match(agentModalCheck.copied[0], /--agent-exec --port 47777 --key cafebabe0011223344556671 state/);
    assert.match(agentModalCheck.copied[1], /LAYLARK_AGENT_KEY/);
    assert.equal(agentModalCheck.afterStopState, 'off');

    // 3) Unified Configurable Dimming Effects (`View -> 暗淡效果…`) on live `sky` + v8 Shot 04!
    const revBeforeSkyDim = await page.evaluate(() => renderer.scene.revision);
    await page.selectOption('#entrySelect', 'sky');
    await page.waitForFunction(
      (prev) => renderer.scene?.revision !== prev && crumb.textContent.includes('showcase') && !document.querySelector('#check').disabled,
      revBeforeSkyDim,
      { timeout: 30000 }
    );
    await page.click('#fit');
    const skyDimPts = await sampleShowcasePoints();
    const skyDimPcells = skyDimPts.directRefs.find((r) => r.name === 'pcells');
    const skyDimOuter = skyDimPts.directRefs.find((r) => r.name !== 'pcells');
    assert.ok(skyDimPcells && skyDimOuter);

    // Switch to Level mode, select pcells, press X for in-place descend
    await page.focus('#overlay');
    if ((await page.getAttribute('#mode', 'aria-pressed')) !== 'true') {
      await page.keyboard.press('h');
      await page.waitForFunction(() => document.querySelector('#mode').getAttribute('aria-pressed') === 'true');
    }
    await page.mouse.click(skyDimPcells.pt[0], skyDimPcells.pt[1]);
    await page.waitForFunction(() => renderer.sel?.kind === 'inst' && renderer.scene.structs[renderer.sel.si]?.name === 'pcells');
    await page.focus('#overlay');
    await page.keyboard.press('x');
    await page.waitForFunction(() => renderer.context && renderer.scene.structs[renderer.context.si]?.name === 'pcells');
    await page.waitForTimeout(240);

    // Open View -> 暗淡效果… and verify live preview across onInPlace toggle and darken / grayscale / both!
    await page.click('#viewMenu');
    await page.locator('#menu [data-menu-id="dim-settings"]').click();
    await page.waitForSelector('#dimModal[open]');

    const sampleOuterPatch = async () =>
      page.evaluate(([sx, sy]) => {
        renderer.draw();
        const { rgba, w, h } = renderer.readback();
        const b = overlay.getBoundingClientRect();
        const dpr = window.devicePixelRatio || 1;
        const cx = Math.round((sx - b.x) * dpr);
        const cy = Math.round((sy - b.y) * dpr);
        let rSum = 0, gSum = 0, bSum = 0, n = 0;
        for (let dy = -12; dy <= 12; dy++) {
          for (let dx = -12; dx <= 12; dx++) {
            const x = cx + dx, y = cy + dy;
            if (x < 0 || y < 0 || x >= w || y >= h) continue;
            const o = 4 * (y * w + x);
            if (rgba[o] === 9 && rgba[o + 1] === 15 && rgba[o + 2] === 23) continue;
            rSum += rgba[o]; gSum += rgba[o + 1]; bSum += rgba[o + 2]; n++;
          }
        }
        return n ? [Math.round(rSum / n), Math.round(gSum / n), Math.round(bSum / n), n] : [0, 0, 0, 0];
      }, skyDimOuter.pt);

    const patchDarken = await sampleOuterPatch();
    await page.click('#dimModeBoth');
    const patchBoth = await sampleOuterPatch();
    await page.click('#dimModeGrayscale');
    const patchGray = await sampleOuterPatch();
    await page.click('#dimOnInPlace'); // OFF
    const patchOff = await sampleOuterPatch();
    assert.ok(patchBoth[3] > 0 && patchDarken[3] > 0 && patchGray[3] > 0 && patchOff[3] > 0);
    assert.notDeepEqual(patchOff.slice(0, 3), patchDarken.slice(0, 3), 'Turning off onInPlace must restore vivid outer colors');
    assert.notDeepEqual(patchGray.slice(0, 3), patchBoth.slice(0, 3), 'Grayscale must differ visually from Both');
    assert.notDeepEqual(patchDarken.slice(0, 3), patchGray.slice(0, 3), 'Darken must differ visually from Grayscale');

    // Restore onInPlace ON with default 'darken' at 50% and capture v8 Shot 04 with #dimModal open!
    await page.click('#dimReset');
    await page.waitForFunction(
      () =>
        document.getElementById('dimOnInPlace').checked &&
        document.getElementById('dimModeDarken').checked &&
        document.getElementById('dimStrength').value === '50'
    );
    await snapV8(page, '04-dimming-effects-unified');
    await page.click('#dimClose');
    await page.waitForSelector('#dimModal', { state: 'hidden' });

    // PR #232 review Fix #3: verify single-composite pixel parity when onInPlace=false && onSelect=true
    // (Pass 1 omits the exact descended occurrence so unselected shapes inside the descended cell are NOT double-composited!).
    const singleCompositeParity = await page.evaluate(() => {
      const prev = { ...renderer.dimSettings };
      const r = renderer;
      const cell = r.scene.structs[r.context.si];
      const bgHasDescended = [...(r.lastBgFrame?.inst?.get(r.context.si) || [])].some(
        (m) => m.every((v, idx) => Math.abs(v - r.context.m[idx]) < 1e-6)
      );
      r.dimSettings = { onInPlace: false, onSelect: true, mode: 'both' };
      r.draw();
      const afterHasDescended = [...(r.lastBgFrame?.inst?.get(r.context.si) || [])].some(
        (m) => m.every((v, idx) => Math.abs(v - r.context.m[idx]) < 1e-6)
      );
      r.dimSettings = prev;
      r.draw();
      return { cellName: cell?.name, bgHasDescended, afterHasDescended };
    });
    assert.equal(singleCompositeParity.bgHasDescended, false, 'Pass 1 bgFrame must omit the exact descended occurrence');
    assert.equal(singleCompositeParity.afterHasDescended, false, 'Pass 1 bgFrame must omit descended occurrence with onInPlace=false');

    // Ascend back out before switching to gf
    await page.focus('#overlay');
    await page.keyboard.press('Shift+B');
    await page.waitForFunction(() => renderer.context === null && !renderer.drilled);

    // 4) DPR 2 WebGL2 vs Canvas2D pixel parity across ALL 4 dim modes (off, darken, grayscale, both)
    //    for BOTH selection highlight AND in-place descend, in BOTH dark AND light canvas themes!
    const dpr2Ctx = await page.context().browser().newContext({ viewport: { width: 960, height: 640 }, deviceScaleFactor: 2 });
    const dpr2Page = await dpr2Ctx.newPage();
    try {
      await dpr2Page.goto(site);
      await dpr2Page.waitForSelector('#desktopWelcome:not([hidden])');
      const paritySrc = `from __future__ import laylark_0_2
A = layer(1, 0)
B = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="child", tech=T)
def child():
    place(box((0, 0), (2, 2)), layer=A)
    place(box((0.5, 0.5), (1.5, 1.5)), layer=B)
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (6, 3)), layer=A)
    place(box((0.2, 0.2), (1.8, 2.5)), layer=B)
    place(child(), x=3, y=0.5)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
`;
      await dpr2Page.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(paritySrc) });
      await dpr2Page.waitForFunction(() => crumb.textContent.includes('top') && state.textContent.includes('Vectors'));
      await dpr2Page.evaluate(async () => {
        const { Renderer } = await import('/assets/render/renderer.js');
        const origDraw = Renderer.prototype.draw;
        Renderer.prototype.draw = function () {
          window.__r = this;
          origDraw.call(this);
        };
        document.querySelector('#fit').click();
      });
      await dpr2Page.waitForFunction(() => window.__r);
      const fullParity = await dpr2Page.evaluate(async () => {
        const { Canvas2DRenderer } = await import('/assets/render/canvas2d.js');
        const { xbox } = await import('/assets/render/geometry.js');
        const r = window.__r;
        const rootSi = r.scene.roots[0];
        const results = [];
        const runPair = (label, setup, bg, cfg) => {
          document.documentElement.dataset.canvas = bg;
          Object.assign(r.dimSettings, cfg);
          setup();
          r.draw();
          const gl = r.readback().rgba;
          const cv = document.createElement('canvas');
          cv.width = overlay.width;
          cv.height = overlay.height;
          const cpu = new Canvas2DRenderer(cv, document.createElement('canvas'));
          Object.assign(cpu, {
            scene: r.scene,
            res: r.res,
            entryVis: r.entryVis,
            vis: r.vis,
            sel: r.sel,
            lineHl: r.lineHl,
            context: r.context,
            dimSettings: { ...r.dimSettings }
          });
          if (r.context) {
            cpu.paint(r.lastBgFrame, true, r.dimModeFor('inPlace'));
            cpu.paint(r.lastFrame, false);
          } else {
            cpu.paint(r.lastFrame, true);
          }
          const ref = cpu.readback().rgba;
          let maxDiff = 0, over1 = 0, inked = 0;
          for (let i = 0; i < gl.length; i += 4) {
            const d = Math.max(Math.abs(gl[i] - ref[i]), Math.abs(gl[i + 1] - ref[i + 1]), Math.abs(gl[i + 2] - ref[i + 2]));
            if (d > maxDiff) maxDiff = d;
            if (d > 1) over1++;
            if (ref[i] !== ref[0] || ref[i + 1] !== ref[1] || ref[i + 2] !== ref[2]) inked++;
          }
          results.push({ label, bg, cfg, maxDiff, over1, inked });
        };

        const configs = [
          { onSelect: false, onInPlace: false, mode: 'both' },
          { onSelect: true, onInPlace: true, mode: 'darken' },
          { onSelect: true, onInPlace: true, mode: 'grayscale' },
          { onSelect: true, onInPlace: true, mode: 'both' }
        ];
        const elRectBox = (s, ord) => {
          if (s?.elements?.[ord]?.bbox) return s.elements[ord].bbox;
          const want = String(ord);
          for (const l of s?.layers ?? []) {
            const els = l.rectElArr, a = l.rectsArr;
            if (!els || !a) continue;
            for (let i = 0; i < els.length; i++) {
              if (String(els[i]) === want) return [a[4 * i], a[4 * i + 1], a[4 * i + 2], a[4 * i + 3]];
            }
          }
          return s?.bbox;
        };
        for (const bg of ['dark', 'light']) {
          for (const cfg of configs) {
            runPair(
              'select',
              () => {
                r.setContext(null);
                const elBox = elRectBox(r.scene.structs[rootSi], 1);
                const sx = overlay.clientWidth / 2 + ((elBox[0] + elBox[2]) / 2 - r.view.cx) * r.view.s;
                const sy = overlay.clientHeight / 2 - ((elBox[1] + elBox[3]) / 2 - r.view.cy) * r.view.s;
                const hits = r.pick(sx, sy, 'deep');
                r.select(hits[0] ?? null);
              },
              bg,
              cfg
            );
            runPair(
              'inPlace',
              () => {
                r.setContext([{ si: rootSi }, { si: rootSi, ri: 0 }]);
                const childElBox = xbox(r.context.m, elRectBox(r.scene.structs[r.context.si], 1));
                const sx = overlay.clientWidth / 2 + ((childElBox[0] + childElBox[2]) / 2 - r.view.cx) * r.view.s;
                const sy = overlay.clientHeight / 2 - ((childElBox[1] + childElBox[3]) / 2 - r.view.cy) * r.view.s;
                const hits = r.pick(sx, sy, 'deep');
                r.select(hits[0] ?? null);
              },
              bg,
              cfg
            );
          }
        }
        return results;
      });
      assert.equal(fullParity.length, 16);
      for (const entry of fullParity) {
        assert.ok(entry.inked > 0, `Expected inked pixels for ${JSON.stringify(entry)}`);
        assert.ok(
          entry.maxDiff <= 1 && entry.over1 === 0,
          `DPR 2 WebGL2 vs Canvas2D dimming parity mismatch: ${JSON.stringify(entry)}`
        );
      }
      console.log('Track B Measure menu, Ruler tool, Unified Dimming Effects, 2 v8 shots & 16-case DPR 2 parity verified');
    } finally {
      await dpr2Page.close();
      await dpr2Ctx.close();
    }

    // Switch live `@entry` to `gf` and verify `gf` Level-mode picking across all 5 direct subcells with 0 `unavailable`!
    const revBeforeGf = await page.evaluate(() => renderer.scene.revision);
    await page.selectOption('#entrySelect', 'gf');
    await page.waitForFunction(
      (prev) => renderer.scene?.revision !== prev && crumb.textContent.includes('showcase') && !document.querySelector('#check').disabled,
      revBeforeGf,
      { timeout: 30000 }
    );
    await page.click('#fit');
    const gfPts = await sampleShowcasePoints();
    assert.ok(gfPts.directRefs.length >= 5, `Expected 5 direct subcells in gf SHOWCASE, got ${gfPts.directRefs.length}`);
    for (const ref of gfPts.directRefs) {
      await page.mouse.click(ref.pt[0], ref.pt[1]);
      await page.waitForFunction(
        ([expectedName, expectedOrd]) =>
          renderer.sel?.kind === 'inst' &&
          renderer.scene.structs[renderer.sel.si]?.name === expectedName &&
          renderer.sel.path?.at(-1)?.element === expectedOrd &&
          actions.querySelectorAll('button').length >= 1,
        [ref.name, ref.ordinal]
      );
      const lvl = await page.evaluate(() => ({
        hitsText: hits.innerText,
        activeCount: hits.querySelectorAll('button.active[aria-current="true"]').length,
        actionText: actions.innerText
      }));
      assert.doesNotMatch(lvl.hitsText, /unavailable/i);
      assert.equal(lvl.activeCount, 1);
      assert.match(lvl.actionText, /showcase\.lyk/);
    }
    await page.keyboard.press('h');
    await page.waitForFunction(() => document.querySelector('#mode').getAttribute('aria-pressed') === 'false');
    console.log('Live PR #225 stop_depth (0/1/2/null) + sky & gf Level-mode direct subcell picking + 2 v5 shots verified');
  } finally {
    await page?.close();
    service.kill();
  }

  // 2) Worker: Fix #2 (zero un-dimmed flash on A -> B pick & Inspector hit switch under delay) +
  // Fix #3 (unified mutually-preempting selection focus between Canvas Pick and Find-in-Layout)!
  const wpage = await pageAt(site);
  try {
    await wpage.waitForSelector('#desktopWelcome:not([hidden])');
    await wpage.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(source) });
    await wpage.waitForFunction(() => crumb.textContent.includes('contracts') && state.textContent.includes('Vectors'));
    await wpage.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      window.__frames = [];
      Renderer.prototype.draw = function () {
        window.renderer = this;
        window.__frames.push({ sel: !!this.sel, lineHl: !!this.lineHl, el: this.sel?.el ?? null });
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await wpage.waitForFunction(() => window.renderer);

    const worldPt = async (wx, wy) =>
      wpage.evaluate(
        ([x, y]) => {
          const { cx, cy, s } = renderer.view;
          const b = overlay.getBoundingClientRect();
          return [b.x + b.width / 2 + (x - cx) * s, b.y + b.height / 2 - (y - cy) * s];
        },
        [wx, wy]
      );

    // Pick shape A at (500, 500) -> wait for sel!
    const ptA = await worldPt(500, 500);
    const ptB = await worldPt(2500, 500);
    const ptEmpty = await worldPt(3500, 500);
    await wpage.mouse.click(ptA[0], ptA[1]);
    await wpage.waitForFunction(() => renderer.sel && hits.querySelectorAll('button').length >= 2);
    const firstKey = await wpage.evaluate(() => renderer.sel.si + ':' + renderer.sel.el);

    // Fix #2a: Clicking shape B with an 80 ms delayed pick NEVER produces an un-dimmed (!sel && !lineHl) frame!
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      window.__frames = [];
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'pick') {
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 80));
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.mouse.click(ptB[0], ptB[1]);
    await wpage.waitForFunction((prev) => renderer.sel && renderer.sel.si + ':' + renderer.sel.el !== prev, firstKey);
    const flashAB = await wpage.evaluate(() => window.__frames.filter((f) => !f.sel && !f.lineHl).length);
    assert.equal(flashAB, 0, `Expected 0 un-dimmed frames during A -> B pick, got ${flashAB}`);

    // Fix #2b: Switching hits inside Inspector #hits under 60 ms delayed exact NEVER flashes un-dimmed!
    await wpage.click('#tab5');
    await wpage.mouse.click(ptA[0], ptA[1]);
    await wpage.waitForFunction(() => hits.querySelectorAll('button').length >= 2 && renderer.sel);
    const hit0Key = await wpage.evaluate(() => renderer.sel.si + ':' + renderer.sel.el);
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      window.__frames = [];
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'exact') {
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 60));
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.locator('#hits button').nth(1).click();
    await wpage.waitForFunction((prev) => renderer.sel && renderer.sel.si + ':' + renderer.sel.el !== prev, hit0Key);
    const flashHitSwitch = await wpage.evaluate(() => window.__frames.filter((f) => !f.sel && !f.lineHl).length);
    assert.equal(flashHitSwitch, 0, `Expected 0 un-dimmed frames during Inspector hit switch, got ${flashHitSwitch}`);

    // Fix #3c: Shape selected -> Find-in-Layout atomically clears sel & sets lineHl with 0 un-dimmed flash!
    await wpage.evaluate(() => {
      window.__frames = [];
    });
    await wpage.click('#tab2');
    await editorSetCursor(wpage, 'x=2, layer=A');
    await wpage.click('#find');
    await wpage.waitForFunction(() => renderer.lineHl?.structs.size > 0 && renderer.sel === null);
    assert.equal(await wpage.locator('#hits button').count(), 0);
    const flashSelToFind = await wpage.evaluate(() => window.__frames.filter((f) => !f.sel && !f.lineHl).length);
    assert.equal(flashSelToFind, 0, `Expected 0 un-dimmed frames during Pick -> Find, got ${flashSelToFind}`);

    // Fix #3a: Find-in-Layout active -> Click shape A (with 60ms pick delay) atomically clears lineHl & selects A with 0 flash!
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      window.__frames = [];
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'pick') {
          Wasm.prototype.query = orig;
          await new Promise((r) => setTimeout(r, 60));
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.mouse.click(ptA[0], ptA[1]);
    await wpage.waitForFunction(() => renderer.sel !== null && renderer.lineHl === null && findStatus.hidden);
    const flashFindToSel = await wpage.evaluate(() => window.__frames.filter((f) => !f.sel && !f.lineHl).length);
    assert.equal(flashFindToSel, 0, `Expected 0 un-dimmed frames during Find -> Pick, got ${flashFindToSel}`);

    // Fix #3b: Find-in-Layout active -> Click empty canvas space clears lineHl, sel, #findStatus, AND .cm-hl-line!
    await wpage.click('#tab2');
    await editorSetCursor(wpage, 'x=2, layer=A');
    await wpage.click('#find');
    await wpage.waitForFunction(() => renderer.lineHl?.structs.size > 0 && !findStatus.hidden);
    await wpage.mouse.click(ptEmpty[0], ptEmpty[1]);
    await wpage.waitForFunction(
      () =>
        renderer.sel === null &&
        renderer.lineHl === null &&
        findStatus.hidden &&
        document.querySelectorAll('#editor .cm-hl-line').length === 0
    );

    // Review Fix #2: An earlier in-flight pick (220 ms delayed `exact`) MUST NOT cancel a newer Find request,
    // while keeping the existing canvas highlight steady until Find commits (0 un-dimmed flash frames).
    await wpage.mouse.click(ptB[0], ptB[1]);
    await wpage.waitForFunction(() => renderer.sel !== null && actions.querySelectorAll('button').length >= 2);
    await wpage.click('#tab2');
    await editorSetCursor(wpage, 'x=2, layer=A');
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      window.__frames = [];
      window.__exactDeferred = 0;
      window.__searchCalls = 0;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'exact' && !window.__exactDeferred) {
          window.__exactDeferred = 1;
          await new Promise((r) => setTimeout(r, 220));
          return orig.call(this, op, args, current);
        }
        if (op === 'search') {
          window.__searchCalls++;
          Wasm.prototype.query = orig;
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.mouse.click(ptA[0], ptA[1]);
    await wpage.waitForFunction(() => window.__exactDeferred === 1);
    await wpage.click('#find');
    await wpage.waitForFunction(
      () => renderer.lineHl?.structs.size > 0 && renderer.sel === null && !findStatus.hidden && /Highlighted/i.test(findStatus.textContent)
    );
    await wpage.waitForTimeout(260);
    const afterRace = await wpage.evaluate(() => ({
      searchCalls: window.__searchCalls,
      hasLineHl: (renderer.lineHl?.structs.size ?? 0) > 0,
      hasSel: renderer.sel !== null,
      status: findStatus.textContent,
      flashes: window.__frames.filter((f) => !f.sel && !f.lineHl).length
    }));
    assert.ok(afterRace.searchCalls >= 1, 'Expected newer Find search RPC to execute');
    assert.equal(afterRace.hasLineHl, true);
    assert.equal(afterRace.hasSel, false);
    assert.match(afterRace.status, /Highlighted/i);
    assert.equal(afterRace.flashes, 0, `Expected 0 un-dimmed frames when Find preempts delayed pick, got ${afterRace.flashes}`);

    // Review Fix #3: Selecting shape B, right-clicking overlapping shapes at A to open the popup,
    // and dismissing via Escape (or outside click) MUST preserve B's highlight, summary, #hits,
    // and actionable Source & Replay buttons; choosing an item from the popup then commits A cleanly.
    await wpage.mouse.click(ptB[0], ptB[1]);
    await wpage.waitForFunction(() => renderer.sel !== null && actions.querySelectorAll('button').length >= 2);
    const beforePopup = await wpage.evaluate(() => ({
      selKey: renderer.sel.si + ':' + renderer.sel.el,
      summaryText: summary.innerText,
      hitLabels: [...hits.querySelectorAll('button')].map((b) => b.textContent),
      actionLabels: [...actions.querySelectorAll('button')].map((b) => b.textContent)
    }));
    assert.equal(beforePopup.hitLabels.length, 1);

    // Open overlapping-hit popup at A and dismiss with Escape.
    await wpage.mouse.click(ptA[0], ptA[1], { button: 'right' });
    await wpage.waitForSelector('#menu button');
    assert.ok((await wpage.locator('#menu button').count()) >= 2);
    await wpage.keyboard.press('Escape');
    await wpage.waitForSelector('#menu', { state: 'hidden' });

    // Open popup again and dismiss with outside click.
    await wpage.mouse.click(ptA[0], ptA[1], { button: 'right' });
    await wpage.waitForSelector('#menu button');
    await wpage.click('#project');
    await wpage.waitForSelector('#menu', { state: 'hidden' });

    const afterDismiss = await wpage.evaluate(() => ({
      selKey: renderer.sel ? renderer.sel.si + ':' + renderer.sel.el : null,
      summaryText: summary.innerText,
      hitLabels: [...hits.querySelectorAll('button')].map((b) => b.textContent),
      actionLabels: [...actions.querySelectorAll('button')].map((b) => b.textContent)
    }));
    assert.deepEqual(afterDismiss, beforePopup);

    // B's Source button must still activate Source tab & jump to B's line!
    await wpage.click('#tab5');
    await wpage.locator('#actions button').nth(0).click();
    await wpage.waitForFunction(() => !document.querySelector('#p2').hidden);

    // B's Replay button must still execute replay & verify bytes!
    await wpage.click('#tab5');
    await wpage.locator('#actions button').filter({ hasText: 'Replay element' }).click();
    await wpage.waitForFunction(() => /Replay verified/i.test(actions.textContent));

    // Now actually choose an overlapping hit from the popup -> commits A's hits & switches selection!
    await wpage.mouse.click(ptA[0], ptA[1], { button: 'right' });
    await wpage.waitForSelector('#menu button');
    await wpage.locator('#menu button').nth(1).click();
    await wpage.waitForFunction(
      (prev) => renderer.sel && renderer.sel.si + ':' + renderer.sel.el !== prev && hits.querySelectorAll('button').length >= 2,
      beforePopup.selKey
    );

    // Highlight Unification + In-Place Hit-List Cycling + Display-Depth Reconcile in Chrome!
    // 1) In-place repeated clicks at overlapping spot ptA cycle 0 -> 1 -> ... -> 0 with .active / aria-current and 0 un-dimmed flashes!
    await wpage.keyboard.press('Escape');
    await wpage.waitForFunction(() => renderer.sel === null && hits.querySelectorAll('button').length === 0);
    await wpage.mouse.click(ptA[0], ptA[1]);
    await wpage.waitForFunction(() => renderer.sel !== null && hits.querySelectorAll('button.active').length === 1);
    const cycleCount = await wpage.locator('#hits button').count();
    assert.ok(cycleCount >= 2, `Expected >=2 overlapping hits at ptA, got ${cycleCount}`);
    const seenKeys = [];
    const readActive = () =>
      wpage.evaluate(() => {
        const btns = [...hits.querySelectorAll('button')];
        const idx = btns.findIndex((b) => b.classList.contains('active') && b.getAttribute('aria-current') === 'true');
        return { idx, key: renderer.sel ? `${renderer.sel.root}:${renderer.sel.si}:${renderer.sel.el}` : null };
      });
    const first = await readActive();
    assert.equal(first.idx, 0);
    seenKeys.push(first.key);
    await wpage.evaluate(() => {
      window.__frames = [];
    });
    for (let step = 1; step <= cycleCount; step++) {
      const expectedIdx = step % cycleCount;
      await wpage.mouse.click(ptA[0], ptA[1]);
      await wpage.waitForFunction(
        (idx) => {
          const btns = [...hits.querySelectorAll('button')];
          return btns[idx]?.classList.contains('active') && btns[idx]?.getAttribute('aria-current') === 'true';
        },
        expectedIdx
      );
      const cur = await readActive();
      assert.equal(cur.idx, expectedIdx);
      if (step < cycleCount) seenKeys.push(cur.key);
      else assert.equal(cur.key, seenKeys[0], 'Cycling past last hit must wrap back to hit 0');
    }
    assert.equal(new Set(seenKeys).size, cycleCount, 'Each cycled step must select a distinct hit');
    const cycleFlashes = await wpage.evaluate(() => window.__frames.filter((f) => !f.sel && !f.lineHl).length);
    assert.equal(cycleFlashes, 0, `Expected 0 un-dimmed frames during in-place click cycling, got ${cycleFlashes}`);

    // Manual click on #hits item 1 updates active index so next in-place click continues to (1 + 1) % cycleCount.
    await wpage.locator('#hits button').nth(1).click();
    await wpage.waitForFunction(() => hits.querySelectorAll('button')[1]?.classList.contains('active'));
    await wpage.mouse.click(ptA[0], ptA[1]);
    const expectedAfterManual = 2 % cycleCount;
    await wpage.waitForFunction((idx) => hits.querySelectorAll('button')[idx]?.classList.contains('active'), expectedAfterManual);

    // Clicking elsewhere (ptB) resets cycle; clicking back at ptA starts cleanly at index 0.
    await wpage.mouse.click(ptB[0], ptB[1]);
    await wpage.waitForFunction(() => hits.querySelectorAll('button').length === 1 && hits.querySelectorAll('button')[0]?.classList.contains('active'));
    await wpage.mouse.click(ptA[0], ptA[1]);
    await wpage.waitForFunction((n) => hits.querySelectorAll('button').length === n && hits.querySelectorAll('button')[0]?.classList.contains('active'), cycleCount);

    // 2) Unified solid highlight: Find on placement line draws crisp solid outline (no dashed refBox, no wash) + unified f.hlInst!
    await wpage.click('#tab2');
    await editorSetCursor(wpage, 'place(child(), x=5)');
    await wpage.click('#find');
    await wpage.waitForFunction(() => renderer.lineHl?.refs.size > 0 && renderer.lastFrame?.hlInst?.size > 0);
    const solidOverlay = await wpage.evaluate(() => {
      const ctx = overlay.getContext('2d');
      const prevGrid = renderer.gridSettings;
      renderer.gridSettings = { shown: false, axes: { enabled: false }, origin: { enabled: false } };
      const origDash = ctx.setLineDash.bind(ctx);
      const origStroke = ctx.strokeRect.bind(ctx);
      const origFill = ctx.fillRect.bind(ctx);
      let dash = [];
      const strokes = [];
      const fills = [];
      ctx.setLineDash = (d) => {
        dash = [...d];
        return origDash(d);
      };
      ctx.strokeRect = (...a) => {
        strokes.push({ dash: [...dash], lw: ctx.lineWidth, a });
        return origStroke(...a);
      };
      ctx.fillRect = (...a) => {
        fills.push({ alpha: ctx.globalAlpha, a });
        return origFill(...a);
      };
      try {
        renderer.draw();
      } finally {
        renderer.gridSettings = prevGrid;
        ctx.setLineDash = origDash;
        ctx.strokeRect = origStroke;
        ctx.fillRect = origFill;
      }
      return { strokes, fills, hlInstSize: renderer.lastFrame.hlInst?.size ?? 0 };
    });
    assert.ok(solidOverlay.hlInstSize > 0);
    assert.ok(solidOverlay.strokes.length > 0 && solidOverlay.strokes.every((s) => s.dash.length === 0 && s.lw === 2.5));
    assert.equal(solidOverlay.fills.length, 0, 'Find placement highlight must NOT draw a wash fill over the vivid cell');

    // 3) Display-depth reconcile + editor highlight clear + delayed `exact` revalidation + depth-hidden Find status!
    await wpage.keyboard.press('Escape');
    await wpage.click('#fit');
    const ptChild = await worldPt(5500, 500);
    await wpage.mouse.click(ptChild[0], ptChild[1]);
    await wpage.waitForFunction(
      () => renderer.sel && renderer.sel.relDepth === 1 && document.querySelectorAll('#editor .cm-hl-line').length === 1
    );
    await selectDepth(wpage, '1');
    await wpage.waitForFunction(
      () =>
        renderer.maxDepth === 1 &&
        renderer.sel === null &&
        hits.querySelectorAll('button').length === 0 &&
        document.querySelectorAll('#editor .cm-hl-line').length === 0
    );

    // Review P2 #1: Delayed `exact` released AFTER changing Display Depth (All -> 1) must NOT commit hidden child!
    await selectDepth(wpage, 'all');
    await wpage.waitForFunction(() => renderer.maxDepth === null);
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      window.__releaseDepthExact = null;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'exact') {
          Wasm.prototype.query = orig;
          await new Promise((resolve) => {
            window.__releaseDepthExact = resolve;
          });
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.mouse.click(ptChild[0], ptChild[1]);
    await wpage.waitForFunction(() => typeof window.__releaseDepthExact === 'function');
    await selectDepth(wpage, '1');
    await wpage.waitForFunction(() => renderer.maxDepth === 1);
    await wpage.evaluate(() => window.__releaseDepthExact());
    await wpage.waitForTimeout(150);
    const afterStaleExact = await wpage.evaluate(() => ({
      sel: renderer.sel,
      hitsCount: hits.querySelectorAll('button').length,
      hlLines: document.querySelectorAll('#editor .cm-hl-line').length
    }));
    assert.deepEqual(afterStaleExact, { sel: null, hitsCount: 0, hlLines: 0 });

    // Review P2 #3: Non-drilled `contracts · root:0` with maxDepth=1 + Find on depth-hidden child line 10
    // reports the display-depth message (NOT "outside the current drilled cell")!
    await wpage.click('#tab3');
    await wpage.locator('#hier button').filter({ hasText: /contracts root:0/ }).first().click();
    await wpage.waitForFunction(() => renderer.root === renderer.scene.roots[0] && !renderer.drilled && renderer.maxDepth === 1);
    await wpage.click('#tab2');
    await editorSetCursor(wpage, 'place(box((0, 0), (1, 1)), layer=A)');
    await wpage.click('#find');
    await wpage.waitForFunction(() => !findStatus.hidden && /display depth \(1\)|当前显示层次（深度 1）未展开/i.test(findStatus.textContent));
    assert.doesNotMatch(await wpage.innerText('#findStatus'), /drilled cell|下钻单元/i);
    await selectDepth(wpage, 'all');
    await wpage.waitForFunction(() => renderer.maxDepth === null);

    // PR #229 Review regressions in real Chrome (P1 #1, P1 #3 Repro A & B, P2 #5):
    // 1) P1 #1: Held #hits button `source` MUST NOT commit after a superseding canvas pick!
    await wpage.focus('#overlay');
    await wpage.keyboard.press('Shift+B');
    await wpage.waitForFunction(() => renderer.root === null && renderer.submission === null);
    await wpage.keyboard.press('Escape');
    await wpage.click('#fit');
    const ptA2 = await worldPt(500, 500);
    const ptB2 = await worldPt(2500, 500);
    await wpage.mouse.click(ptA2[0], ptA2[1]);
    await wpage.waitForFunction(() => hits.querySelectorAll('button').length >= 2 && renderer.sel !== null);
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const { Renderer } = await import('/assets/render/renderer.js');
      const orig = Wasm.prototype.query;
      const origFocus = Renderer.prototype.setFocus;
      window.__releaseStaleHit = null;
      window.__seenSels = [];
      window.__restoreFocusSpy = () => {
        Renderer.prototype.setFocus = origFocus;
      };
      Renderer.prototype.setFocus = function (arg) {
        if (arg?.sel) window.__seenSels.push(`${arg.sel.root}:${arg.sel.si}:${arg.sel.el}`);
        return origFocus.call(this, arg);
      };
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'source' && !window.__releaseStaleHit) {
          Wasm.prototype.query = orig;
          await new Promise((resolve) => {
            window.__releaseStaleHit = resolve;
          });
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.locator('#hits button').nth(1).click();
    await wpage.waitForFunction(() => typeof window.__releaseStaleHit === 'function');
    await wpage.mouse.click(ptB2[0], ptB2[1]);
    await wpage.evaluate(() => window.__releaseStaleHit());
    await wpage.waitForFunction(() => hits.querySelectorAll('button').length === 1 && renderer.sel !== null);
    await wpage.waitForTimeout(100);
    const staleCheck = await wpage.evaluate(() => {
      window.__restoreFocusSpy();
      return {
        finalKey: `${renderer.sel.root}:${renderer.sel.si}:${renderer.sel.el}`,
        seen: window.__seenSels
      };
    });
    assert.deepEqual(staleCheck.seen, [staleCheck.finalKey], `Stale hit-row inspect must never commit before superseding canvas pick: ${JSON.stringify(staleCheck)}`);

    // 2) P1 #3 (Repro A & B) + P2 #5 (delayed double-click depth-0 guard) on overlapping First/Second + Leaf!
    const overlapSrc = `from __future__ import laylark_0_2
A = layer(1, 0)
B = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="First", tech=T)
def first_cell():
    place(box((0, 0), (4, 4)), layer=A)
@cell(name="Second", tech=T)
def second_cell():
    place(box((0, 0), (4, 4)), layer=B)
@cell(name="Top", tech=T)
def top():
    place(first_cell(), x=0, y=0)
    place(second_cell(), x=0, y=0)
    place(box((8, 0), (12, 4)), layer=A)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
`;
    await wpage.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(overlapSrc) });
    await wpage.waitForFunction(() => crumb.textContent.includes('Top') && state.textContent.includes('Vectors'));
    await wpage.click('#fit');
    const ptOverlap = await worldPt(2000, 2000);
    const ptLeaf = await worldPt(10000, 2000);
    // Switch to Level mode.
    await wpage.focus('#overlay');
    await wpage.keyboard.press('h');
    await wpage.waitForFunction(() => document.querySelector('#mode').getAttribute('aria-pressed') === 'true');
    // Repro A + R2 #1: Select First, wait >350ms, then perform a 100ms double-click AND wheel-zoom while
    // jumpToTrailStep()'s source query is held -> must STILL enter First AND land on First's placement line (not Second)!
    await wpage.mouse.click(ptOverlap[0], ptOverlap[1]);
    await wpage.waitForFunction(() => renderer.sel && renderer.scene.structs[renderer.sel.si]?.name === 'First');
    await wpage.waitForTimeout(440);
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      window.__releaseJumpSrc = null;
      Wasm.prototype.query = async function (op, args, current) {
        // Hold the source lookup for First's placement (ordinal '0') after Click #1 cycles to Second (ordinal '1').
        if (op === 'source' && String(args?.ordinal) === '0' && !window.__releaseJumpSrc) {
          Wasm.prototype.query = orig;
          await new Promise((resolve) => {
            window.__releaseJumpSrc = resolve;
          });
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.mouse.click(ptOverlap[0], ptOverlap[1]);
    await wpage.waitForTimeout(100);
    await wpage.mouse.click(ptOverlap[0], ptOverlap[1]);
    await wpage.waitForFunction(() => renderer.context && renderer.scene.structs[renderer.context.si]?.name === 'First');
    await wpage.waitForFunction(() => typeof window.__releaseJumpSrc === 'function');
    // Immediately wheel-zoom while jumpToTrailStep is held (bumps viewVersion++), then release!
    await wpage.mouse.move(ptOverlap[0], ptOverlap[1]);
    await wpage.mouse.wheel(0, -120);
    await wpage.evaluate(() => window.__releaseJumpSrc());
    await wpage.click('#tab2');
    await wpage.waitForFunction(() => {
      const hl = document.querySelector('#editor .cm-hl-line');
      return hl && hl.textContent.includes('first_cell');
    });
    assert.doesNotMatch(await wpage.locator('#editor .cm-hl-line').first().innerText(), /second_cell/);
    await wpage.focus('#overlay');
    await wpage.keyboard.press('Shift+B');
    await wpage.waitForFunction(() => renderer.context === null && !renderer.drilled);
    await wpage.click('#fit');

    // Repro B: Double-clicking a non-descendable leaf must NOT break its Source or Replay #actions callbacks!
    const ptLeaf2 = await worldPt(10000, 2000);
    const ptOverlap2 = await worldPt(2000, 2000);
    await wpage.mouse.click(ptLeaf2[0], ptLeaf2[1]);
    await wpage.waitForFunction(() => renderer.sel?.kind === 'el' && /Replay element/.test(actions.textContent));
    await wpage.waitForTimeout(400);
    await wpage.mouse.click(ptLeaf2[0], ptLeaf2[1]);
    await wpage.waitForTimeout(100);
    await wpage.mouse.click(ptLeaf2[0], ptLeaf2[1]);
    await wpage.waitForTimeout(150);
    assert.equal(await wpage.evaluate(() => renderer.context === null && renderer.sel?.kind === 'el'), true);
    await wpage.click('#tab5');
    await wpage.locator('#actions button').filter({ hasText: 'Replay element' }).click();
    await wpage.waitForFunction(() => /Replay verified/i.test(actions.textContent));

    // R2 #2: Starting a replacement pick() and canceling it via pan MUST keep retained Replay live on the kept selection!
    await wpage.mouse.click(ptLeaf2[0], ptLeaf2[1]);
    await wpage.waitForFunction(() => renderer.sel?.kind === 'el' && actions.querySelectorAll('button').length >= 2 && !actions.querySelector('.replay-status'));
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      window.__releaseCancelPick = null;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'pick' && !window.__releaseCancelPick) {
          Wasm.prototype.query = orig;
          await new Promise((resolve) => {
            window.__releaseCancelPick = resolve;
          });
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.mouse.click(ptOverlap2[0], ptOverlap2[1]);
    await wpage.waitForFunction(() => typeof window.__releaseCancelPick === 'function');
    // Drag-pan to cancel the replacement pick while Leaf stays selected.
    await wpage.mouse.move(ptLeaf2[0], ptLeaf2[1]);
    await wpage.mouse.down();
    await wpage.mouse.move(ptLeaf2[0] + 40, ptLeaf2[1] + 10, { steps: 4 });
    await wpage.mouse.up();
    await wpage.evaluate(() => window.__releaseCancelPick());
    await wpage.waitForTimeout(120);
    assert.equal(await wpage.evaluate(() => renderer.sel?.kind === 'el'), true);
    await wpage.click('#tab5');
    await wpage.locator('#actions button').filter({ hasText: 'Replay element' }).click();
    await wpage.waitForFunction(() => /Replay verified/i.test(actions.textContent));
    await wpage.click('#fit');

    // P2 #5: Delayed double-click level pick cancels descent if Display Depth switches to 0 while in-flight!
    const ptOverlap3 = await worldPt(2000, 2000);
    await wpage.focus('#overlay');
    await wpage.keyboard.press('Escape');
    await wpage.waitForFunction(() => renderer.sel === null);
    await wpage.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      const orig = Wasm.prototype.query;
      let count = 0;
      window.__releaseDelayedDbl = null;
      Wasm.prototype.query = async function (op, args, current) {
        if (op === 'pick' && args.mode === 'level') {
          count++;
          if (count === 2) {
            Wasm.prototype.query = orig;
            await new Promise((resolve) => {
              window.__releaseDelayedDbl = resolve;
            });
          }
        }
        return orig.call(this, op, args, current);
      };
    });
    await wpage.mouse.click(ptOverlap3[0], ptOverlap3[1]);
    await wpage.waitForTimeout(100);
    await wpage.mouse.click(ptOverlap3[0], ptOverlap3[1]);
    await wpage.waitForFunction(() => typeof window.__releaseDelayedDbl === 'function');
    await selectDepth(wpage, '0');
    await wpage.waitForFunction(() => renderer.maxDepth === 0);
    await wpage.evaluate(() => window.__releaseDelayedDbl());
    await wpage.waitForTimeout(150);
    assert.equal(await wpage.evaluate(() => renderer.context === null && !renderer.drilled), true, 'Depth-0 switch during delayed double-click must cancel descent');
    await selectDepth(wpage, 'all');
    await wpage.waitForFunction(() => renderer.maxDepth === null);
    console.log('PR #229 review regressions (R1 P1 #1/#2/#3 + P2 #4/#5/#6 + R2 #1/#2/#3) verified in Chrome');

    console.log('Polish v3 + unified solid highlight + hit cycling + display-depth reconcile verified');
  } finally {
    await wpage.close();
  }

  // 3) Track A live Chrome E2E: Tech layer names (sky_ota2 + gf_ota2), Classic Stipple preset,
  //    Layer Context Menu, Layer Style Editor (draft + Cancel + Apply + shortcut conflict),
  //    per-layer shortcut toggle, Shift+A / Ctrl+A (and #editor Ctrl+A preservation),
  //    JSON export round-trip, global contextmenu suppression, and 2 v8 screenshots.
  const otaSvc = spawn(
    process.env.LAYLARK_CLI,
    ['serve', '--ui-dir', 'viewer/ui', '--config', 'site/src/cases/eval-config.json'],
    { stdio: ['ignore', 'pipe', 'inherit'] }
  );
  let apage;
  try {
    const url = new URL((await createInterface({ input: otaSvc.stdout })[Symbol.asyncIterator]().next()).value);
    apage = await pageAt(url.href);
    await ready(apage);
    await apage.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const draw = Renderer.prototype.draw;
      Renderer.prototype.draw = function () {
        window.renderer = this;
        draw.call(this);
      };
      document.querySelector('#fit').click();
    });
    await apage.waitForFunction(() => window.renderer?.res?.entries?.length > 0);
    await apage.click('#tab4');

    // (a) Real tech layer names extracted from sky130.lyk (Sky130) shown in #layers
    const skyLayerRows = await apage.evaluate(() =>
      [...document.querySelectorAll('#layers .layer:not([hidden])')].map((row) => ({
        ld: row.dataset.ld,
        name: row.querySelector('label > span')?.textContent?.trim(),
        small: row.querySelector('label > small')?.textContent?.trim()
      }))
    );
    assert.ok(skyLayerRows.length >= 6, `Expected >= 6 sky_ota2 layers, got ${skyLayerRows.length}`);
    const m1Row = skyLayerRows.find((r) => r.ld === '68/20');
    const nwellRow = skyLayerRows.find((r) => r.ld === '64/20');
    const polyRow = skyLayerRows.find((r) => r.ld === '66/20');
    assert.equal(m1Row?.name, 'm1', `Expected 68/20 tech name m1, got ${JSON.stringify(m1Row)}`);
    assert.equal(m1Row?.small, '68/20');
    assert.equal(nwellRow?.name, 'nwell');
    assert.equal(polyRow?.name, 'poly');

    // (b) Built-in Classic Stipple preset alongside Translucent Default
    const presetOpts = await apage.evaluate(() =>
      [...document.querySelectorAll('#styleChoice option')].map((o) => ({ value: o.value, text: o.textContent }))
    );
    assert.ok(presetOpts.some((o) => o.value === '' && /Translucent|半透明/.test(o.text)));
    assert.ok(presetOpts.some((o) => o.value === '__auto:stipple' && /Classic Stipple|传统花纹/.test(o.text)));

    await setLanguage(apage, 'zh');
    await setUiTheme(apage, 'light');
    await apage.selectOption('#styleChoice', '__auto:stipple');
    await apage.waitForFunction(
      () =>
        window.renderer?.res?.patterns?.length >= 4 &&
        window.renderer.res.passes.every((p) => p.opacity === 1)
    );
    await apage.click('#fit');
    await snapV8(apage, '01-sky-ota2-classic-stipple-and-names.png');

    // (c) Right-click layer row -> custom #menu (never browser default) -> Layer Style Editor
    const m1Locator = apage.locator('#layers .layer[data-ld="68/20"]');
    await m1Locator.click({ button: 'right' });
    await apage.waitForSelector('#menu:not([hidden])');
    const menuIds = await apage.evaluate(() =>
      [...document.querySelectorAll('#menu [data-menu-id]')].map((b) => ({
        id: b.dataset.menuId,
        disabled: b.disabled
      }))
    );
    assert.deepEqual(
      menuIds.map((x) => x.id),
      ['layer-edit', 'layer-solo', 'layer-toggle', 'layer-disable', 'layer-enable-all', 'layer-export-styles', 'layer-reset-all']
    );
    assert.equal(menuIds.find((x) => x.id === 'layer-enable-all')?.disabled, true);
    assert.equal(menuIds.find((x) => x.id === 'layer-reset-all')?.disabled, true);

    await apage.locator('#menu [data-menu-id="layer-edit"]').click();
    await apage.waitForSelector('#layerEditorModal[open]');
    assert.equal(await apage.locator('#lePatternGrid .le-pat-btn').count(), 47);

    // Draft edits and cancellation leave the main canvas untouched.
    const origFill = await apage.evaluate(() => {
      const e = window.renderer.res.entries.find(
        (x) => x.layers.length === 1 && window.renderer.scene.layers[x.layers[0]].ld.join('/') === '68/20'
      );
      return window.renderer.res.passes[e.passes.at(-1)].fill;
    });
    await apage.evaluate(()=>{
      window.styleBeforeDraft=renderer.res;
      window.framesDuringDraft=0;
      const old=renderer.frame;
      renderer.frame=function(...args){window.framesDuringDraft++;return old.apply(this,args);};
      window.restoreFrame=()=>{renderer.frame=old;};
    });
    await apage.fill('#leFillHex', '#FF00AA');
    assert.equal(await apage.evaluate(()=>renderer.res===styleBeforeDraft && framesDuringDraft===0),true);
    await apage.click('#leCancel');
    await apage.waitForFunction(
      (expected) => {
        if (document.getElementById('layerEditorModal').open) return false;
        const e = window.renderer.res.entries.find(
          (x) => x.layers.length === 1 && window.renderer.scene.layers[x.layers[0]].ld.join('/') === '68/20'
        );
        return window.renderer.res.passes[e.passes.at(-1)].fill === expected;
      },
      origFill
    );

    assert.equal(await apage.evaluate(()=>{restoreFrame();return renderer.res===styleBeforeDraft && framesDuringDraft===0;}),true);
    // Re-open editor on m1, edit name/fill/pattern/opacity/cross, test built-in shortcut conflict, bind M, snap v8, Apply!
    await m1Locator.click({ button: 'right' });
    await apage.locator('#menu [data-menu-id="layer-edit"]').click();
    await apage.waitForSelector('#layerEditorModal[open]');
    await apage.fill('#leName', 'Metal1_Custom');
    await apage.fill('#leFillHex', '#FF4D6D');
    await apage.locator('#lePatternGrid .le-pat-btn[data-pattern="cross_hatched"]').click();
    await apage.evaluate(() => {
      const s = document.getElementById('leOpacity');
      s.value = '85';
      s.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await apage.check('#leCross');
    // Built-in shortcut conflict ('f') shows warning and does NOT bind
    await apage.focus('#leShortcut');
    await apage.keyboard.press('f');
    await apage.waitForFunction(() => !document.getElementById('leShortcutWarn').hidden);
    assert.equal(await apage.inputValue('#leShortcut'), '');
    await apage.keyboard.press('m');
    assert.equal(await apage.inputValue('#leShortcut'), '');
    assert.equal(await apage.isVisible('#leShortcutWarn'), true);
    // Valid key ('j') binds cleanly as 'J'
    await apage.keyboard.press('j');
    assert.equal(await apage.inputValue('#leShortcut'), 'J');
    assert.equal(await apage.evaluate(() => document.getElementById('leShortcutWarn').hidden), true);

    await snapV8(apage, '02-layer-style-editor-modal.png');

    await apage.click('#leApply');
    await apage.waitForFunction(() => !document.getElementById('layerEditorModal').open);
    await apage.waitForFunction(() => {
      const row = document.querySelector('#layers .layer[data-ld="68/20"]');
      return (
        row?.querySelector('label > span')?.textContent?.trim() === 'Metal1_Custom' &&
        row?.querySelector('.layer-key')?.textContent?.trim() === 'J'
      );
    });

    // (d) Per-layer shortcut 'J' toggles m1 visibility live!
    const totalLayers = await apage.locator('#layers .layer:not([hidden])').count();
    await apage.focus('#overlay');
    await apage.keyboard.press('j');
    await apage.waitForFunction(
      (n) =>
        !document.querySelector('#layers .layer[data-ld="68/20"] input').checked &&
        document.getElementById('visible').textContent === `${n - 1} / ${n}`,
      totalLayers
    );
    await apage.keyboard.press('j');
    await apage.waitForFunction(
      (n) =>
        document.querySelector('#layers .layer[data-ld="68/20"] input').checked &&
        document.getElementById('visible').textContent === `${n} / ${n}`,
      totalLayers
    );

    // PR #232 review Fix #5: F5 is rejected as built-in conflict, while Shift+G binds & toggles layer WITHOUT toggling Grid!
    await m1Locator.click({ button: 'right' });
    await apage.locator('#menu [data-menu-id="layer-edit"]').click();
    await apage.waitForSelector('#layerEditorModal[open]');
    await apage.focus('#leShortcut');
    await apage.keyboard.press('F5');
    await apage.waitForFunction(() => !document.getElementById('leShortcutWarn').hidden);
    assert.equal(await apage.inputValue('#leShortcut'), 'J');
    await apage.keyboard.press('Shift+G');
    assert.equal(await apage.inputValue('#leShortcut'), 'Shift+G');
    await apage.click('#leApply');
    await apage.waitForFunction(() => !document.getElementById('layerEditorModal').open);
    const gridBeforeShiftG = await apage.getAttribute('#gridToggle', 'aria-pressed');
    await apage.focus('#overlay');
    await apage.keyboard.press('Shift+G');
    await apage.waitForFunction(
      (n) =>
        !document.querySelector('#layers .layer[data-ld="68/20"] input').checked &&
        document.getElementById('visible').textContent === `${n - 1} / ${n}`,
      totalLayers
    );
    assert.equal(await apage.getAttribute('#gridToggle', 'aria-pressed'), gridBeforeShiftG, 'Shift+G must toggle bound layer without toggling Grid');
    await apage.keyboard.press('Shift+G');
    await apage.waitForFunction(
      (n) =>
        document.querySelector('#layers .layer[data-ld="68/20"] input').checked &&
        document.getElementById('visible').textContent === `${n} / ${n}`,
      totalLayers
    );

    // (e) Global Ctrl+A (Hide All) & Shift+A (Show All), while Ctrl+A in #editor preserves native Select All!
    await apage.focus('#overlay');
    await apage.keyboard.press('Control+a');
    await apage.waitForFunction((n) => document.getElementById('visible').textContent === `0 / ${n}`, totalLayers);
    await apage.keyboard.press('Shift+A');
    await apage.waitForFunction((n) => document.getElementById('visible').textContent === `${n} / ${n}`, totalLayers);

    // Focus read-only CodeMirror source editor -> Ctrl+A selects source code and MUST NOT hide layers!
    await apage.click('#tab2');
    await apage.locator('#editor .cm-content').click();
    await apage.keyboard.press('Control+a');
    await apage.waitForTimeout(100);
    assert.equal(await apage.innerText('#visible'), `${totalLayers} / ${totalLayers}`);
    assert.ok((await editorSelection(apage)).length > 100, 'Ctrl+A inside #editor must select source text');

    // (f) Global browser default contextmenu suppression vs text inputs / #editor allowlist
    const ctxChecks = await apage.evaluate(() => {
      const fire = (el) => {
        const ev = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 20, clientY: 20 });
        el.dispatchEvent(ev);
        return ev.defaultPrevented;
      };
      return {
        header: fire(document.querySelector('header')),
        footer: fire(document.querySelector('footer')),
        bar: fire(document.getElementById('bar')),
        dock0: fire(document.getElementById('dock0')),
        cmContent: fire(document.querySelector('#editor .cm-content')),
        searchFilter: fire(document.getElementById('filter'))
      };
    });
    assert.equal(ctxChecks.header, true, 'header contextmenu must be suppressed');
    assert.equal(ctxChecks.footer, true, 'footer contextmenu must be suppressed');
    assert.equal(ctxChecks.bar, true, '#bar contextmenu must be suppressed');
    assert.equal(ctxChecks.dock0, true, '#dock0 contextmenu must be suppressed');
    assert.equal(ctxChecks.cmContent, false, '#editor .cm-content must keep native contextmenu');
    assert.equal(ctxChecks.searchFilter, false, 'search input must keep native contextmenu');

    // (f2) Layer Disable / Enable All, top Export Styles button, and Display Filter Fixed Size toggle
    await apage.click('#tab4');
    assert.equal(await apage.isDisabled('#exportStyles'), false, '#exportStyles button must be enabled when a design is open');
    await m1Locator.click({ button: 'right' });
    await apage.locator('#menu [data-menu-id="layer-disable"]').click();
    await apage.waitForFunction((n) => {
      const row = document.querySelector('#layers .layer[data-ld="68/20"]');
      return row?.classList.contains('is-disabled') && row.querySelector('input')?.disabled &&
        row.querySelector('.solo')?.disabled && document.getElementById('visible').textContent === `${n - 1} / ${n}`;
    }, totalLayers);
    await apage.focus('#overlay');
    await apage.keyboard.press('Shift+A');
    await apage.keyboard.press('Shift+G');
    await apage.waitForTimeout(80);
    assert.equal(await apage.innerText('#visible'), `${totalLayers - 1} / ${totalLayers}`, 'Shift+A and bound shortcut must skip disabled layer');
    await m1Locator.click({ button: 'right' });
    await apage.locator('#menu [data-menu-id="layer-enable-all"]').click();
    await apage.waitForFunction((n) => {
      const row = document.querySelector('#layers .layer[data-ld="68/20"]');
      return row && !row.classList.contains('is-disabled') && !row.querySelector('input')?.disabled &&
        document.getElementById('visible').textContent === `${n} / ${n}`;
    }, totalLayers);
    await apage.click('#displayFilterTextFixed');
    assert.equal(await apage.getAttribute('#displayFilterTextFixed', 'aria-pressed'), 'true');
    assert.equal(await apage.evaluate(() => window.renderer.fixedTextSize), true);
    await apage.click('#displayFilterTextFixed');
    assert.equal(await apage.getAttribute('#displayFilterTextFixed', 'aria-pressed'), 'false');

    // (g) Reset All Custom Layer Overrides via layer context menu restores tech name 'm1' and removes <kbd>
    await m1Locator.click({ button: 'right' });
    await apage.locator('#menu [data-menu-id="layer-reset-all"]').click();
    await apage.waitForFunction(() => {
      const row = document.querySelector('#layers .layer[data-ld="68/20"]');
      return row?.querySelector('label > span')?.textContent?.trim() === 'm1' && !row?.querySelector('.layer-key');
    });

    // (h) Live switch @entry to gf_ota2 -> real GF180 tech layer names appear in #layers
    const revBeforeGfOta = await apage.evaluate(() => window.renderer.scene.revision);
    await apage.selectOption('#entrySelect', 'gf_ota2');
    await apage.waitForFunction(
      (prev) => window.renderer?.scene?.revision !== prev && !document.querySelector('#check').disabled,
      revBeforeGfOta,
      { timeout: 30000 }
    );
    const gfOtaNames = await apage.evaluate(() =>
      [...document.querySelectorAll('#layers .layer:not([hidden]) label > span')].map((s) => s.textContent.trim())
    );
    assert.ok(gfOtaNames.includes('nwell') && gfOtaNames.includes('m1') && gfOtaNames.includes('poly'), `Unexpected gf_ota2 names: ${gfOtaNames}`);
    assert.equal(await apage.locator('style:not(#startup-style)').count(), 0, 'Zero runtime <style> tag injection (strict CSP)');
    console.log('Track A live Chrome E2E (tech names, Classic Stipple, Layer Style Editor, shortcuts, Shift+A/Ctrl+A, contextmenu suppression, 2 v8 shots) verified');
  } finally {
    await apage?.close();
    otaSvc.kill();
  }
}
