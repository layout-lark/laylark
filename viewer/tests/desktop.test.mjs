import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Desktop, sanitizeRecentFiles, sanitizeOpenedGds, sanitizeResourceLibrary } from '../ui/shells/desktop.js';
import { diagnosticLocation, explorer } from '../ui/explorer.js';
import {
  project,
  drafts,
  extractLoadSlots,
  extractLoadRefs,
  extractMissingMounts,
  applyWebMount,
  extractEntryNetlists,
  extractMissingNetlists,
  applyWebNetlist,
  applyWebGdsSearchPaths,
  resolveWebPathNetlists,
  buildWebAssembly,
  exportWebEvalConfig,
  webEvalConfigUsesVirtualPaths
} from '../ui/shells/wasm.js';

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
  for (const key of ['dimSettings', 'stylePreset', 'layerOverrides', 'layerShortcuts', 'openedGds', 'performance', 'resourceLibrary']) {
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

test('Desktop snapshot skips recording artifacts on no_recording source-only fallback and resolves diagnostics', async () => {
  const corePaths = [];
  const d = new Desktop(
    async (cmd, args) => {
      if (cmd === 'load_settings') return { values: { recentFiles: [] } };
      if (cmd === 'open_target') {
        return {
          path: args.path,
          resolvedPath: args.path,
          folder: '/tmp',
          displayName: 'broken.lyk',
          kind: 'file',
          entryName: null
        };
      }
      if (cmd === 'core_call') {
        corePaths.push(args.path);
        if (args.path === 'control') {
          const req = JSON.parse(args.body);
          return { op: 'reply', request: req.request, revision: '1', view: '1', planes: 511 };
        }
        if (args.path === 'status') {
          return {
            generation: 'source:1',
            base: 'a'.repeat(64),
            recorded_base: null,
            stale: true,
            no_recording: true,
            diagnostics: [{ code: 'E1-PARSE', message: 'syntax error', loc: { root: 'workspace', file: 'broken.lyk', line: 2 } }]
          };
        }
        if (args.path === 'load') {
          return {
            entry_name: '',
            entry: 0,
            no_recording: true,
            modules: [{ root: 'workspace', file: 'broken.lyk', path: 'broken.lyk', readonly: false, exports: [] }]
          };
        }
        throw Error(`unexpected core_call path in source-only snapshot: ${args.path}`);
      }
      return null;
    },
    async () => () => {}
  );
  await d.start();
  await d.openTarget('/tmp/broken.lyk');
  const snap = await d.snapshot();
  assert.equal(snap.noRecording, true);
  assert.equal(snap.status.no_recording, true);
  assert.equal(snap.status.generation, '1:source:1');
  assert.equal(snap.load.modules[0].file, 'broken.lyk');
  assert.ok(!corePaths.includes('manifest') && !corePaths.includes('record') && !corePaths.includes('gds'));

  const mods = [{ root: 'workspace', file: 'broken.lyk', path: 'broken.lyk' }];
  assert.deepEqual(diagnosticLocation(mods, { file: '0:broken.lyk', line: 2 }), {
    root: 'workspace',
    file: 'broken.lyk',
    line: 2
  });
  assert.deepEqual(diagnosticLocation(mods, { file: 'broken.lyk', line: 3 }), {
    root: 'workspace',
    file: 'broken.lyk',
    line: 3
  });

  const proj = project({ 'BROKEN.LYK': 'def bad(:\n' });
  assert.equal(proj.entryFile, 'BROKEN.LYK');
  const dr = drafts(proj);
  assert.equal(dr.modules.length, 1);
  assert.equal(dr.modules[0].text, 'def bad(:\n');
});

test('Unified assembly, missing-netlist banner, Resource Library, Web envelope unbound-slot patching, and Desktop assembly IPC', async () => {
  const src = [
    'from __future__ import laylark_0_2',
    '# load("@ignored/a.lyk", "X")',
    'load("@pdk/native/tech.lyk", "Tech")',
    'load(\'@cells/unit.lyk\', "unit")'
  ].join('\n');
  assert.deepEqual(extractLoadSlots(src), ['pdk', 'cells']);
  assert.deepEqual(extractLoadRefs(src), [
    { slot: 'pdk', rel: 'native/tech.lyk' },
    { slot: 'cells', rel: 'unit.lyk' }
  ]);

  const baseInput = project({ 'main.lyk': src });
  const initDrafts = drafts(baseInput);
  const missing = extractMissingMounts(
    initDrafts.modules,
    [{ code: 'E4-9', message: 'unmounted slot pdk', loc: { root: 'workspace', file: 'workspace/main.lyk' } }],
    baseInput
  );
  assert.deepEqual(missing, [
    { root: 'workspace', slot: 'pdk', key: 'pdk', from_diagnostic: true },
    { root: 'workspace', slot: 'cells', key: 'cells', from_diagnostic: false }
  ]);

  const mountedPdk = applyWebMount(baseInput, 'pdk', { 'native/tech.lyk': 'from __future__ import laylark_0_2\n' }, 'mock_pdk');
  assert.equal(mountedPdk.entryRoot, 'workspace');
  assert.deepEqual(mountedPdk.roots.workspace.mounts, { pdk: 'pdk' });
  assert.deepEqual(mountedPdk.roots.pdk, { path: '__viewer_mounts_0/pdk' });
  assert.equal(mountedPdk.userMounts.pdk, 'mock_pdk');
  assert.ok(mountedPdk.files['__viewer_mounts_0/pdk/native/tech.lyk']);

  const afterDrafts = drafts(mountedPdk);
  assert.ok(afterDrafts.modules.some((m) => m.root === 'pdk' && m.file === 'native/tech.lyk' && m.readonly === true));
  const remaining = extractMissingMounts(afterDrafts.modules, [], mountedPdk);
  assert.deepEqual(remaining, [{ root: 'workspace', slot: 'cells', key: 'cells', from_diagnostic: false }]);

  const unmounted = applyWebMount(mountedPdk, 'pdk', null);
  assert.equal(unmounted.roots, undefined);
  assert.equal(unmounted.files['__viewer_mounts_0/pdk/native/tech.lyk'], undefined);
  assert.deepEqual(unmounted.userMounts, {});

  // Also test eval-config.json Web mount + unmount + manifest-bound override rejection + export.
  const cfgInput = project({
    'eval-config.json': JSON.stringify({
      schema: 'laylark.eval_config',
      schema_version: '0.2',
      roots: { app: { path: '.', mounts: { std: 'std_lib' } }, std_lib: { path: './std' } },
      netlist_map: { bound_nl: { path: 'ota.sp', roots: ['./netlists'] } },
      entry_root: 'app',
      entry_file: 'main.lyk'
    }),
    'main.lyk': src
  });
  // Overriding manifest-bound slot or netlist MUST throw.
  assert.throws(() => applyWebMount(cfgInput, 'std', { 'a.lyk': 'x' }, 'bad'), /manifest-bound slot/);
  assert.throws(() => applyWebNetlist(cfgInput, 'bound_nl', 'alt.sp', new Uint8Array([1])), /manifest-bound netlist/);
  const cfgMounted = applyWebMount(cfgInput, 'pdk', { 'native/tech.lyk': 'x' }, 'mock_pdk');
  const parsedCfg = JSON.parse(cfgMounted.files['eval-config.json']);
  assert.equal(parsedCfg.roots.app.mounts.pdk, 'pdk');
  assert.equal(parsedCfg.roots.pdk.path, '__viewer_mounts_0/pdk');
  const exportedText = exportWebEvalConfig(cfgMounted);
  assert.equal(JSON.parse(exportedText).roots.app.mounts.pdk, 'pdk');
  assert.equal(webEvalConfigUsesVirtualPaths(cfgMounted, exportedText), true);
  assert.equal(webEvalConfigUsesVirtualPaths(cfgInput, exportWebEvalConfig(cfgInput)), false);
  const cfgUnmounted = applyWebMount(cfgMounted, 'pdk', null);
  const parsedAfter = JSON.parse(cfgUnmounted.files['eval-config.json']);
  assert.equal(parsedAfter.roots.app.mounts.pdk, undefined);
  assert.equal(parsedAfter.roots.pdk, undefined);

  // TOA partial workspace envelope in Web mode: unbound @pdk patching succeeds; bound slot/netlist rejects!
  const envInput = Object.freeze({
    evalConfig: 'eval-config.json',
    readonly: true,
    envelope: true,
    cache: false,
    files: Object.freeze({
      'eval-config.json': JSON.stringify({
        schema: 'laylark.eval_config',
        schema_version: '0.2',
        roots: { app: { path: 'd0001' } },
        netlist_map: { sch: { path: 'ota.sp', roots: ['d0002'] } },
        entry_root: 'app',
        entry_file: 'top.lyk',
        entry_name: 'main'
      }),
      'd0001/top.lyk': src,
      'd0002/ota.sp': '.subckt ota a b\n.ends\n'
    })
  });
  const envPatched = applyWebMount(envInput, 'pdk', { 'native/tech.lyk': 'from __future__ import laylark_0_2\n' }, 'mock_pdk');
  const envCfg = JSON.parse(envPatched.files['eval-config.json']);
  assert.equal(envCfg.roots.app.mounts.pdk, 'pdk');
  assert.equal(envPatched.files['d0002/ota.sp'], '.subckt ota a b\n.ends\n');
  assert.throws(
    () => applyWebNetlist(envPatched, 'sch', 'evil.sp', new Uint8Array([65])),
    /manifest-bound netlist/
  );
  const envAsm = buildWebAssembly(
    envInput,
    drafts(envInput).modules,
    [{ code: 'E4-9', message: 'unmounted slot pdk', loc: { root: 'app', file: 'top.lyk' } }],
    [],
    { roots: [{ id: 'mock_pdk', label: 'Mock PDK', slots: ['pdk'], files: { 'native/tech.lyk': 'x' } }], searchPaths: [] }
  );
  assert.equal(envAsm.kind, 'envelope');
  assert.equal(envAsm.can_patch_mounts, true);
  assert.equal(envAsm.can_export_config, false);
  assert.equal(envAsm.missing_mounts[0].slot, 'pdk');
  assert.equal(envAsm.missing_mounts[0].candidates[0].matched, true);

  // Verify Desktop unified assembly, resourceLibrary, and exportEvalConfig IPC methods.
  const cleanLib = sanitizeResourceLibrary(
    {
      roots: [
        { id: 'mock_pdk', label: 'Mock PDK', path: 'D:\\libs\\mock_pdk', slots: ['@pdk', 'pdk'] },
        { label: 'Dup', path: 'D:\\libs\\MOCK_PDK' }
      ],
      searchPaths: ['D:\\ckt\\sp1', 'D:\\ckt\\SP1', 'D:\\ckt\\sp2']
    },
    true
  );
  assert.equal(cleanLib.roots.length, 1);
  assert.deepEqual(cleanLib.roots[0].slots, ['pdk']);
  assert.equal(cleanLib.searchPaths.length, 2);

  const calls = [];
  const d = new Desktop(
    async (cmd, args) => {
      calls.push([cmd, args]);
      if (cmd === 'load_settings') return { values: { recentFiles: [], resourceLibrary: cleanLib } };
      if (cmd === 'pick_mount_folder') return 'D:\\libs\\mock_pdk';
      if (cmd === 'pick_netlist_file') return 'D:\\ckt\\ota.sp';
      if (cmd === 'pick_resource_root_folder') return 'D:\\libs\\demo_lib';
      if (cmd === 'pick_search_path_folder') return 'D:\\ckt\\sp3';
      if (cmd === 'add_resource_root') return { roots: [...cleanLib.roots, { id: 'demo_lib', label: 'demo_lib', path: args.path, slots: args.slots }], searchPaths: cleanLib.searchPaths };
      if (cmd === 'add_search_path') return { roots: cleanLib.roots, searchPaths: [...cleanLib.searchPaths, args.path] };
      if (cmd === 'export_eval_config') return 'D:\\ws\\eval-config.json';
      if (cmd === 'core_call' && args.path === 'assembly') {
        return { generation: '1', stale: false, diagnostics: [] };
      }
      if (cmd === 'core_call' && args.path === 'assembly/export') {
        return { filename: 'eval-config.json', content: '{"schema":"laylark.eval_config"}' };
      }
      return null;
    },
    async () => () => {}
  );
  await d.start();
  assert.equal(d.resourceLibrary.roots.length, 1);
  assert.equal(await d.pickMountFolder('pdk'), 'D:\\libs\\mock_pdk');
  const res = await d.assembly({ mounts: { pdk: 'D:\\libs\\mock_pdk' }, netlist_map: { sch: 'D:\\ckt\\ota.sp' } });
  assert.equal(res.stale, false);
  assert.equal(await d.exportEvalConfig(), 'D:\\ws\\eval-config.json');
  const exported = await d.exportAssembly();
  assert.equal(exported.filename, 'eval-config.json');
  await d.addResourceRoot('D:\\libs\\demo_lib', null, ['cells']);
  assert.equal(d.resourceLibrary.roots.length, 2);
  await d.addSearchPath('D:\\ckt\\sp3');
  assert.equal(d.resourceLibrary.searchPaths.length, 3);
  assert.ok(
    calls.some(
      ([cmd, args]) =>
        cmd === 'core_call' &&
        args.path === 'assembly' &&
        JSON.parse(args.body).mounts.pdk === 'D:\\libs\\mock_pdk' &&
        JSON.parse(args.body).netlist_map.sch === 'D:\\ckt\\ota.sp'
    )
  );

  // Verify netlist extraction, Web PATH 0/1/2 resolution, and Web netlist mapping/unmapping.
  const nlSrc = [
    'from __future__ import laylark_0_2',
    '@entry(tech=Tech, dbu=nm, grid=nm, netlists={"sch": "ota.sp"})',
    'def main():',
    '    s = netlist("sch")'
  ].join('\n');
  assert.deepEqual(extractEntryNetlists(nlSrc), [{ name: 'sch', default_path: 'ota.sp' }]);
  const nlInput = project({ 'main.lyk': nlSrc });
  const nlDrafts = drafts(nlInput);
  assert.deepEqual(
    extractMissingNetlists(nlDrafts.modules, [{ code: 'E14-1', message: 'netlist file not found' }], nlInput),
    [{ name: 'sch', default_path: 'ota.sp', from_diagnostic: true }]
  );
  const pathUnique = resolveWebPathNetlists(nlInput, nlSrc, {
    searchPaths: [{ label: 'sp1', files: { 'ota.sp': new Uint8Array([1]) } }]
  });
  assert.equal(pathUnique.unique.size, 1);
  assert.equal(pathUnique.ambiguous.size, 0);
  const pathAmbig = resolveWebPathNetlists(nlInput, nlSrc, {
    searchPaths: [
      { label: 'sp1', files: { 'ota.sp': new Uint8Array([1]) } },
      { label: 'sp2', files: { 'ota.sp': new Uint8Array([2]) } }
    ]
  });
  assert.equal(pathAmbig.unique.size, 0);
  assert.equal(pathAmbig.ambiguous.get('sch').length, 2);

  const mappedNl = applyWebNetlist(nlInput, 'sch', 'ota.sp', new TextEncoder().encode('.subckt ota a b\n.ends\n'));
  assert.deepEqual(mappedNl.netlistMap, { sch: { path: 'ota.sp', roots: ['__viewer_netlists_0/sch'] } });
  assert.equal(mappedNl.userNetlists.sch, 'ota.sp');
  assert.deepEqual(extractMissingNetlists(nlDrafts.modules, [], mappedNl), []);
  const unmappedNl = applyWebNetlist(mappedNl, 'sch', null, null);
  assert.equal(unmappedNl.netlistMap, undefined);
  assert.deepEqual(unmappedNl.userNetlists, {});

  // Verify hideOpenProgress refreshes source-only card & missing-netlist banner visibility.
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  const hideFn = wb.slice(wb.indexOf('function hideOpenProgress()'), wb.indexOf('function sameDesktopPath('));
  assert.ok(hideFn.includes('renderSourceOnlyCard();'), 'hideOpenProgress must refresh source-only card visibility');
  assert.ok(hideFn.includes('renderMissingNetlistBanner();'), 'hideOpenProgress must refresh missing-netlist banner visibility');
  const html = readFileSync(new URL('../ui/index.html', import.meta.url), 'utf8');
  assert.ok(html.includes('id="missingNetlistBanner"'), 'index.html must include non-blocking missingNetlistBanner');
  assert.ok(html.includes('id="assemblyGroup"') && html.includes('id="resourceLibraryGroup"'), 'index.html must include unified assembly & resource library groups');
});

test('Web assembly fixes: collision-free envelope patching, nested netlists, local root precedence, GDS PATH, same-label PATH disambiguation, child mounts, and Desktop unsaved guard', () => {
  // #2: Envelope containing __netlists, __ext_netlists, __mounts, __ext_mounts, AND mixed-case __VIEWER_MOUNTS_0
  // must allocate collision-free session prefixes and leave all sealed bytes 100% untouched on add/remove.
  const sealedBytes = new Uint8Array([1, 2, 3, 4, 5]);
  const sealedEnv = Object.freeze({
    evalConfig: 'eval-config.json',
    readonly: true,
    envelope: true,
    cache: false,
    files: Object.freeze({
      'eval-config.json': JSON.stringify({
        schema: 'laylark.eval_config',
        schema_version: '0.2',
        roots: { app: { path: 'd0001' } },
        entry_root: 'app',
        entry_file: 'main.lyk'
      }),
      'd0001/main.lyk': 'from __future__ import laylark_0_2\nload("@pdk/tech.lyk", "T")\n',
      '__netlists/sch/sealed.sp': sealedBytes,
      '__ext_netlists/sch/sealed_ext.sp': sealedBytes,
      '__mounts/pdk/sealed.lyk': 'sealed1',
      '__ext_mounts/pdk/sealed.lyk': 'sealed2',
      '__VIEWER_MOUNTS_0/pdk/sealed.lyk': 'sealed3',
      '__viewer_netlists_0/sch/sealed.sp': sealedBytes
    })
  });
  let patched = applyWebMount(sealedEnv, 'pdk', { 'tech.lyk': 'from __future__ import laylark_0_2\n' }, 'mock_pdk');
  patched = applyWebNetlist(patched, 'sch', 'ota.sp', new Uint8Array([9, 8, 7]), 'manual');
  const pCfg = JSON.parse(patched.files['eval-config.json']);
  assert.equal(pCfg.roots.pdk.path, '__viewer_mounts_1/pdk');
  assert.equal(pCfg.netlist_map.sch.roots[0], '__viewer_netlists_1/sch');
  assert.deepEqual(patched.files['__netlists/sch/sealed.sp'], sealedBytes);
  assert.deepEqual(patched.files['__ext_netlists/sch/sealed_ext.sp'], sealedBytes);
  assert.deepEqual(patched.files['__viewer_netlists_0/sch/sealed.sp'], sealedBytes);
  assert.equal(patched.files['__VIEWER_MOUNTS_0/pdk/sealed.lyk'], 'sealed3');
  const cleaned = applyWebNetlist(applyWebMount(patched, 'pdk', null), 'sch', null, null);
  assert.deepEqual(cleaned.files['__netlists/sch/sealed.sp'], sealedBytes);
  assert.deepEqual(cleaned.files['__ext_netlists/sch/sealed_ext.sp'], sealedBytes);
  assert.equal(cleaned.files['__VIEWER_MOUNTS_0/pdk/sealed.lyk'], 'sealed3');
  assert.equal(cleaned.files['__viewer_mounts_1/pdk/tech.lyk'], undefined);
  assert.equal(cleaned.files['__viewer_netlists_1/sch/ota.sp'], undefined);

  // #8: Nested dict netlists={...} scanner handles quotes/escapes/nested braces and multiple entries.
  const nestedSrc = [
    'from __future__ import laylark_0_2',
    '@entry(tech=T, dbu=nm, grid=nm, netlists={',
    '    "sch": {"path": "ota.sp", "roots": ["src", "nl"], "format": "spice", "section": "tt", "md5": "0123456789abcdef0123456789abcdef"},',
    '    "other": "other.sp",',
    '})',
    'def main():',
    '    pass'
  ].join('\n');
  assert.deepEqual(extractEntryNetlists(nestedSrc), [
    {
      name: 'sch',
      default_path: 'ota.sp',
      roots: ['src', 'nl'],
      format: 'spice',
      section: 'tt',
      md5: '0123456789abcdef0123456789abcdef'
    },
    { name: 'other', default_path: 'other.sp' }
  ]);

  // #3 (Web): Envelope real entry root `d0001` + declared `roots: ["src"]` takes precedence over PATH,
  // while missing `other` resolves from PATH and preserves metadata constraints when present.
  const localEnv = Object.freeze({
    evalConfig: 'eval-config.json',
    readonly: true,
    envelope: true,
    cache: false,
    files: Object.freeze({
      'eval-config.json': JSON.stringify({
        schema: 'laylark.eval_config',
        schema_version: '0.2',
        roots: { app: { path: 'd0001' } },
        entry_root: 'app',
        entry_file: 'main.lyk'
      }),
      'd0001/main.lyk': nestedSrc,
      'd0001/src/ota.sp': '.subckt ota a b\n.ends\n'
    })
  });
  const webLib = {
    roots: [],
    searchPaths: [
      {
        id: 'sp_1',
        label: 'netlists',
        files: {
          'ota.sp': new TextEncoder().encode('.subckt ota_from_path a b\n.ends\n'),
          'other.sp': new TextEncoder().encode('.subckt other a b\n.ends\n')
        }
      }
    ]
  };
  const envPathRes = resolveWebPathNetlists(localEnv, nestedSrc, webLib);
  assert.equal(envPathRes.unique.has('sch'), false, 'local d0001/src/ota.sp must win over PATH');
  assert.equal(envPathRes.unique.has('other'), true, 'absent other.sp must resolve via PATH');
  const envAsmLocal = buildWebAssembly(localEnv, drafts(localEnv).modules, [], [], webLib);
  assert.equal(envAsmLocal.netlists.find((n) => n.name === 'sch').source, 'workspace');
  assert.equal(envAsmLocal.netlists.find((n) => n.name === 'sch').resolved_path, 'd0001/src/ota.sp');

  // Verify PATH auto-mapping preserves format/section/md5 metadata.
  const missingLocal = project({ 'main.lyk': nestedSrc });
  const metaRes = resolveWebPathNetlists(missingLocal, nestedSrc, webLib);
  const schHit = metaRes.unique.get('sch');
  assert.deepEqual(schHit.meta, {
    format: 'spice',
    section: 'tt',
    md5: '0123456789abcdef0123456789abcdef'
  });
  const metaApplied = applyWebNetlist(missingLocal, 'sch', schHit.label, schHit.bytes, 'path', schHit.meta);
  assert.equal(metaApplied.netlistMap.sch.format, 'spice');
  assert.equal(metaApplied.netlistMap.sch.section, 'tt');
  assert.equal(metaApplied.netlistMap.sch.md5, '0123456789abcdef0123456789abcdef');

  // #6: Two Web searchPaths with identical label `'netlists'` but distinct IDs produce 2 disambiguation candidates.
  const dupLabelLib = {
    roots: [],
    searchPaths: [
      { id: 'sp_1', label: 'netlists', files: { 'ota.sp': new Uint8Array([1]) } },
      { id: 'sp_2', label: 'netlists', files: { 'ota.sp': new Uint8Array([2]) } }
    ]
  };
  const dupRes = resolveWebPathNetlists(missingLocal, nestedSrc, dupLabelLib);
  assert.equal(dupRes.unique.has('sch'), false);
  assert.equal(dupRes.ambiguous.get('sch').length, 2);
  assert.deepEqual(
    dupRes.ambiguous.get('sch').map((c) => c.id),
    ['sp_1', 'sp_2']
  );

  // #7: Web GDS searchPaths materialize into collision-free virtual dirs and clean up on removal.
  const gdsBytes = new Uint8Array([0, 6, 0, 2, 0, 5]);
  const withGdsPath = applyWebGdsSearchPaths(missingLocal, [
    { id: 'sp_1', label: 'macros', files: { 'cell.gds': gdsBytes } }
  ]);
  assert.deepEqual(withGdsPath.gdsPaths, ['__viewer_gds_0/sp_1']);
  assert.deepEqual(withGdsPath.files['__viewer_gds_0/sp_1/cell.gds'], gdsBytes);
  assert.equal(webEvalConfigUsesVirtualPaths(withGdsPath, exportWebEvalConfig(withGdsPath)), true);
  const withoutGdsPath = applyWebGdsSearchPaths(withGdsPath, []);
  assert.equal(withoutGdsPath.gdsPaths, undefined);
  assert.equal(withoutGdsPath.files['__viewer_gds_0/sp_1/cell.gds'], undefined);
  // Envelope must NOT receive Web GDS search paths.
  assert.equal(applyWebGdsSearchPaths(localEnv, [{ id: 'sp_1', label: 'macros', files: { 'cell.gds': gdsBytes } }]), localEnv);

  // #10: Updating parent mount `pdk` preserves child mount `pdk:cells`, and deleting `pdk` cleans up orphaned `cells`.
  let hierarchy = project({ 'main.lyk': 'from __future__ import laylark_0_2\nload("@pdk/tech.lyk", "T")\n' });
  hierarchy = applyWebMount(hierarchy, 'pdk', { 'tech.lyk': 'load("@cells/u.lyk", "u")\n' }, 'mock_pdk_v1');
  hierarchy = applyWebMount(hierarchy, 'pdk:cells', { 'u.lyk': 'from __future__ import laylark_0_2\n' }, 'mock_cells');
  assert.equal(hierarchy.roots.pdk.mounts.cells, 'cells');
  assert.ok(hierarchy.files['__viewer_mounts_0/pdk_cells/u.lyk']);
  // Update parent `pdk` -> child mount `cells` MUST survive!
  hierarchy = applyWebMount(hierarchy, 'pdk', { 'tech.lyk': 'load("@cells/u.lyk", "u") # v2\n' }, 'mock_pdk_v2');
  assert.equal(hierarchy.roots.pdk.mounts.cells, 'cells', 'updating parent mount must preserve child mounts');
  assert.ok(hierarchy.files['__viewer_mounts_0/pdk_cells/u.lyk'], 'child mount files must remain after parent update');
  // Delete parent `pdk` -> orphaned child root `cells`, its files, and `userMounts['pdk:cells']` MUST be cleaned up!
  const afterParentRemove = applyWebMount(hierarchy, 'pdk', null);
  assert.equal(afterParentRemove.roots, undefined);
  assert.equal(afterParentRemove.files['__viewer_mounts_0/pdk_cells/u.lyk'], undefined);
  assert.equal(afterParentRemove.userMounts['pdk:cells'], undefined);

  // Same parent/child mount preservation & orphan cleanup for eval-config.json mode.
  let cfgHier = project({
    'eval-config.json': JSON.stringify({
      schema: 'laylark.eval_config',
      schema_version: '0.2',
      roots: { app: { path: '.' } },
      entry_root: 'app',
      entry_file: 'main.lyk'
    }),
    'main.lyk': 'from __future__ import laylark_0_2\nload("@pdk/tech.lyk", "T")\n'
  });
  cfgHier = applyWebMount(cfgHier, 'pdk', { 'tech.lyk': 'load("@cells/u.lyk", "u")\n' }, 'mock_pdk_v1');
  cfgHier = applyWebMount(cfgHier, 'pdk:cells', { 'u.lyk': 'from __future__ import laylark_0_2\n' }, 'mock_cells');
  cfgHier = applyWebMount(cfgHier, 'pdk', { 'tech.lyk': 'load("@cells/u.lyk", "u") # v2\n' }, 'mock_pdk_v2');
  assert.equal(JSON.parse(cfgHier.files['eval-config.json']).roots.pdk.mounts.cells, 'cells');
  const cfgRemoved = applyWebMount(cfgHier, 'pdk', null);
  const cfgRemovedObj = JSON.parse(cfgRemoved.files['eval-config.json']);
  assert.equal(cfgRemovedObj.roots.pdk, undefined);
  assert.equal(cfgRemovedObj.roots.cells, undefined);
  assert.equal(cfgRemoved.files['__viewer_mounts_0/pdk_cells/u.lyk'], undefined);

  // #5 & #6 & Web export hint static verification in workbench.js.
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(wb.includes('function guardDesktopUnsaved('), 'workbench.js must define guardDesktopUnsaved');
  const patchFn = wb.slice(wb.indexOf('async function applyDesktopAssemblyPatch('), wb.indexOf('async function reloadWebAfterAssemblyChange('));
  assert.ok(patchFn.includes('guardDesktopUnsaved()'), 'applyDesktopAssemblyPatch must guard unsaved edits via confirmUnsaved');
  const addSpFn = wb.slice(wb.indexOf('async function addSearchPathFlow('), wb.indexOf('async function removeSearchPathFlow('));
  assert.ok(addSpFn.includes('nextWebSearchPathSeq++'), 'Web searchPaths must use unique auto-incrementing IDs');
  assert.ok(!addSpFn.includes('s.label === picked.label'), 'Web searchPaths must not overwrite duplicate-label directories');
  const expFn = wb.slice(wb.indexOf('async function exportEvalConfigFlow('), wb.indexOf('function syncAssemblyUi('));
  assert.ok(expFn.includes('webEvalConfigUsesVirtualPaths'), 'Web eval-config export must check virtual paths and show lightweight hint');
  const swFn = wb.slice(wb.indexOf('function switchEntry('), wb.indexOf('function openEntryDialog(') > 0 ? wb.indexOf('function openEntryDialog(') : wb.indexOf('function switchEntry(') + 2500);
  assert.ok(swFn.includes('applyWebPathResolutionToInput'), 'Web switchEntry must recompute PATH netlist resolution for the newly selected entry');
});

test('Web GDS PATH skips non-GDS files and multi-@entry netlists scope cleanly to active entry', async () => {
  const {
    project,
    drafts,
    extractEntryNetlists,
    applyWebGdsSearchPaths,
    resolveWebPathNetlists,
    buildWebAssembly
  } = await import('../ui/shells/wasm.js');

  // Item 1: applyWebGdsSearchPaths only materializes .gds / .gds2 / .gdsii (case-insensitive)
  // and skips large .sp / .scs / .cdl / .lyk files to avoid doubling memory toward the 8 MiB limit.
  const baseInput = project({ 'main.lyk': 'from __future__ import laylark_0_2\n' });
  const bigSp = new Uint8Array(64 * 1024);
  const gdsA = new Uint8Array([0, 6, 0, 2, 0, 5]);
  const gdsB = new Uint8Array([0, 6, 0, 2, 0, 6]);
  const gdsC = new Uint8Array([0, 6, 0, 2, 0, 7]);
  const filtered = applyWebGdsSearchPaths(baseInput, [
    {
      id: 'sp_mixed',
      label: 'mixed_lib',
      files: {
        'big.sp': bigSp,
        'model.scs': new Uint8Array([1, 2]),
        'lvs.cdl': new Uint8Array([3, 4]),
        'helper.lyk': new Uint8Array([5, 6]),
        'sub/cell.gds': gdsA,
        'alt.GDS2': gdsB,
        'top.gdsii': gdsC
      }
    },
    {
      id: 'sp_netlists_only',
      label: 'netlists_only',
      files: {
        'ota.sp': bigSp,
        'bias.cdl': new Uint8Array([9])
      }
    }
  ]);
  assert.deepEqual(filtered.gdsPaths, ['__viewer_gds_0/sp_mixed']);
  assert.deepEqual(filtered.files['__viewer_gds_0/sp_mixed/sub/cell.gds'], gdsA);
  assert.deepEqual(filtered.files['__viewer_gds_0/sp_mixed/alt.GDS2'], gdsB);
  assert.deepEqual(filtered.files['__viewer_gds_0/sp_mixed/top.gdsii'], gdsC);
  assert.equal(filtered.files['__viewer_gds_0/sp_mixed/big.sp'], undefined);
  assert.equal(filtered.files['__viewer_gds_0/sp_mixed/model.scs'], undefined);
  assert.equal(filtered.files['__viewer_gds_0/sp_mixed/lvs.cdl'], undefined);
  assert.equal(filtered.files['__viewer_gds_0/sp_mixed/helper.lyk'], undefined);
  assert.equal(filtered.files['__viewer_gds_0/sp_netlists_only/ota.sp'], undefined);

  // Item 2 (Web): Multi-@entry .lyk files scope netlist extraction and PATH resolution to the active entry.
  const multiSrc = [
    'from __future__ import laylark_0_2',
    'M1 = layer(1, 0)',
    'class T(BaseTech):',
    '    dbu = nm',
    '    grid = nm',
    '@entry(',
    '    tech=T,',
    '    dbu=nm,',
    '    grid=nm,',
    '    netlists={"sch": "a.sp", "shared": "common.sp"},',
    ')',
    'def entry_one():',
    '    s = netlist("sch").subckts["ota"]',
    '',
    '@entry(',
    '    tech=T,',
    '    dbu=nm,',
    '    grid=nm,',
    '    netlists={"sch": {"path": "b.sp", "roots": ["local"], "format": "spice"}, "shared": "common.sp"},',
    ')',
    'def entry_two():',
    '    s = netlist("sch").subckts["ota"]',
    ''
  ].join('\n');

  assert.deepEqual(extractEntryNetlists(multiSrc, 'entry_one'), [
    { name: 'sch', default_path: 'a.sp' },
    { name: 'shared', default_path: 'common.sp' }
  ]);
  assert.deepEqual(extractEntryNetlists(multiSrc, 'entry_two'), [
    { name: 'sch', default_path: 'b.sp', roots: ['local'], format: 'spice' },
    { name: 'shared', default_path: 'common.sp' }
  ]);
  // Unspecified entry_name with conflicting `sch` across multiple entries must omit `sch` (never guess via PATH),
  // while keeping unambiguously identical `shared`.
  assert.deepEqual(extractEntryNetlists(multiSrc, null), [
    { name: 'shared', default_path: 'common.sp' }
  ]);

  const webLib = {
    roots: [],
    searchPaths: [
      {
        id: 'sp_1',
        label: 'nl_path',
        files: {
          'a.sp': new TextEncoder().encode('.subckt ota a b\n.ends\n'),
          'b.sp': new TextEncoder().encode('.subckt ota_path a b\n.ends\n'),
          'common.sp': new TextEncoder().encode('.subckt com a b\n.ends\n')
        }
      }
    ]
  };
  const wsFiles = {
    'main.lyk': multiSrc,
    'local/b.sp': '.subckt ota_local a b\n.ends\n'
  };

  // Selecting entry_two respects local/b.sp and must NOT pull entry_one's a.sp from PATH.
  const inputE2 = { ...project(wsFiles), entryName: 'entry_two' };
  const resE2 = resolveWebPathNetlists(inputE2, multiSrc, webLib);
  assert.equal(resE2.unique.has('sch'), false, 'entry_two local/b.sp must win over PATH (must not pull entry_one a.sp)');
  assert.equal(resE2.unique.get('shared')?.rel, 'common.sp');
  const asmE2 = buildWebAssembly(inputE2, drafts(inputE2).modules, [], [], webLib);
  assert.equal(asmE2.netlists.find((n) => n.name === 'sch').source, 'workspace');
  assert.equal(asmE2.netlists.find((n) => n.name === 'sch').resolved_path, 'local/b.sp');

  // Selecting entry_one resolves a.sp from PATH.
  const inputE1 = { ...project(wsFiles), entryName: 'entry_one' };
  const resE1 = resolveWebPathNetlists(inputE1, multiSrc, webLib);
  assert.equal(resE1.unique.get('sch')?.rel, 'a.sp');

  // eval-config.json with entry_name: "entry_two" also scopes cleanly to entry_two.
  const cfgE2 = project({
    'eval-config.json': JSON.stringify({
      schema: 'laylark.eval_config',
      schema_version: '0.2',
      roots: { app: { path: '.' } },
      entry_root: 'app',
      entry_file: 'main.lyk',
      entry_name: 'entry_two'
    }),
    ...wsFiles
  });
  const resCfgE2 = resolveWebPathNetlists(cfgE2, multiSrc, webLib);
  assert.equal(resCfgE2.unique.has('sch'), false);

  // Unspecified entry_name must NOT guess conflicting `sch` from PATH.
  const inputNone = project(wsFiles);
  const resNone = resolveWebPathNetlists(inputNone, multiSrc, webLib);
  assert.equal(resNone.unique.has('sch'), false);
  assert.equal(resNone.unique.get('shared')?.rel, 'common.sp');
});

test('Resource library and assembly panels show delete controls, truncate long paths, collapse persistently, and scroll', () => {
  // 1. CSS regression assertions for delete visibility, flex truncation, and bounded scrolling.
  const css = readFileSync(new URL('../ui/workbench.css', import.meta.url), 'utf8');
  assert.match(
    css,
    /\.asm-row\s+\.lib-remove\s*\{[^}]*opacity:\s*0\.(?:[5-9]\d*|7\d*)/,
    '.asm-row .lib-remove must be visibly shown by default (not opacity: 0)'
  );
  assert.match(
    css,
    /\.asm-row:hover\s+\.lib-remove,\s*\.asm-row:focus-within\s+\.lib-remove\s*\{[^}]*opacity:\s*1\b/,
    '.asm-row hover/focus-within must elevate .lib-remove opacity to 1'
  );
  assert.match(
    css,
    /\.asm-row-top\s+\.asm-row-path\s*\{[^}]*flex:\s*1\b[^}]*min-width:\s*0\b/,
    '.asm-row-top .asm-row-path must set flex: 1 and min-width: 0 so long paths never push × offscreen'
  );
  assert.match(
    css,
    /\.asm-row-top\s+code\s*\{[^}]*min-width:\s*0\b/,
    '.asm-row-top code must set min-width: 0'
  );
  assert.match(
    css,
    /\.asm-list\s*\{[^}]*max-height:\s*180px;[^}]*overflow-y:\s*auto;/,
    '.asm-list must cap height and enable vertical scrolling'
  );
  assert.match(
    css,
    /\.reslib-list\s*\{[^}]*max-height:\s*168px;/,
    '.reslib-list must cap resource library lists at 168px'
  );
  assert.match(
    css,
    /\.asm-list\s*>\s*\.asm-row\s*\{[^}]*flex-shrink:\s*0;/,
    '.asm-list rows must not shrink vertically when overflowing'
  );

  // 2. DOM interaction test for explorer() assembly & resource library delete + persistent collapse.
  function makeEl(tag = 'div') {
    const attrs = new Map();
    const classes = new Set();
    const el = {
      tagName: tag.toUpperCase(),
      children: [],
      get childNodes() {
        return this.children;
      },
      textContent: '',
      value: '',
      title: '',
      type: '',
      hidden: false,
      disabled: false,
      dataset: {},
      style: {},
      onclick: null,
      ondblclick: null,
      get className() {
        return [...classes].join(' ');
      },
      set className(v) {
        classes.clear();
        for (const c of String(v || '').split(/\s+/).filter(Boolean)) classes.add(c);
      },
      classList: {
        add: (...cs) => cs.forEach((c) => classes.add(c)),
        remove: (...cs) => cs.forEach((c) => classes.delete(c)),
        contains: (c) => classes.has(c),
        toggle: (c, force) => {
          const on = force === undefined ? !classes.has(c) : !!force;
          if (on) classes.add(c);
          else classes.delete(c);
          return on;
        }
      },
      setAttribute(k, v) {
        attrs.set(k, String(v));
      },
      getAttribute(k) {
        return attrs.get(k) ?? null;
      },
      append(...nodes) {
        for (const n of nodes) {
          if (n && typeof n === 'object') this.children.push(n);
        }
      },
      prepend(...nodes) {
        this.children.unshift(...nodes.filter((n) => n && typeof n === 'object'));
      },
      replaceChildren(...nodes) {
        this.children = nodes.filter((n) => n && typeof n === 'object');
      },
      add(opt) {
        this.children.push(opt);
      },
      addEventListener() {},
      querySelector(sel) {
        return this.querySelectorAll(sel)[0] ?? null;
      },
      querySelectorAll(sel) {
        const out = [];
        const match = (n) => {
          if (sel.startsWith('.')) return n.classList?.contains(sel.slice(1));
          const attrM = sel.match(/^\[data-section-key="([^"]+)"\]$/);
          if (attrM) return n.dataset?.sectionKey === attrM[1];
          return n.tagName === sel.toUpperCase();
        };
        const walk = (n) => {
          for (const ch of n.children ?? []) {
            if (match(ch)) out.push(ch);
            walk(ch);
          }
        };
        walk(this);
        return out;
      }
    };
    return el;
  }

  const ids = [
    'editor', 'workspace', 'libraries', 'external', 'tabs', 'policy', 'position',
    'permission', 'editText', 'save', 'find', 'findStatus', 'counts', 'issues',
    'fold', 'problems', 'assemblyGroup', 'assemblyGroupToggle', 'assemblyGroupCount',
    'assemblyPanel', 'exportEvalConfigBtn', 'resourceLibraryGroup',
    'resourceLibraryGroupToggle', 'resourceLibraryGroupCount', 'resourceLibraryPanel',
    'addGdsBtn'
  ];
  const dom = Object.fromEntries(ids.map((id) => [id, makeEl()]));
  dom.assemblyGroupToggle.append(Object.assign(makeEl('span'), { className: 'asm-chev' }));
  dom.resourceLibraryGroupToggle.append(Object.assign(makeEl('span'), { className: 'asm-chev' }));

  const origDoc = globalThis.document;
  const origOption = globalThis.Option;
  globalThis.Option = class {
    constructor(text, value = text) {
      this.textContent = text;
      this.value = value;
    }
  };
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => dom[id] ?? null,
    querySelector: () => makeEl('svg'),
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag)
  };

  try {
    const makeView = ({ state }) => ({
      state,
      scrollDOM: { scrollTop: 0, scrollLeft: 0 },
      contentDOM: { blur() {} },
      focus() {},
      requestMeasure() {},
      setState(s) {
        this.state = s;
      },
      dispatch(spec) {
        const tr = this.state.update(spec);
        this.state = tr.state;
      }
    });
    const ed = explorer(() => {}, { activate() {}, visible: () => true, onLayout() {} }, true, true, makeView);

    const removedPaths = [];
    const removedRoots = [];
    let addPathCount = 0;
    let addRootCount = 0;
    let exportCount = 0;
    const handlers = {
      onAddResourceRoot: () => addRootCount++,
      onRemoveResourceRoot: (k) => removedRoots.push(k),
      onAddSearchPath: () => addPathCount++,
      onRemoveSearchPath: (k) => removedPaths.push(k),
      onExportEvalConfig: () => exportCount++
    };
    const assembly = {
      kind: 'file',
      can_export_config: true,
      can_patch_mounts: true,
      can_patch_netlists: true,
      entry: { root: 'workspace', file: 'main.lyk', entry_name: 'main' },
      mounts: [{ key: 'pdk', slot: 'pdk', path: 'Z:\\mock\\pdk', source: 'manual' }],
      missing_mounts: [],
      netlists: [{ name: 'sch', declared_path: 'ota.sp', resolved_path: 'Z:\\mock\\nl\\ota.sp', source: 'path' }],
      gds_search_paths: [{ path: 'Z:\\mock\\gds_dir', source: 'library' }]
    };
    const longSp = 'Z:\\very\\long\\synthetic\\workspace\\nested\\shared\\netlists_dir_alpha';
    const desktopLib = {
      roots: [
        { id: 'root_pdk', label: 'mock_pdk', path: 'Z:\\mock\\pdk', slots: ['pdk'] },
        { id: 'root_std', label: 'mock_std', path: 'Z:\\mock\\std', slots: ['std'] }
      ],
      searchPaths: [longSp, 'Z:\\mock\\nl_beta']
    };

    ed.setAssemblyState(assembly, desktopLib, handlers);
    assert.equal(dom.resourceLibraryGroupCount.textContent, '(4)');
    assert.equal(dom.assemblyGroupCount.textContent, '(3)');

    // Delete buttons in both registered roots and Desktop string searchPaths invoke their callbacks cleanly.
    const sections = dom.resourceLibraryPanel.children;
    assert.equal(sections.length, 2);
    const rootRemoveBtns = sections[0].querySelectorAll('.lib-remove');
    const pathRemoveBtns = sections[1].querySelectorAll('.lib-remove');
    assert.equal(rootRemoveBtns.length, 2);
    assert.equal(pathRemoveBtns.length, 2);
    rootRemoveBtns[0].onclick();
    pathRemoveBtns[0].onclick();
    assert.deepEqual(removedRoots, ['root_pdk']);
    assert.deepEqual(removedPaths, [longSp]);

    // Web object searchPaths pass their unique ID (`sp_1` / `sp_2`) to onRemoveSearchPath.
    const webLib = {
      roots: [{ id: 'web_root_1', label: 'web_pdk', path: 'web_pdk', slots: [] }],
      searchPaths: [
        { id: 'sp_1', label: 'netlists', files: {} },
        { id: 'sp_2', label: 'netlists', files: {} }
      ]
    };
    ed.setAssemblyState(assembly, webLib, handlers);
    const webPathBtns = dom.resourceLibraryPanel.children[1].querySelectorAll('.lib-remove');
    assert.equal(webPathBtns.length, 2);
    webPathBtns[1].onclick();
    assert.deepEqual(removedPaths, [longSp, 'sp_2']);

    // Clicking `+ Add…` and `Export eval-config.json…` must NOT collapse their sections.
    dom.exportEvalConfigBtn.onclick();
    assert.equal(exportCount, 1);
    assert.equal(dom.assemblyPanel.hidden, false);
    const addBtns = dom.resourceLibraryPanel.querySelectorAll('.lib-mount-btn');
    assert.equal(addBtns.length, 2);
    addBtns[0].onclick();
    addBtns[1].onclick();
    assert.equal(addRootCount, 1);
    assert.equal(addPathCount, 1);
    assert.equal(dom.resourceLibraryPanel.children[0].querySelector('.asm-list').hidden, false);
    assert.equal(dom.resourceLibraryPanel.children[1].querySelector('.asm-list').hidden, false);

    // Collapsing a subsection (`reslib:searchPaths`) hides its list and survives subsequent setAssemblyState rerenders.
    const spToggle = dom.resourceLibraryPanel.querySelector('[data-section-key="reslib:searchPaths"]');
    assert.ok(spToggle);
    assert.equal(spToggle.getAttribute('aria-expanded'), 'true');
    spToggle.onclick();
    assert.equal(dom.resourceLibraryPanel.children[1].querySelector('.asm-list').hidden, true);
    assert.equal(
      dom.resourceLibraryPanel.querySelector('[data-section-key="reslib:searchPaths"]').getAttribute('aria-expanded'),
      'false'
    );

    // Collapsing top-level `#assemblyGroup` hides `#assemblyPanel` and persists across rerender.
    dom.assemblyGroupToggle.onclick();
    assert.equal(dom.assemblyPanel.hidden, true);
    assert.equal(dom.assemblyGroupToggle.getAttribute('aria-expanded'), 'false');
    assert.equal(dom.assemblyGroup.classList.contains('collapsed'), true);

    // Re-calling setAssemblyState (e.g. after add/remove path or reload) must preserve both collapsed states.
    ed.setAssemblyState(assembly, desktopLib, handlers);
    assert.equal(dom.assemblyPanel.hidden, true, 'collapsed #assemblyGroup must remain collapsed after rerender');
    assert.equal(
      dom.resourceLibraryPanel.children[1].querySelector('.asm-list').hidden,
      true,
      'collapsed searchPaths subsection must remain collapsed after rerender'
    );
    assert.equal(
      dom.resourceLibraryPanel.children[0].querySelector('.asm-list').hidden,
      false,
      'uncollapsed roots subsection must stay expanded'
    );

    // Clicking toggles again expands them cleanly.
    dom.assemblyGroupToggle.onclick();
    assert.equal(dom.assemblyPanel.hidden, false);
    dom.resourceLibraryPanel.querySelector('[data-section-key="reslib:searchPaths"]').onclick();
    assert.equal(dom.resourceLibraryPanel.children[1].querySelector('.asm-list').hidden, false);
  } finally {
    globalThis.document = origDoc;
    globalThis.Option = origOption;
  }
});
