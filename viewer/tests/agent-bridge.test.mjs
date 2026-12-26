import test from 'node:test';
import assert from 'node:assert/strict';
import { createAgentAPI } from '../ui/render/agent-api.js';
import {
  formatAgentCliCommand,
  formatAgentInstructions,
  dispatchAgentBridgeCommand,
  createAgentBridgeController
} from '../ui/render/agent-bridge.js';

function makeFakeElement(tag = 'div') {
  const attrs = new Map();
  const children = [];
  const el = {
    tagName: tag.toUpperCase(),
    className: '',
    textContent: '',
    hidden: false,
    disabled: false,
    open: false,
    title: '',
    dataset: {},
    children,
    setAttribute(k, v) {
      attrs.set(k, String(v));
    },
    getAttribute(k) {
      return attrs.get(k) ?? null;
    },
    append(...items) {
      for (const item of items) {
        if (item && typeof item === 'object') children.push(item);
      }
    },
    replaceChildren(...items) {
      children.length = 0;
      this.append(...items);
    },
    showModal() {
      this.open = true;
    },
    close() {
      this.open = false;
    },
    find(predicate) {
      for (const c of children) {
        if (predicate(c)) return c;
        if (c.find) {
          const hit = c.find(predicate);
          if (hit) return hit;
        }
      }
      return null;
    }
  };
  return el;
}

test('formatAgentCliCommand and formatAgentInstructions emit valid CLI and bilingual guides', () => {
  assert.equal(formatAgentCliCommand({ running: false }), '');
  const status = {
    running: true,
    port: 49201,
    url: 'http://127.0.0.1:49201',
    key: 'a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4'
  };
  assert.equal(
    formatAgentCliCommand(status),
    'laylark-viewer --agent-exec --port 49201 --key a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4 state'
  );
  const en = formatAgentInstructions(status, 'en');
  assert.match(en, /127\.0\.0\.1:49201/);
  assert.match(en, /LAYLARK_AGENT_KEY/);
  assert.match(en, /export-png --out/);
  assert.match(en, /Authorization: Bearer/);

  const zh = formatAgentInstructions(status, 'zh-CN');
  assert.match(zh, /回环/);
  assert.match(zh, /LAYLARK_AGENT_KEY/);
  assert.match(zh, /set-render-mode/);
});

test('dispatchAgentBridgeCommand handles state, commands, run success, and errors', async () => {
  const api = {
    state: () => ({ shell: 'desktop', busy: false }),
    commands: () => ['fit', 'export-png'],
    run: async (cmd, args) =>
      cmd === 'fit'
        ? { ok: true, result: { fitted: true, args } }
        : { ok: false, reason: 'busy', message: 'Viewer is busy' }
  };
  assert.deepEqual(await dispatchAgentBridgeCommand(api, { command: 'state' }), {
    ok: true,
    command: 'state',
    result: { shell: 'desktop', busy: false }
  });
  assert.deepEqual(await dispatchAgentBridgeCommand(api, { command: 'commands' }), {
    ok: true,
    command: 'commands',
    result: ['fit', 'export-png']
  });
  assert.deepEqual(await dispatchAgentBridgeCommand(api, { command: 'fit', args: { pad: 2 } }), {
    ok: true,
    command: 'fit',
    result: { fitted: true, args: { pad: 2 } }
  });
  assert.deepEqual(await dispatchAgentBridgeCommand(api, { command: 'set-view' }), {
    ok: false,
    command: 'set-view',
    reason: 'busy',
    error: 'Viewer is busy'
  });
});

test('createAgentBridgeController manages desktop-only pill, start/stop/rotate, key masking, copy, and exec replies', async () => {
  const prevDoc = globalThis.document;
  globalThis.document = {
    documentElement: { lang: 'en' },
    createElement: (tag) => makeFakeElement(tag)
  };
  try {
    // Non-desktop keeps pill hidden
    const webPill = makeFakeElement('button');
    const webModal = makeFakeElement('dialog');
    const webCtl = createAgentBridgeController({
      session: {},
      desktop: false,
      pillEl: webPill,
      modalEl: webModal
    });
    assert.equal(webCtl.enabled, false);
    assert.equal(webPill.hidden, true);

    // Desktop controller lifecycle
    let running = false;
    let keySeq = 0;
    const replies = [];
    const copied = [];
    const session = {
      agentBridgeStatus: async () =>
        running
          ? { running: true, port: 45555, url: 'http://127.0.0.1:45555', key: `deadbeef000011112222333${keySeq}` }
          : { running: false, port: null, url: null, key: null },
      agentBridgeStart: async () => {
        running = true;
        keySeq += 1;
        return session.agentBridgeStatus();
      },
      agentBridgeStop: async () => {
        running = false;
        return session.agentBridgeStatus();
      },
      agentBridgeRotateKey: async () => {
        keySeq += 1;
        return session.agentBridgeStatus();
      },
      agentBridgeReply: async (reqId, result) => {
        replies.push({ reqId, result });
        return true;
      }
    };
    const pill = makeFakeElement('button');
    const modal = makeFakeElement('dialog');
    const ctl = createAgentBridgeController({
      session,
      desktop: true,
      pillEl: pill,
      modalEl: modal,
      getApi: () => ({ state: () => ({ ok: 1 }), commands: () => [], run: async () => ({ ok: true, result: {} }) }),
      getLang: () => 'en',
      copy: async (text) => {
        copied.push(text);
        return true;
      }
    });

    assert.equal(pill.hidden, false);
    assert.equal(pill.dataset.state, 'off');
    assert.equal(pill.textContent, 'Agent');

    await ctl.openDialog();
    assert.equal(modal.open, true);

    await ctl.start();
    assert.equal(pill.dataset.state, 'on');
    assert.equal(pill.textContent, 'Agent :45555');

    // Key is masked by default
    const keyElMasked = modal.find((c) => c.dataset?.agentField === 'key');
    assert.ok(keyElMasked.textContent.startsWith('•'));
    assert.doesNotMatch(keyElMasked.textContent, /deadbeef/);

    // Reveal key
    modal.find((c) => c.dataset?.agentAction === 'toggle-key').onclick();
    const keyElShown = modal.find((c) => c.dataset?.agentField === 'key');
    assert.equal(keyElShown.textContent, 'deadbeef0000111122223331');

    // Copy CLI & Copy Guide
    await modal.find((c) => c.dataset?.agentAction === 'copy-cli').onclick();
    await modal.find((c) => c.dataset?.agentAction === 'copy-guide').onclick();
    assert.equal(copied.length, 2);
    assert.match(copied[0], /--agent-exec --port 45555 --key deadbeef0000111122223331 state/);
    assert.match(copied[1], /LAYLARK_AGENT_KEY/);

    // Rotate key updates displayed key
    await ctl.rotateKey();
    assert.equal(modal.find((c) => c.dataset?.agentField === 'key').textContent, 'deadbeef0000111122223332');

    // Bridge exec event dispatches and calls agentBridgeReply
    await ctl.handleExecEvent({ reqId: 'ag-1-abc', command: 'state', args: {} });
    assert.deepEqual(replies, [
      { reqId: 'ag-1-abc', result: { ok: true, command: 'state', result: { ok: 1 } } }
    ]);

    // Stop resets pill back to grey off state
    await ctl.stop();
    assert.equal(pill.dataset.state, 'off');
    assert.equal(pill.textContent, 'Agent');
  } finally {
    globalThis.document = prevDoc;
  }
});

test('S3: every CLI example emitted by formatAgentInstructions passes real createAgentAPI validation', async () => {
  const status = {
    running: true,
    epoch: 1,
    port: 49201,
    url: 'http://127.0.0.1:49201',
    key: 'a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4'
  };
  const executed = [];
  const { api } = createAgentAPI({
    shell: 'desktop',
    snapshot: () => ({}),
    execute: (id, args) => {
      executed.push({ id, args });
      return { ok: true };
    },
    locked: () => false,
    busy: () => false,
    enabled: () => true,
    checked: () => false
  });

  for (const lang of ['en', 'zh-CN']) {
    const text = formatAgentInstructions(status, lang);
    assert.match(text, /Close the "Connect to Agent" dialog|关闭桌面端「连接 Agent」弹窗/);
    assert.doesNotMatch(text, /mode=bitmap|--json cx=/);
    const cliLines = text
      .split('\n')
      .map((l) => l.trim())
      .filter((l) => l.startsWith('laylark-viewer --agent-exec '));
    assert.ok(cliLines.length >= 8, `Expected >=8 CLI examples for ${lang}`);

    for (const line of cliLines) {
      const tokens = line.split(/\s+/).slice(2); // drop binary and --agent-exec
      let command = null;
      const args = {};
      for (let i = 0; i < tokens.length; i++) {
        const tok = tokens[i];
        if (tok === '--port' || tok === '--key' || tok === '--out' || tok === '--timeout') {
          i++;
          continue;
        }
        if (tok === '--arg' || tok === '--json') {
          const pair = tokens[++i];
          const eq = pair.indexOf('=');
          const k = pair.slice(0, eq);
          const v = pair.slice(eq + 1);
          args[k] = tok === '--arg' ? v : JSON.parse(v);
          continue;
        }
        if (!tok.startsWith('-') && !command) command = tok;
      }
      assert.ok(command, `Could not parse command from: ${line}`);
      const res = await dispatchAgentBridgeCommand(api, { command, args });
      assert.equal(res.ok, true, `Example failed validation (${lang}): ${line} -> ${JSON.stringify(res)}`);
    }
  }
  assert.ok(executed.some((e) => e.id === 'set-view' && Array.isArray(e.args.center) && e.args.zoom === 1));
  assert.ok(executed.some((e) => e.id === 'set-render-mode' && e.args.mode === 'coverage'));
});

test('M3: queued FIFO commands are dropped without mutating state after bridge stop or request timeout', async () => {
  const prevDoc = globalThis.document;
  globalThis.document = {
    documentElement: { lang: 'en' },
    createElement: (tag) => makeFakeElement(tag)
  };
  try {
    let clock = 1000;
    let releaseSlow = null;
    const executed = [];
    const { api } = createAgentAPI({
      shell: 'desktop',
      snapshot: () => ({}),
      async execute(id, args) {
        executed.push({ id, args });
        if (id === 'fit') {
          await new Promise((resolve) => {
            releaseSlow = resolve;
          });
        }
        return { done: id };
      },
      locked: () => false,
      busy: () => false,
      enabled: () => true,
      checked: () => false
    });

    let epoch = 0;
    let running = false;
    const replies = [];
    const session = {
      agentBridgeStatus: async () =>
        running
          ? { running: true, epoch, port: 45555, url: 'http://127.0.0.1:45555', key: '0123456789abcdef01234567' }
          : { running: false, epoch, port: null, url: null, key: null },
      agentBridgeStart: async () => {
        running = true;
        epoch += 1;
        return session.agentBridgeStatus();
      },
      agentBridgeStop: async () => {
        running = false;
        epoch += 1;
        return session.agentBridgeStatus();
      },
      agentBridgeReply: async (reqId, result) => {
        replies.push({ reqId, result });
        return true;
      }
    };

    const ctl = createAgentBridgeController({
      session,
      desktop: true,
      pillEl: makeFakeElement('button'),
      modalEl: makeFakeElement('dialog'),
      getApi: () => api,
      now: () => clock
    });

    const started = await ctl.start();
    assert.equal(started.epoch, 1);

    // 1) Timeout cancellation: slow `fit` blocks FIFO; queued `toggle-grid` expires before `fit` resolves.
    const slowP = ctl.handleExecEvent({ reqId: 'r-slow', epoch: 1, timeoutMs: 5000, command: 'fit', args: {} });
    const timedOutP = ctl.handleExecEvent({
      reqId: 'r-timeout',
      epoch: 1,
      timeoutMs: 200,
      command: 'toggle-grid',
      args: {}
    });
    // Advance clock past r-timeout deadline while `fit` is still in flight.
    await Promise.resolve();
    clock += 300;
    releaseSlow();
    await Promise.all([slowP, timedOutP]);
    assert.deepEqual(executed.map((e) => e.id), ['fit'], 'Timed-out queued command must NOT execute');
    assert.deepEqual(replies.map((r) => r.reqId), ['r-slow']);

    // 2) Stop cancellation: slow `fit` blocks FIFO; bridge stops before queued `all-layers-off` starts.
    executed.length = 0;
    replies.length = 0;
    releaseSlow = null;
    const slow2 = ctl.handleExecEvent({ reqId: 'r-slow2', epoch: 1, timeoutMs: 5000, command: 'fit', args: {} });
    const stoppedQ = ctl.handleExecEvent({
      reqId: 'r-stopped',
      epoch: 1,
      timeoutMs: 5000,
      command: 'all-layers-off',
      args: {}
    });
    await Promise.resolve();
    await ctl.stop();
    releaseSlow();
    await Promise.all([slow2, stoppedQ]);
    assert.deepEqual(executed.map((e) => e.id), ['fit'], 'Queued command after stop must NOT execute');
    assert.equal(replies.length, 0, 'Late replies after stop must not be sent');
  } finally {
    globalThis.document = prevDoc;
  }
});
