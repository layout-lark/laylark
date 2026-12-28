import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { project, drafts, isGdsPath, Wasm } from '../ui/shells/wasm.js';
import { assertLocalFileSizes } from '../ui/explorer.js';
import {
  PREVIEW_LINES,
  isGdsBytes,
  isGdsFilename,
  validateWebOpenUrl,
  fetchWebUrlBytes,
  classifyWebUrlPayload,
  guessClipboardKind,
  previewClipboardText,
  createOpenUrlController,
  createClipboardDialogController
} from '../ui/render/open-dialogs.js';

function fakeDom() {
  const prevDoc = globalThis.document;
  const prevWin = globalThis.window;
  const nodes = new Map();
  const makeEl = (tag) => {
    const el = {
      tagName: tag.toUpperCase(),
      id: '',
      className: '',
      textContent: '',
      value: '',
      type: '',
      name: '',
      checked: false,
      disabled: false,
      hidden: false,
      open: false,
      returnValue: '',
      children: [],
      attrs: {},
      setAttribute(k, v) { this.attrs[k] = String(v); },
      getAttribute(k) { return this.attrs[k] ?? null; },
      append(...kids) {
        for (const k of kids) {
          this.children.push(k);
          if (k && typeof k === 'object' && k.id) nodes.set(k.id, k);
        }
      },
      replaceChildren(...kids) {
        this.children = [];
        this.append(...kids);
      },
      focus() { this.focused = true; },
      select() {},
      showModal() { this.open = true; },
      close(rv) {
        if (rv !== undefined) this.returnValue = rv;
        this.open = false;
        this.onclose?.();
      }
    };
    return el;
  };
  const openUrlModal = makeEl('dialog');
  openUrlModal.id = 'openUrlModal';
  const clipboardModal = makeEl('dialog');
  clipboardModal.id = 'clipboardModal';
  nodes.set('openUrlModal', openUrlModal);
  nodes.set('clipboardModal', clipboardModal);

  const registerTree = (node) => {
    if (!node || typeof node !== 'object') return;
    if (node.id) nodes.set(node.id, node);
    for (const c of node.children ?? []) registerTree(c);
  };
  for (const dlg of [openUrlModal, clipboardModal]) {
    const origAppend = dlg.append.bind(dlg);
    dlg.append = (...kids) => {
      origAppend(...kids);
      for (const k of kids) registerTree(k);
    };
  }

  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => nodes.get(id) ?? null,
    createElement: (tag) => makeEl(tag)
  };
  globalThis.window = { location: { origin: 'https://viewer.example.org' } };
  return {
    nodes,
    openUrlModal,
    clipboardModal,
    restore() {
      globalThis.document = prevDoc;
      globalThis.window = prevWin;
    }
  };
}

test('index.html ships dark-default splash without white-flash var(--bg), single stylesheet preload, and boot.js respects 2-socket serve limit', () => {
  const html = readFileSync(new URL('../ui/index.html', import.meta.url), 'utf8');
  assert.match(html, /<style id="startup-style">/);
  assert.match(html, /background:\s*#1f1f22/);
  assert.match(html, /:root\.light\s+\.startup\s*\{\s*background:\s*#f4f4f2/);
  assert.doesNotMatch(html.match(/<style id="startup-style">[\s\S]*?<\/style>/)[0], /var\(--bg/);
  assert.match(html, /<body class="starting">/);
  assert.match(html, /<div id="startup" class="startup" role="status" aria-label="Loading Laylark Viewer"><strong>Laylark Viewer<\/strong><small id="startup-version">0\.2\.1<\/small>/);
  assert.match(html, /<link id="viewer-style" rel="preload" as="style" href="\/assets\/workbench\.css">/);
  assert.doesNotMatch(html, /id="sample"/);
  assert.doesNotMatch(html, />Contacts</);
  assert.match(html, /id="manifestFile"/);
  assert.match(html, /id="openUrlModal"/);
  assert.match(html, /id="clipboardModal"/);

  // boot.js must only have one static import (./startup.js) so laylark-serve (IN_FLIGHT = 2) is never overrun.
  const boot = readFileSync(new URL('../ui/boot.js', import.meta.url), 'utf8');
  const staticImports = boot.match(/^\s*import\s+[^;]+from\s+['"][^'"]+['"];?/gm) ?? [];
  assert.equal(staticImports.length, 1);
  assert.match(staticImports[0], /['"]\.\/startup\.js['"]/);
  assert.match(boot, /await stylesReady;\s*\n\s*await import\('\.\/render\/lldb\.js'\)/);
});

test('embed and panel shells keep #startup splash until workbench.css and compact chrome classes are ready', () => {
  const startup = readFileSync(new URL('../ui/startup.js', import.meta.url), 'utf8');
  const panel = readFileSync(new URL('../ui/shells/panel.js', import.meta.url), 'utf8');
  const workbench = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');

  // startup.js must not eagerly tear down #startup or body.starting on module import
  // before stylesReady, workbench.js, and .embed / .viewer-minimal classes are applied.
  assert.doesNotMatch(startup, /bypassSplash/);
  const startupRemoveCalls = startup.match(/getElementById\(['"]startup['"]\)\?\.remove\(\)/g) ?? [];
  assert.equal(startupRemoveCalls.length, 1, 'only revealStartup() should remove #startup');

  // panel.js must not revealStartup() ahead of start(..., { minimalLocked: true }).
  assert.doesNotMatch(panel, /revealStartup\s*\(/);

  // workbench.js still reveals #startup synchronously upon embed channel.listen and panel init.
  assert.match(workbench, /if\s*\(channel\)\s*\{\s*channel\.listen\([\s\S]*?await revealStartup\(\);\s*return;/);
  assert.match(workbench, /if\s*\(panelMode\)\s*\{[\s\S]*?await revealStartup\(\);\s*return bridge;/);
});

test('shells/wasm.js distinguishes standalone GDS from mixed .lyk + .gds workspaces and preserves binary bytes', async () => {
  assert.equal(isGdsPath('top.gds'), true);
  assert.equal(isGdsPath('dir/chip.GDSII'), true);
  assert.equal(isGdsPath('dir/chip.gds2'), true);
  assert.equal(isGdsPath('main.lyk'), false);

  const gdsBytes = new Uint8Array([0x00, 0x06, 0x00, 0x02, 0x02, 0x58]);
  const standalone = project({ 'chip.gds': gdsBytes });
  assert.equal(standalone.gdsFile, 'chip.gds');
  assert.equal(standalone.readonly, true);
  assert.equal(standalone.cache, false);
  assert.equal(standalone.files['chip.gds'], gdsBytes);
  assert.deepEqual(drafts(standalone), { modules: [], roots: [], entry: -1 });

  // Mixed .lyk + .gds still runs as a Laylark workspace with external GDS reference.
  const mixed = project({ 'main.lyk': 'from __future__ import laylark_0_2\n', 'ext.gds': gdsBytes });
  assert.equal(mixed.entryFile, 'main.lyk');
  assert.equal(mixed.gdsFile, undefined);
  assert.equal(mixed.cache, true);

  // Mock Wasm.record on standalone GDS routes to recordGds and synthesizes readonly_gds load payload.
  const calls = [];
  const session = new Wasm(async (method, ...args) => {
    calls.push([method, args]);
    if (method === 'recordGds') return { op: 'record', content: '0'.repeat(64), readonly_gds: true, gds_bytes: gdsBytes.byteLength, roots: [1], nodes: [] };
    if (method === 'state') return { revision: '2', view: '1' };
    if (method === 'artifact') return new TextEncoder().encode('{}');
    throw Error('unexpected ' + method);
  });
  const rec = await session.record(standalone);
  assert.equal(calls[0][0], 'recordGds');
  assert.equal(rec.load.readonly_gds, true);
  assert.equal(rec.load.gds_bytes, gdsBytes.byteLength);
  assert.deepEqual(rec.load.modules, []);
});

test('validateWebOpenUrl enforces public HTTPS, blocks loopback from public pages, and allows local dev loopback', () => {
  assert.equal(validateWebOpenUrl('https://example.org/design.lyk', 'https://app.example.net').href, 'https://example.org/design.lyk');
  assert.equal(validateWebOpenUrl('http://127.0.0.1:8080/a.gds', 'http://127.0.0.1:8080').href, 'http://127.0.0.1:8080/a.gds');
  assert.equal(validateWebOpenUrl('http://localhost:3000/test.json', 'http://localhost:3000').href, 'http://localhost:3000/test.json');
  for (const bad of [
    '',
    'javascript:alert(1)',
    'file:///etc/passwd',
    'http://example.org/a.lyk',
    'http://localhost:3000/a.lyk',
    'https://localhost:3000/a.lyk',
    'http://127.0.0.1:8080/a.gds',
    'https://127.0.0.1:8080/a.gds',
    'http://192.168.1.5/a.lyk',
    'https://10.0.0.1/a.lyk',
    'https://user:pass@example.org/a.lyk',
    'https://example.org/a.lyk#frag',
    'https://example.org/a.lyk?token=1'
  ]) {
    assert.throws(() => validateWebOpenUrl(bad, 'https://viewer.example.org'), `expected rejection for ${bad}`);
  }
});

test('assertLocalFileSizes rejects >32 MiB standalone GDS before arrayBuffer() while allowing normal GDS and mixed workspaces', () => {
  let called = false;
  const hugeFile = { size: 33 * 1024 * 1024, arrayBuffer: () => { called = true; throw Error('must not read'); } };
  assert.throws(
    () => assertLocalFileSizes([['huge.gds', hugeFile]]),
    (err) => err?.memory_limit === true && err?.suggest_desktop === true && err?.diagnostic?.error_code === 'memory_limit'
  );
  assert.equal(called, false);
  // Within limit passes cleanly.
  assert.doesNotThrow(() => assertLocalFileSizes([['ok.gds', { size: 4 * 1024 * 1024 }]]));
  // Mixed .lyk + .gds workspace is not blocked by standalone GDS cap.
  assert.doesNotThrow(() => assertLocalFileSizes([['main.lyk', { size: 128 }], ['ext.gds', hugeFile]]));
});

test('GDS magic detection, URL payload classification, and bounded URL fetch enforcement work cleanly', async () => {
  const gdsHeader = new Uint8Array([0x00, 0x06, 0x00, 0x02, 0x02, 0x58, 0x00, 0x04, 0x04, 0x00]);
  assert.equal(isGdsBytes(gdsHeader), true);
  assert.equal(isGdsBytes(new TextEncoder().encode('from __future__ import laylark_0_2\n')), false);
  assert.equal(isGdsFilename('demo.gdsii'), true);

  // Magic-byte sniff works even when remote URL lacks a .gds extension.
  assert.equal(classifyWebUrlPayload(gdsHeader, 'blob_download').kind, 'gds');
  assert.equal(classifyWebUrlPayload(new TextEncoder().encode('from __future__ import laylark_0_2\n'), 'snippet').kind, 'lyk');
  assert.equal(
    classifyWebUrlPayload(
      new TextEncoder().encode(JSON.stringify({ schema: 'laylark.eval_config', schema_version: '0.2' })),
      'eval-config.json'
    ).kind,
    'eval-config'
  );
  assert.equal(
    classifyWebUrlPayload(
      new TextEncoder().encode(JSON.stringify({ schema: 'laylark.workspace_envelope', schema_version: '0.1' })),
      'manifest.json'
    ).kind,
    'envelope'
  );

  // Oversized response rejected by Content-Length with suggest_desktop diagnostic.
  await assert.rejects(
    () =>
      fetchWebUrlBytes('https://example.org/huge.gds', {
        maxBytes: 1024,
        fetchImpl: async () => ({
          ok: true,
          status: 200,
          headers: { get: (k) => (k.toLowerCase() === 'content-length' ? '2048' : '') }
        })
      }),
    (err) => err?.diagnostic?.memory_limit === true && err?.diagnostic?.suggest_desktop === true
  );
});

test('Clipboard preview limits to 200 lines, auto-detects lyk vs json, and supports manual paste fallback', async () => {
  assert.equal(guessClipboardKind('from __future__ import laylark_0_2\n'), 'lyk');
  assert.equal(guessClipboardKind('{"schema":"laylark.workspace_envelope","schema_version":"0.1"}'), 'json');
  const lines250 = Array.from({ length: 250 }, (_, i) => `line_${i + 1}`).join('\n');
  const prev = previewClipboardText(lines250);
  assert.equal(prev.lines, 250);
  assert.equal(prev.truncated, true);
  assert.equal(prev.preview.split('\n').length, PREVIEW_LINES);

  const env = fakeDom();
  try {
    // Auto clipboard read -> previews and loads with selected kind.
    const ctrlOk = createClipboardDialogController({ readClipboard: async () => lines250 });
    const p1 = ctrlOk.prompt();
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(env.clipboardModal.open, true);
    assert.ok(env.nodes.get('clipboardPreview'));
    assert.match(env.nodes.get('clipboardStats').textContent, /250 lines.*first 200 lines shown/);
    env.nodes.get('clipboardLoad').onclick();
    const res1 = await p1;
    assert.deepEqual(res1, { kind: 'lyk', text: lines250 });

    // Clipboard read denied -> opens manual paste textarea, detects JSON envelope on input.
    const ctrlDenied = createClipboardDialogController({
      readClipboard: async () => { throw Error('NotAllowedError'); }
    });
    const p2 = ctrlDenied.prompt();
    await new Promise((r) => setTimeout(r, 0));
    const paste = env.nodes.get('clipboardPasteInput');
    assert.ok(paste, 'manual paste textarea should render when clipboard read is denied');
    assert.equal(env.nodes.get('clipboardLoad').disabled, true);
    const jsonSample = '{"schema":"laylark.workspace_envelope","schema_version":"0.1"}';
    paste.value = jsonSample;
    paste.oninput();
    assert.equal(env.nodes.get('clipboardLoad').disabled, false);
    env.nodes.get('clipboardLoad').onclick();
    const res2 = await p2;
    assert.deepEqual(res2, { kind: 'json', text: jsonSample });

    // Open URL dialog rejects invalid URL inline and resolves valid URL on submit.
    const urlCtrl = createOpenUrlController({ pageOrigin: 'https://viewer.example.org' });
    const p3 = urlCtrl.prompt();
    assert.equal(env.openUrlModal.open, true);
    const urlInput = env.nodes.get('openUrlInput');
    const form = env.openUrlModal.children.find((c) => c.tagName === 'FORM');
    urlInput.value = 'http://evil.example.org/a.lyk';
    urlInput.oninput();
    form.onsubmit({ preventDefault() {} });
    assert.equal(env.openUrlModal.open, true);
    assert.equal(env.nodes.get('openUrlError').hidden, false);
    urlInput.value = 'https://example.org/good.gds';
    urlInput.oninput();
    form.onsubmit({ preventDefault() {} });
    assert.equal(await p3, 'https://example.org/good.gds');
  } finally {
    env.restore();
  }
});
