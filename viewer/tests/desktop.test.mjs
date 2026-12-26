import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Desktop, sanitizeRecentFiles, sanitizeOpenedGds } from '../ui/shells/desktop.js';

test('Desktop shell module stays CSP compatible and free of browser storage or external URLs', () => {
  const text = readFileSync(new URL('../ui/shells/desktop.js', import.meta.url), 'utf8');
  assert.doesNotMatch(text, /innerHTML|sessionStorage|localStorage|document\.cookie|\beval\(|https?:\/\//);
});

test('Native desktop View and Measure menus maintain command parity and Windows shortcut discipline', () => {
  const menuRs = readFileSync(new URL('../desktop/src/menu.rs', import.meta.url), 'utf8');
  const commandsJs = readFileSync(new URL('../ui/render/commands.js', import.meta.url), 'utf8');
  const requiredIds = [
    'toggle-minimal',
    'descend-inplace',
    'descend-cell',
    'ascend-cell',
    'depth-all',
    'depth-custom',
    'layers-all',
    'layers-none',
    'layer-pick-toggle',
    'dim-settings',
    'cache-settings',
    'connect-agent',
    'file-associations',
    'check-updates',
    'render-0',
    'render-1',
    'render-2',
    'grid-show',
    'axes-show',
    'origin-show',
    'grid-settings',
    'panel-1',
    'panel-2',
    'panel-3',
    'panel-4',
    'panel-5',
    'panel-6',
    'ruler-toggle',
    'ruler-clear'
  ];
  for (const id of requiredIds) {
    assert.ok(menuRs.includes(`"${id}"`), `Missing native menu item "${id}" in viewer/desktop/src/menu.rs`);
    assert.ok(commandsJs.includes(`case '${id}':`), `Missing dispatch handler for '${id}' in viewer/ui/render/commands.js`);
  }
  for (const plannedId of ['measure-area', 'measure-density', 'measure-conn-hl', 'measure-conn-check']) {
    assert.ok(menuRs.includes(`"${plannedId}"`), `Missing planned Measure menu item "${plannedId}" in viewer/desktop/src/menu.rs`);
  }
  assert.ok(menuRs.includes('format!("depth-{d}")'), 'Missing depth-0..3 items in viewer/desktop/src/menu.rs');
  for (let d = 0; d <= 3; d++) {
    assert.ok(commandsJs.includes(`case 'depth-${d}':`), `Missing dispatch handler for 'depth-${d}'`);
  }
  const viewIdx = menuRs.indexOf('// View menu');
  const measureIdx = menuRs.indexOf('// Measure menu');
  const helpIdx = menuRs.indexOf('// Help menu');
  assert.ok(viewIdx > 0 && measureIdx > viewIdx && helpIdx > measureIdx, 'Measure menu must sit between View and Help');
});

test('Desktop mode hides top HTML header bar, removes #desktopBar, and suppresses non-editable contextmenu', () => {
  const css = readFileSync(new URL('../ui/workbench.css', import.meta.url), 'utf8');
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  const le = readFileSync(new URL('../ui/render/layer-editor.js', import.meta.url), 'utf8');
  const cmd = readFileSync(new URL('../ui/render/commands.js', import.meta.url), 'utf8');
  assert.ok(css.includes('body.desktop {\n  grid-template-rows: minmax(0, 1fr) 25px;'), 'body.desktop must reclaim top header row');
  assert.ok(css.includes('.desktop header {\n  display: none !important;'), '.desktop header must be hidden');
  assert.ok(!css.includes('.desktop-bar'), 'Obsolete .desktop-bar CSS rules must be removed');
  assert.ok(!wb.includes('buildDesktopHeader') && !wb.includes('desktopBar'), 'Redundant #desktopBar header controls must be removed');
  assert.ok(wb.includes("addEventListener('contextmenu'") && wb.includes('shouldAllowNativeContextMenu'), 'Unified global non-editable contextmenu guard must be registered');
  assert.ok(le.includes('#editor .cm-content'), 'contextmenu guard must allow CodeMirror editable/selectable source');
  assert.ok(cmd.includes("case 'dim-settings':\n        dimming?.openDialog();"), 'dim-settings must dispatch directly to dimming.openDialog()');
  assert.ok(cmd.includes("case 'ruler-toggle':\n        ruler?.toggle();"), 'ruler-toggle must dispatch directly to ruler.toggle()');
  assert.ok(cmd.includes("case 'ruler-clear':\n        ruler?.clearAll();"), 'ruler-clear must dispatch directly to ruler.clearAll()');
  assert.ok(cmd.includes("k === 'g' && !e.shiftKey") && cmd.includes("k === 'h' && !e.shiftKey"), 'Shift+G/Shift+H must not be hijacked by Grid/Pick-mode');

  const settingsRs = readFileSync(new URL('../desktop/src/settings.rs', import.meta.url), 'utf8');
  for (const key of ['dimSettings', 'stylePreset', 'layerOverrides', 'layerShortcuts', 'openedGds', 'performance']) {
    assert.ok(settingsRs.includes(`"${key}"`), `settings.rs must allow persisting "${key}"`);
  }
  assert.ok(wb.includes('const executeNativeSwitch = () => {\n      lockEditor();'), 'switchEntry must lock editor synchronously before async switch');
  assert.ok(wb.includes('if (first || recordingChanged) ruler.clearAll();'), 'refresh() must clear rulers on replacement recording');
  assert.ok(wb.includes('entryList = singleCell ? [] : options;'), 'syncEntrySelectors must preserve private active entries in entryList for native menu');
});

test('Desktop shell sanitizes malformed recentFiles entries and infers gds kind cleanly', async () => {
  const clean = sanitizeRecentFiles([
    null,
    123,
    '',
    '   ',
    {},
    { path: '' },
    { path: null },
    'C:\\ok.lyk',
    { path: 'C:\\ok.lyk' },
    { path: 'D:\\ws\\eval-config.json', entryName: 'sky' },
    'D:\\layouts\\chip.gds',
    'D:\\layouts\\macro.GDSII',
    { path: 'D:\\layouts\\padring.gds2' },
    { path: 'D:\\layouts\\explicit_tag', kind: 'gds' }
  ]);
  assert.deepEqual(clean, [
    { path: 'C:\\ok.lyk', displayName: 'ok.lyk', kind: 'file', entryName: null },
    { path: 'D:\\ws\\eval-config.json', displayName: 'eval-config.json', kind: 'config', entryName: 'sky' },
    { path: 'D:\\layouts\\chip.gds', displayName: 'chip.gds', kind: 'gds', entryName: null },
    { path: 'D:\\layouts\\macro.GDSII', displayName: 'macro.GDSII', kind: 'gds', entryName: null },
    { path: 'D:\\layouts\\padring.gds2', displayName: 'padring.gds2', kind: 'gds', entryName: null },
    { path: 'D:\\layouts\\explicit_tag', displayName: 'explicit_tag', kind: 'gds', entryName: null }
  ]);

  const d = new Desktop(
    async (cmd) => {
      if (cmd === 'load_settings') return { path: '/tmp/settings.json', values: { recentFiles: [null, 123, '', 'C:\\ok.lyk', 'C:\\top.gds'] } };
      return null;
    },
    async () => () => {}
  );
  await d.start();
  assert.deepEqual(d.recent, [
    { path: 'C:\\ok.lyk', displayName: 'ok.lyk', kind: 'file', entryName: null },
    { path: 'C:\\top.gds', displayName: 'top.gds', kind: 'gds', entryName: null }
  ]);
});

test('Workbench standalone GDS desktop flows preserve IPC signature and handle drop priority, export guard, and Welcome UI', () => {
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(wb.includes('next.readonlyGds = isReadonlyGds;'), 'refresh() must set next.readonlyGds');
  assert.ok(wb.includes("'GDS · ' + inputs.external_gds.length + ' × MD5'"), 'refresh() must display GDS MD5 digest');
  assert.ok(wb.includes('if (first && isReadonlyGds && !channel && el(\'p2\') && !el(\'p2\').hidden)'), 'refresh() must activate Library dock for readonly GDS');
  assert.ok(wb.includes('if (scene?.readonlyGds) {'), 'desktopExportGds() must guard readonly GDS with modal');
  assert.ok(wb.includes("paths.find((p) => /\\.(?:gds|gdsii|gds2)$/i.test(p))"), 'desktop-drop must prioritize eval-config.json -> .lyk -> .gds/.gdsii/.gds2');
  assert.ok(wb.includes("if (item.kind === 'gds')"), 'Welcome recent list must render GDS tag');
  assert.ok(wb.includes('session.syncMenu(lang, hasDesign, entries, curEntry, readonlyGds)'), 'syncDesktopMenu must pass readonlyGds to native sync_menu');
  const menuRs = readFileSync(new URL('../desktop/src/menu.rs', import.meta.url), 'utf8');
  assert.ok(menuRs.includes('readonly_gds: Option<bool>'), 'menu.rs sync_menu must accept readonly_gds');
});

test('Desktop shell captures reqEpoch before await so delayed status/refresh/entry replies cannot inherit a newer epoch', async () => {
  let releaseStatus;
  let releaseEntry;
  let statusCalls = 0;
  const invoke = async (cmd, args) => {
    if (cmd === 'load_settings') return { values: { recentFiles: [] } };
    if (cmd === 'open_target') {
      return {
        path: args.path,
        resolvedPath: args.path,
        folder: '/tmp',
        displayName: args.path.split('/').pop(),
        kind: 'file',
        entryName: args.entryName ?? 'default_entry'
      };
    }
    if (cmd === 'core_call') {
      if (args.path === 'control') {
        const req = JSON.parse(args.body);
        if (req.op === 'open') return { op: 'reply', request: req.request, revision: '1', view: '1', planes: 511 };
        return { ...req, op: 'reply', status: 'ok' };
      }
      if (args.path === 'status') {
        statusCalls++;
        if (statusCalls === 1) {
          return new Promise((resolve) => {
            releaseStatus = resolve;
          });
        }
        return { generation: '1', base: 'b'.repeat(64), recorded_base: 'b'.repeat(64), stale: false, diagnostics: [] };
      }
      if (args.path === 'entry') {
        return new Promise((resolve) => {
          releaseEntry = resolve;
        });
      }
    }
    return null;
  };

  const d = new Desktop(invoke, async () => () => {});
  await d.openTarget('/tmp/one.lyk', 'entry_one');
  assert.equal(d.epoch, 1);

  // Start delayed epoch-1 IPC calls before switching to epoch 2.
  const delayedStatus = d.status();
  const delayedEntry = d.entry('stale_entry');

  await d.openTarget('/tmp/two.lyk', 'entry_two');
  assert.equal(d.epoch, 2);

  releaseStatus({ generation: '7', base: 'a'.repeat(64), recorded_base: 'a'.repeat(64), stale: false, diagnostics: [] });
  releaseEntry({ generation: '8', base: 'a'.repeat(64), recorded_base: 'a'.repeat(64), stale: false, diagnostics: [] });

  const s1 = await delayedStatus;
  assert.equal(s1.epoch, 1);
  assert.equal(s1.generation, '1:7');
  assert.notEqual(s1.generation, '2:7');

  const e1 = await delayedEntry;
  assert.equal(e1.epoch, 1);
  assert.equal(e1.generation, '1:8');
  // Delayed entry from epoch 1 must not clobber epoch 2's opened entryName.
  assert.equal(d.opened.entryName, 'entry_two');

  const s2 = await d.status();
  assert.equal(s2.epoch, 2);
  assert.equal(s2.generation, '2:1');
});

test('Desktop shell keeps opened state consistent on failed open (preserved, restored, or cleared)', async () => {
  let mode = 'ok';
  let openControlCount = 0;
  const invoke = async (cmd, args) => {
    if (cmd === 'load_settings') return { values: { recentFiles: [] } };
    if (cmd === 'open_target') {
      if (mode === 'preflight_fail') {
        throw JSON.stringify({ status: 400, message: 'Invalid JSON', activeCleared: false });
      }
      if (mode === 'restored_fail') {
        throw JSON.stringify({
          status: 422,
          message: 'Syntax error',
          activeCleared: false,
          restored: { path: '/tmp/one.lyk', resolvedPath: '/tmp/one.lyk', folder: '/tmp', displayName: 'one.lyk', kind: 'file' }
        });
      }
      if (mode === 'cleared_fail') {
        throw JSON.stringify({ status: 422, message: 'Gone', activeCleared: true });
      }
      return { path: args.path, resolvedPath: args.path, folder: '/tmp', displayName: 'one.lyk', kind: 'file' };
    }
    if (cmd === 'core_call' && args.path === 'control') {
      openControlCount++;
      const req = JSON.parse(args.body);
      return { op: 'reply', request: req.request, revision: '1', view: '1', planes: 511 };
    }
    return null;
  };

  const d = new Desktop(invoke, async () => () => {});
  await d.openTarget('/tmp/one.lyk');
  assert.equal(d.opened.path, '/tmp/one.lyk');
  assert.equal(openControlCount, 1);

  mode = 'preflight_fail';
  await assert.rejects(() => d.openTarget('/tmp/bad.json'), (err) => err.status === 400 && !err.activeCleared && !err.restored);
  assert.equal(d.opened.path, '/tmp/one.lyk');
  assert.equal(openControlCount, 1);

  mode = 'restored_fail';
  await assert.rejects(() => d.openTarget('/tmp/bad.lyk'), (err) => err.status === 422 && !err.activeCleared && err.restored?.path === '/tmp/one.lyk');
  assert.equal(d.opened.path, '/tmp/one.lyk');
  assert.equal(openControlCount, 2);

  mode = 'cleared_fail';
  await assert.rejects(() => d.openTarget('/tmp/bad.lyk'), (err) => err.status === 422 && err.activeCleared);
  assert.equal(d.opened, null);
  assert.equal(d.stamp, null);
});

test('Reload shortcuts (F5 and Ctrl/Cmd+R) are intercepted before dialog[open] early return and Welcome reset clears editor', () => {
  const commandsJs = readFileSync(new URL('../ui/render/commands.js', import.meta.url), 'utf8');
  const keydown = commandsJs.slice(commandsJs.indexOf('document.onkeydown = (e) => {'));
  const reloadIdx = keydown.indexOf("e.key === 'F5'");
  const ctrlRIdx = keydown.indexOf("k === 'r'");
  const dialogReturnIdx = keydown.indexOf("if (document.querySelector('dialog[open]')) return;");
  assert.ok(reloadIdx > 0 && ctrlRIdx > 0 && dialogReturnIdx > 0);
  assert.ok(reloadIdx < dialogReturnIdx, 'F5 preventDefault must run before dialog[open] early return');
  assert.ok(ctrlRIdx < dialogReturnIdx, 'Ctrl/Cmd+R preventDefault must run before dialog[open] early return');

  const workbenchJs = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(
    workbenchJs.includes('base = snap.status.base ?? snap.status.recorded_base;'),
    'refresh() must track snap.status.base so saving after a stale reload avoids false 409'
  );
  assert.ok(
    workbenchJs.includes('editor.reset();'),
    'Welcome fallback must clear editor modules and reset CodeMirror to empty read-only state'
  );
  assert.ok(
    workbenchJs.includes('savedEntry.base === snap.status.base &&') &&
      workbenchJs.includes('snap.status.base !== snap.status.recorded_base'),
    'refresh() must preserve savedEntry.text whenever base !== recorded_base (even before stale flips true)'
  );
  assert.ok(
    workbenchJs.includes('editor.setLocked(true);') && workbenchJs.includes('editor.setLocked(false);'),
    'openDesktopPath must lock editor during async target switches and unlock in finally'
  );
  assert.ok(
    workbenchJs.includes('renderer.drilled = false;'),
    'Welcome fallback must clear Inspector selection and reset renderer.drilled'
  );
});

test('Desktop shell handles zero-base64 binary IPC, lossless 64-bit check integers, and epoch-scoped recordingId', async () => {
  const calls = [];
  const invoke = async (cmd, args) => {
    calls.push([cmd, args]);
    if (cmd === 'desktop_info') return { name: 'Laylark Viewer', version: '0.2.0', spec: '0.2' };
    if (cmd === 'load_settings') return { path: '/tmp/settings.json', values: { recentFiles: [] } };
    if (cmd === 'initial_target') return null;
    if (cmd === 'open_target') {
      return {
        path: args.path,
        resolvedPath: args.path,
        folder: '/tmp',
        displayName: args.path.split('/').pop(),
        kind: 'file',
        entryName: args.entryName
      };
    }
    if (cmd === 'core_call') {
      if (args.path === 'control') {
        const req = JSON.parse(args.body);
        if (req.op === 'open') {
          return { op: 'reply', request: req.request, revision: '1', view: '1', planes: 511 };
        }
        return { ...req, op: 'reply', status: 'ok' };
      }
      if (args.path === 'status') {
        return { generation: '1', base: 'a'.repeat(64), recorded_base: 'a'.repeat(64), stale: false, diagnostics: [] };
      }
      if (args.path === 'record') {
        return new Uint8Array([1, 2, 3, 4]).buffer;
      }
      if (args.path === 'check') {
        const json = '{"completed":true,"tops":[{"summary":{"check_level":18446744073709551615}}]}';
        return new TextEncoder().encode(json).buffer;
      }
      if (args.path === 'save') {
        throw JSON.stringify({ status: 409, message: 'save · HTTP 409', error: null, diagnostics: null });
      }
      if (args.path === 'entry') {
        throw JSON.stringify({
          status: 422,
          message: 'entry · HTTP 422',
          error: 'entry evaluation failed',
          diagnostics: [{ code: 'E2-TEST', message: 'bad entry' }]
        });
      }
    }
    return null;
  };

  const d = new Desktop(invoke, async () => () => {});
  assert.equal(d.desktop, true);
  await d.start();

  await d.openTarget('/tmp/one.lyk');
  const firstId = d.recordingId;
  const firstGen = (await d.status()).generation;
  assert.equal(firstId, '1/1');
  assert.equal(firstGen, '1:1');

  const rec = await d.replay({ node: 1, cold: 0, start: '0', end: '1', segment: '0'.repeat(64), default_provenance: '0'.repeat(64) });
  assert.equal(rec, null);

  const report = await d.check(undefined, { depth: '18446744073709551615' });
  assert.equal(report.completed, true);
  assert.equal(report.tops[0].summary.check_level, '18446744073709551615');

  await assert.rejects(
    () => d.save('0'.repeat(64), 'text'),
    (err) => err.status === 409 && err.message === 'save · HTTP 409'
  );
  await assert.rejects(
    () => d.entry('broken'),
    (err) => err.status === 422 && err.error === 'entry evaluation failed' && err.diagnostics[0].code === 'E2-TEST'
  );

  // Opening a second design advances the open epoch so recordingId & generation never collide.
  await d.openTarget('/tmp/two.lyk');
  assert.notEqual(d.recordingId, firstId);
  assert.equal(d.recordingId, '2/1');
  assert.notEqual((await d.status()).generation, firstGen);
  assert.equal((await d.status()).generation, '2:1');

  await d.syncMenu('zh-CN', true, ['sky_ota2', 'sky', 'gf'], 'sky_ota2');
  const syncCall = calls.findLast(([cmd]) => cmd === 'sync_menu');
  assert.deepEqual(syncCall, [
    'sync_menu',
    { lang: 'zh-CN', hasDesign: true, entries: ['sky_ota2', 'sky', 'gf'], activeEntry: 'sky_ota2', readonlyGds: false }
  ]);

  await d.syncMenu('en', true, [], null, true);
  const gdsSyncCall = calls.findLast(([cmd]) => cmd === 'sync_menu');
  assert.deepEqual(gdsSyncCall, [
    'sync_menu',
    { lang: 'en', hasDesign: true, entries: [], activeEntry: null, readonlyGds: true }
  ]);
});

test('Desktop shell sanitizes openedGds list and invokes multi-GDS, cache, and cancel IPC commands', async () => {
  const clean = sanitizeOpenedGds(
    [
      null,
      '',
      'D:\\mpw\\a.gds',
      { path: 'D:\\mpw\\A.GDS', displayName: 'dup.gds' },
      { path: 'D:\\mpw\\b.gds', displayName: 'b.gds', bytes: 4096, structures: 8, layers: 3, roots: ['TOP'] }
    ],
    true
  );
  assert.deepEqual(clean, [
    { path: 'D:\\mpw\\a.gds', displayName: 'a.gds', pathKey: 'd:\\mpw\\a.gds' },
    {
      path: 'D:\\mpw\\b.gds',
      displayName: 'b.gds',
      pathKey: 'd:\\mpw\\b.gds',
      bytes: 4096,
      structures: 8,
      layers: 3,
      roots: ['TOP']
    }
  ]);

  const invoked = [];
  const d = new Desktop(
    async (cmd, args) => {
      invoked.push([cmd, args]);
      if (cmd === 'load_settings') return { values: { recentFiles: [], openedGds: clean, performance: { memoryLimitMb: 2048 } } };
      if (cmd === 'add_opened_gds') return args.entries;
      if (cmd === 'remove_opened_gds') return [];
      if (cmd === 'pick_open_gds_files') return ['D:\\mpw\\c.gds', 'D:\\mpw\\d.gds'];
      if (cmd === 'gds_cache_stats') return { dir: '/cache', defaultDir: '/cache', usedBytes: 1024, maxBytes: 2048 * 1024 * 1024, entryCount: 1, cpuCores: 8 };
      if (cmd === 'gds_cache_clear') return { dir: '/cache', defaultDir: '/cache', usedBytes: 0, maxBytes: 2048 * 1024 * 1024, entryCount: 0, cpuCores: 8 };
      if (cmd === 'save_performance_settings') return args.settings;
      return null;
    },
    async () => () => {}
  );
  await d.start();
  assert.equal(d.openedGds.length, 2);
  assert.equal(d.performance.memoryLimitMb, 2048);

  assert.deepEqual(await d.pickOpenGdsFiles(), ['D:\\mpw\\c.gds', 'D:\\mpw\\d.gds']);
  await d.addOpenedGds([{ path: 'D:\\mpw\\c.gds', displayName: 'c.gds' }]);
  assert.equal(d.openedGds.length, 1);
  await d.removeOpenedGds('D:\\mpw\\c.gds');
  assert.equal(d.openedGds.length, 0);

  const stats = await d.gdsCacheStats();
  assert.equal(stats.entryCount, 1);
  const cleared = await d.gdsCacheClear();
  assert.equal(cleared.entryCount, 0);

  await d.cancelOpen();
  await d.cancelRender(7);
  assert.ok(invoked.some(([cmd]) => cmd === 'cancel_open'));
  assert.ok(invoked.some(([cmd, args]) => cmd === 'cancel_render' && args.token === 7));
});
