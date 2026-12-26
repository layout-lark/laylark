import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import {
  ENVELOPE_SCHEMA,
  ENVELOPE_VERSION,
  EnvelopeError,
  MAX_EMBED_CONTROL_BYTES,
  MAX_WEB_MANIFEST_BYTES,
  isEnvelopeText,
  parseEnvelope,
  inspectEnvelope,
  assertWasmQuotas,
  computeControlFrameBytes,
  materializeEnvelope,
  validatePublicHttpsUrl,
  fetchEnvelopeManifest
} from '../ui/shells/envelope.js';
import { EMBED_CAPABILITIES, receive, validate } from '../ui/shells/embed.js';
import { runtimeProject, Wasm, sample } from '../ui/shells/wasm.js';
import { Desktop } from '../ui/shells/desktop.js';
import { createEnvelopeApprovalController } from '../ui/render/envelope-approval.js';
import { mount } from '../../packages/viewer/embed.js';
import { workspace as abiWorkspace } from '../../packages/runtime/abi.js';

const utf8 = new TextEncoder();
const sha256 = (data) => createHash('sha256').update(typeof data === 'string' ? utf8.encode(data) : data).digest('hex');

function textItem(text) {
  const bytes = utf8.encode(text);
  return { sha256: sha256(bytes), size: bytes.byteLength, text };
}

function srcItem(url, bytes) {
  const buf = typeof bytes === 'string' ? utf8.encode(bytes) : bytes;
  return { sha256: sha256(buf), size: buf.byteLength, src: url };
}

function blobItem(id, bytes) {
  const buf = typeof bytes === 'string' ? utf8.encode(bytes) : bytes;
  return { sha256: sha256(buf), size: buf.byteLength, blob: id };
}

function makeConfig(extra = {}) {
  return JSON.stringify({
    schema: 'laylark.eval_config',
    schema_version: '0.2',
    entry_root: 'app',
    entry_file: 'main.lyk',
    roots: { app: { path: 'd0001' } },
    ...extra
  });
}

function makeEnvelope(directories, evalConfig = makeConfig()) {
  return JSON.stringify({
    schema: ENVELOPE_SCHEMA,
    schema_version: ENVELOPE_VERSION,
    eval_config: evalConfig,
    directories
  });
}

function fakeDom() {
  const nodes = new Map();
  const prevDoc = globalThis.document;
  function makeEl(tag, id = '') {
    const el = {
      tagName: tag.toUpperCase(),
      id,
      className: '',
      textContent: '',
      title: '',
      type: '',
      value: '',
      returnValue: '',
      open: false,
      hidden: false,
      disabled: false,
      focused: false,
      children: [],
      attrs: new Map(),
      append(...items) {
        for (const it of items) {
          if (typeof it === 'string') continue;
          if (it?.id) nodes.set(it.id, it);
          this.children.push(it);
        }
      },
      replaceChildren(...items) {
        this.children = [];
        this.append(...items);
      },
      setAttribute(k, v) {
        this.attrs.set(k, String(v));
      },
      showModal() {
        this.open = true;
      },
      close(val) {
        if (val !== undefined) this.returnValue = val;
        this.open = false;
        this.onclose?.();
      },
      focus() {
        this.focused = true;
      }
    };
    if (id) nodes.set(id, el);
    return el;
  }
  const dlg = makeEl('dialog', 'envelopeApproveModal');
  globalThis.document = {
    documentElement: { lang: 'en' },
    getElementById: (id) => nodes.get(id) ?? null,
    createElement: (tag) => makeEl(tag)
  };
  return {
    dlg,
    nodes,
    restore() {
      globalThis.document = prevDoc;
    }
  };
}

test('Envelope strict outer JSON parser rejects duplicate keys, unknown keys, bad versions, lone surrogates, and non-integer sizes', () => {
  const validText = makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) } } });
  assert.equal(isEnvelopeText(validText), true);
  assert.equal(isEnvelopeText(makeConfig()), false);
  assert.equal(isEnvelopeText('not json'), false);

  // Outer duplicate keys at top-level, directories, files, and file item levels.
  const mainItem = JSON.stringify(textItem(sample));
  const dupTop = `{"schema":"${ENVELOPE_SCHEMA}","schema":"${ENVELOPE_SCHEMA}","schema_version":"0.1","eval_config":${JSON.stringify(makeConfig())},"directories":{"d0001":{"files":{"main.lyk":${mainItem}}}}}`;
  assert.equal(isEnvelopeText(dupTop), true, 'malformed envelope must still be detected by isEnvelopeText');
  assert.throws(() => parseEnvelope(dupTop), /Duplicate JSON key/);

  const dupDir = `{"schema":"${ENVELOPE_SCHEMA}","schema_version":"0.1","eval_config":${JSON.stringify(makeConfig())},"directories":{"d0001":{"files":{"main.lyk":${mainItem}}},"d0001":{"files":{"main.lyk":${mainItem}}}}}`;
  assert.throws(() => parseEnvelope(dupDir), /Duplicate JSON key/);

  const dupFile = `{"schema":"${ENVELOPE_SCHEMA}","schema_version":"0.1","eval_config":${JSON.stringify(makeConfig())},"directories":{"d0001":{"files":{"main.lyk":${mainItem},"main.lyk":${mainItem}}}}}`;
  assert.throws(() => parseEnvelope(dupFile), /Duplicate JSON key/);

  const dupField = `{"schema":"${ENVELOPE_SCHEMA}","schema_version":"0.1","eval_config":${JSON.stringify(makeConfig())},"directories":{"d0001":{"files":{"main.lyk":{"sha256":"${sha256(sample)}","sha256":"${sha256(sample)}","size":${utf8.encode(sample).byteLength},"text":${JSON.stringify(sample)}}}}}}`;
  assert.throws(() => parseEnvelope(dupField), /Duplicate JSON key/);

  // Unknown keys at top-level, directory, and file item.
  const extraTop = JSON.stringify({
    schema: ENVELOPE_SCHEMA,
    schema_version: '0.1',
    eval_config: makeConfig(),
    directories: { d0001: { files: { 'main.lyk': textItem(sample) } } },
    extra: true
  });
  assert.throws(() => parseEnvelope(extraTop), /exactly schema/);

  assert.throws(
    () => parseEnvelope(makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) }, extra: 1 } })),
    /either \{ files \} or \{ path, allow \}/
  );

  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { 'main.lyk': { ...textItem(sample), src: 'https://example.org/main.lyk' } } }
        })
      ),
    /exactly one of src, text, or blob/
  );

  // Bad schema / schema_version.
  assert.throws(
    () =>
      parseEnvelope(
        JSON.stringify({
          schema: ENVELOPE_SCHEMA,
          schema_version: '0.2',
          eval_config: makeConfig(),
          directories: { d0001: { files: { 'main.lyk': textItem(sample) } } }
        })
      ),
    /Unsupported envelope schema_version/
  );

  // Lone UTF-16 surrogates (raw and escaped).
  assert.throws(() => parseEnvelope(validText.replace('Contact', '\ud800')), /lone surrogate/i);
  assert.throws(
    () => parseEnvelope(validText.replace('"0.1"', '"0.1\\ud800"')),
    /lone high surrogate/i
  );
  assert.throws(
    () => parseEnvelope(validText.replace('"0.1"', '"0.1\\udc00"')),
    /lone low surrogate/i
  );

  // Non-canonical size tokens (float, exponent, negative, > MAX_SAFE_INTEGER) and bad sha256.
  for (const badSize of ['-1', '1.0', '1.5', '1e2', '9007199254740993']) {
    const raw = `{"schema":"${ENVELOPE_SCHEMA}","schema_version":"0.1","eval_config":${JSON.stringify(makeConfig())},"directories":{"d0001":{"files":{"main.lyk":{"sha256":"${sha256('a')}","size":${badSize},"blob":"b1"}}}}}`;
    assert.throws(() => parseEnvelope(raw), /integer/i, `size=${badSize} must fail`);
  }
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { 'main.lyk': { sha256: 'A'.repeat(64), size: 1, blob: 'b1' } } }
        })
      ),
    /64 lowercase hex/
  );

  // eval_config > 65536 bytes rejected.
  const hugeCfg = makeConfig({ pad: 'x'.repeat(66000) });
  assert.throws(
    () => parseEnvelope(makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) } } }, hugeCfg)),
    /eval_config exceeds 65536/
  );
});

test('Envelope preserves raw eval_config bytes verbatim (>2^53 integers and inner E4-10 duplicate keys)', async () => {
  const rawCfg =
    '{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"app","entry_file":"main.lyk","roots":{"app":{"path":"d0001"}},"resource_limits":{"steps":9007199254740993}}';
  const env = makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) } } }, rawCfg);
  const ws = await materializeEnvelope(env, { mode: 'web' });
  assert.equal(ws.files['eval-config.json'], rawCfg, '9007199254740993 must never be rounded to 9007199254740992');
  assert.equal(ws.readonly, true);
  assert.equal(ws.envelope, true);
  assert.equal(ws.cache, false);
  assert.equal(Object.isFrozen(ws), true);
  assert.equal(Object.isFrozen(ws.files), true);

  // Inner duplicate key in eval_config is also preserved verbatim so Wasm E.5 reports E4-10 instead of JS swallowing it.
  const innerDupCfg =
    '{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"app","entry_file":"main.lyk","entry_file":"main.lyk","roots":{"app":{"path":"d0001"}}}';
  const ws2 = await materializeEnvelope(
    makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) } } }, innerDupCfg),
    { mode: 'embed', attachments: {} }
  );
  assert.equal(ws2.files['eval-config.json'], innerDupCfg);
});

test('Envelope validates directory refs (3 sites), empty/dangling/unreferenced dirs, and path security', () => {
  // All 3 directory reference sites: roots[*].path, gds_search_paths[], netlist_map[*].roots[] (null/omitted ok).
  const cfg3 = makeConfig({
    roots: { app: { path: 'd0001' } },
    gds_search_paths: ['d0002'],
    netlist_map: {
      a: { path: 'in.sp', roots: null },
      b: { path: 'in.sp' },
      c: { path: 'in.sp', roots: ['d0003', 'd0001'] }
    }
  });
  const ok = parseEnvelope(
    makeEnvelope(
      {
        d0001: { files: { 'main.lyk': textItem(sample) } },
        d0002: { files: { 'pad.gds': blobItem('b1', new Uint8Array([1, 2, 3, 4])) } },
        d0003: { files: { 'in.sp': textItem('* spice\n') } }
      },
      cfg3
    )
  );
  assert.equal(ok.directories.length, 3);

  // netlist_map[*].roots: [] is invalid; >64 search list entries invalid.
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope(
          { d0001: { files: { 'main.lyk': textItem(sample) } } },
          makeConfig({ netlist_map: { a: { path: 'a.sp', roots: [] } } })
        )
      ),
    /must not be empty/
  );
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope(
          { d0001: { files: { 'main.lyk': textItem(sample) } } },
          makeConfig({ gds_search_paths: Array(65).fill('d0001') })
        )
      ),
    /exceeds 64/
  );
  // gds_search_paths: [] is allowed.
  assert.ok(
    parseEnvelope(
      makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) } } }, makeConfig({ gds_search_paths: [] }))
    )
  );

  // Dangling reference, unreferenced dir, empty dir, case-conflicting dir keys, invalid dir keys.
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope(
          { d0001: { files: { 'main.lyk': textItem(sample) } } },
          makeConfig({ gds_search_paths: ['d9999'] })
        )
      ),
    /Dangling directory reference/
  );
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { 'main.lyk': textItem(sample) } },
          d0002: { files: { 'extra.lyk': textItem('a') } }
        })
      ),
    /Unreferenced directory/
  );
  assert.throws(() => parseEnvelope(makeEnvelope({ d0001: { files: {} } })), /must not be empty/);
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope(
          {
            d0001: { files: { 'main.lyk': textItem(sample) } },
            D0001: { files: { 'b.lyk': textItem('b') } }
          },
          makeConfig({ gds_search_paths: ['D0001'] })
        )
      ),
    /Case-insensitive directory key conflict/
  );
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({ 'a/b': { files: { 'main.lyk': textItem(sample) } } }, makeConfig({ roots: { app: { path: 'a/b' } } }))
      ),
    /Invalid directory key/
  );

  // Path traversal, .git, backslash, drive/colon, control chars, >64 segments, >1024 bytes, case/prefix collisions.
  const badRelPaths = [
    '',
    '/main.lyk',
    'main.lyk/',
    'a//b.lyk',
    './main.lyk',
    '../main.lyk',
    'a/../b.lyk',
    'a\\b.lyk',
    'C:main.lyk',
    'a:b.lyk',
    '.git/config',
    'sub/.GIT/HEAD',
    'bad\x01name.lyk',
    Array(65).fill('a').join('/') + '.lyk',
    'x'.repeat(1025)
  ];
  for (const rel of badRelPaths) {
    assert.throws(
      () => parseEnvelope(makeEnvelope({ d0001: { files: { [rel]: textItem('x') } } })),
      EnvelopeError,
      `relPath ${JSON.stringify(rel)} must be rejected`
    );
  }
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { 'Main.lyk': textItem('a'), 'main.lyk': textItem('b') } }
        })
      ),
    /Case-insensitive file collision/
  );
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { sub: textItem('a'), 'sub/a.lyk': textItem('b') } }
        })
      ),
    /File\/directory prefix conflict/
  );
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { 'SUB/a.lyk': textItem('b'), sub: textItem('a') } }
        })
      ),
    /File\/directory prefix conflict/
  );
  // Duplicate blob ID across files rejected.
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { 'a.gds': blobItem('dup', new Uint8Array([1])), 'b.gds': blobItem('dup', new Uint8Array([2])) } }
        })
      ),
    /Duplicate blob attachment ID/
  );
});

test('Envelope enforces Wasm hard quotas (512 files, 8 MiB, 64 KiB control frame) before any I/O', async () => {
  let fetched = 0;
  const spyFetch = async () => {
    fetched++;
    throw Error('must not fetch');
  };

  // 512 files + eval-config.json = 513 > 512!
  const files512 = {};
  for (let i = 0; i < 512; i++) files512[`f${i}.lyk`] = textItem('x');
  const env512 = makeEnvelope({ d0001: { files: files512 } });
  const insp512 = inspectEnvelope(parseEnvelope(env512));
  assert.equal(insp512.totalFiles, 513);
  assert.throws(() => assertWasmQuotas(insp512), /exceeds limit 512/);
  await assert.rejects(() => materializeEnvelope(env512, { mode: 'web', fetchImpl: spyFetch }), /exceeds limit 512/);
  assert.equal(fetched, 0);

  // Total bytes > 8 MiB (declared via src).
  const bigEnv = makeEnvelope({
    d0001: {
      files: {
        'main.lyk': textItem(sample),
        'huge.gds': { sha256: '0'.repeat(64), size: 8 * 1024 * 1024, src: 'https://cdn.example.org/huge.gds' }
      }
    }
  });
  await assert.rejects(() => materializeEnvelope(bigEnv, { mode: 'web', fetchImpl: spyFetch }), /exceeds limit 8388608/);
  assert.equal(fetched, 0);

  // Control frame > 65536 bytes (e.g. 90 files each with 800-char vpath -> >72 KiB JSON file index).
  const longFiles = {};
  const pad = 'a'.repeat(780);
  for (let i = 0; i < 90; i++) longFiles[`${pad}_${i}.lyk`] = textItem('x');
  const envCtrl = makeEnvelope({ d0001: { files: longFiles } });
  const inspCtrl = inspectEnvelope(parseEnvelope(envCtrl));
  assert.ok(inspCtrl.controlFrameBytes > 65536);
  await assert.rejects(() => materializeEnvelope(envCtrl, { mode: 'web', fetchImpl: spyFetch }), /control frame/);
  assert.equal(fetched, 0);
});

test('Envelope web mode enforces public HTTPS, rejects local/blob, checks fetch options, aborts oversized stream, and verifies SHA-256', async () => {
  // Reject bad URLs.
  const badUrls = [
    'http://example.org/a.gds',
    'https://user:pass@example.org/a.gds',
    'https://@example.org/a.gds',
    'https://example.org/a.gds?x=1',
    'https://example.org/a.gds?',
    'https://example.org/a.gds#frag',
    'https://Example.org/a.gds',
    'https://localhost/a.gds',
    'https://sub.localhost/a.gds',
    'https://box.local/a.gds',
    'https://svc.internal/a.gds',
    'https://127.0.0.1/a.gds',
    'https://93.184.216.34/a.gds',
    'https://0x7f.0.0.1/a.gds',
    'https://2130706433/a.gds',
    'https://[::1]/a.gds',
    'https://intranet/a.gds'
  ];
  for (const url of badUrls) {
    assert.throws(() => validatePublicHttpsUrl(url), EnvelopeError, `URL ${url} must be rejected`);
  }
  assert.equal(validatePublicHttpsUrl('https://cdn.example.org/ip/pad.gds').origin, 'https://cdn.example.org');

  // Hard reject path/allow and blob in web mode (never touches disk or network).
  const mixedEnv = makeEnvelope({
    d0001: { path: '/etc/secret', allow: { 'main.lyk': { sha256: sha256(sample), size: utf8.encode(sample).byteLength } } }
  });
  await assert.rejects(() => materializeEnvelope(mixedEnv, { mode: 'web' }), /Local path\/allow directories are forbidden/);

  const blobEnv = makeEnvelope({
    d0001: { files: { 'main.lyk': textItem(sample), 'a.gds': blobItem('b1', new Uint8Array([1, 2])) } }
  });
  await assert.rejects(() => materializeEnvelope(blobEnv, { mode: 'web' }), /Blob attachments are forbidden/);

  // Happy path + exact fetch options + allowedOrigins check.
  const gdsBytes = new Uint8Array([0x00, 0x06, 0x00, 0x02, 0x02, 0x58, 0x00, 0x04, 0x04, 0x00]);
  const url = 'https://cdn.example.org/assets/macro.gds';
  const webEnv = makeEnvelope({
    d0001: { files: { 'main.lyk': textItem(sample), 'macro.gds': srcItem(url, gdsBytes) } }
  });

  await assert.rejects(
    () => materializeEnvelope(webEnv, { mode: 'web', allowedOrigins: ['https://other.example.org'] }),
    /not in allowed origins/
  );

  const calls = [];
  const ws = await materializeEnvelope(webEnv, {
    mode: 'web',
    allowedOrigins: ['https://cdn.example.org'],
    fetchImpl: async (reqUrl, init) => {
      calls.push({ reqUrl, init });
      return new Response(gdsBytes, { status: 200, headers: { 'content-length': String(gdsBytes.byteLength) } });
    }
  });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].reqUrl, url);
  assert.deepEqual(calls[0].init, {
    method: 'GET',
    mode: 'cors',
    credentials: 'omit',
    redirect: 'error',
    cache: 'no-store'
  });
  assert.deepEqual(ws.files['d0001/macro.gds'], gdsBytes);

  // Streaming size overrun aborts immediately!
  let cancelled = false;
  let pulls = 0;
  const overrunStream = new ReadableStream({
    pull(controller) {
      pulls++;
      controller.enqueue(new Uint8Array(6)); // 2 pulls = 12 bytes > 10 declared!
    },
    cancel() {
      cancelled = true;
    }
  });
  await assert.rejects(
    () =>
      materializeEnvelope(webEnv, {
        mode: 'web',
        fetchImpl: async () => new Response(overrunStream, { status: 200 })
      }),
    /exceeded size limit/
  );
  assert.equal(cancelled, true, 'oversized stream must call reader.cancel()');
  assert.ok(pulls <= 3);

  // Oversized Content-Length rejected immediately.
  await assert.rejects(
    () =>
      materializeEnvelope(webEnv, {
        mode: 'web',
        fetchImpl: async () => new Response(gdsBytes, { status: 200, headers: { 'content-length': '999999' } })
      }),
    /exceeds declared size limit/
  );

  // SHA-256 mismatch rejected.
  const tamperedBytes = new Uint8Array(gdsBytes);
  tamperedBytes[0] ^= 0xff;
  await assert.rejects(
    () =>
      materializeEnvelope(webEnv, {
        mode: 'web',
        fetchImpl: async () => new Response(tamperedBytes, { status: 200 })
      }),
    /SHA-256 mismatch/
  );

  // fetchEnvelopeManifest enforces public HTTPS + 4 MiB cap.
  const fetchedManifest = await fetchEnvelopeManifest('https://cdn.example.org/m.json', {
    allowedOrigins: ['https://cdn.example.org'],
    fetchImpl: async () => new Response(webEnv, { status: 200 })
  });
  assert.equal(fetchedManifest.text, webEnv);
});

test('Envelope embed mode rejects local/src (zero network), enforces strict 1-to-1 ArrayBuffer attachments, and snapshots bytes', async () => {
  const gdsBytes = new Uint8Array([0, 6, 0, 2, 2, 88, 0, 4, 4, 0]);
  const srcEnv = makeEnvelope({
    d0001: { files: { 'main.lyk': textItem(sample), 'a.gds': srcItem('https://cdn.example.org/a.gds', gdsBytes) } }
  });
  await assert.rejects(
    () =>
      materializeEnvelope(srcEnv, {
        mode: 'embed',
        attachments: {},
        fetchImpl: async () => {
          throw Error('embed must never call fetch');
        }
      }),
    /Remote src URLs are forbidden in embed mode/
  );

  const mixedEnv = makeEnvelope({
    d0001: { path: 'C:\\local', allow: { 'main.lyk': { sha256: sha256(sample), size: utf8.encode(sample).byteLength } } }
  });
  await assert.rejects(() => materializeEnvelope(mixedEnv, { mode: 'embed', attachments: {} }), /Local path\/allow/);

  const embedEnv = makeEnvelope({
    d0001: { files: { 'main.lyk': textItem(sample), 'macro.gds': blobItem('blob_gds_1', gdsBytes) } }
  });

  // Missing attachment / extra attachment / non-ArrayBuffer / wrong SHA-256.
  await assert.rejects(() => materializeEnvelope(embedEnv, { mode: 'embed', attachments: {} }), /attachment count mismatch/);
  await assert.rejects(
    () =>
      materializeEnvelope(embedEnv, {
        mode: 'embed',
        attachments: { blob_gds_1: gdsBytes.slice().buffer, extra: new ArrayBuffer(1) }
      }),
    /attachment count mismatch/
  );
  await assert.rejects(
    () => materializeEnvelope(embedEnv, { mode: 'embed', attachments: { blob_gds_1: gdsBytes } }),
    /must be an ArrayBuffer/
  );
  await assert.rejects(
    () => materializeEnvelope(embedEnv, { mode: 'embed', attachments: { blob_gds_1: new ArrayBuffer(gdsBytes.byteLength) } }),
    /SHA-256 mismatch/
  );

  // Valid ArrayBuffer attachment snapshots bytes independently.
  const buf = gdsBytes.slice().buffer;
  const ws = await materializeEnvelope(embedEnv, { mode: 'embed', attachments: { blob_gds_1: buf } });
  new Uint8Array(buf)[0] = 0xfe;
  assert.deepEqual(ws.files['d0001/macro.gds'], gdsBytes, 'materialized Uint8Array must be an independent snapshot');
});

test('Embed protocol stays backward-compatible, negotiates capabilities, transfers ArrayBuffers, and keeps untagged objects rejected', () => {
  const parent = {};
  const origin = 'https://host.test';
  const token = 'a'.repeat(48);

  // Untagged plain object MUST still return undefined (assertions.test.mjs contract!).
  assert.equal(receive({ origin, source: parent, data: { type: 'fit', token } }, parent, origin, token), undefined);

  // Valid tagged load_envelope accepted and validated.
  const ab = new Uint8Array([1, 2, 3]).buffer;
  const tagged = {
    laylark_envelope_v1: true,
    type: 'load_envelope',
    token,
    envelope: '{}',
    attachments: { b1: ab }
  };
  const parsed = receive({ origin, source: parent, data: tagged }, parent, origin, token);
  assert.equal(parsed?.type, 'load_envelope');
  assert.equal(parsed?.data.envelope, '{}');
  assert.equal(parsed?.data.attachments.b1, ab);
  validate('load_envelope', parsed.data);

  // Extra keys, wrong tag, non-ArrayBuffer, or >8 MiB rejected.
  assert.equal(receive({ origin, source: parent, data: { ...tagged, extra: 1 } }, parent, origin, token), undefined);
  assert.equal(receive({ origin, source: parent, data: { ...tagged, laylark_envelope_v1: false } }, parent, origin, token), undefined);
  assert.equal(
    receive({ origin, source: parent, data: { ...tagged, attachments: { b1: new Uint8Array([1]) } } }, parent, origin, token),
    undefined
  );
  assert.equal(
    receive({ origin, source: parent, data: { ...tagged, attachments: { b1: new ArrayBuffer(8 * 1024 * 1024 + 1) } } }, parent, origin, token),
    undefined
  );

  // packages/viewer/embed.js mount() + loadEnvelope().
  const viewerOrigin = 'https://viewer.test';
  let onMsg;
  let lastPost = null;
  const frame = {
    contentWindow: {
      postMessage(...args) {
        lastPost = args;
      }
    },
    remove() {}
  };
  const hostWin = {
    location: { origin: 'https://host.test' },
    addEventListener: (_, fn) => {
      onMsg = fn;
    },
    removeEventListener: () => {
      onMsg = null;
    }
  };
  const events = [];
  const ctrl = mount(
    { ownerDocument: { defaultView: hostWin, createElement: () => frame }, append() {} },
    viewerOrigin,
    (ev) => events.push(ev)
  );
  // Legacy child ready without capabilities rejects loadEnvelope.
  onMsg({ origin: viewerOrigin, source: frame.contentWindow, data: JSON.stringify({ type: 'ready', token }) });
  assert.throws(() => ctrl.loadEnvelope('{}'), /does not support workspace envelope 0\.1/);

  // Capable child ready enables loadEnvelope with Transferables.
  onMsg({
    origin: viewerOrigin,
    source: frame.contentWindow,
    data: JSON.stringify({ type: 'ready', token, data: EMBED_CAPABILITIES })
  });
  const transferBuf = new Uint8Array([9, 8, 7]).buffer;
  ctrl.loadEnvelope('{"ok":1}', { gds0: transferBuf });
  assert.equal(lastPost[0].laylark_envelope_v1, true);
  assert.equal(lastPost[0].type, 'load_envelope');
  assert.equal(lastPost[0].token, token);
  assert.equal(lastPost[0].envelope, '{"ok":1}');
  assert.equal(lastPost[0].attachments.gds0, transferBuf);
  assert.equal(lastPost[1], viewerOrigin);
  assert.deepEqual(lastPost[2], [transferBuf]);

  // Rejects duplicate ArrayBuffer reference & non-ArrayBuffer.
  assert.throws(() => ctrl.loadEnvelope('{}', { a: transferBuf, b: transferBuf }), /Duplicate ArrayBuffer/);
  assert.throws(() => ctrl.loadEnvelope('{}', { a: new Uint8Array(4) }), /must be an ArrayBuffer/);
  ctrl.dispose();
});

test('Wasm.runtimeProject strips non-ABI envelope metadata and Desktop.openTarget preserves session on approvalRequired', async () => {
  const envText = makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) } } });
  const ws = await materializeEnvelope(envText, { mode: 'web' });
  const clean = runtimeProject(ws);
  assert.deepEqual(Object.keys(clean).sort(), ['cache', 'evalConfig', 'files']);
  assert.equal(clean.cache, false);
  assert.equal('readonly' in clean, false);
  assert.equal('envelope' in clean, false);
  assert.equal('inspection' in clean, false);

  // Must pass packages/runtime/abi.js::workspace() with zero RuntimeError!
  const packed = abiWorkspace(clean);
  assert.equal(packed.fields.eval_config, 'eval-config.json');
  assert.equal(packed.fields.cache, false);
  assert.equal(packed.fields.files.length, 2);

  // Verify Wasm.record forwards cleanInput and locks modules readonly.
  const seenCalls = [];
  const mockWasm = new Wasm(async (method, arg) => {
    seenCalls.push([method, arg]);
    if (method === 'load') return { entry: 0, modules: [{ root: 'app', file: 'main.lyk', path: 'd0001/main.lyk', readonly: false }] };
    if (method === 'record') return { roots: [], nodes: [], content: 'x' };
    if (method === 'state') return { revision: '1', view: '1' };
    if (method === 'artifact') return arg === 'sidecar' || arg === 'gds' ? new Uint8Array(0) : utf8.encode('{}');
    return {};
  });
  const res = await mockWasm.record(ws);
  assert.equal(seenCalls[0][0], 'load');
  assert.equal('envelope' in seenCalls[0][1], false);
  assert.equal(seenCalls[0][1].cache, false);
  assert.equal(res.load.modules[0].readonly, true);

  // Desktop approval reservation keeps existing opened target untouched when approvalRequired is returned.
  const invokeCalls = [];
  const d = new Desktop(
    async (cmd, args) => {
      invokeCalls.push([cmd, args]);
      if (cmd === 'load_settings') return { values: { recentFiles: [] } };
      if (cmd === 'open_target') {
        if (!args.approval) {
          return {
            approvalRequired: true,
            inspection: {
              remoteOrigins: ['https://cdn.example.org'],
              remoteFiles: [],
              localDirs: [],
              hasLocal: false,
              envelopeSha256: 'a'.repeat(64)
            }
          };
        }
        return { path: args.path, resolvedPath: args.path, folder: '/tmp', displayName: 'env.json', kind: 'envelope' };
      }
      if (cmd === 'core_call') {
        const req = JSON.parse(args.body);
        return { op: 'reply', request: req.request, revision: '1', view: '1', planes: 511 };
      }
      return null;
    },
    async () => () => {}
  );
  const reply1 = await d.openTarget('/tmp/env.json');
  assert.equal(reply1.approvalRequired, true);
  assert.equal(d.epoch, 0, 'approvalRequired must not advance desktop session epoch');
  assert.equal(d.opened, null);
  const reply2 = await d.openTarget('/tmp/env.json', null, {
    approvedOrigins: ['https://cdn.example.org'],
    envelopeSha256: 'a'.repeat(64),
    approvedLocal: false
  });
  assert.equal(reply2.kind, 'envelope');
  assert.equal(d.epoch, 1);
  assert.deepEqual(invokeCalls[1][1].approval, {
    approvedOrigins: ['https://cdn.example.org'],
    envelopeSha256: 'a'.repeat(64),
    approvedLocal: false
  });
});

test('Envelope approval modal hides in embed mode, focuses Cancel, renders R1 #5 notice, and viewer_stage anchors remain unique', async () => {
  const env = fakeDom();
  try {
    const embedCtrl = createEnvelopeApprovalController({ embedded: true });
    assert.equal(await embedCtrl.prompt({ sourceName: 'x.json' }), false);
    assert.equal(env.dlg.open, false);

    const webCtrl = createEnvelopeApprovalController({ embedded: false });
    const insp = inspectEnvelope(
      parseEnvelope(
        makeEnvelope({
          d0001: {
            files: {
              'main.lyk': textItem(sample),
              'pad.gds': srcItem('https://cdn.example.org/pad.gds', new Uint8Array([1, 2, 3, 4]))
            }
          }
        })
      )
    );
    const pCancel = webCtrl.prompt({ inspection: insp, sourceName: 'preview.json' });
    assert.equal(env.dlg.open, true);
    assert.equal(env.nodes.get('envelopeApproveCancel').focused, true, 'Cancel must receive default focus');
    env.nodes.get('envelopeApproveCancel').onclick();
    assert.equal(await pCancel, false);

    const pApprove = webCtrl.prompt({ inspection: insp, sourceName: 'preview.json' });
    env.nodes.get('envelopeApproveOk').onclick();
    assert.equal(await pApprove, true);
  } finally {
    env.restore();
  }

  // Verify site/scripts/viewer_stage.py exact replacement anchors remain unique in viewer/ui/workbench.js.
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.equal(wb.split('if (channel) {\n      channel.listen').length - 1, 1);
  assert.equal(wb.split("    el('sample').onchange();").length - 1, 1);
});

test('Real Wasm runtime evaluates materialized web & embed envelopes end-to-end', async (t) => {
  const wasmPath = process.env.LAYLARK_WASM;
  if (!wasmPath) {
    t.skip('LAYLARK_WASM not set');
    return;
  }
  const { createRuntime } = await import('../../packages/runtime/index.js');
  const wasmBytes = readFileSync(wasmPath);
  const rawCfg =
    '{"schema":"laylark.eval_config","schema_version":"0.2","entry_root":"app","entry_file":"main.lyk","roots":{"app":{"path":"d0001"}},"resource_limits":{"steps":1000000}}';
  const envWeb = makeEnvelope({ d0001: { files: { 'main.lyk': textItem(sample) } } }, rawCfg);
  const wsWeb = await materializeEnvelope(envWeb, { mode: 'web' });

  const mainBytes = utf8.encode(sample);
  const envEmbed = makeEnvelope({ d0001: { files: { 'main.lyk': blobItem('src0', mainBytes) } } }, rawCfg);
  const wsEmbed = await materializeEnvelope(envEmbed, { mode: 'embed', attachments: { src0: mainBytes.slice().buffer } });

  const evalWs = async (ws) => {
    const rt = await createRuntime(wasmBytes);
    try {
      const clean = runtimeProject(ws);
      await rt.load(clean);
      await rt.record(clean);
      return sha256(await rt.artifact('gds'));
    } finally {
      rt.close();
    }
  };
  const [hWeb, hEmbed] = await Promise.all([evalWs(wsWeb), evalWs(wsEmbed)]);
  assert.equal(hWeb, hEmbed, 'web and embed materialized envelopes must produce byte-identical GDS');
  assert.match(hWeb, /^[0-9a-f]{64}$/);
});

test('R1 review regressions: dir case conflict, u64 revision control frame, gzip Content-Length, entry/inline modal, __proto__/dup embed, 4.2 MiB Web manifest', async () => {
  // P2 #5: Directory prefix case collision (A/x vs a/y) rejected to match Rust envelope.rs.
  assert.throws(
    () =>
      parseEnvelope(
        makeEnvelope({
          d0001: { files: { 'A/x.lyk': textItem('a'), 'a/y.lyk': textItem('b') } }
        })
      ),
    /Case-insensitive directory conflict/
  );
  // Same-cased shared parent directory stays valid.
  assert.ok(
    parseEnvelope(
      makeEnvelope({
        d0001: { files: { 'A/x.lyk': textItem('a'), 'A/y.lyk': textItem('b') } }
      })
    )
  );

  // P2 #6: Default control-frame precheck budgets 20-char u64::MAX revision width so revision >= 10 cannot overflow 64 KiB.
  const cfgBytes = utf8.encode(makeConfig()).byteLength;
  const entries = [];
  for (let i = 0; i < 82; i++) {
    entries.push({ vpath: `d0001/${'p'.repeat(760)}_${String(i).padStart(2, '0')}.lyk`, size: 1 });
  }
  const baseRev1 = computeControlFrameBytes(cfgBytes, entries, '1');
  const diff = 65530 - baseRev1;
  assert.ok(diff > 40, `expected headroom to tune exact boundary, diff=${diff}`);
  entries.push({ vpath: `d0001/${'q'.repeat(diff - 33)}.lyk`, size: 1 });
  const atRev1 = computeControlFrameBytes(cfgBytes, entries, '1');
  const atRevMax = computeControlFrameBytes(cfgBytes, entries);
  assert.ok(atRev1 <= 65536, `expected <= 65536 at revision 1, got ${atRev1}`);
  assert.ok(atRevMax > 65536, `expected > 65536 at u64::MAX revision, got ${atRevMax}`);
  assert.equal(atRevMax - atRev1, 19);

  // P2 #7: Compressed HTTPS response (Content-Encoding: gzip) skips encoded Content-Length pre-reject while still enforcing decoded byte cap + SHA-256.
  const tinyPayload = utf8.encode('0123456789'); // 10 bytes
  const gzipEnv = makeEnvelope({
    d0001: {
      files: {
        'main.lyk': textItem(sample),
        'tiny.bin': srcItem('https://cdn.example.org/tiny.bin', tinyPayload)
      }
    }
  });
  const mkResp = (headersObj, chunks) => ({
    ok: true,
    status: 200,
    redirected: false,
    type: 'cors',
    headers: {
      get: (k) => headersObj[k.toLowerCase()] ?? null
    },
    body: {
      getReader() {
        let i = 0;
        return {
          async read() {
            return i < chunks.length ? { done: false, value: chunks[i++] } : { done: true };
          },
          async cancel() {},
          releaseLock() {}
        };
      },
      async cancel() {}
    }
  });
  const wsGzip = await materializeEnvelope(gzipEnv, {
    mode: 'web',
    allowedOrigins: ['https://cdn.example.org'],
    fetchImpl: async () => mkResp({ 'content-encoding': 'gzip', 'content-length': '42' }, [tinyPayload])
  });
  assert.deepEqual(wsGzip.files['d0001/tiny.bin'], tinyPayload);
  // CORS hides Content-Encoding by default while still exposing Content-Length; do not false-reject compressed responses.
  const wsCorsHiddenEncoding = await materializeEnvelope(gzipEnv, {
    mode: 'web',
    allowedOrigins: ['https://cdn.example.org'],
    fetchImpl: async () => mkResp({ 'content-length': '30' }, [tinyPayload])
  });
  assert.deepEqual(wsCorsHiddenEncoding.files['d0001/tiny.bin'], tinyPayload);
  // CORS hidden encoding still enforces streamed decoded byte limit.
  await assert.rejects(
    () =>
      materializeEnvelope(gzipEnv, {
        mode: 'web',
        allowedOrigins: ['https://cdn.example.org'],
        fetchImpl: async () => mkResp({ 'content-length': '30' }, [new Uint8Array(tinyPayload.length + 1)])
      }),
    /exceeded size limit/
  );
  // Identity encoding with Content-Length > size still rejects early.
  await assert.rejects(
    () =>
      materializeEnvelope(gzipEnv, {
        mode: 'web',
        allowedOrigins: ['https://cdn.example.org'],
        fetchImpl: async () => mkResp({ 'content-encoding': 'identity', 'content-length': '42' }, [tinyPayload])
      }),
    /exceeds declared size limit/
  );

  // P2 #8: Inspection exposes entrySummary + inlineFiles and modal renders both for JS camelCase and Rust snake_case.
  const insp = inspectEnvelope(parseEnvelope(gzipEnv));
  assert.equal(insp.entrySummary.mode, 'entry');
  assert.equal(insp.entrySummary.root, 'app');
  assert.equal(insp.inlineFiles.length, 1);
  assert.equal(insp.inlineFiles[0].vpath, 'd0001/main.lyk');
  const dom = fakeDom();
  try {
    const collectText = (el) => {
      let out = el.textContent || '';
      for (const ch of el.children || []) out += ' ' + collectText(ch);
      return out;
    };
    const ctrl = createEnvelopeApprovalController({ embedded: false });
    const rustPayload = {
      entry_summary: { mode: 'entry', root: 'app', file: 'main.lyk', entry_name: 'top', cell: null },
      remote_origins: ['https://cdn.example.org'],
      remote_files: [{ virtual_path: 'd0001/tiny.bin', url: 'https://cdn.example.org/tiny.bin', origin: 'https://cdn.example.org', size: 10, sha256: sha256(tinyPayload) }],
      inline_files: [{ virtual_path: 'd0001/main.lyk', size: utf8.encode(sample).byteLength, sha256: sha256(sample) }],
      local_directories: [],
      total_files: 2,
      total_bytes: 10 + utf8.encode(sample).byteLength,
      has_local: false,
      has_remote: true,
      envelope_sha256: 'b'.repeat(64)
    };
    const p = ctrl.prompt({ inspection: rustPayload, sourceName: 'rust.json' });
    const rendered = collectText(dom.dlg);
    assert.match(rendered, /app\/main\.lyk.*@entry top/);
    assert.match(rendered, /Inline Text Files \(1\)/);
    assert.match(rendered, /d0001\/main\.lyk/);
    dom.nodes.get('envelopeApproveCancel').onclick();
    assert.equal(await p, false);
  } finally {
    dom.restore();
  }

  // P2 #9: Embed sender/receiver parity on __proto__ attachment key and duplicate ArrayBuffer rejection.
  const protoBuf = new Uint8Array([10, 20, 30]).buffer;
  const protoAtt = Object.create(null);
  protoAtt['__proto__'] = protoBuf;
  let capturedMsg = null;
  let capturedTransfer = null;
  const viewerOrigin = 'https://viewer.example.org';
  const listeners = [];
  const fakeHost = {
    location: { origin: 'https://host.example.org' },
    addEventListener: (_t, fn) => listeners.push(fn),
    removeEventListener: () => {}
  };
  const fakeFrame = {
    contentWindow: {
      postMessage(msg, _origin, transfer) {
        capturedMsg = msg;
        capturedTransfer = transfer;
      }
    },
    remove() {}
  };
  const fakeContainer = {
    ownerDocument: { defaultView: fakeHost, createElement: () => fakeFrame },
    append() {}
  };
  const mounted = mount(fakeContainer, viewerOrigin + '/viewer/', () => {});
  const tok = 'a'.repeat(48);
  listeners[0]({
    origin: viewerOrigin,
    source: fakeFrame.contentWindow,
    data: JSON.stringify({ type: 'ready', token: tok, data: EMBED_CAPABILITIES })
  });
  const protoEnvText = makeEnvelope({
    d0001: {
      files: {
        'main.lyk': textItem(sample),
        'data.bin': blobItem('__proto__', new Uint8Array(protoBuf))
      }
    }
  });
  mounted.loadEnvelope(protoEnvText, protoAtt);
  assert.equal(Object.getPrototypeOf(capturedMsg.attachments), null);
  assert.equal(Object.hasOwn(capturedMsg.attachments, '__proto__'), true);
  assert.deepEqual(capturedTransfer, [protoBuf]);
  const receivedProto = receive(
    { origin: viewerOrigin, source: fakeFrame.contentWindow, data: capturedMsg },
    fakeFrame.contentWindow,
    viewerOrigin,
    tok
  );
  assert.ok(receivedProto, 'receiver must accept null-prototype attachments with __proto__ own key');
  validate(receivedProto.type, receivedProto.data);
  const matProto = await materializeEnvelope(receivedProto.data.envelope, {
    mode: 'embed',
    attachments: receivedProto.data.attachments
  });
  assert.deepEqual(matProto.files['d0001/data.bin'], new Uint8Array([10, 20, 30]));
  // Receiver must also reject duplicate ArrayBuffer references directly.
  const dupBuf = new Uint8Array([1, 2]).buffer;
  assert.equal(
    receive(
      {
        origin: viewerOrigin,
        source: fakeFrame.contentWindow,
        data: { laylark_envelope_v1: true, type: 'load_envelope', token: tok, envelope: '{}', attachments: { a: dupBuf, b: dupBuf } }
      },
      fakeFrame.contentWindow,
      viewerOrigin,
      tok
    ),
    undefined,
    'receiver must reject duplicate ArrayBuffer references'
  );
  assert.throws(
    () => validate('load_envelope', { envelope: '{}', attachments: { a: dupBuf, b: dupBuf } }),
    /Invalid load_envelope options/
  );
  mounted.dispose();

  // P2 #10: Standalone Web manifest > 4 MiB (e.g. 4.2 MiB inline workspace) is accepted by fetchEnvelopeManifest.
  assert.equal(MAX_EMBED_CONTROL_BYTES, 4 * 1024 * 1024);
  assert.equal(MAX_WEB_MANIFEST_BYTES, 16 * 1024 * 1024);
  const bigInlineText = sample + '\n# ' + 'x'.repeat(4_300_000) + '\n';
  const bigManifestText = makeEnvelope({ d0001: { files: { 'main.lyk': textItem(bigInlineText) } } });
  const bigManifestBytes = utf8.encode(bigManifestText);
  assert.ok(bigManifestBytes.byteLength > MAX_EMBED_CONTROL_BYTES, 'manifest should exceed 4 MiB embed cap');
  const fetchedManifest = await fetchEnvelopeManifest('https://cdn.example.org/large.json', {
    allowedOrigins: ['https://cdn.example.org'],
    fetchImpl: async () =>
      mkResp({ 'content-length': String(bigManifestBytes.byteLength) }, [bigManifestBytes])
  });
  assert.equal(fetchedManifest.text.length, bigManifestText.length);
  const bigInsp = inspectEnvelope(parseEnvelope(fetchedManifest.text));
  assertWasmQuotas(bigInsp);
});

test('R1 P1 #2: Failed envelope evaluation leaves prior editable workspace extensible and recoverable (real Wasm)', async (t) => {
  // Contract check: workbench.js stages candidate input in callOpts and commits only after record() succeeds.
  const wb = readFileSync(new URL('../ui/workbench.js', import.meta.url), 'utf8');
  assert.match(wb, /const targetInput = opts\.input \?\? input;/);
  assert.match(wb, /callOpts\.input = materialized;/);
  const wasmPath = process.env.LAYLARK_WASM;
  if (!wasmPath) {
    t.skip('LAYLARK_WASM not set');
    return;
  }
  const { createRuntime } = await import('../../packages/runtime/index.js');
  const { project } = await import('../ui/shells/wasm.js');
  const wasmBytes = readFileSync(wasmPath);
  const rt = await createRuntime(wasmBytes);
  try {
    const editable = project({ 'main.lyk': sample });
    assert.equal(Object.isExtensible(editable.files), true);
    await rt.load(editable);
    await rt.record(editable);

    // Valid-hash envelope with syntax error inside d0001/main.lyk.
    const badSource = 'from __future__ import laylark_0_2\ndef broken(:\n';
    const badEnv = await materializeEnvelope(
      makeEnvelope({ d0001: { files: { 'main.lyk': textItem(badSource) } } }),
      { mode: 'web' }
    );
    assert.equal(Object.isExtensible(badEnv.files), false);
    const badClean = runtimeProject(badEnv);
    await assert.rejects(async () => {
      await rt.load(badClean);
      await rt.record(badClean);
    });

    // Prior editable workspace remains completely uncorrupted & extensible after failed envelope record.
    assert.equal(Object.isExtensible(editable.files), true);
    editable.files['main.lyk'] = sample + '\n# user edit after failed envelope\n';
    await rt.load(editable);
    await rt.record(editable);
    assert.ok((await rt.artifact('gds')).byteLength > 0);
  } finally {
    rt.close();
  }
});
