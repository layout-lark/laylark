import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  DEFAULT_EVAL_TIMEOUT_MS,
  DEFAULT_START_TIMEOUT_MS,
  guarded,
  extractEntryNetlists,
  extractMissingNetlists,
  drafts,
  project
} from '../ui/shells/wasm.js';
import {
  classifySourceOnlyState,
  describeSourceOnlyCard,
  formatRuntimeFailureMessage
} from '../ui/render/progressive.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '../..');
const zhT = (zh) => zh;
const enT = (_zh, en) => en;

test('guarded() decouples start timeout from eval timeout, tags error codes, and recovers on retry', async () => {
  assert.equal(DEFAULT_EVAL_TIMEOUT_MS, 30000);
  assert.equal(DEFAULT_START_TIMEOUT_MS, 90000);

  // 1) Slow start (75ms) succeeds when startMs=200 > eval ms=45, while slow eval (>45ms) fails with EVAL_TIMEOUT.
  let kills = 0;
  const call1 = guarded(() => {
    const w = {
      terminate() {
        kills++;
      },
      postMessage(msg) {
        if (msg.method === 'start') {
          setTimeout(() => {
            w.onmessage?.({
              data: { id: msg.id, value: { capabilities: { rgbaStream: true, viewportTexts: true } } }
            });
          }, 75);
          return;
        }
        if (msg.method === 'fast') {
          queueMicrotask(() => w.onmessage?.({ data: { id: msg.id, value: 'ok' } }));
          return;
        }
        // 'stall' intentionally never replies.
      }
    };
    return w;
  }, 45, 200);

  assert.equal(await call1('fast'), 'ok');
  assert.equal(kills, 0);

  await assert.rejects(
    call1('stall'),
    (err) => err?.code === 'EVAL_TIMEOUT' && /Evaluation timed out/.test(err.message)
  );
  assert.equal(kills, 1);

  // 2) Stalled start fails with WASM_START_TIMEOUT, restarts worker, and recovers cleanly on retry.
  let attempt = 0;
  const call2 = guarded(() => {
    const cur = ++attempt;
    const w = {
      terminate() {},
      postMessage(msg) {
        if (msg.method === 'start') {
          if (cur === 1) return; // stall first worker startup
          queueMicrotask(() => {
            w.onmessage?.({
              data: { id: msg.id, value: { capabilities: { rgbaStream: true, viewportTexts: true } } }
            });
          });
          return;
        }
        queueMicrotask(() => w.onmessage?.({ data: { id: msg.id, value: 'recovered' } }));
      }
    };
    return w;
  }, 200, 45);

  await assert.rejects(
    call2('ping'),
    (err) => err?.code === 'WASM_START_TIMEOUT' && /Runtime startup timed out/.test(err.message)
  );
  assert.equal(await call2('ping'), 'recovered');
});

test('extractEntryNetlists & extractMissingNetlists resolve top-level SCHEMATIC constant dict in cases/app/main.lyk', () => {
  const mainLyk = fs.readFileSync(path.join(repoRoot, 'site/src/cases/app/main.lyk'), 'utf8');
  const otaSpi = fs.readFileSync(path.join(repoRoot, 'site/src/cases/app/ota.spi'), 'utf8');

  const skyOta2Decls = extractEntryNetlists(mainLyk, 'sky_ota2');
  assert.deepEqual(skyOta2Decls, [{ name: 'sch', default_path: 'ota.spi', format: 'spice' }]);
  assert.deepEqual(extractEntryNetlists(mainLyk, 'gf_ota2'), [
    { name: 'sch', default_path: 'ota.spi', format: 'spice' }
  ]);
  assert.deepEqual(extractEntryNetlists(mainLyk, 'sky'), []);

  const evalConfig = JSON.stringify({
    schema: 'laylark.eval_config',
    schema_version: '0.2',
    entry_root: 'app',
    entry_file: 'main.lyk',
    entry_name: 'sky_ota2',
    roots: {
      app: { path: 'app', mounts: { cells: 'library' } },
      library: { path: 'library' }
    }
  });
  const wsWithNetlist = project({
    'eval-config.json': evalConfig,
    'app/main.lyk': mainLyk,
    'app/ota.spi': otaSpi
  });
  const dWith = drafts(wsWithNetlist);
  assert.deepEqual(extractMissingNetlists(dWith.modules, [], wsWithNetlist), []);

  // When app/ota.spi is actually absent, extractMissingNetlists preserves the declared default_path 'ota.spi'.
  const wsMissingNetlist = project({
    'eval-config.json': evalConfig,
    'app/main.lyk': mainLyk
  });
  const dMissing = drafts(wsMissingNetlist);
  assert.deepEqual(extractMissingNetlists(dMissing.modules, [], wsMissingNetlist), [
    { name: 'sch', default_path: 'ota.spi', from_diagnostic: false }
  ]);

  // Multiline dict constant, parenthesized dict, comments, and identifier alias.
  const complexSource = `from __future__ import laylark_0_2

# top-level multiline constant
MULTI_NETS = {
    "sch": {
        "path": "sub/ota.spi",  # inline comment
        "roots": ["local", "shared"],
        "format": "spice",
        "section": "tt",
        "md5": "0123456789abcdef0123456789abcdef",
    },
    "aux": "aux.cdl",
}
ALIASED = MULTI_NETS
PAREN_NETS = (
    {"bias": {"path": "bias.sp", "format": "spectre"}}
)

@entry(netlists=ALIASED)
def e_alias():
    sch = netlist("sch")

@entry(netlists=PAREN_NETS)
def e_paren():
    b = netlist("bias")
`;
  assert.deepEqual(extractEntryNetlists(complexSource, 'e_alias'), [
    {
      name: 'sch',
      default_path: 'sub/ota.spi',
      roots: ['local', 'shared'],
      format: 'spice',
      section: 'tt',
      md5: '0123456789abcdef0123456789abcdef'
    },
    { name: 'aux', default_path: 'aux.cdl' }
  ]);
  assert.deepEqual(extractEntryNetlists(complexSource, 'e_paren'), [
    { name: 'bias', default_path: 'bias.sp', format: 'spectre' }
  ]);
});

test('non-dependency timeout/Wasm failures are never mislabeled as missing netlists and expose Retry even in readonly embed', () => {
  const fakeMissingAssembly = {
    missing_mounts: [],
    missing_netlists: [{ name: 'sch', declared_path: '', from_diagnostic: false }]
  };

  // 1) Evaluation timeout with stale static missing_netlists -> honest timeout title + Retry, NO missing netlists UI.
  const evalTimeoutCard = describeSourceOnlyCard(
    {
      assembly: fakeMissingAssembly,
      code: 'EVAL_TIMEOUT',
      message: formatRuntimeFailureMessage({ code: 'EVAL_TIMEOUT', message: 'Evaluation timed out · worker restarted' }, zhT),
      diagnostics: [{ code: 'EVAL_TIMEOUT', message: 'Evaluation timed out · worker restarted' }]
    },
    { canPick: false, canRetry: true, readonly: true },
    zhT
  );
  assert.equal(evalTimeoutCard.kind, 'eval-timeout');
  assert.equal(evalTimeoutCard.showMissingDeps, false);
  assert.equal(evalTimeoutCard.showRetry, true);
  assert.equal(evalTimeoutCard.title, '运行超时');
  assert.ok(!evalTimeoutCard.title.includes('网表'));

  // 2) Wasm startup timeout -> honest startup timeout title + Retry in both en and zh.
  const startTimeoutEn = describeSourceOnlyCard(
    {
      assembly: fakeMissingAssembly,
      code: 'WASM_START_TIMEOUT',
      message: formatRuntimeFailureMessage(
        { code: 'WASM_START_TIMEOUT', message: 'Runtime startup timed out · worker restarted' },
        enT
      ),
      diagnostics: [{ code: 'WASM_START_TIMEOUT', message: 'Runtime startup timed out · worker restarted' }]
    },
    { canPick: false, canRetry: true, readonly: true },
    enT
  );
  assert.equal(startTimeoutEn.kind, 'wasm-start-timeout');
  assert.equal(startTimeoutEn.showMissingDeps, false);
  assert.equal(startTimeoutEn.showRetry, true);
  assert.equal(startTimeoutEn.title, 'WebAssembly Startup Timed Out');

  // 3) Wasm fetch/compile error -> honest load failure title + Retry.
  const wasmLoadCard = describeSourceOnlyCard(
    {
      assembly: fakeMissingAssembly,
      code: 'WASM_LOAD',
      message: 'Failed to fetch Wasm artifact: network error',
      diagnostics: [{ code: 'WASM_LOAD', message: 'Failed to fetch Wasm artifact: network error' }]
    },
    { canPick: false, canRetry: true, readonly: true },
    zhT
  );
  assert.equal(wasmLoadCard.kind, 'wasm-load');
  assert.equal(wasmLoadCard.showMissingDeps, false);
  assert.equal(wasmLoadCard.showRetry, true);
  assert.equal(wasmLoadCard.title, 'Wasm 运行时加载失败');

  // 4) Non-dependency syntax error E2-1 even when static assembly hints missing netlist -> Evaluation Failed, NOT missing netlist.
  const syntaxCard = describeSourceOnlyCard(
    {
      assembly: fakeMissingAssembly,
      code: 'E2-1',
      message: 'E2-1 · unexpected token',
      diagnostics: [{ code: 'E2-1', message: 'unexpected token' }]
    },
    { canPick: true, canRetry: true, readonly: false },
    zhT
  );
  assert.equal(syntaxCard.kind, 'eval-error');
  assert.equal(syntaxCard.showMissingDeps, false);
  assert.equal(syntaxCard.showRetry, false);
  assert.equal(syntaxCard.title, '求值失败');

  // 5) Genuine missing mount (E4-9) and genuine missing netlist (E14-1) preserve existing missing-deps UX!
  const missingMountCard = describeSourceOnlyCard(
    {
      assembly: { missing_mounts: [{ slot: 'pdk', key: 'pdk', from_diagnostic: true }], missing_netlists: [] },
      code: 'E4-9',
      message: 'E4-9 · unmounted slot pdk',
      diagnostics: [{ code: 'E4-9', message: 'unmounted slot pdk' }]
    },
    { canPick: true, canRetry: true, readonly: false },
    zhT
  );
  assert.equal(missingMountCard.kind, 'missing-deps');
  assert.equal(missingMountCard.showMissingDeps, true);
  assert.equal(missingMountCard.title, '缺少挂载槽位目录');

  const missingNetCard = describeSourceOnlyCard(
    {
      assembly: { missing_mounts: [], missing_netlists: [{ name: 'sch', declared_path: 'ota.spi', from_diagnostic: true }] },
      code: 'E14-1',
      message: 'E14-1 · netlist file not found',
      diagnostics: [{ code: 'E14-1', message: 'netlist file not found' }]
    },
    { canPick: true, canRetry: true, readonly: false },
    zhT
  );
  assert.equal(missingNetCard.kind, 'missing-deps');
  assert.equal(missingNetCard.showMissingDeps, true);
  assert.equal(missingNetCard.title, '缺少网表文件');

  // 6) Memory limit stays classified as memory-limit and offers Retry.
  assert.equal(
    classifySourceOnlyState({
      assembly: fakeMissingAssembly,
      isMemoryLimit: true,
      code: 'limit:memory',
      message: 'memory limit',
      diagnostics: [{ code: 'limit:memory', memory_limit: true }]
    }).kind,
    'memory-limit'
  );

  // 7) Verify workbench.js wires describeSourceOnlyCard + Retry button cleanly (even in readonly/channel mode).
  const wb = fs.readFileSync(path.join(repoRoot, 'viewer/ui/workbench.js'), 'utf8');
  assert.ok(wb.includes('describeSourceOnlyCard('), 'workbench.js must render source-only card via describeSourceOnlyCard');
  assert.ok(wb.includes("className = 'primary source-only-retry'"), 'workbench.js must render Retry button on retryable cards');
  assert.ok(wb.includes('!failureClass.isInfra && wasmMountHelpers'), 'workbench.js must not compute missing netlists on infra failures');
});
