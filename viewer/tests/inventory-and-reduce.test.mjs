import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Serve } from '../ui/shells/serve.js';
import { Desktop } from '../ui/shells/desktop.js';
import { inventory, assemble } from '../ui/render/scene.js';
import {
  createArtifactsHydrator,
  createScheduler,
  occurrence,
  hasUnsupportedBitmapTransforms,
  collectLocalPages,
  createOrdinalMatcher,
  pickLayerBatches,
  comparePickHits
} from '../ui/render/queries.js';
import { Renderer } from '../ui/render/renderer.js';
import { WebGLRenderer } from '../ui/render/webgl.js';
import { publish } from '../ui/render/lldb.js';
import { inspector } from '../ui/render/inspector.js';
import { commands } from '../ui/render/commands.js';
import { Session } from '../ui/shells/session.js';

function jsonRes(obj) {
  return {
    ok: true,
    status: 200,
    headers: { get: () => 'application/json' },
    json: async () => obj,
    text: async () => JSON.stringify(obj),
    arrayBuffer: async () => new Uint8Array().buffer
  };
}

function binRes(bytes) {
  const arr = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  return {
    ok: true,
    status: 200,
    headers: { get: () => 'application/octet-stream' },
    arrayBuffer: async () => arr.buffer.slice(arr.byteOffset, arr.byteOffset + arr.byteLength)
  };
}

test('Serve.snapshot() fetches /inventory and skips /record and /gds when load.has_inventory is true', async () => {
  const requested = [];
  const serve = new Serve(async (url) => {
    const path = url.replace(/^\//, '');
    requested.push(path);
    if (path === 'status') return jsonRes({ generation: '1', base: 'a'.repeat(64), recorded_base: 'a'.repeat(64), stale: false });
    if (path === 'load') return jsonRes({ modules: [], entry: -1, entry_name: null, readonly_gds: true, has_inventory: true, gds_bytes: 2_500_000_000 });
    if (path === 'manifest') return jsonRes({ logical_roots: [{ logical_root_id: 'TOP' }] });
    if (path === 'report') return jsonRes({ status: 'ok', completed: true, diagnostics: [] });
    if (path === 'evidence') return jsonRes({ effective_dbu_um: { num: '1', den: '1000' }, effective_grid_um: { num: '1', den: '1000' } });
    if (path === 'inventory') return jsonRes({ roots: [1], layers: [[1, 0]], nonD4: 0, fractionalArrays: 0, maxArray: 1, largeArrays: 0, structs: [] });
    throw new Error(`Unexpected request for ${path}`);
  });
  const snap = await serve.snapshot();
  assert.ok(requested.includes('inventory'));
  assert.ok(!requested.includes('record'), 'must not fetch /record when has_inventory is true');
  assert.ok(!requested.includes('gds'), 'must not fetch /gds when has_inventory is true');
  assert.deepEqual(snap.inventory.roots, [1]);
});

test('Serve.snapshot() keeps /record and /gds path when has_inventory is absent', async () => {
  const requested = [];
  const serve = new Serve(async (url) => {
    const path = url.replace(/^\//, '');
    requested.push(path);
    if (path === 'status') return jsonRes({ generation: '1' });
    if (path === 'load') return jsonRes({ modules: [], entry: 0, entry_name: 'main' });
    if (path === 'manifest' || path === 'report' || path === 'evidence') return jsonRes({});
    if (path === 'record' || path === 'gds') return binRes([1, 2, 3, 4]);
    throw new Error(`Unexpected request for ${path}`);
  });
  const snap = await serve.snapshot();
  assert.ok(requested.includes('record'));
  assert.ok(requested.includes('gds'));
  assert.ok(!requested.includes('inventory'));
  assert.equal(snap.record.length, 4);
  assert.equal(snap.gds.length, 4);
});

test('Desktop.snapshot() fetches inventory and skips record/gds when has_inventory is true', async () => {
  const called = [];
  const d = new Desktop(
    async (cmd, args) => {
      if (cmd === 'load_settings') return { values: { recentFiles: [] } };
      if (cmd === 'open_target') {
        return { path: '/tmp/mpw.gds', resolvedPath: '/tmp/mpw.gds', folder: '/tmp', displayName: 'mpw.gds', kind: 'gds' };
      }
      if (cmd === 'core_call') {
        called.push(args.path);
        if (args.path === 'control') {
          const req = JSON.parse(args.body);
          return { op: 'reply', request: req.request, revision: '1', view: '1', planes: 511 };
        }
        if (args.path === 'status') return { generation: '1', base: 'a'.repeat(64), recorded_base: 'a'.repeat(64), stale: false };
        if (args.path === 'load') return { modules: [], entry: -1, entry_name: null, readonly_gds: true, has_inventory: true, gds_bytes: 380_000_000 };
        if (args.path === 'manifest' || args.path === 'report' || args.path === 'evidence') return {};
        if (args.path === 'inventory') return { roots: [1], layers: [[1, 0]], structs: [] };
        throw new Error(`Unexpected desktop core_call: ${args.path}`);
      }
      return null;
    },
    async () => () => {}
  );
  await d.openTarget('/tmp/mpw.gds');
  const snap = await d.snapshot();
  assert.ok(called.includes('inventory'));
  assert.ok(!called.includes('record'));
  assert.ok(!called.includes('gds'));
  assert.deepEqual(snap.inventory.roots, [1]);
});

test('Serve.snapshot() defers heavy /manifest /report /evidence when load.deferred_artifacts is true and hydrates them cleanly', async () => {
  const requested = [];
  const serve = new Serve(async (url) => {
    const path = url.replace(/^\//, '');
    requested.push(path);
    if (path === 'status') return jsonRes({ generation: '2', base: 'b'.repeat(64), recorded_base: 'b'.repeat(64), stale: false });
    if (path === 'load') {
      return jsonRes({
        modules: [{ root: 'main', file: 'top.lyk', path: 'top.lyk', exports: [] }],
        entry: 0,
        entry_name: 'main',
        has_inventory: true,
        deferred_artifacts: true,
        gds_bytes: 32_000_000,
        meta: {
          logical_roots: ['TOP'],
          effective_dbu_um: { num: '1', den: '1000', text: '0.001' },
          effective_grid_um: { num: '1', den: '1000', text: '0.001' },
          bound_tech_impl: null,
          source_inputs: { roots: [], sources: [{ root: 'main', file: 'top.lyk', md5: '0'.repeat(32) }], netlists: [], external_gds: [] },
          has_connectivity: true
        }
      });
    }
    if (path === 'inventory') return jsonRes({ roots: [1], layers: [[1, 0]], structs: [] });
    if (path === 'manifest') return jsonRes({ schema: 'm', logical_roots: [{ logical_root_id: 'TOP' }], master_count: 1, masters: [] });
    if (path === 'report') return jsonRes({ status: 'ok', completed: true, diagnostics: [], warnings: {} });
    if (path === 'evidence') return jsonRes({ schema: 'e', effective_dbu_um: { num: '1', den: '1000' }, logical_roots: [{ logical_root_id: 'TOP' }] });
    throw new Error(`Unexpected request for ${path}`);
  });
  const snap = await serve.snapshot();
  assert.equal(snap.deferredArtifacts, true);
  assert.ok(requested.includes('inventory'));
  assert.ok(!requested.includes('manifest'), 'initial snapshot must defer /manifest');
  assert.ok(!requested.includes('evidence'), 'initial snapshot must defer /evidence');
  assert.ok(!requested.includes('report'), 'initial snapshot must defer /report');
  assert.deepEqual(snap.manifest.logical_roots, [{ logical_root_id: 'TOP' }]);

  const full = await serve.hydrateArtifacts(snap);
  assert.equal(full.manifest.schema, 'm');
  assert.equal(full.evidence.schema, 'e');
  assert.equal(full.report.status, 'ok');
});

test('Desktop.snapshot() defers heavy artifacts when load.deferred_artifacts is true and rejects stale hydration', async () => {
  const called = [];
  let gen = '1';
  const d = new Desktop(
    async (cmd, args) => {
      if (cmd === 'load_settings') return { values: { recentFiles: [] } };
      if (cmd === 'open_target') {
        return { path: '/tmp/top.lyk', resolvedPath: '/tmp/top.lyk', folder: '/tmp', displayName: 'top.lyk', kind: 'file' };
      }
      if (cmd === 'core_call') {
        called.push(args.path);
        if (args.path === 'control') {
          const req = JSON.parse(args.body);
          return { op: 'reply', request: req.request, revision: gen, view: '1', planes: 511 };
        }
        if (args.path === 'status') return { generation: gen, base: 'a'.repeat(64), recorded_base: 'a'.repeat(64), stale: false };
        if (args.path === 'load') {
          return {
            modules: [],
            entry: 0,
            entry_name: 'main',
            has_inventory: true,
            deferred_artifacts: true,
            gds_bytes: 24_000_000,
            meta: {
              logical_roots: ['CHIP'],
              effective_dbu_um: { num: '1', den: '1000', text: '0.001' },
              effective_grid_um: { num: '1', den: '1000', text: '0.001' }
            }
          };
        }
        if (args.path === 'inventory') return { roots: [1], layers: [[1, 0]], structs: [] };
        if (args.path === 'manifest' || args.path === 'report' || args.path === 'evidence') return { hydrated: args.path };
        throw new Error(`Unexpected desktop core_call: ${args.path}`);
      }
      return null;
    },
    async () => () => {}
  );
  await d.openTarget('/tmp/top.lyk');
  const snap = await d.snapshot();
  assert.equal(snap.deferredArtifacts, true);
  assert.ok(!called.includes('manifest') && !called.includes('evidence') && !called.includes('report'));
  const hydrated = await d.hydrateArtifacts(snap);
  assert.equal(hydrated.manifest.hydrated, 'manifest');
  assert.equal(hydrated.evidence.hydrated, 'evidence');
  assert.equal(hydrated.report.hydrated, 'report');

  gen = '2';
  await assert.rejects(() => d.hydrateArtifacts(snap), /Recording changed during artifact hydration/);
});

test('createArtifactsHydrator survives cloneSceneShell redraws, yields to priority-1/exclusive check without deadlock, drops stale file switches, and retries after error', async () => {
  const scheduler = createScheduler();
  let inFlight = 0;
  let maxInFlight = 0;
  let releaseEvidence;
  const evidenceGate = new Promise((r) => { releaseEvidence = r; });
  const requested = [];
  let failOnce = false;
  let gen = '1';

  const serve = new Serve(async (url) => {
    const path = url.replace(/^\//, '');
    requested.push(path);
    inFlight += 1;
    maxInFlight = Math.max(maxInFlight, inFlight);
    try {
      if (path === 'status') return jsonRes({ generation: gen });
      if (path === 'manifest') {
        if (failOnce) throw new Error('transient manifest failure');
        return jsonRes({ schema: 'm', logical_roots: [{ logical_root_id: 'TOP' }], master_count: 1, masters: [] });
      }
      if (path === 'report') return jsonRes({ status: 'ok', completed: true, diagnostics: [], warnings: {} });
      if (path === 'evidence') {
        await evidenceGate;
        return jsonRes({ schema: 'e', effective_dbu_um: { num: '1', den: '1000' }, logical_roots: [{ logical_root_id: 'TOP' }] });
      }
      if (path === 'check') return jsonRes({ completed: true, tops: [] });
      throw new Error(`Unexpected request ${path}`);
    } finally {
      inFlight -= 1;
    }
  });

  // Scene reference starts as initial scene; simulate pan/zoom `cloneSceneShell` replacing object identity!
  let scene = { recordingId: 'recA', generation: '1', revision: 1, tiles: [] };
  const keyOf = (s) => (s ? `${s.recordingId}:${s.generation}:${s.revision}` : null);
  const states = [];
  let hydratedCount = 0;
  const hydrator = createArtifactsHydrator({
    scheduler,
    hydrate: (snap, step) => serve.hydrateArtifacts(snap, step),
    getRecordingKey: () => keyOf(scene),
    onStateChange: (s) => states.push(s),
    onHydrated: () => { hydratedCount += 1; }
  });

  const snap1 = { status: { generation: '1' }, deferredArtifacts: true };
  const h1 = hydrator.start(snap1, keyOf(scene));

  // Wait until /evidence is blocked on evidenceGate, then simulate pan/zoom `cloneSceneShell` AND
  // an exclusive check() running while hydration is mid-flight (must never deadlock!).
  await new Promise((r) => setTimeout(r, 10));
  scene = { ...scene, tiles: ['redrawn'] };
  const checkPromise = scheduler.exclusive(async () => {
    // Runs on lane 0 while evidence step finishes or before status step starts; must never await h1!
    return 'check-done';
  });
  releaseEvidence();
  assert.equal(await checkPromise, 'check-done');
  assert.equal(await h1, true);
  assert.equal(maxInFlight, 1, 'hydration steps must keep strictly 1 request in flight via scheduler.step(3)');
  assert.equal(hydrator.state, 'ready');
  assert.equal(hydratedCount, 1);
  assert.equal(snap1.deferredArtifacts, false);
  assert.equal(snap1.evidence.schema, 'e');

  // Switch to a new recording while an older hydration is queued: stale steps must short-circuit
  // before issuing /report or /evidence and must NEVER overwrite the new recording's state!
  let releaseSwitchManifest;
  const switchGate = new Promise((r) => { releaseSwitchManifest = r; });
  const switchCalls = [];
  const slowServe = new Serve(async (url) => {
    const path = url.replace(/^\//, '');
    switchCalls.push(path);
    if (path === 'manifest') {
      await switchGate;
      return jsonRes({ schema: 'old-m' });
    }
    return jsonRes({ generation: '2' });
  });
  scene = { recordingId: 'recB', generation: '2', revision: 2 };
  const snapOld = { status: { generation: '2' }, deferredArtifacts: true };
  const hOld = createArtifactsHydrator({
    scheduler,
    hydrate: (snap, step) => slowServe.hydrateArtifacts(snap, step),
    getRecordingKey: () => keyOf(scene),
    onStateChange: (s) => states.push('sw:' + s),
    onHydrated: () => { hydratedCount += 100; }
  });
  const oldTask = hOld.start(snapOld, keyOf(scene));
  await new Promise((r) => setTimeout(r, 10));
  // User switches to recC before old manifest completes!
  scene = { recordingId: 'recC', generation: '3', revision: 3 };
  hOld.reset();
  releaseSwitchManifest();
  assert.equal(await oldTask, false);
  assert.equal(hOld.state, 'idle');
  assert.equal(hydratedCount, 1, 'stale hydration must never fire onHydrated for superseded recording');
  assert.deepEqual(switchCalls, ['manifest'], 'stale hydration must abort before fetching /report or /evidence');

  // Failure + retry path: transient error moves state to error; retry() succeeds cleanly.
  gen = '4';
  scene = { recordingId: 'recD', generation: '4', revision: 4 };
  failOnce = true;
  const snapRetry = { status: { generation: '4' }, deferredArtifacts: true };
  assert.equal(await hydrator.start(snapRetry, keyOf(scene)), false);
  assert.equal(hydrator.state, 'error');
  failOnce = false;
  assert.equal(await hydrator.retry(), true);
  assert.equal(hydrator.state, 'ready');
  assert.equal(snapRetry.manifest.schema, 'm');

  // Verify workbench.js invariants against regressions.
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(wb.includes('createArtifactsHydrator'), 'workbench.js must use createArtifactsHydrator');
  assert.ok(!wb.includes('await artifactsPromise'), 'check() must never await artifactsPromise inside scheduler.exclusive');
  assert.ok(wb.includes('if (!force && !el(\'summaryModal\')?.open) return;'), 'syncSummaryModal must skip JSON.stringify while modal is closed');
  assert.ok(wb.includes('if (!stale && !dirty) {\n        editor.diagnostics('), 'hydration completion must not overwrite stale/dirty diagnostics');
});

test('inventory() hydrates compact /inventory JSON with sparse structs, AREF vectors, BigInt exact fields, and refsOnDisk', () => {
  const prebuilt = {
    roots: [1],
    layers: [[1, 0], [2, 0]],
    nonD4: 0,
    fractionalArrays: 0,
    maxArray: 10000,
    largeArrays: 1,
    structs: [
      {
        node: 1,
        name: 'TOP',
        segment: '1'.repeat(64),
        bbox: [0, 0, 10000, 10000],
        ownBbox: [0, 0, 100, 100],
        pages: 1,
        ranges: [[0, 10]],
        physical: { '0': ['1,0'] },
        refsOnDisk: false,
        refCount: 2,
        refs: [
          {
            ordinal: '5',
            s: 2,
            strans: 0,
            origin: [100, 200],
            mag: 1,
            magExact: '1',
            angle: 90,
            angleExact: '90',
            cols: 2,
            rows: 3,
            arefPoints: [[100, 200], [300, 200], [100, 800]]
          },
          {
            ordinal: '6',
            s: 3,
            strans: 0,
            origin: [0, 0],
            mag: 1.5,
            magExact: null,
            angle: 0,
            angleExact: '0'
          }
        ]
      },
      {
        node: 2,
        name: 'LEAF',
        segment: '2'.repeat(64),
        bbox: [0, 0, 50, 50],
        ownBbox: [0, 0, 50, 50],
        pages: 1,
        ranges: [[0, 0]],
        physical: { '0': ['2,0'] },
        refsOnDisk: false,
        refCount: 0,
        refs: []
      },
      {
        node: 3,
        name: 'DENSE_ARRAY',
        segment: '3'.repeat(64),
        bbox: [0, 0, 9000, 9000],
        ownBbox: null,
        pages: 0,
        ranges: [],
        physical: {},
        refsOnDisk: true,
        refCount: 500000,
        refs: []
      }
    ]
  };

  const scene = inventory({ inventory: prebuilt });
  assert.equal(scene.hasInventory, true);
  assert.equal(scene.refsOnDisk, true);
  assert.deepEqual(scene.roots, [1]);
  assert.deepEqual(scene.layers, [{ ld: [1, 0] }, { ld: [2, 0] }]);
  assert.equal(scene.structs[0], undefined, 'structs must be sparsely indexed by node id');
  assert.equal(scene.structs[1].name, 'TOP');
  assert.ok(scene.structs[1].physical instanceof Map);
  assert.equal(scene.structs[1].physical.get(0).has('1,0'), true);
  assert.deepEqual(scene.structs[1].anchor, [0, 0]);
  assert.equal(scene.structs[1].refs.length, 2);

  const aref = scene.structs[1].refs[0];
  assert.equal(aref.src, '1/5');
  assert.equal(aref.magExact, 1n);
  assert.equal(aref.angleExact, 90n);
  assert.equal(aref.transformed, true);
  assert.deepEqual(aref.dc, [100, 0]);
  assert.deepEqual(aref.dr, [0, 200]);
  assert.equal(aref.unsupportedBitmap, false);

  const scaled = scene.structs[1].refs[1];
  assert.equal(scaled.magExact, null);
  assert.equal(scaled.unsupportedBitmap, true);
  assert.equal(hasUnsupportedBitmapTransforms(scene), true);

  const dense = scene.structs[3];
  assert.equal(dense.refsOnDisk, true);
  assert.equal(dense.refCount, 500000);
  assert.deepEqual(dense.bbox, [0, 0, 9000, 9000]);

  // Verify empty placeholder sets from per-layer Reduce / hidden-layer skip assemble cleanly.
  const assembled = assemble(scene, [
    { begin: { target: 'tiles' }, blocks: [] },
    { begin: { target: 'tiles' }, blocks: [] }
  ]);
  assert.equal(assembled.tiles.length, 0);
});

test('hasUnsupportedBitmapTransforms checks inventoryMeta when refsOnDisk is true', () => {
  const mk = (nonD4, fractionalArrays) =>
    inventory({
      inventory: {
        roots: [1],
        layers: [[1, 0]],
        nonD4,
        fractionalArrays,
        maxArray: 1,
        largeArrays: 0,
        structs: [
          {
            node: 1,
            name: 'BIG',
            segment: 'a'.repeat(64),
            bbox: [0, 0, 100, 100],
            ownBbox: null,
            pages: 0,
            ranges: [],
            physical: {},
            refsOnDisk: true,
            refCount: 200000,
            refs: []
          }
        ]
      }
    });
  assert.equal(hasUnsupportedBitmapTransforms(mk(0, 0)), false);
  assert.equal(hasUnsupportedBitmapTransforms(mk(2, 0)), true);
  assert.equal(hasUnsupportedBitmapTransforms(mk(0, 1)), true);
});

test('occurrence() preserves hit.layers and Renderer visibleHit()/visibleNode() support compact /inventory and refsOnDisk', () => {
  const scene = inventory({
    inventory: {
      roots: [1],
      layers: [[1, 0], [2, 0]],
      nonD4: 0,
      fractionalArrays: 0,
      maxArray: 1,
      largeArrays: 0,
      structs: [
        {
          node: 1,
          name: 'TOP',
          segment: 'a'.repeat(64),
          bbox: [0, 0, 1000, 1000],
          ownBbox: [0, 0, 100, 100],
          pages: 1,
          ranges: [[0, 1]],
          physical: { '0': ['1,0'] },
          refsOnDisk: false,
          refCount: 1,
          refs: [{ ordinal: '0', s: 2, strans: 0, origin: [10, 20], mag: 1, magExact: '1', angle: 0, angleExact: '0' }]
        },
        {
          node: 2,
          name: 'DISK_SUB',
          segment: 'b'.repeat(64),
          bbox: [0, 0, 500, 500],
          ownBbox: null,
          pages: 0,
          ranges: [],
          physical: {},
          refsOnDisk: true,
          refCount: 120000,
          refs: []
        }
      ]
    }
  });

  const hit = {
    root: 0,
    node: 2,
    ordinal: '7',
    kind: 'el',
    layers: [[2, 0]],
    path: [{ owner: 1, element: '0', child: 2, col: 0, row: 0 }]
  };
  const occ = occurrence(scene, hit, 0, {
    kind: 'boundary',
    dimensions: { min: ['0', '0'], max: ['10', '10'] },
    points: [[0, 0]]
  });
  assert.deepEqual(occ.layers, [[2, 0]]);

  // Construct lightweight prototype-bound renderer stub to exercise visibleHit / visibleNode / drawnNode directly.
  const r = Object.create(Renderer.prototype);
  r.scene = scene;
  r.vis = [true, true];
  r.maxDepth = null;
  r.visibleNodes = null;
  r.drawnNodes = null;

  assert.equal(r.visibleNode(2), true, 'refsOnDisk node must be visible when at least one layer is visible');
  assert.equal(r.visibleHit(occ), true, 'compact inventory element hit on visible layer 2/0 must pass visibleHit');

  // Hide layer 2/0 while keeping layer 1/0 visible -> element hit on 2/0 must now be filtered out,
  // while disk-backed instance node 2 stays visible because layer 1/0 is still visible.
  r.vis = [true, false];
  r.visibleNodes = null;
  assert.equal(r.visibleHit(occ), false, 'compact inventory element hit on hidden layer 2/0 must fail visibleHit');
  assert.equal(r.visibleNode(2), true, 'refsOnDisk node remains visible while another layer is visible');

  // Hide all layers -> refsOnDisk node becomes invisible.
  r.vis = [false, false];
  r.visibleNodes = null;
  assert.equal(r.visibleNode(2), false, 'refsOnDisk node must be hidden when zero layers are visible');
});

test('workbench.js implements per-layer Reduce tolerance, hidden-layer skipping, and readonlyGds desktop menu sync', () => {
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(wb.includes('const reducedLayers = [];'), 'draw() must collect per-layer Reduce failures without aborting frame');
  assert.ok(wb.includes('当前区域实例过多，请放大查看'), 'draw() must show full-Reduce zoom-in banner');
  assert.ok(wb.includes('当前区域部分极密图层'), 'draw() must show partial-Reduce dense-layer banner');
  assert.ok(wb.includes('canSkipHidden ? isLayerShown') && wb.includes('.filter(shown)'), 'draw() must skip hidden layers on inventory scenes');
  assert.ok(wb.includes('readonlyGds = !!scene?.readonlyGds'), 'syncDesktopMenu must forward readonlyGds');

  const panels = readFileSync(new URL('../ui/render/panels.js', import.meta.url), 'utf8');
  assert.ok(panels.includes('cell.refsOnDisk') && panels.includes('disk bitmap'), 'hierarchy() must label refsOnDisk nodes clearly');
});

test('P1 #2: occurrence() degrades cleanly on refsOnDisk placements without throwing, while keeping strict check on resident cells', () => {
  const scene = inventory({
    inventory: {
      roots: [1],
      layers: [[1, 0]],
      nonD4: 0,
      fractionalArrays: 0,
      maxArray: 1,
      largeArrays: 0,
      structs: [
        {
          node: 1,
          name: 'BIG_DISK',
          segment: 'a'.repeat(64),
          bbox: [0, 0, 100000, 100000],
          ownBbox: null,
          pages: 0,
          ranges: [],
          physical: {},
          refsOnDisk: true,
          refCount: 60000,
          refs: []
        },
        {
          node: 2,
          name: 'LEAF',
          segment: 'b'.repeat(64),
          bbox: [0, 0, 10, 10],
          ownBbox: [0, 0, 10, 10],
          pages: 1,
          ranges: [[0, 0]],
          physical: { '0': ['1,0'] },
          refsOnDisk: false,
          refCount: 0,
          refs: []
        },
        {
          node: 3,
          name: 'RESIDENT',
          segment: 'c'.repeat(64),
          bbox: [0, 0, 100, 100],
          ownBbox: null,
          pages: 0,
          ranges: [],
          physical: {},
          refsOnDisk: false,
          refCount: 0,
          refs: []
        }
      ]
    }
  });

  // Hit through a refsOnDisk owner -> returns valid occurrence with diskPlacement: true, m: null, wb: null!
  const diskHit = {
    root: 0,
    node: 2,
    ordinal: '0',
    kind: 'el',
    layers: [[1, 0]],
    path: [{ owner: 1, element: '42', child: 2, col: null, row: null }]
  };
  const occ = occurrence(scene, diskHit, 0, {
    kind: 'rectangle',
    dimensions: { min: ['0', '0'], max: ['10', '10'], width: '10', height: '10' },
    points: [[0, 0]]
  });
  assert.equal(occ.diskPlacement, true);
  assert.equal(occ.m, null);
  assert.equal(occ.wb, null);
  assert.equal(occ.si, 2);
  assert.equal(occ.el, '0');
  assert.deepEqual(occ.layers, [[1, 0]]);

  // Renderer must not dim the whole screen for a diskPlacement selection with no matrix, and must not throw on text sel with m=null.
  const r = Object.create(Renderer.prototype);
  r.sel = occ;
  r.lineHl = null;
  assert.equal(r.hasHighlight(), false);

  // Hit through a non-refsOnDisk owner with missing placement -> STILL throws 'Unknown placement'!
  const badHit = {
    root: 0,
    node: 2,
    ordinal: '0',
    kind: 'el',
    layers: [[1, 0]],
    path: [{ owner: 3, element: '99', child: 2, col: null, row: null }]
  };
  assert.throws(() => occurrence(scene, badHit, 0, null), /Unknown placement/);
});

test('P1 #4: assemble() includes delivered page numbers in geometryKey so equal-count pages never collide', () => {
  const mkScene = () =>
    inventory({
      inventory: {
        roots: [1],
        layers: [[1, 0]],
        nonD4: 0,
        fractionalArrays: 0,
        maxArray: 1,
        largeArrays: 0,
        structs: [
          {
            node: 1,
            name: 'PAGED',
            segment: 'd'.repeat(64),
            bbox: [0, 0, 1000, 1000],
            ownBbox: [0, 0, 1000, 1000],
            pages: 2,
            ranges: [[0, 1], [2, 3]],
            physical: { '0': ['1,0'], '1': ['1,0'] },
            refsOnDisk: false,
            refCount: 0,
            refs: []
          }
        ]
      }
    });

  const block0 = {
    family: 0,
    kind: 0,
    node: 1,
    page: 0,
    stride: 4,
    ordinals: ['0', '1'],
    xy: new Int32Array([0, 0, 10, 10, 20, 0, 30, 10]),
    labels: []
  };
  const block1 = {
    family: 0,
    kind: 0,
    node: 1,
    page: 1,
    stride: 4,
    ordinals: ['2', '3'],
    xy: new Int32Array([500, 0, 510, 10, 520, 0, 530, 10]),
    labels: []
  };

  const s0 = assemble(mkScene(), [{ begin: { target: 'vectors' }, blocks: [block0] }]);
  const s1 = assemble(mkScene(), [{ begin: { target: 'vectors' }, blocks: [block1] }]);
  const s01 = assemble(mkScene(), [{ begin: { target: 'vectors' }, blocks: [block1, block0] }]);

  const tile = {begin:{target:'tiles'},blocks:[{family:1,kind:0}]};
  const mixed = assemble(mkScene(), [{begin:{target:'vectors'},blocks:[block0]},tile]);
  assert.equal(mixed.geometryKey,s0.geometryKey);
  const merged = assemble(mkScene(), [{begin:{target:'vectors'},blocks:[]},tile],s0);
  assert.equal(merged.geometryKey,s0.geometryKey);
  assert.equal(merged.structs[1].layers[0],s0.structs[1].layers[0]);
  assert.ok(s0.geometryKey && s1.geometryKey && s01.geometryKey);
  assert.notEqual(s0.geometryKey, s1.geometryKey, 'Page 0 and Page 1 with identical element counts must have distinct geometryKey');
  assert.notEqual(s0.geometryKey, s01.geometryKey);
  assert.notEqual(s1.geometryKey, s01.geometryKey);
});

test('P1 #3: lldb.js publish() and Session.displayPage() enforce Target::Page protocol strictly', async () => {
  function encodeRectBlock(node, page, layer = [1, 0]) {
    const buf = new ArrayBuffer(56 + 8 + 16);
    const dv = new DataView(buf);
    const bytes = new Uint8Array(buf);
    dv.setUint32(0, 0x42444c4c, true);
    dv.setUint32(4, 1, true);
    dv.setBigUint64(8, 1n, true);
    dv.setBigUint64(16, 2n, true);
    dv.setUint16(24, layer[0], true);
    dv.setUint16(26, layer[1], true);
    dv.setUint32(28, 0, true);
    dv.setUint32(32, 24, true); // payload bytes
    bytes[36] = 0; // family: vectors
    bytes[37] = 0; // kind: rect
    bytes[38] = 0; // encoding
    bytes[39] = 0;
    dv.setUint32(40, node, true);
    dv.setUint32(44, page, true);
    dv.setUint32(48, 1, true); // count
    dv.setUint32(52, 0, true);
    dv.setBigUint64(56, 0n, true); // ordinal 0
    dv.setInt32(64, 0, true);
    dv.setInt32(68, 0, true);
    dv.setInt32(72, 10, true);
    dv.setInt32(76, 10, true);
    return bytes;
  }

  const key = {
    op: 'tx_begin',
    revision: '1',
    view: '2',
    request: '3',
    tx_id: '3',
    group: 0,
    layer: [1, 0],
    covered_box: ['0', '0', '100', '100'],
    step: 1,
    expected: null,
    target: 'page',
    node: 7,
    page: 2,
    kinds: 15
  };

  const validMsgs = [
    {
      control: {
        op: 'report',
        revision: '1',
        view: '2',
        request: '3',
        tx_id: '3',
        group: 0,
        layer: [1, 0],
        covered_box: ['0', '0', '100', '100'],
        target: 'page',
        node: 7,
        page: 2,
        kinds: 15,
        step: 1,
        reason: 'vector',
        complete: true
      },
      binary: new Uint8Array()
    },
    { control: key, binary: new Uint8Array() },
    {
      control: { op: 'frame', revision: '1', view: '2', request: '3', tx_id: '3', sequence: '0' },
      binary: encodeRectBlock(7, 2)
    },
    {
      control: { op: 'tx_commit', revision: '1', view: '2', request: '3', tx_id: '3', count: '1', complete: true },
      binary: new Uint8Array()
    }
  ];

  const published = publish(validMsgs, key, () => true, 511);
  assert.equal(published.begin.target, 'page');
  assert.equal(published.blocks.length, 1);
  assert.equal(published.blocks[0].node, 7);
  assert.equal(published.blocks[0].page, 2);

  // Frame for wrong page (page 3 instead of 2) must be rejected strictly!
  const wrongPageMsgs = validMsgs.map((m, i) => (i === 2 ? { ...m, binary: encodeRectBlock(7, 3) } : m));
  assert.throws(() => publish(wrongPageMsgs, key, () => true, 511), /Invalid or stale LLDB transaction/);

  // Session.displayPage() sends exact Target::Page control fields and publishes frames cleanly.
  class MockSession extends Session {
    constructor() {
      super();
      this.planes = 511;
      this.seen = [];
      this.update({ revision: '1', view: '2' });
    }
    async render(begin) {
      this.seen.push(begin);
      return [
        {
          control: {
            op: 'report',
            revision: begin.revision,
            view: begin.view,
            request: begin.request,
            tx_id: begin.tx_id,
            group: 0,
            layer: begin.layer,
            covered_box: begin.covered_box,
            target: 'page',
            node: begin.node,
            page: begin.page,
            kinds: 15,
            step: 1,
            reason: 'vector',
            complete: true
          },
          binary: new Uint8Array()
        },
        { control: begin, binary: new Uint8Array() },
        {
          control: { op: 'frame', revision: begin.revision, view: begin.view, request: begin.request, tx_id: begin.tx_id, sequence: '0' },
          binary: encodeRectBlock(begin.node, begin.page, begin.layer)
        },
        {
          control: { op: 'tx_commit', revision: begin.revision, view: begin.view, request: begin.request, tx_id: begin.tx_id, count: '1', complete: true },
          binary: new Uint8Array()
        }
      ];
    }
  }
  const sess = new MockSession();
  const res = await sess.displayPage([1, 0], ['0', '0', '100', '100'], 7, 2);
  assert.equal(sess.seen.length, 1);
  assert.equal(sess.seen[0].target, 'page');
  assert.equal(sess.seen[0].node, 7);
  assert.equal(sess.seen[0].page, 2);
  assert.equal(sess.seen[0].kinds, 15);
  assert.equal(res.blocks.length, 1);
});

function createFakeDom(ids = [], { autoCreate = false } = {}) {
  const byId = new Map();
  const makeEl = (tag, id = '') => {
    const classes = new Set();
    const listeners = new Map();
    const el = {
      tagName: tag.toUpperCase(),
      id,
      hidden: false,
      disabled: false,
      value: '',
      textContent: '',
      title: '',
      type: '',
      scrollTop: 0,
      children: [],
      dataset: {},
      style: {},
      classList: {
        add: (...cs) => cs.forEach((c) => classes.add(c)),
        remove: (...cs) => cs.forEach((c) => classes.delete(c)),
        toggle: (c, on) => (on === undefined ? (classes.has(c) ? classes.delete(c) : classes.add(c)) : on ? classes.add(c) : classes.delete(c)),
        contains: (c) => classes.has(c)
      },
      append(...nodes) {
        this.children.push(...nodes);
      },
      prepend(...nodes) {
        this.children.unshift(...nodes);
      },
      replaceChildren(...nodes) {
        this.children = [...nodes];
      },
      querySelectorAll() {
        return this.children.filter((c) => c?.tagName === 'BUTTON');
      },
      querySelector() {
        return null;
      },
      setAttribute() {},
      removeAttribute() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      click() {
        this.onclick?.();
      },
      focus() {},
      closest() {
        return null;
      }
    };
    if (id) byId.set(id, el);
    return el;
  };
  for (const id of ids) makeEl('div', id);
  const prevDoc = globalThis.document;
  const doc = {
    body: makeEl('body'),
    documentElement: makeEl('html'),
    getElementById: (id) => byId.get(id) ?? (autoCreate ? makeEl('div', id) : null),
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag),
    querySelector: () => null,
    onkeydown: null
  };
  globalThis.document = doc;
  return {
    doc,
    byId,
    restore() {
      globalThis.document = prevDoc;
    }
  };
}

test('R2 P1 #1: workbench separates in-place vs direct Coverage scope and routes native subcells through Target::Page', () => {
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.ok(wb.includes('function canScopeInPlace()'), 'must separate in-place Coverage guard');
  assert.ok(wb.includes('function canScopeDirect('), 'must provide direct subcell guard');
  assert.ok(
    /Native coverage is limited/.test(wb) && /本机位图覆盖仅支持/.test(wb),
    'must retain in-place Coverage restriction message for existing tests'
  );
  assert.ok(
    wb.includes('const localRoot = native && renderer.root != null ? renderer.root : null;'),
    'native direct subcell must unconditionally use Target::Page regardless of session.bitmap'
  );
  assert.ok(
    wb.includes('if (!atomic && native && pref === 2 && (renderer.root != null || renderer.context))'),
    'legacy native Serve coverage still returns to the top level'
  );
});

test('R2 P1 #3: compact /inventory Find in Layout counts shapes and computes inspectHighlight in both vector and pure tile modes', () => {
  const dom = createFakeDom(['hits', 'actions', 'summary', 'incomplete', 'mode', 'find', 'queryStatus', 'inspectorStatus']);
  try {
    const compactScene = inventory({
      inventory: {
        roots: [1],
        layers: [[1, 0], [2, 0]],
        nonD4: 0,
        fractionalArrays: 0,
        maxArray: 1,
        largeArrays: 0,
        structs: [
          {
            node: 1,
            name: 'BIG_GEN',
            segment: 'a'.repeat(64),
            bbox: [0, 0, 500, 500],
            ownBbox: [0, 0, 200, 100],
            pages: 2,
            ranges: [[0, 1], [2, 2]],
            physical: { '0': ['1,0'], '1': ['2,0'] },
            refsOnDisk: false,
            refCount: 0,
            refs: []
          }
        ]
      }
    });
    // Populate assembled vector layer 0 (1/0) for ordinal '0' (rect [10,20,60,80]).
    compactScene.structs[1].layers = [
      { l: 0, rectsArr: Float64Array.from([10, 20, 60, 80]), rectElArr: ['0'] }
    ];

    const r = Object.create(Renderer.prototype);
    r.scene = compactScene;
    r.vis = [true, true];
    r.root = null;
    r.context = null;
    r.maxDepth = null;
    r.view = { cx: 0, cy: 0, s: 1 };
    r.sel = null;
    r.lineHl = null;
    r.visibleNodes = null;
    r.drawnNodes = null;
    r.setFocus = ({ sel, lineHl }) => {
      if (sel !== undefined) r.sel = sel;
      if (lineHl !== undefined) r.lineHl = lineHl;
    };

    const insp = inspector({
      ui: { menu: { close() {} } },
      docks: { activate() {}, visible: () => false },
      editor: { setFindStatus() {}, clearHighlight() {}, active: null },
      renderer: r,
      overlay: { clientWidth: 800, clientHeight: 600, focus() {} },
      channel: null,
      session: { query: async () => ({}) },
      scheduler: { step: (_p, fn) => fn() },
      capture: () => () => true,
      action: (fn) => fn,
      schedule: () => {},
      valid: () => true,
      path: () => []
    });

    const ranges = new Map([[1, [[0n, 1n]]]]);
    const counts = insp.mark((nid, id) => nid === 1 && id === '0', { clearSel: true, ranges });
    assert.equal(counts.elemCount, 1);
    assert.equal(counts.visibleElems, 1);
    assert.ok(r.lineHl?.structs?.get(1)?.has('0'));

    const scanVec = r.inspectHighlight([0, 0, 100, 100], { cx: 50, cy: 50 });
    assert.equal(scanVec.inScopeCount, 1);
    assert.equal(scanVec.anyVisible, true);
    assert.deepEqual(scanVec.unionBox, [10, 20, 60, 80]);

    // Pure tile/Coverage mode (no assembled vector layers): falls back to s.ranges/s.physical and s.ownBbox!
    compactScene.structs[1].layers = [];
    const countsTile = insp.mark((nid, id) => nid === 1 && id === '2', {
      clearSel: true,
      ranges: new Map([[1, [[2n, 3n]]]])
    });
    assert.equal(countsTile.elemCount, 1);
    assert.equal(countsTile.visibleElems, 1);
    const scanTile = r.inspectHighlight([500, 500, 600, 600], { cx: 550, cy: 550 });
    assert.equal(scanTile.inScopeCount, 1);
    assert.deepEqual(scanTile.focusBox, [0, 0, 200, 100]);

    // Hiding layer 2/0 hides ordinal '2' cleanly.
    r.vis = [true, false];
    const countsHidden = insp.mark((nid, id) => nid === 1 && id === '2', {
      clearSel: true,
      ranges: new Map([[1, [[2n, 3n]]]])
    });
    assert.equal(countsHidden.elemCount, 1);
    assert.equal(countsHidden.visibleElems, 0);
  } finally {
    dom.restore();
  }
});

test('R2 P1 #4: Session.display() and displayPage() tolerate >3 bounded RetryWithNewKey responses', async () => {
  class RetrySession extends Session {
    constructor(retries) {
      super();
      this.planes = 511;
      this.retriesLeft = retries;
      this.attempts = 0;
      this.update({ revision: '1', view: '2' });
    }
    async render(begin) {
      this.attempts++;
      if (this.retriesLeft-- > 0) return { error: 'RetryWithNewKey' };
      return [
        {
          control: {
            op: 'report',
            revision: begin.revision,
            view: begin.view,
            request: begin.request,
            tx_id: begin.tx_id,
            group: 0,
            layer: begin.layer,
            covered_box: begin.covered_box,
            target: begin.target,
            ...(begin.target === 'page' ? { node: begin.node, page: begin.page } : {}),
            kinds: 15,
            step: 1,
            reason: 'vector',
            complete: true
          },
          binary: new Uint8Array()
        },
        { control: begin, binary: new Uint8Array() },
        {
          control: { op: 'tx_commit', revision: begin.revision, view: begin.view, request: begin.request, tx_id: begin.tx_id, count: '0', complete: true },
          binary: new Uint8Array()
        }
      ];
    }
  }
  const s1 = new RetrySession(4);
  const res1 = await s1.display([1, 0], ['0', '0', '100', '100'], null, false);
  assert.equal(s1.attempts, 5);
  assert.deepEqual(res1.blocks, []);

  const s2 = new RetrySession(4);
  const res2 = await s2.displayPage([1, 0], ['0', '0', '100', '100'], 1, 0);
  assert.equal(s2.attempts, 5);
  assert.deepEqual(res2.blocks, []);
});

test('R2 P2 #5, #6, #9: compact /inventory recomputes abs-STRANS Fit bbox and retains place_seq, flatten_copy, originsDigest, nameHex', () => {
  const scene = inventory({
    inventory: {
      roots: [1],
      layers: [[1, 0]],
      nonD4: 0,
      fractionalArrays: 0,
      maxArray: 1,
      largeArrays: 0,
      structs: [
        {
          node: 1,
          name: '\\xffX',
          nameHex: 'ff58',
          segment: 'a'.repeat(64),
          originsDigest: '1'.repeat(64),
          bbox: [480, 480, 520, 520],
          ownBbox: null,
          pages: 1,
          ranges: [[0, 0]],
          physical: {},
          refsOnDisk: false,
          refCount: 1,
          refs: [
            {
              ordinal: '0',
              s: 2,
              strans: 6,
              origin: [500, 500],
              mag: 1,
              magExact: '1',
              angle: 0,
              angleExact: '0',
              place_seq: '7',
              flatten_copy: '2'
            }
          ]
        },
        {
          node: 2,
          name: '\\xfeX',
          nameHex: 'fe58',
          segment: 'b'.repeat(64),
          bbox: [4, 4, 14, 14],
          ownBbox: [4, 4, 14, 14],
          pages: 1,
          ranges: [[0, 0]],
          physical: { '0': ['1,0'] },
          refsOnDisk: false,
          refCount: 0,
          refs: []
        }
      ]
    }
  });
  const top = scene.structs[1];
  const sub = scene.structs[2];
  assert.equal(top.hasAbs, true);
  assert.deepEqual(top.bbox, [504, 504, 514, 514], 'abs-STRANS root must recompute tight Fit bbox');
  assert.deepEqual(top.anchor, [504, 504]);
  assert.equal(top.refs[0].unsupportedBitmap, false, 'D4 abs-STRANS must remain bitmap-capable');
  assert.equal(top.refs[0].place_seq, '7');
  assert.equal(top.refs[0].flatten_copy, '2');
  assert.equal(top.originsDigest, '1'.repeat(64));
  assert.notEqual(top.name, sub.name);
  assert.equal(top.nameHex, 'ff58');
  assert.equal(sub.nameHex, 'fe58');
});

test('R3 P2 #7: inspector.pick() keeps 260 layers in 1 native batch and globally re-ranks multi-batch picks + pickForDescend', async () => {
  const dom = createFakeDom(['hits', 'actions', 'summary', 'incomplete', 'mode', 'find', 'queryStatus', 'inspectorStatus']);
  try {
    dom.byId.get('mode').value = 'through';
    const layers260 = Array.from({ length: 260 }, (_, i) => ({ ld: [i + 1, 0] }));
    const scene260 = {
      roots: [1],
      ids: ['TOP'],
      layers: layers260,
      structs: [
        undefined,
        {
          node: 1,
          name: 'TOP',
          segment: 'a'.repeat(64),
          bbox: [0, 0, 100, 100],
          ownBbox: [0, 0, 100, 100],
          refs: [],
          elements: [
            { ld: '1,0', bbox: [0, 0, 100, 100] },
            { ld: '260,0', bbox: [0, 0, 10, 10] }
          ],
          layers: [],
          texts: [],
          physical: new Map([[0, new Set(['1,0', '260,0'])]])
        }
      ]
    };
    const r = Object.create(Renderer.prototype);
    r.scene = scene260;
    r.vis = layers260.map(() => true);
    r.root = null;
    r.submission = null;
    r.context = null;
    r.maxDepth = null;
    r.sel = null;
    r.lineHl = null;
    r.visibleNodes = null;
    r.setFocus = ({ sel, lineHl }) => {
      if (sel !== undefined) r.sel = sel;
      if (lineHl !== undefined) r.lineHl = lineHl;
    };

    const pickBatchSizes = [];
    const insp = inspector({
      ui: { menu: { close() {}, generation: 0, open() {} } },
      docks: { activate() {}, visible: () => false },
      editor: { setFindStatus() {}, clearHighlight() {}, active: null },
      renderer: r,
      overlay: { clientWidth: 800, clientHeight: 600, focus() {} },
      channel: null,
      session: {
        async query(op, args) {
          if (op === 'pick') {
            pickBatchSizes.push(args.layers.length);
            return {
              stage: 'exact',
              hits: [
                { node: 1, ordinal: '1', kind: 'el', layers: [[260, 0]], path: [] },
                { node: 1, ordinal: '0', kind: 'el', layers: [[1, 0]], path: [] }
              ]
            };
          }
          if (op === 'exact') {
            const small = args.ordinal === '1';
            return {
              status: 'ok',
              element: {
                ordinal: args.ordinal,
                kind: 'rectangle',
                points: small ? [[0, 0], [10, 10]] : [[0, 0], [100, 100]],
                dimensions: small
                  ? { min: ['0', '0'], max: ['10', '10'], width: '10', height: '10' }
                  : { min: ['0', '0'], max: ['100', '100'], width: '100', height: '100' },
                area: small ? '100' : '10000'
              }
            };
          }
          return { status: 'unavailable' };
        }
      },
      scheduler: { step: (_p, fn) => fn() },
      capture: () => () => true,
      action: (fn) => fn,
      schedule: () => {},
      valid: () => true,
      path: () => []
    });

    await insp.pick([0, 0, 10, 10], () => true, null, true);
    assert.deepEqual(pickBatchSizes, [260], '260 layers must fit in ONE single native W16 batch (< 14 KB)');
    assert.equal(r.sel?.el, '1', 'small rect on layer 260 must stay first');

    // Now test extreme layer count (>14 KB) forcing 2+ batches: small hit in batch 2 MUST outrank large hit in batch 1,
    // AND pickForDescend MUST wait for all batches and descend into the smaller child from batch 2!
    const layers2000 = Array.from({ length: 2000 }, (_, i) => ({ ld: [i + 1, 0] }));
    const forcedBatches = pickLayerBatches({ window: ['0', '0', '10', '10'], layers: layers2000.map((l) => l.ld) });
    assert.ok(forcedBatches.length >= 2, `2000 layers must split by byte budget, got ${forcedBatches.length}`);
    for (const b of forcedBatches) {
      assert.ok(JSON.stringify(b).length + 420 <= 14000, 'each batch must stay <= 14 KB');
    }
    const lastLayer = layers2000[layers2000.length - 1].ld[0];
    const scene2000 = {
      roots: [1],
      ids: ['TOP'],
      layers: layers2000,
      structs: [
        undefined,
        {
          node: 1,
          name: 'TOP',
          segment: 'a'.repeat(64),
          bbox: [0, 0, 100, 100],
          ownBbox: [0, 0, 100, 100],
          refs: [
            { ordinal: '10', s: 2, m: [1, 0, 0, 1, 0, 0], strans: 0, mag: 1, angle: 0 },
            { ordinal: '11', s: 3, m: [1, 0, 0, 1, 0, 0], strans: 0, mag: 1, angle: 0 }
          ],
          elements: [
            { ld: '1,0', bbox: [0, 0, 100, 100] },
            { ld: `${lastLayer},0`, bbox: [0, 0, 10, 10] }
          ],
          layers: [],
          texts: [],
          physical: new Map([[0, new Set(['1,0', `${lastLayer},0`])]])
        },
        {
          node: 2,
          name: 'BIG_CHILD',
          segment: 'b'.repeat(64),
          bbox: [0, 0, 100, 100],
          ownBbox: [0, 0, 100, 100],
          refs: [],
          elements: [],
          layers: [],
          texts: [],
          physical: new Map([[0, new Set(['1,0'])]])
        },
        {
          node: 3,
          name: 'SMALL_CHILD',
          segment: 'c'.repeat(64),
          bbox: [0, 0, 10, 10],
          ownBbox: [0, 0, 10, 10],
          refs: [],
          elements: [],
          layers: [],
          texts: [],
          physical: new Map([[0, new Set([`${lastLayer},0`])]])
        }
      ]
    };
    r.scene = scene2000;
    r.vis = layers2000.map(() => true);
    r.visibleNodes = null;
    r.sel = null;
    let multiBatchCalls = 0;
    let descendBatchCalls = 0;
    const inspMulti = inspector({
      ui: { menu: { close() {}, generation: 0, open() {} } },
      docks: { activate() {}, visible: () => false },
      editor: { setFindStatus() {}, clearHighlight() {}, active: null },
      renderer: r,
      overlay: { clientWidth: 800, clientHeight: 600, focus() {} },
      channel: null,
      session: {
        async query(op, args) {
          if (op === 'pick') {
            const hasFirst = args.layers.some(([l]) => l === 1);
            const hasLast = args.layers.some(([l]) => l === lastLayer);
            if (args.mode === 'level') {
              descendBatchCalls++;
              const hits = [];
              if (hasFirst) {
                hits.push({
                  node: 2,
                  ordinal: null,
                  kind: 'inst',
                  layers: [[1, 0]],
                  path: [{ owner: 1, element: '10', child: 2, kind: 'SREF' }]
                });
              }
              if (hasLast) {
                hits.push({
                  node: 3,
                  ordinal: null,
                  kind: 'inst',
                  layers: [[lastLayer, 0]],
                  path: [{ owner: 1, element: '11', child: 3, kind: 'SREF' }]
                });
              }
              return { stage: 'exact', hits };
            }
            multiBatchCalls++;
            const hits = [];
            if (hasFirst) hits.push({ node: 1, ordinal: '0', kind: 'el', layers: [[1, 0]], path: [] });
            if (hasLast) hits.push({ node: 1, ordinal: '1', kind: 'el', layers: [[lastLayer, 0]], path: [] });
            return { stage: 'exact', hits };
          }
          if (op === 'exact') {
            const small = args.ordinal === '1';
            return {
              status: 'ok',
              element: {
                ordinal: args.ordinal,
                kind: 'rectangle',
                points: small ? [[0, 0], [10, 10]] : [[0, 0], [100, 100]],
                dimensions: small
                  ? { min: ['0', '0'], max: ['10', '10'], width: '10', height: '10' }
                  : { min: ['0', '0'], max: ['100', '100'], width: '100', height: '100' },
                area: small ? '100' : '10000'
              }
            };
          }
          return { status: 'unavailable' };
        }
      },
      scheduler: { step: (_p, fn) => fn() },
      capture: () => () => true,
      action: (fn) => fn,
      schedule: () => {},
      valid: () => true,
      path: () => []
    });

    await inspMulti.pick([0, 0, 10, 10], () => true, null, true);
    assert.equal(multiBatchCalls, forcedBatches.length);
    assert.equal(r.sel?.el, '1', 'multi-batch global W16 re-rank must select small hit from later batch');

    dom.byId.get('mode').value = 'level';
    let descendedChild = null;
    await inspMulti.pickForDescend([0, 0, 10, 10], () => true, (step) => {
      descendedChild = step.child;
    });
    assert.equal(descendBatchCalls, forcedBatches.length, 'pickForDescend must collect all batches before selecting');
    assert.equal(descendedChild, 3, 'pickForDescend must prefer smaller SMALL_CHILD (node 3) from later batch');
  } finally {
    dom.restore();
  }
});

test('R3 P1 #2: collectLocalPages prunes offscreen/unrelated refsOnDisk and retains pages under overflow + zoom', () => {
  const leafPages = 257;
  const leafPhysical = new Map();
  const leafPageBounds = [];
  for (let p = 0; p < leafPages; p++) {
    leafPhysical.set(p, new Set(['1,0']));
    leafPageBounds.push([p * 100, 0, p * 100 + 50, 50]);
  }
  const scene = {
    roots: [1],
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
    structs: [
      undefined,
      {
        node: 1,
        name: 'PARENT',
        bbox: [0, 0, 20000000, 100],
        ownBbox: [0, 0, 100, 100],
        physical: new Map([[0, new Set(['1,0'])]]),
        refs: [
          { ordinal: '1', s: 2, m: [1, 0, 0, 1, 0, 0], strans: 0, mag: 1, angle: 0 },
          { ordinal: '2', s: 3, m: [1, 0, 0, 1, 10000000, 0], strans: 0, mag: 1, angle: 0 }
        ],
        refsOnDisk: false
      },
      {
        node: 2,
        name: 'DISK_OTHER_LAYER',
        bbox: [0, 0, 100, 100],
        ownBbox: null,
        physical: new Map(),
        diskLayers: new Set(['2,0']),
        refs: [],
        refsOnDisk: true
      },
      {
        node: 3,
        name: 'DISK_SAME_LAYER',
        bbox: [0, 0, 100, 100],
        ownBbox: null,
        physical: new Map(),
        diskLayers: new Set(['1,0']),
        refs: [],
        refsOnDisk: true
      },
      {
        node: 4,
        name: 'LEAF_257',
        bbox: [0, 0, 25700, 50],
        ownBbox: [0, 0, 25700, 50],
        physical: leafPhysical,
        pageBounds: leafPageBounds,
        refs: [],
        refsOnDisk: false
      }
    ]
  };

  // Unrelated-layer visible disk child + offscreen same-layer disk child => incomplete === false!
  const clean = collectLocalPages(scene, 1, '1,0', [0, 0, 200, 200]);
  assert.equal(clean.incomplete, false, 'unrelated-layer and offscreen refsOnDisk must not set incomplete');
  assert.equal(clean.overflow, false);
  assert.deepEqual(clean.pages, [[1, 0]]);

  // Wide view covering on-screen DISK_SAME_LAYER => incomplete === true, STILL retains parent's page [1,0]!
  const partial = collectLocalPages(scene, 1, '1,0', [0, 0, 10000200, 200]);
  assert.equal(partial.incomplete, true);
  assert.deepEqual(partial.pages, [[1, 0]], 'parent pages must be retained when refsOnDisk descendant is visible');

  // 257-page leaf: full view retains first 256 pages with overflow === true; zoomed view collects <= 5 pages cleanly!
  const fullLeaf = collectLocalPages(scene, 4, '1,0', [0, 0, 30000, 100]);
  assert.equal(fullLeaf.overflow, true);
  assert.equal(fullLeaf.pages.length, 256, 'must retain 256 deliverable pages instead of clearing layer');

  const zoomedLeaf = collectLocalPages(scene, 4, '1,0', [1000, 0, 1450, 50]);
  assert.equal(zoomedLeaf.overflow, false, 'zooming into 257-page leaf must viewport-prune below 256 pages');
  assert.deepEqual(
    zoomedLeaf.pages,
    [[4, 10], [4, 11], [4, 12], [4, 13], [4, 14]]
  );
});

test('R3 P2 #5 & #6: compact Find distinguishes mixed-page hidden layers, merges vector+coverage, and scales past 100k via OrdinalMatcher', () => {
  // #5a (with layerRuns AND without layerRuns): hidden layer 2/0 on same page as visible 1/0 must NOT count visible!
  const makeScene = (withRuns) => ({
    roots: [1],
    hasInventory: true,
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
    tiles: [],
    structs: [
      undefined,
      {
        node: 1,
        name: 'MIXED',
        bbox: [0, 0, 500, 500],
        ownBbox: [0, 0, 500, 500],
        ranges: [[0, 1]],
        physical: new Map([[0, new Set(['1,0', '2,0'])]]),
        ...(withRuns ? { layerRuns: [[0n, 1n, 0], [1n, 2n, 1]] } : {}),
        refs: [],
        elements: [],
        layers: [{ l: 0, rectsArr: Float64Array.from([0, 0, 10, 10]), rectElArr: ['0'] }],
        texts: []
      }
    ]
  });
  for (const withRuns of [true, false]) {
    const r = Object.create(Renderer.prototype);
    r.scene = makeScene(withRuns);
    r.vis = [true, false]; // 1/0 visible, 2/0 hidden
    r.root = null;
    r.submission = null;
    r.context = null;
    r.maxDepth = null;
    r.view = { cx: 5, cy: 5, s: 1 };
    const matcher = createOrdinalMatcher([[1n, 2n]]); // matches ONLY hidden 2/0 element ordinal 1
    r.lineHl = { structs: new Map([[1, matcher]]), refs: new Set() };
    const res = r.compactElementBoxes(r.scene.structs[1], matcher, new Set(['1,0']));
    assert.equal(res.boxes.size, 0, `withRuns=${withRuns}: hidden element must have 0 boxes`);
    assert.equal(res.visibleCount, 0, `withRuns=${withRuns}: hidden 2/0 on mixed page must have visibleCount 0`);
    assert.equal(res.fallbackBox, null);
    const scan = r.inspectHighlight([0, 0, 500, 500]);
    assert.equal(scan.inScopeCount, 0);
  }

  // #5b: 1 vector match (1/0) + 1 coverage/tile match (2/0) on same struct => BOTH returned, inScopeCount === 2!
  const mixedVC = {
    roots: [1],
    hasInventory: true,
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
    tiles: [{ l: 1, b: {} }],
    structs: [
      undefined,
      {
        node: 1,
        name: 'VC',
        bbox: [0, 0, 500, 500],
        ownBbox: [0, 0, 500, 500],
        ranges: [[0, 1]],
        physical: new Map([[0, new Set(['1,0', '2,0'])]]),
        layerRuns: [[0n, 1n, 0], [1n, 2n, 1]],
        refs: [],
        elements: [],
        layers: [{ l: 0, rectsArr: Float64Array.from([0, 0, 10, 10]), rectElArr: ['0'] }],
        texts: []
      }
    ]
  };
  const rvc = Object.create(Renderer.prototype);
  rvc.scene = mixedVC;
  rvc.vis = [true, true];
  rvc.root = null;
  rvc.submission = null;
  rvc.context = null;
  rvc.maxDepth = null;
  rvc.view = { cx: 0, cy: 0, s: 1 };
  const vcMatcher = createOrdinalMatcher([[0n, 2n]]);
  rvc.lineHl = { structs: new Map([[1, vcMatcher]]), refs: new Set() };
  const vcBoxes = rvc.compactElementBoxes(mixedVC.structs[1], vcMatcher, new Set(['1,0', '2,0']));
  assert.equal(vcBoxes.boxes.size, 1);
  assert.deepEqual(vcBoxes.fallbackBox, [0, 0, 500, 500]);
  assert.equal(vcBoxes.visibleCount, 2);
  const vcScan = rvc.inspectHighlight([1000, 1000, 1100, 1100]);
  assert.equal(vcScan.inScopeCount, 2, 'must preserve both vector match and coverage match');
  assert.deepEqual(vcScan.unionBox, [0, 0, 500, 500]);

  // #6: 100,000 hidden matches + 1 visible match at ordinal 100000 => found accurately without 100k truncation!
  const hugeScene = {
    roots: [1],
    hasInventory: true,
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
    tiles: [],
    structs: [
      undefined,
      {
        node: 1,
        name: 'HUGE',
        bbox: [0, 0, 2000, 2000],
        ownBbox: [0, 0, 2000, 2000],
        ranges: [[0, 100000]],
        physical: new Map([[0, new Set(['1,0', '2,0'])]]),
        layerRuns: [[0n, 100000n, 1], [100000n, 100001n, 0]],
        refs: [],
        elements: [],
        layers: [{ l: 0, rectsArr: Float64Array.from([1200, 1200, 1250, 1250]), rectElArr: ['100000'] }],
        texts: []
      }
    ]
  };
  const rh = Object.create(Renderer.prototype);
  rh.scene = hugeScene;
  rh.vis = [true, false]; // 1/0 visible, 2/0 hidden
  rh.root = null;
  rh.submission = null;
  rh.context = null;
  rh.maxDepth = null;
  rh.view = { cx: 0, cy: 0, s: 1 };
  const hugeMatcher = createOrdinalMatcher([[0n, 100001n]]);
  assert.equal(hugeMatcher.size, 100001);
  assert.equal(hugeMatcher.has('100000'), true);
  rh.lineHl = { structs: new Map([[1, hugeMatcher]]), refs: new Set() };
  const hScan = rh.inspectHighlight([0, 0, 50, 50]);
  assert.equal(hScan.inScopeCount, 1);
  assert.deepEqual(hScan.focusBox, [1200, 1200, 1250, 1250]);
  assert.equal(hScan.truncated, false);

  // WebGLRenderer.highlightChanged must accept OrdinalMatcher (even merged with sel.els) without expanding 100k Set!
  const fakeGl = {
    ARRAY_BUFFER: 0,
    STATIC_DRAW: 1,
    TEXTURE_2D: 2,
    TEXTURE_MIN_FILTER: 3,
    TEXTURE_MAG_FILTER: 4,
    TEXTURE_WRAP_S: 5,
    TEXTURE_WRAP_T: 6,
    NEAREST: 7,
    CLAMP_TO_EDGE: 8,
    RGBA32F: 9,
    RGBA: 10,
    FLOAT: 11,
    createBuffer: () => ({}),
    bindBuffer() {},
    bufferData() {},
    deleteBuffer() {},
    createTexture: () => ({}),
    bindTexture() {},
    texParameteri() {},
    texImage2D() {},
    deleteTexture() {},
    deleteVertexArray() {}
  };
  const glr = Object.create(WebGLRenderer.prototype);
  glr.gl = fakeGl;
  glr.vaos = new Map();
  glr.hlGeo = null;
  glr.scene = hugeScene;
  glr.lineHl = { structs: new Map([[1, hugeMatcher]]), refs: new Set() };
  glr.sel = { si: 1, els: new Set(['100000']) };
  assert.doesNotThrow(() => glr.highlightChanged());
});

test('R3 P2 #8: hiding one layer keeps multi-layer instance selected and diskLayers accurately controls refsOnDisk visibility', () => {
  const scene = {
    roots: [1],
    layers: [{ ld: [1, 0] }, { ld: [2, 0] }],
    structs: [
      undefined,
      {
        node: 1,
        name: 'TOP',
        physical: new Map(),
        refs: [
          { ordinal: '0', s: 2, m: [1, 0, 0, 1, 0, 0] },
          { ordinal: '1', s: 3, m: [1, 0, 0, 1, 100, 0] }
        ],
        elements: [],
        layers: [],
        texts: []
      },
      {
        node: 2,
        name: 'MULTI',
        physical: new Map([[0, new Set(['1,0', '2,0'])]]),
        refs: [],
        elements: [],
        layers: [],
        texts: []
      },
      {
        node: 3,
        name: 'DISK_ONLY_L1',
        physical: new Map(),
        diskLayers: new Set(['1,0']),
        refsOnDisk: true,
        refs: [],
        elements: [],
        layers: [],
        texts: []
      }
    ]
  };
  const r = Object.create(Renderer.prototype);
  r.scene = scene;
  r.vis = [false, true]; // hide 1/0, keep 2/0 visible
  r.maxDepth = null;
  r.visibleNodes = null;
  const instHit = { si: 2, el: null, kind: 'inst', layers: [[1, 0]], path: [{ owner: 1, element: '0', child: 2 }] };
  assert.equal(r.visibleHit(instHit), true, 'multi-layer instance must stay selected while layer 2/0 remains visible');
  const elHit = { si: 2, el: '0', kind: 'el', layers: [[1, 0]], path: [{ owner: 1, element: '0', child: 2 }] };
  assert.equal(r.visibleHit(elHit), false, 'element hit on hidden layer 1/0 must be hidden');
  const diskHit = { si: 3, el: null, kind: 'inst', layers: [[1, 0]], path: [{ owner: 1, element: '1', child: 3 }] };
  assert.equal(r.visibleHit(diskHit), false, 'refsOnDisk cell with diskLayers={1,0} must turn invisible when 1/0 is hidden');

  r.vis = [false, false];
  r.visibleNodes = null;
  assert.equal(r.visibleHit(instHit), false, 'instance must deselect once all its layers are hidden');
});

test('R3 P2 #10: lldb.publish rejects mismatched target=vectors when key.target===page (and vice versa)', () => {
  const keyPage = {
    revision: '1',
    view: '1',
    request: '5',
    tx_id: '5',
    group: 0,
    layer: [1, 0],
    covered_box: ['0', '0', '100', '100'],
    target: 'page',
    node: 7,
    page: 2
  };
  const forgedVectors = [
    {
      control: {
        op: 'tx_begin',
        revision: '1',
        view: '1',
        request: '5',
        tx_id: '5',
        group: 0,
        layer: [1, 0],
        covered_box: ['0', '0', '100', '100'],
        target: 'vectors',
        step: 1,
        kinds: 15,
        expected: null
      },
      binary: new Uint8Array()
    },
    {
      control: {
        op: 'tx_commit',
        revision: '1',
        view: '1',
        request: '5',
        tx_id: '5',
        complete: true,
        count: '0'
      },
      binary: new Uint8Array()
    }
  ];
  assert.throws(
    () => publish(forgedVectors, keyPage, () => true),
    /Invalid or stale LLDB transaction/,
    'key.target===page MUST reject forged target:vectors response'
  );

  const keyVectors = {
    revision: '1',
    view: '1',
    request: '6',
    tx_id: '6',
    group: 0,
    layer: [1, 0],
    covered_box: ['0', '0', '100', '100']
  };
  const forgedPage = [
    {
      control: {
        op: 'tx_begin',
        revision: '1',
        view: '1',
        request: '6',
        tx_id: '6',
        group: 0,
        layer: [1, 0],
        covered_box: ['0', '0', '100', '100'],
        target: 'page',
        node: 7,
        page: 2,
        step: 1,
        kinds: 15,
        expected: null
      },
      binary: new Uint8Array()
    },
    {
      control: {
        op: 'tx_commit',
        revision: '1',
        view: '1',
        request: '6',
        tx_id: '6',
        complete: true,
        count: '0'
      },
      binary: new Uint8Array()
    }
  ];
  assert.throws(
    () => publish(forgedPage, keyVectors, () => true),
    /Invalid or stale LLDB transaction/,
    'non-page request MUST reject target:page response'
  );
  // Sanity-check comparePickHits matches W16 rank tuple order (text first, then smaller area).
  const sorted = [
    { kind: 'el', _area: 1000, path: [], node: 1, ordinal: '0', layers: [[1, 0]] },
    { kind: 'el', _area: 100, path: [], node: 1, ordinal: '1', layers: [[2, 0]] },
    { kind: 'text', _area: 0, path: [], node: 1, ordinal: '2', layers: [[3, 0]] }
  ].sort((a, b) => comparePickHits(a, b));
  assert.deepEqual(
    sorted.map((h) => h.ordinal),
    ['2', '1', '0']
  );
});

test('R2 P2 #11: readonly GDS mode disables Ctrl+F / Ctrl+G and editMenu source search items', () => {
  const dom = createFakeDom(['overlay', 'editMenu'], { autoCreate: true });
  try {
    let dock2Activated = 0;
    let searchOpened = 0;
    let gotoOpened = 0;
    let lastMenuItems = null;
    const menu = {
      at(_id, items) { lastMenuItems = items; },
      setBar() {},
      close() {}
    };
    const cmd = commands({
      ui: {
        menu,
        language: () => 'en',
        setLanguage() {},
        canvasTheme: () => 'dark',
        setCanvasTheme() {},
        uiTheme: () => 'dark',
        setUiTheme() {}
      },
      docks: {
        activate(n) { if (n === 2) dock2Activated++; },
        toggle() {},
        visible: () => false,
        isExpanded: () => false,
        hasTabs: () => true,
        layout() {},
        cancelDrag() {}
      },
      editor: {
        active: null,
        hasSource: () => false,
        isEditing: () => false,
        openSearch: () => { searchOpened++; },
        openGotoLine: () => { gotoOpened++; }
      },
      renderer: {
        scene: { readonlyGds: true, layers: [] },
        maxDepth: null,
        frame() {}
      },
      session: { preference: 0, bitmap: false, desktop: false },
      grid: { shown: false, axes: { enabled: false }, origin: { enabled: false }, grid: {}, dbu: {} },
      colorScheme: null,
      dimming: null,
      ruler: null,
      channel: null,
      native: true,
      desktopActions: null,
      schedule() {},
      setRenderPreference() {},
      modal() {},
      openSummary() {},
      clear() {},
      reloadDesign() {},
      discardChanges() {},
      canDiscard: () => false,
      canDescend: () => false,
      canAscend: () => false,
      refreshLanguage() {},
      refreshCanvas() {},
      descendInPlace() {},
      descendDirect() {},
      ascend() {}
    });

    for (const key of ['f', 'g']) {
      let prevented = false;
      dom.doc.onkeydown({
        key,
        ctrlKey: true,
        metaKey: false,
        altKey: false,
        shiftKey: false,
        isComposing: false,
        defaultPrevented: false,
        target: dom.byId.get('overlay'),
        preventDefault() { prevented = true; }
      });
      assert.equal(prevented, true, `Ctrl+${key.toUpperCase()} should suppress browser find in GDS mode`);
    }
    cmd.dispatch('find-source');
    cmd.dispatch('goto-line');
    assert.equal(dock2Activated, 0, 'Ctrl+F/Ctrl+G must not activate empty Source dock in readonly GDS mode');
    assert.equal(searchOpened, 0);
    assert.equal(gotoOpened, 0);

    dom.byId.get('editMenu').click();
    const findItem = lastMenuItems.find((i) => i?.id === 'find-source');
    const gotoItem = lastMenuItems.find((i) => i?.id === 'goto-line');
    assert.equal(findItem?.disabled, true);
    assert.equal(gotoItem?.disabled, true);
  } finally {
    dom.restore();
  }
});

test('deferred node references use inventory generation and reject stale pages', async () => {
  const generation = '9007199254740993';
  const request = { node: 7, offset: 180, limit: 180, revision: generation };
  const serve = new Serve(async (url, options) => {
    if (url === '/status') return jsonRes({ generation });
    assert.equal(url, '/node_refs');
    assert.deepEqual(JSON.parse(options.body), request);
    return { ok: false, status: 409 };
  });
  await assert.rejects(serve.nodeRefs(7, 180, 180, await serve.status()), { status: 409 });

  const old = await serve.status();
  serve.update({ revision: '1', view: '1' });
  serve.send = async () => jsonRes({ refs: [], total: 0 });
  const stale = serve.nodeRefs(7, 180, 180, old);
  serve.update({ revision: '2', view: '1' });
  await assert.rejects(stale, /Recording changed/);

  const held = Promise.withResolvers();
  const desktop = new Desktop(async (cmd, args) => {
    if (cmd === 'close_target') return;
    if (args.path === 'status') return { generation };
    assert.equal(args.path, 'node_refs');
    assert.deepEqual(JSON.parse(args.body), request);
    return held.promise;
  });
  const status = await desktop.status();
  const pending = desktop.nodeRefs(7, 180, 180, status);
  await desktop.closeTarget();
  held.resolve({ refs: [], total: 0 });
  await assert.rejects(pending, /Recording changed/);
  await assert.rejects(desktop.nodeRefs(7, 180, 180, status), /Recording changed/);
});

test('V2.4.2: virtualFlattens walk at maxDepth=0, compactElementBoxes, inspectHighlight, and planWasmPages', async () => {
  const { walk } = await import('../ui/render/geometry.js');
  const { planWasmPages } = await import('../ui/shells/wasm.js');
  const { createOrdinalMatcher } = await import('../ui/render/queries.js');

  const scene = inventory({
    inventory: {
      roots: [1],
      layers: [[1, 0]],
      structs: [
        {
          node: 1,
          name: 'top',
          segment: 'aa'.repeat(32),
          bbox: [0, 0, 200, 100],
          ownBbox: [0, 0, 200, 100],
          pages: 0,
          ranges: [],
          physical: {},
          refs: [],
          virtualFlattens: [
            { donor: 2, first: 0, count: 1, m: [1, 0, 0, 1, 100, 50], skipped: [1] }
          ]
        },
        {
          node: 2,
          name: 'donor',
          segment: 'bb'.repeat(32),
          bbox: [0, 0, 20, 10],
          ownBbox: [0, 0, 20, 10],
          pages: 1,
          ranges: [[0, 1]],
          physical: { '0': ['1,0'] },
          refs: []
        }
      ]
    }
  });

  // 1. walk() at maxDepth=1 (root is depth 0; children would stop at depth 1) must still draw
  // donor via virtualFlattens WITHOUT bumping depth, pushing path, or emitting ref/box!
  const insts = [];
  const boxes = [];
  const refs = [];
  walk(
    scene.structs,
    scene.roots,
    1,
    [-50, -50, 300, 300],
    {
      inst: (si, m, path) => insts.push({ si, m, pathLen: path?.length ?? 0 }),
      box: (wb, si) => boxes.push({ wb, si }),
      ref: (r) => refs.push(r)
    },
    true,
    1000,
    [1, 0, 0, 1, 0, 0],
    null,
    1
  );
  assert.equal(refs.length, 0);
  assert.equal(boxes.length, 0);
  assert.deepEqual(
    insts.map((x) => [x.si, x.m, x.pathLen]),
    [
      [1, [1, 0, 0, 1, 0, 0], 1],
      [2, [1, 0, 0, 1, 100, 50], 1]
    ]
  );

  // 2. compactElementBoxes transforms donor assembled rect by vf.m (skipping pin label ordinal 1).
  scene.structs[2].layers = [
    {
      l: 0,
      rectsArr: new Float32Array([0, 0, 20, 10]),
      rectElArr: ['0']
    }
  ];
  const r = Object.assign(Object.create(Renderer.prototype), { scene, vis: [true] });
  const matcher = createOrdinalMatcher([[0n, 1n]], new Set(), {});
  const res = r.compactElementBoxes(scene.structs[1], matcher, new Set(['1,0']));
  assert.equal(res.boxes.size, 1);
  assert.deepEqual(res.boxes.get('0'), [100, 50, 120, 60]);

  // 3. planWasmPages visits virtualFlattens with composed D4 transform and offset.
  const info = {
    roots: [1],
    content: 'cc'.repeat(32),
    nodes: [
      { node: 1, segment: 'aa'.repeat(32), pages: [], default_provenance: 'dd'.repeat(32) },
      { node: 2, segment: 'bb'.repeat(32), pages: ['ee'.repeat(32)], default_provenance: 'ff'.repeat(32) }
    ]
  };
  const planned = planWasmPages({ layer: [1, 0] }, scene, info, false);
  assert.equal(planned.tilesError, null);
  assert.equal(planned.pages.length, 1);
  assert.equal(planned.pages[0].node, 2);
  assert.deepEqual(planned.pages[0].offset, ['100', '50']);
});

test('V2.4.3: Wasm.record fetches prebuilt inventory without gds/sidecar and Wasm.gds fetches lazily', async () => {
  const { Wasm } = await import('../ui/shells/wasm.js');
  const utf8 = new TextEncoder();
  const artifacts = [];
  const wasm = new Wasm(async (method, arg) => {
    if (method === 'load') return { entry: 0, modules: [{ root: 'workspace', file: 'main.lyk', path: 'main.lyk', exports: [{ name: 'main', kind: 'entry' }] }] };
    if (method === 'record') return { content: 'aa'.repeat(32), roots: [1], nodes: [] };
    if (method === 'state') return { revision: '2', view: '1' };
    if (method === 'artifact') {
      artifacts.push(arg);
      if (arg === 'inventory') {
        return utf8.encode(JSON.stringify({
          roots: [1],
          layers: [[1, 0]],
          nonD4: 0,
          fractionalArrays: 0,
          maxArray: 0,
          largeArrays: 0,
          structs: [{ node: 1, name: 'main', segment: 'bb'.repeat(32), originsDigest: 'cc'.repeat(32), bbox: [0, 0, 10, 10], ownBbox: [0, 0, 10, 10], pages: 1, ranges: [[0, 0]], physical: { '0': ['1,0'] }, refsOnDisk: false, refCount: 0, refs: [] }]
        }));
      }
      if (arg === 'gds') return new Uint8Array([0, 6, 0, 2, 0, 5]);
      return utf8.encode('{}');
    }
    throw new Error(`Unexpected call: ${method}`);
  });
  const snap = await wasm.record({ entryFile: 'main.lyk', files: { 'main.lyk': '' } });
  assert.deepEqual(artifacts, ['manifest', 'report', 'evidence', 'inventory']);
  assert.equal(snap.gds, undefined);
  assert.equal(snap.record, undefined);
  assert.equal(snap.inventory.roots[0], 1);
  const scene = inventory(snap);
  assert.equal(scene.hasInventory, true);
  assert.equal(scene.structs[1].originsDigest, 'cc'.repeat(32));
  const gdsBytes = await wasm.gds();
  assert.equal(gdsBytes.byteLength, 6);
  assert.deepEqual(artifacts, ['manifest', 'report', 'evidence', 'inventory', 'gds']);
});

test('Review #2-B M6/M4: mixed host own-vs-GDS ordinal mapping, highlight, pick, pickLevel, and pin-label filtering', async () => {
  const { walk, pick, pickLevel } = await import('../ui/render/geometry.js');
  const { planWasmPages } = await import('../ui/shells/wasm.js');

  // Host (node 1) flattens donor (node 2, 2 surviving elements + 1 stripped pin label at donor ord 1)
  // at GDS ordinals [0, 2), ALSO places donor normally via refs (keeping its pin label),
  // AND places 1 own box at own segment ordinal 0 (= host GDS ordinal 2!).
  const scene = inventory({
    inventory: {
      roots: [1],
      layers: [[1, 0]],
      nonD4: 0,
      fractionalArrays: 0,
      maxArray: 1,
      largeArrays: 0,
      structs: [
        {
          node: 1,
          name: 'host',
          segment: '11'.repeat(32),
          bbox: [0, 0, 200, 50],
          ownBbox: [0, 0, 100, 50],
          pages: 1,
          ranges: [[0, 0]],
          physical: { '0': ['1,0'] },
          refs: [
            { ordinal: '3', s: 2, strans: 0, origin: [100, 0], mag: 1, magExact: '1', angle: 0, angleExact: '0' }
          ],
          virtualFlattens: [
            { donor: 2, first: 0, count: 2, m: [1, 0, 0, 1, 10, 0], skipped: [1], flatSegment: 'ff'.repeat(32) }
          ]
        },
        {
          node: 2,
          name: 'donor',
          segment: '22'.repeat(32),
          bbox: [0, 0, 20, 10],
          ownBbox: [0, 0, 20, 10],
          pages: 1,
          ranges: [[0, 2]],
          physical: { '0': ['1,0'] },
          refs: []
        }
      ]
    }
  });

  // Assemble host own box at [50, 0, 60, 10] with own ordinal '0' (which is GDS ordinal '2'!).
  scene.structs[1].layers = [
    { l: 0, rectsArr: new Float32Array([50, 0, 60, 10]), rectElArr: ['0'] }
  ];
  // Assemble donor with box ord '0' at [0,0,5,5], stripped pin label ord '1' at (2,2), and box ord '2' at [10,0,15,5].
  scene.structs[2].layers = [
    { l: 0, rectsArr: new Float32Array([0, 0, 5, 5, 10, 0, 15, 5]), rectElArr: ['0', '2'] }
  ];
  scene.structs[2].texts = [
    [0, 2, 2, 'PIN_LBL', '1']
  ];

  // 1. compactElementBoxes: selecting GDS ordinal '2' highlights ONLY host's own box [50,0,60,10], NOT virtual '0'.
  const r = Object.assign(Object.create(Renderer.prototype), { scene, vis: [true] });
  const ownRes = r.compactElementBoxes(scene.structs[1], new Set(['2']), new Set(['1,0']));
  assert.deepEqual([...ownRes.boxes.keys()], ['2']);
  assert.deepEqual(ownRes.boxes.get('2'), [50, 0, 60, 10]);

  // Selecting GDS ordinal '0' highlights ONLY donor's first box transformed by vf.m (+10, 0) -> [10,0,15,5].
  const vfRes = r.compactElementBoxes(scene.structs[1], new Set(['0']), new Set(['1,0']));
  assert.deepEqual([...vfRes.boxes.keys()], ['0']);
  assert.deepEqual(vfRes.boxes.get('0'), [10, 0, 15, 5]);

  // 2. highlightStructMatchers & highlightElements map GDS ordinal '2' -> host own ordinal '0',
  //    and GDS ordinal '1' (donor box ord '2' after skipping pin '1') -> donor ordinal '2'!
  r.sel = { kind: 'el', si: 1, el: '2', els: new Set(['2']), m: [1, 0, 0, 1, 0, 0] };
  const ownMatchers = r.highlightStructMatchers();
  assert.equal(ownMatchers.get(1).has('0'), true);
  assert.equal(ownMatchers.get(1).has('2'), false);
  assert.equal(ownMatchers.has(2), false);

  r.sel = { kind: 'el', si: 1, el: '1', els: new Set(['1']), m: [1, 0, 0, 1, 0, 0] };
  const vfMatchers = r.highlightStructMatchers();
  assert.equal(vfMatchers.get(1).has('0'), false);
  assert.equal(vfMatchers.get(2).has('0'), false);
  assert.equal(vfMatchers.get(2).has('1'), false);
  assert.equal(vfMatchers.get(2).has('2'), true);

  // 3. Deep pick & level pick:
  //    - Clicking own box at (55, 5) reports host si=1, GDS ordinal '2', host path [{si:1}].
  const ownDeep = pick(scene.structs, [1], 1, [true], 55, 5);
  assert.equal(ownDeep[0].kind, 'el');
  assert.equal(ownDeep[0].si, 1);
  assert.equal(ownDeep[0].el, '2');
  assert.equal(ownDeep[0].path.length, 1);

  const ownLvl = pickLevel(scene.structs, 1, [1, 0, 0, 1, 0, 0], [{ si: 1 }], 1, [true], 55, 5);
  assert.equal(ownLvl[0].si, 1);
  assert.equal(ownLvl[0].el, '2');

  //    - Clicking flattened pin label spot (12, 2) must NOT hit stripped 'PIN_LBL' (only hits flattened box ord '0')!
  const vfDeep = pick(scene.structs, [1], 1, [true], 12, 2);
  assert.equal(vfDeep.length, 1);
  assert.equal(vfDeep[0].kind, 'el');
  assert.equal(vfDeep[0].si, 1);
  assert.equal(vfDeep[0].el, '0');
  assert.equal(vfDeep[0].path.length, 1);

  const vfLvl = pickLevel(scene.structs, 1, [1, 0, 0, 1, 0, 0], [{ si: 1 }], 1, [true], 12, 2);
  assert.equal(vfLvl.length, 1);
  assert.equal(vfLvl[0].kind, 'el');
  assert.equal(vfLvl[0].si, 1);
  assert.equal(vfLvl[0].el, '0');

  //    - Clicking normal ref place(d) at (102, 2) STILL hits donor's unstripped 'PIN_LBL' text!
  const refDeep = pick(scene.structs, [1], 1, [true], 102, 2);
  assert.equal(refDeep[0].kind, 'text');
  assert.equal(refDeep[0].si, 2);
  assert.equal(refDeep[0].el, '1');

  // 4. planWasmPages: mixed host omits origins; vector mode reuses original donor segment (no dual-segment collision);
  //    bitmap mode uses flatSegment with origins omitted!
  const info = {
    roots: [1],
    content: 'cc'.repeat(32),
    nodes: [
      { node: 1, segment: '11'.repeat(32), pages: ['a1'.repeat(32)], default_provenance: 'd1'.repeat(32) },
      { node: 2, segment: '22'.repeat(32), pages: ['a2'.repeat(32)], default_provenance: 'd2'.repeat(32) }
    ],
    flat_segments: {
      ['ff'.repeat(32)]: { node: 2, segment: 'ff'.repeat(32), pages: ['af'.repeat(32)], physical: { '0': ['1,0'] } }
    }
  };
  const vecPlan = planWasmPages({ layer: [1, 0] }, scene, info, false);
  assert.equal(vecPlan.pages.find((p) => p.node === 1).origins, undefined);
  assert.ok(vecPlan.pages.filter((p) => p.node === 2).every((p) => p.segment_hash === '22'.repeat(32)));

  const bmpPlan = planWasmPages({ layer: [1, 0] }, scene, info, true);
  const vfBmp = bmpPlan.pages.find((p) => p.segment_hash === 'ff'.repeat(32));
  assert.ok(vfBmp, 'bitmap mode must use pin-stripped flatSegment');
  assert.equal(vfBmp.origins, undefined, 'bitmap flatSegment must omit origins');
  const refBmp = bmpPlan.pages.find((p) => p.node === 2 && p.segment_hash === '22'.repeat(32));
  assert.ok(refBmp, 'bitmap mode must also keep original segment for place(d)');
});

test('Review #2-B M7: depth-90 virtual flatten chain iterative walk, pick, compactElementBoxes, and planWasmPages', async () => {
  const { walk, pick } = await import('../ui/render/geometry.js');
  const { planWasmPages } = await import('../ui/shells/wasm.js');

  const DEPTH = 90;
  // Node DEPTH+1 is leaf with 1 box [0,0,2,2]; node k flattens node k+1 shifted by (+1, 0).
  const rawStructs = [];
  const infoNodes = [];
  for (let k = 1; k <= DEPTH + 1; k++) {
    const isLeaf = k === DEPTH + 1;
    const shift = DEPTH + 1 - k;
    rawStructs.push({
      node: k,
      name: `L${k}`,
      segment: k.toString(16).padStart(2, '0').repeat(32),
      bbox: [shift, 0, shift + 2, 2],
      ownBbox: [shift, 0, shift + 2, 2],
      pages: isLeaf ? 1 : 0,
      ranges: isLeaf ? [[0, 0]] : [],
      physical: isLeaf ? { '0': ['1,0'] } : {},
      refs: [],
      ...(isLeaf ? {} : { virtualFlattens: [{ donor: k + 1, first: 0, count: 1, m: [1, 0, 0, 1, 1, 0] }] })
    });
    infoNodes.push({
      node: k,
      segment: k.toString(16).padStart(2, '0').repeat(32),
      pages: isLeaf ? ['ee'.repeat(32)] : [],
      default_provenance: 'dd'.repeat(32)
    });
  }
  const scene = inventory({
    inventory: {
      roots: [1],
      layers: [[1, 0]],
      nonD4: 0,
      fractionalArrays: 0,
      maxArray: 1,
      largeArrays: 0,
      structs: rawStructs
    }
  });
  scene.structs[DEPTH + 1].layers = [
    { l: 0, rectsArr: new Float32Array([0, 0, 2, 2]), rectElArr: ['0'] }
  ];

  // 1. walk() reaches leaf at accumulated offset (90, 0) without truncating at depth 64!
  let leafM = null;
  walk(
    scene.structs,
    [1],
    1,
    [0, -10, 200, 10],
    {
      inst: (si, m) => { if (si === DEPTH + 1) leafM = m; },
      box: () => {}
    },
    true
  );
  assert.deepEqual(leafM, [1, 0, 0, 1, DEPTH, 0]);

  // 2. pick() at (91, 1) hits root node 1, GDS ordinal '0'.
  const hits = pick(scene.structs, [1], 1, [true], DEPTH + 1, 1);
  assert.equal(hits.length, 1);
  assert.equal(hits[0].si, 1);
  assert.equal(hits[0].el, '0');

  // 3. compactElementBoxes transforms leaf box to [90, 0, 92, 2].
  const r = Object.assign(Object.create(Renderer.prototype), { scene, vis: [true] });
  const res = r.compactElementBoxes(scene.structs[1], new Set(['0']), new Set(['1,0']));
  assert.deepEqual(res.boxes.get('0'), [DEPTH, 0, DEPTH + 2, 2]);

  // 4. planWasmPages reaches leaf at offset ['90', '0'] without silent depth-64 truncation.
  const planned = planWasmPages({ layer: [1, 0] }, scene, { roots: [1], content: 'cc'.repeat(32), nodes: infoNodes }, false);
  assert.equal(planned.pages.length, 1);
  assert.equal(planned.pages[0].node, DEPTH + 1);
  assert.deepEqual(planned.pages[0].offset, [String(DEPTH), '0']);
});
