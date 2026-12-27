import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
import { sample } from '../ui/shells/wasm.js';

async function retainedDesign(page) {
  const open = (name, source) => page.setInputFiles('#files', {
    name, mimeType: 'text/plain', buffer: Buffer.from(source)
  });
  await open('entries.lyk', sample + `
@entry(tech=Tech, dbu=nm, grid=nm)
def broken():
    place(box((0, 0), (0, 0)), layer=METAL)
`);
  await page.waitForFunction(() => document.querySelector('#entrySelect').options.length === 2 &&
    !window.laylarkViewer.state().busy);
  await page.evaluate(() => {
    const api = window.laylarkViewer;
    window.busyEvents = [];
    api.on('changed', () => window.busyEvents.push(api.state().busy));
  });
  await page.selectOption('#entrySelect', 'broken');
  await page.waitForFunction(() => document.querySelector('#entrySelect').value === 'main' &&
    !window.laylarkViewer.state().busy);
  const events = await page.evaluate(() => window.busyEvents);
  assert.ok(events.includes(true));
  assert.equal(events.at(-1), false);
  const results = await page.evaluate(async () => {
    const { run } = window.laylarkViewer;
    const edit = await run('set-layer', { layer: '2/0', visible: false });
    const pick = await run('pick', { x: 100, y: 100, select: false });
    const png = await run('export-png');
    return [edit.ok, pick.ok && !!pick.result, png.ok && png.result.bytes > 0];
  });
  assert.deepEqual(results, [true, true, true]);

  const layers = () => page.evaluate(() => window.laylarkViewer.state().layers);
  const before = await layers();
  assert.equal(before.totalCount, 2);
  await open('invalid.lyk', 'invalid !!!');
  await page.waitForFunction(() => document.querySelector('#state').textContent === 'Recording unavailable');
  assert.deepEqual(await layers(), before);
  await page.locator('#layers input').last().click();
  assert.equal((await layers()).visibleCount, 2);
  assert.equal(await page.textContent('#visible'), '2 / 2');
  await page.evaluate(() => window.laylarkViewer.run('toggle-minimal'));
  await page.click('#minimal-layers');
  assert.equal(await page.locator('#quick-layers input:checked').count(), 2);
}

export async function agentAndMinimal(pageAt, site, ready) {
  const retained = await pageAt(site);
  try {
    await retained.waitForSelector('#desktopWelcome:not([hidden])');
    await retained.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(sample) });
    await ready(retained);
    await retainedDesign(retained);
  } finally {
    await retained.close();
  }
  for (const backend of ['webgl2', 'canvas2d']) {
    const page = await pageAt(site + '/?minimal=1&renderer=' + backend, 'en-US', 1.25);
    const state = () => page.evaluate(() => window.laylarkViewer.state());
    const run = async (id, args) => {
      const reply = await page.evaluate(([id, args]) => window.laylarkViewer.run(id, args), [id, args]);
      assert.ok(reply.ok, id + ' ' + reply.message);
      return reply.result;
    };
    try {
      await page.waitForSelector('#desktopWelcome:not([hidden])');
      await page.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(sample) });
      await ready(page);
      const initial = await state();
      assert.equal(initial.render.backend, backend);
      assert.equal(initial.minimal, true);
      assert.equal(initial.view.width, 1440);
      assert.equal(initial.view.height, 900);
      assert.equal(initial.view.dpr, 1.25);
      assert.ok(initial.hierarchy.rootName);
      assert.equal(await page.innerText('#minimal-path'), initial.hierarchy.rootName);
      // Req A: unified single #tools rail (no #minimal-toolbar), 29x29 buttons, #marks & #p6 hidden in compact mode, popover mutual exclusion.
      const compactLayout = await page.evaluate(() => {
        const overlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
        const tools = document.getElementById('tools');
        const path = document.getElementById('minimal-path');
        const visibleBtns = [...tools.querySelectorAll(':scope > button, #depthToggle, #precisionToggle')].filter(
          (b) => getComputedStyle(b).display !== 'none' && (!b.closest('#precisionRail') || getComputedStyle(b.closest('#precisionRail')).display !== 'none')
        );
        return {
          noOldToolbar: !document.getElementById('minimal-toolbar'),
          noDepthSelect: !document.getElementById('depthSelect'),
          toolsOpacity: getComputedStyle(tools).opacity,
          layerPickHidden: getComputedStyle(document.getElementById('layerPickToggle')).display === 'none',
          marksHidden: getComputedStyle(document.getElementById('marks')).display === 'none',
          p6Hidden: getComputedStyle(document.getElementById('p6')).display === 'none',
          hasDepthBtn: visibleBtns.some((b) => b.id === 'depthToggle'),
          hasQuickLayersBtn: visibleBtns.some((b) => b.id === 'minimal-layers'),
          hasMinimalFullBtn: visibleBtns.some((b) => b.id === 'minimal-full'),
          hasMarksBtn: visibleBtns.some((b) => b.id === 'marks'),
          btnSizes: visibleBtns.map((b) => [b.id, Math.round(b.getBoundingClientRect().width), Math.round(b.getBoundingClientRect().height)]),
          pathToolsOverlap: overlap(path.getBoundingClientRect(), tools.getBoundingClientRect())
        };
      });
      assert.equal(compactLayout.noOldToolbar, true);
      assert.equal(compactLayout.noDepthSelect, true);
      assert.equal(compactLayout.toolsOpacity, '1');
      assert.equal(compactLayout.layerPickHidden, true);
      assert.equal(compactLayout.marksHidden, true);
      assert.equal(compactLayout.p6Hidden, true);
      assert.equal(compactLayout.hasDepthBtn, true);
      assert.equal(compactLayout.hasQuickLayersBtn, true);
      assert.equal(compactLayout.hasMinimalFullBtn, true);
      assert.equal(compactLayout.hasMarksBtn, false);
      assert.equal(compactLayout.pathToolsOverlap, false);
      assert.equal(await page.isVisible('#marks'), false);
      assert.equal(await page.isVisible('#p6'), false);
      for (const [id, w, h] of compactLayout.btnSizes) {
        assert.deepEqual([w, h], [29, 29], `compact #tools button ${id} must be 29x29`);
      }
      // Floating #depthToggle / #depthMenu in minimal mode: presets, custom #depthModal, and mutual exclusion.
      await page.click('#depthToggle');
      assert.equal(await page.isVisible('#depthMenu'), true);
      await page.click('#depthMenu [data-depth="1"]');
      assert.equal((await state()).hierarchy.maxDepth, 1);
      assert.deepEqual(
        await page.evaluate(() => {
          const b = document.getElementById('depthToggle');
          return [b.textContent, b.classList.contains('on'), b.scrollWidth <= b.clientWidth + 1];
        }),
        ['L1', true, true]
      );
      await page.click('#depthToggle');
      await page.click('#depthMenu [data-depth="custom"]');
      await page.waitForSelector('#depthModal[open]');
      await page.fill('#depthCustomInput', '5');
      await page.click('#depthApply');
      assert.equal((await state()).hierarchy.maxDepth, 5);
      assert.deepEqual(
        await page.evaluate(() => {
          const b = document.getElementById('depthToggle');
          return [b.textContent, b.classList.contains('on'), b.scrollWidth <= b.clientWidth + 1];
        }),
        ['L5', true, true]
      );
      await page.click('#depthToggle');
      await page.click('#depthMenu [data-depth="all"]');
      assert.equal((await state()).hierarchy.maxDepth, null);
      await page.click('#minimal-layers');
      assert.deepEqual(await page.locator('#quick-layers canvas').first().evaluate(c => [c.offsetWidth, c.offsetHeight]), [38, 19]);
      await page.click('#depthToggle');
      assert.equal(await page.isVisible('#quick-layers'), false);
      assert.equal(await page.isVisible('#depthMenu'), true);
      // Clicking #precisionToggle closes #depthMenu and shows 3 active Web engine buttons (Auto / Vector / Bitmap, no cached).
      await page.click('#precisionToggle');
      assert.equal(await page.isVisible('#depthMenu'), false);
      assert.equal(await page.isVisible('#precisionMenu'), true);
      const webPrecMenu = await page.evaluate(() => {
        const row = document.querySelector('#precisionMenu .render-options');
        return {
          cols: row?.dataset.cols,
          buttons: [...(row?.querySelectorAll('button') ?? [])].map((b) => [b.dataset.engine, b.textContent, b.disabled])
        };
      });
      assert.deepEqual(webPrecMenu, {
        cols: '3',
        buttons: [
          ['auto', 'Auto', false],
          ['vectors', 'Vector', false],
          ['direct', 'Bitmap', false]
        ]
      });
      await page.keyboard.press('Escape');
      assert.equal(await page.isVisible('#precisionMenu'), false);
      await page.click('#minimal-layers');
      await page.locator('#quick-layers input').first().click();
      assert.equal(await page.locator('#layers input').first().isChecked(), false);
      await run('all-layers-on');
      assert.equal(await page.locator('#quick-layers input').first().isChecked(), true);
      await run('toggle-ruler');
      // VIEW-R7: activating ruler via API/shortcut/button closes open popovers so .ruler-bar is unobstructed.
      assert.equal(await page.isVisible('#quick-layers'), false);
      // Reopening Quick Layers while ruler is active still lets Escape close Quick Layers first without exiting ruler.
      await page.click('#minimal-layers');
      await page.keyboard.press('Escape');
      assert.ok((await state()).settings.ruler);
      await run('toggle-ruler');
      assert.equal(await page.isVisible('#quick-layers'), false);
      // VIEW-R4: short viewport (600x388 & 600x260):
      // #quick-layers, #depthMenu, and #precisionMenu stay in bounds with zero overlap against #tools or #minimal-path.
      for (const h of [388, 260]) {
        await page.setViewportSize({ width: 600, height: h });
        for (const [btnSel, popSel] of [['#minimal-layers', '#quick-layers'], ['#depthToggle', '#depthMenu'], ['#precisionToggle', '#precisionMenu']]) {
          await page.click(btnSel);
          const layout = await page.evaluate((sel) => {
            const overlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
            const inBounds = (r) => r.left >= 0 && r.top >= 0 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
            const pop = document.querySelector(sel).getBoundingClientRect();
            const tools = document.getElementById('tools').getBoundingClientRect();
            const path = document.getElementById('minimal-path').getBoundingClientRect();
            return {
              inBounds: inBounds(pop) && pop.width > 40 && pop.height > 20,
              overlapTools: overlap(pop, tools),
              overlapPath: overlap(pop, path)
            };
          }, popSel);
          assert.deepEqual(layout, { inBounds: true, overlapTools: false, overlapPath: false }, `VIEW-R4 ${popSel} at 600x${h}`);
        }
        await page.keyboard.press('Escape');
      }
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.click('#minimal-layers');
      await page.evaluate(() => document.dispatchEvent(new CustomEvent('panel-popover-open', { detail: { source: 'other' } })));
      assert.equal(await page.isVisible('#quick-layers'), false);
      await page.click('#minimal-layers');
      await page.click('#minimal-path');
      assert.equal(await page.isVisible('#quick-layers'), false);

      // No timers between calls. The second view skips a hidden layer and must fetch it before capture.
      const pixels = await page.evaluate(async () => {
        const { run } = window.laylarkViewer;
        async function capture(factor, visible) {
          const replies = await Promise.all([
            run('set-view', { factor }), run('set-layer', { layer: '1/0', visible }), run('export-png')
          ]);
          for (const r of replies) if (!r.ok) throw Error(JSON.stringify(r));
          const png = replies[2].result;
          const raw = Uint8Array.from(atob(png.base64), c => c.charCodeAt(0));
          if (png.bytes !== raw.length || png.mime !== 'image/png') throw Error('Invalid PNG');
          const image = await createImageBitmap(new Blob([raw], { type: png.mime }));
          if (image.width !== 1800 || image.height !== 1125) throw Error('Incorrect backing dimensions');
          const ctx = new OffscreenCanvas(image.width, image.height).getContext('2d');
          ctx.drawImage(image, 0, 0);
          return new Uint32Array(ctx.getImageData(0, 0, image.width, image.height).data.buffer);
        }
        const before = await capture(0.9, false), after = await capture(1, true);
        return [before.filter(p => p !== before[0]).length, after.filter(p => p !== after[0]).length,
          before.filter((p, i) => p !== after[i]).length];
      });
      assert.ok(pixels.every(count => count > 10000), String(pixels));
      assert.ok(pixels[1] > pixels[0], String(pixels));

      for (const [target, hidden] of [[{ entryIndex: 1 }, [2, 0]], [{ layer: [1, 0] }, [1, 0]], [{ layer: '1/0' }, [1, 0]]]) {
        await run('set-layer', { ...target, visible: false });
        assert.deepEqual((await state()).layers.entries.filter(e => !e.visible).flatMap(e => e.layers), [hidden]);
        await run('all-layers-on');
      }
      const fixture = readFileSync('viewer/tests/fixtures/contracts.lyk', 'utf8').replaceAll('\r\n', '\n');
      const source = fixture.replace(/    place\(child\(\)\)\s*$/, '');
      await page.setInputFiles('#files', { name: 'cells.lyk', mimeType: 'text/plain', buffer: Buffer.from(source) });
      await page.waitForFunction(() => window.laylarkViewer.state().design.entryFile === 'cells.lyk');
      await ready(page);
      await run('set-setting', { name: 'grid', value: false });
      await run('set-render-mode', { mode: 'coverage' });
      assert.equal((await state()).render.actual, 'coverage');
      await run('set-depth', { depth: 1 });
      const limited = await state();
      // Unified Web RGBA (WebGL2) natively renders maxDepth in bitmap mode; Canvas2D falls back to vectors.
      assert.equal(limited.render.actual, backend === 'webgl2' ? 'coverage' : 'vectors');
      assert.equal(limited.render.mode, 'coverage');
      const painted = await page.evaluate(async () => {
        const api = window.laylarkViewer;
        const { cx, cy, s, dpr } = api.state().view;
        const png = await api.run('export-png');
        if (!png.ok) throw Error(png.message);
        const bytes = Uint8Array.from(atob(png.result.base64), c => c.charCodeAt(0));
        const image = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
        const ctx = new OffscreenCanvas(image.width, image.height).getContext('2d');
        ctx.drawImage(image, 0, 0);
        const pixel = x => String(ctx.getImageData(image.width / 2 + (x - cx) * s * dpr,
          image.height / 2 - (500 - cy) * s * dpr, 1, 1).data);
        return [500, 2500].map(x => pixel(x) !== pixel(1500));
      });
      assert.deepEqual(painted, [true, true]);
      await run('set-depth', { depth: 0 });
      assert.ok((await run('export-png')).bytes);
      await run('set-depth', { depth: null });
      assert.equal((await state()).render.actual, 'coverage');
      await run('set-render-mode', { mode: 'vectors' });
      const root = (await state()).hierarchy.rootName;
      const child = (await run('list-cells')).find(c => c.name !== root);
      assert.ok(child);
      await run('select', { cell: child.name });
      assert.equal((await state()).selected.cell, child.name);
      const probe = await run('pick', { x: 100, y: 100, select: false });
      assert.ok(probe);
      assert.equal((await state()).selected.cell, child.name);
      await run('descend', { inPlace: false });
      await run('ascend', { depth: 0 });
      await run('go-cell', { name: child.name, inPlace: true });
      assert.equal((await state()).hierarchy.inPlace, true);
      assert.ok((await page.innerText('#minimal-path')).includes(child.name));
      await page.locator('#minimal-path button').last().click();
      assert.deepEqual((await state()).hierarchy.path, []);
      await run('fit');
      await page.keyboard.press('m');
      await page.click('#tab3');
      await page.keyboard.press('Control+Shift+b');
      const docks = () => page.evaluate(() => ['left', 'right', 'p3', 'p4'].map(id => {
        const n = document.getElementById(id);
        return [n.hidden, n.offsetWidth];
      }));
      const prior = await docks();
      await page.keyboard.press('m');
      assert.equal((await state()).minimal, true);
      await run('fit');
      const hit = await run('pick', { x: 100, y: 100 });
      assert.ok(hit);
      assert.ok((await state()).selected);
      await run('focus', { box: [0, 0, 1000, 1000] });
      assert.deepEqual((await state()).selected, hit);
      await page.keyboard.press('m');
      assert.deepEqual(await docks(), prior);
      await run('fit');
      await run('set-style', { name: 'stipple' });
      assert.equal((await run('list-styles')).find(s => s.selected).name, 'stipple');
      await run('set-render-mode', { mode: 'coverage' });
      const previous = await page.textContent('#state');
      await run('set-view', { factor: 1 });
      assert.equal(await page.textContent('#state'), previous, 'Overscan reuse should avoid another display');
      assert.ok((await run('export-png', { crop: [0, 0, 1000, 1000] })).bytes);
      assert.ok((await run('find', { text: 'place(box', limit: 1 })).matches.length);
      assert.ok(await run('run-assertions', { level: 'full' }));
      await run('set-render-mode', { mode: 'vectors' });
      const reversed = fixture.replace('    place(contracts())\n    place(child())', '    place(child())\n    place(contracts())');
      await page.setInputFiles('#files', { name: 'shared.lyk', mimeType: 'text/plain', buffer: Buffer.from(reversed) });
      await page.waitForFunction(() => window.laylarkViewer.state().design.entryFile === 'shared.lyk');
      await ready(page);
      assert.deepEqual((await state()).hierarchy.roots.map(r => r.name), ['child', 'contracts']);
      await run('go-cell', { name: 'contracts' });
      await run('focus', { cell: 'child' });
      assert.equal((await state()).view.cx, 5500);
      const selected = await run('select', { cell: 'child' });
      assert.deepEqual(selected.box, [5000, 0, 6000, 1000]);
      assert.equal(selected.root, 1);
      await run('go-cell', { name: 'child', inPlace: true });
      assert.equal((await state()).hierarchy.inPlace, true);

      await page.keyboard.press('Control+Shift+b');
      assert.ok(await page.evaluate(() => !document.body.matches('.noL, .noR')));
      await run('toggle-minimal');
      await page.setViewportSize({ width: 900, height: 700 });
      await run('toggle-minimal');
      assert.ok(await page.evaluate(() => document.body.classList.contains('noR')));
      console.log(backend + ' fractional DPR, FIFO export, minimal navigation and dock restoration passed', pixels);
    } finally {
      await page.close();
    }
  }
  // Simulate an internal shell adapter at the boot boundary. No test globals in the shipped bundle.
  const page = await pageAt(site + '/host');
  try {
    await page.route('**/assets/boot.js', route => route.fulfill({
      contentType: 'text/javascript',
      body: `
        import { start } from './workbench.js';
        import { Wasm, sample } from './shells/wasm.js';
        const session = new Wasm();
        const bridge = await start(session, false, null, { shell: 'test', minimalLocked: true, skipSample: true });
        window.testShell = { bridge, session, sample };
      `
    }));
    await page.goto(site);
    await page.waitForFunction(() => !!window.testShell);
    await page.keyboard.press('m');
    const checks = await page.evaluate(async () => {
      const { bridge, session, sample } = window.testShell;
      const api = window.laylarkViewer;
      const load = text => bridge.loadWorkspace({ files: { 'main.lyk': text } });
      const result = await load(sample);
      const query = session.query.bind(session);
      session.query = async (...args) => {
        if (args[0] === 'pick') document.querySelector('#fit').click();
        return query(...args);
      };
      const interrupted = await api.run('pick', { x: 100, y: 100 });
      session.query = query;
      const miss = await api.run('pick', { x: 1500, y: 500 });
      const locked = await api.run('toggle-minimal');
      const limited = api.state().minimal && document.querySelector('#minimal-full').hidden;
      const display = session.display.bind(session);
      session.display = async () => null;
      const cancelled = await api.run('zoom-in');
      const stale = await api.run('export-png');
      session.display = display;
      const recovered = await api.run('fit');
      const invalid = await load('invalid !!!');
      const failed = await api.run('export-png');
      return { result, interrupted, miss, locked, limited, cancelled, stale, recovered, invalid, failed };
    });
    assert.ok(checks.result.ok, checks.result.error);
    assert.ok(!checks.interrupted.ok && ['busy', 'failed'].includes(checks.interrupted.reason));
    assert.deepEqual(checks.miss, { ok: true, result: null });
    assert.equal(checks.locked.reason, 'refused');
    assert.ok(checks.limited);
    assert.equal(checks.cancelled.reason, 'failed');
    assert.equal(checks.stale.reason, 'failed');
    assert.ok(checks.recovered.ok);
    assert.ok(!checks.invalid.ok && checks.invalid.error && checks.invalid.diagnostics.length);
    assert.equal(checks.failed.ok, false);

    // Req A (Panel / Sidebar 360x500): unified #tools + #minimal-path + #panel-sync + mutual exclusion without overlap/overflow.
    await page.setViewportSize({ width: 360, height: 500 });
    await page.evaluate(async () => {
      const { bridge, sample } = window.testShell;
      await bridge.loadWorkspace({ files: { 'main.lyk': sample } });
      if (!document.getElementById('panel-sync')) {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.id = 'panel-sync';
        const pop = document.createElement('section');
        pop.id = 'panel-status';
        pop.hidden = true;
        pop.textContent = 'Connected';
        btn.onclick = () => {
          const opening = pop.hidden;
          if (opening) document.dispatchEvent(new CustomEvent('panel-popover-open', { detail: { source: btn } }));
          pop.hidden = !opening;
        };
        document.addEventListener('panel-popover-open', (e) => {
          if (e.detail?.source !== btn) pop.hidden = true;
        });
        bridge.mountPanelControls((tb) => {
          tb.append(btn);
          tb.after(pop);
        });
      }
    });
    await page.click('#minimal-layers');
    const sidebarQuick = await page.evaluate(() => {
      const overlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
      const inBounds = (r) => r.left >= 0 && r.top >= 0 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
      const tools = document.getElementById('tools').getBoundingClientRect();
      const path = document.getElementById('minimal-path').getBoundingClientRect();
      const pop = document.getElementById('quick-layers').getBoundingClientRect();
      const syncBtn = document.getElementById('panel-sync').getBoundingClientRect();
      return {
        toolsInBounds: inBounds(tools),
        pathInBounds: inBounds(path),
        popInBounds: inBounds(pop),
        syncSize: [Math.round(syncBtn.width), Math.round(syncBtn.height)],
        overlapPopTools: overlap(pop, tools),
        overlapPopPath: overlap(pop, path)
      };
    });
    assert.deepEqual(sidebarQuick, {
      toolsInBounds: true,
      pathInBounds: true,
      popInBounds: true,
      syncSize: [29, 29],
      overlapPopTools: false,
      overlapPopPath: false
    });
    await page.click('#depthToggle');
    const sidebarDepth = await page.evaluate(() => {
      const overlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
      const inBounds = (r) => r.left >= 0 && r.top >= 0 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
      const dm = document.getElementById('depthMenu').getBoundingClientRect();
      return {
        quickHidden: document.getElementById('quick-layers').hidden,
        depthInBounds: inBounds(dm) && dm.width > 120,
        overlapTools: overlap(dm, document.getElementById('tools').getBoundingClientRect()),
        overlapPath: overlap(dm, document.getElementById('minimal-path').getBoundingClientRect())
      };
    });
    assert.deepEqual(sidebarDepth, { quickHidden: true, depthInBounds: true, overlapTools: false, overlapPath: false });
    assert.equal(await page.isVisible('#marks'), false);
    assert.equal(await page.isVisible('#p6'), false);
    await page.click('#panel-sync');
    assert.equal(await page.isVisible('#depthMenu'), false);
    assert.equal(await page.isVisible('#panel-status'), true);
    console.log('Shell lock, 360x500 sidebar compact layout, load diagnostics and recovery passed');
  } finally {
    await page.close();
  }

  // Req B + Req C: Web (Wasm) Viewer clicking on a rendered text glyph (offset from [x, y] origin)
  // selects the text, highlights it, and shows exact text content + point bbox in Inspector Geometry card.
  const textPage = await pageAt(site, 'en-US');
  try {
    await textPage.waitForSelector('#desktopWelcome:not([hidden])');
    const textSource = `from __future__ import laylark_0_2
A = layer(1, 0)
class Tech(BaseTech):
    dbu = nm
    grid = nm
@cell(name="text_demo", tech=Tech)
def text_demo():
    place(box((0, 0), (10, 5)), layer=A)
    place(text((1, 2.5), "SIG_CLK_OUT_42"), layer=A)
@entry(tech=Tech, dbu=nm, grid=nm)
def main():
    place(text_demo())
`;
    await textPage.setInputFiles('#files', {
      name: 'text_demo.lyk',
      mimeType: 'text/plain',
      buffer: Buffer.from(textSource)
    });
    await textPage.waitForFunction(() => window.laylarkViewer.state().design.entryFile === 'text_demo.lyk');
    await ready(textPage);
    await textPage.click('#tab5');
    // Compute screen position ~100 CSS px to the right of the text origin (1000, 2500), squarely on glyphs
    // and well outside the 4px origin pick box.
    const clickPt = await textPage.evaluate(() => {
      const ov = document.getElementById('overlay');
      const rect = ov.getBoundingClientRect();
      const { cx, cy, s } = window.laylarkViewer.state().view;
      const sx = rect.width / 2 + (1000 - cx) * s;
      const sy = rect.height / 2 - (2500 - cy) * s;
      return { x: rect.left + sx + 100, y: rect.top + sy - 20, originX: rect.left + sx, originY: rect.top + sy };
    });
    await textPage.mouse.click(clickPt.x, clickPt.y);
    await textPage.waitForFunction(() => document.getElementById('summary')?.innerText.includes('SIG_CLK_OUT_42'));
    const inspected = await textPage.evaluate(() => {
      const st = window.laylarkViewer.state();
      const pairs = [...document.querySelectorAll('#summary .card')].map((card) => ({
        title: card.querySelector('h4')?.textContent,
        rows: [...card.querySelectorAll('.pair')].map((p) => [
          p.querySelector('span')?.textContent,
          p.querySelector('code')?.textContent,
          p.querySelector('code')?.className
        ])
      }));
      return { selected: st.selected, pairs };
    });
    assert.equal(inspected.selected?.kind, 'text');
    const geomCard = inspected.pairs.find((c) => c.title === 'Geometry');
    assert.ok(geomCard, 'Geometry card must exist');
    assert.deepEqual(geomCard.rows[0], ['Text', 'SIG_CLK_OUT_42', 'pair-text']);
    const bboxRow = geomCard.rows.find((r) => r[0]?.startsWith('BBox'));
    assert.equal(bboxRow?.[1], '1, 2.5, 1, 2.5', `Text BBox must be point origin, got ${bboxRow?.[1]}`);
    // Req D & VIEW-R9: verify English #precisionToggle stays 29x29 with crisp short labels (HD / Vec) and zero overflow.
    for (const [modeName, expectedLabel] of [['auto', 'HD'], ['vectors', 'Vec'], ['coverage', 'HD']]) {
      await textPage.evaluate((m) => window.laylarkViewer.run('set-render-mode', { mode: m }), modeName);
      const pBox = await textPage.evaluate(() => {
        const p = document.getElementById('precisionToggle');
        const fit = document.getElementById('fit');
        const bg = document.getElementById('canvasBg');
        const r = p.getBoundingClientRect();
        return {
          text: p.textContent,
          w: Math.round(r.width),
          h: Math.round(r.height),
          fitW: Math.round(fit.getBoundingClientRect().width),
          bgW: Math.round(bg.getBoundingClientRect().width),
          overflow: p.scrollWidth > p.clientWidth + 1
        };
      });
      assert.equal(pBox.text, expectedLabel);
      assert.deepEqual([pBox.w, pBox.h, pBox.fitW, pBox.bgW, pBox.overflow], [29, 29, 29, 29, false], `Req D ${expectedLabel}`);
    }
    // VIEW-R2: explicit exact DBU select({box}) far below the text origin must NOT pull in SIG_CLK_OUT_42 via screen-px OBB.
    const exactBoxSel = await textPage.evaluate(() => window.laylarkViewer.run('select', { box: [1000, 0, 2000, 100] }));
    assert.equal(exactBoxSel.ok, true);
    assert.equal(exactBoxSel.result?.kind, 'el', 'VIEW-R2: explicit DBU box selects underlying box, not distant text');
    console.log('Web Wasm text glyph pick, exact box isolation, Inspector Geometry text content, and 29px #precisionToggle passed');
  } finally {
    await textPage.close();
  }

  // VIEW-R1 + VIEW-R5 + VIEW-R9: Real panel shell (`startPanel`) keyboard regression:
  // 1) Typing digits 1-6 into #depthModal #depthCustomInput works in panel mode (not swallowed).
  // 2) Closing #depthModal restores focus to #depthToggle.
  // 3) Pressing Escape with #panel-status open closes #panel-status, focuses #panel-sync, and does NOT exit active ruler.
  const panelPage = await pageAt(site + '/host');
  try {
    await panelPage.route('**/assets/boot.js', route => route.fulfill({
      contentType: 'text/javascript',
      body: `
        import { startPanel } from './shells/panel.js';
        await startPanel();
        window.panelReady = true;
      `
    }));
    await panelPage.goto(site);
    await panelPage.waitForFunction(() => !!window.panelReady);
    await panelPage.click('#depthToggle');
    await panelPage.click('#depthMenu [data-depth="custom"]');
    await panelPage.waitForSelector('#depthModal[open]');
    await panelPage.keyboard.type('42');
    assert.equal(await panelPage.inputValue('#depthCustomInput'), '42', 'VIEW-R1: digits 1-6 must type into #depthCustomInput in panel mode');
    await panelPage.click('#depthApply');
    assert.equal(await panelPage.evaluate(() => window.laylarkViewer.state().hierarchy.maxDepth), 42);
    assert.equal(await panelPage.evaluate(() => document.activeElement?.id), 'depthToggle', 'VIEW-R9: focus restored to #depthToggle');
    assert.equal(await panelPage.isVisible('#marks'), false, 'panel mode hides #marks');
    assert.equal(await panelPage.isVisible('#p6'), false, 'panel mode hides #p6');
    // VIEW-R5: activate ruler via K (closes open popover via VIEW-R7), open #panel-status, press Escape -> ruler stays active & focus on #panel-sync!
    await panelPage.click('#minimal-layers');
    assert.equal(await panelPage.isVisible('#quick-layers'), true);
    await panelPage.click('#overlay');
    await panelPage.keyboard.press('k');
    assert.equal(await panelPage.evaluate(() => window.laylarkViewer.state().settings.ruler), true);
    assert.equal(await panelPage.isVisible('#quick-layers'), false, 'VIEW-R7: K closes #quick-layers');
    await panelPage.click('#panel-sync');
    assert.equal(await panelPage.isVisible('#panel-status'), true);
    await panelPage.keyboard.press('Escape');
    assert.equal(await panelPage.isVisible('#panel-status'), false, 'VIEW-R5: Escape closes #panel-status');
    assert.equal(await panelPage.evaluate(() => document.activeElement?.id), 'panel-sync', 'VIEW-R5: focus restored to #panel-sync');
    assert.equal(await panelPage.evaluate(() => window.laylarkViewer.state().settings.ruler), true, 'VIEW-R5: Escape on #panel-status must not cancel active ruler');
    console.log('Real panel shell VIEW-R1 (1-6 input), hidden #marks/#p6, VIEW-R5 (#panel-status Escape), VIEW-R7 (K mutex), VIEW-R9 (focus) passed');
  } finally {
    await panelPage.close();
  }
}
