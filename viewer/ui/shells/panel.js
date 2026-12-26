import { Wasm } from './wasm.js';
import { start } from '../workbench.js';
import { revealStartup } from '../startup.js';
import { localized, node, t } from '../render/chrome.js';
import {
  parsePanelKey, importPanelKey, randomNonce, makePanelHeaders, verifyPanelResponse,
  snapshotStorageKey, createSnapshotStore, mergePushSnapshot, buildPullFiles, applyPullAck, warmServiceWorker
} from '../render/panel-protocol.js';

export function nextPollDelay(offlineStreak) {
  return [850, 850, 1200, 1800, 3000][Math.min(offlineStreak, 4)];
}

export function watchPanelWake(wake) {
  const visible = () => { if (!document.hidden) wake(); };
  window.addEventListener('focus', wake);
  document.addEventListener('visibilitychange', visible);
  window.addEventListener('pagehide', () => {
    window.removeEventListener('focus', wake);
    document.removeEventListener('visibilitychange', visible);
  }, { once: true });
}

function indicator(minimal, poll) {
  const button = node('button'), popover = node('section'), status = node('strong'), summary = node('span');
  button.type = 'button';
  button.id = 'panel-sync';
  popover.id = 'panel-status';
  button.setAttribute('aria-controls', popover.id);
  button.setAttribute('aria-haspopup', 'true');
  const check = node('button');
  check.type = 'button';
  check.onclick = poll;
  popover.append(status, summary, check);
  for (const type of ['pointerdown', 'pointerup', 'dblclick', 'wheel']) {
    popover.addEventListener(type, e => e.stopPropagation());
  }
  function toggle(open) {
    if (open) document.dispatchEvent(new CustomEvent('panel-popover-open', { detail: { source: button } }));
    if (open) poll();
    popover.hidden = !open;
    button.setAttribute('aria-expanded', String(open));
  }
  toggle(false);
  button.onclick = () => toggle(popover.hidden);
  document.addEventListener('panel-popover-open', e => { if (e.detail.source !== button) toggle(false); });
  document.addEventListener('pointerdown', e => {
    if (!button.contains(e.target) && !popover.contains(e.target)) toggle(false);
  }, true);
  document.addEventListener('keydown', e => {
    if (e.key === 'Escape' && !popover.hidden && !document.querySelector('dialog[open]')) {
      e.preventDefault();
      e.stopPropagation();
      toggle(false);
      button.focus?.({ preventScroll: true });
    }
  }, true);
  minimal.mountPanelControls(toolbar => {
    toolbar.append(button);
    toolbar.after(popover);
  });
  return (state, pending, message) => {
    const labels = {
      offline: t('离线', 'Offline'), connected: t('已连接', 'Connected'), pending: t('待同步', 'Pending'),
      conflict: t('文件冲突', 'File conflict'), missing: t('缺少密钥', 'Missing panel key'),
      standby: t('其他标签页正在同步', 'Sync active in another tab'), error: t('同步失败', 'Sync failed')
    };
    button.dataset.state = state;
    status.textContent = message || labels[state];
    button.title = t('面板同步 · ', 'Panel sync · ') + status.textContent;
    button.setAttribute('aria-label', button.title);
    summary.textContent = t('待同步评论 · ', 'Pending comments · ') + pending;
    localized(check, '立即检查', 'Check now');
    check.disabled = state === 'missing';
  };
}

export async function startPanel() {
  void revealStartup();
  const bridge = await start(new Wasm(), false, null, { skipSample: true, minimalLocked: true, shellName: 'panel' });
  const api = window.laylarkViewer;
  let snapshot, owner = false, busy = false, timer, channel, conflict = false;
  let failedSnapshot, pushing = false, committing = false, pendingSave = false;
  let offlineStreak = 0, wakePending = false;
  function wake() {
    offlineStreak = 0;
    if (!owner) channel?.postMessage('check');
    else if (busy) wakePending = true;
    else poll();
  }
  function schedulePoll() {
    clearTimeout(timer);
    if (!owner) return;
    if (wakePending) {
      wakePending = false;
      wake();
    } else timer = setTimeout(poll, nextPollDelay(offlineStreak));
  }
  const show = indicator(bridge.minimal, wake);
  const update = (state, message) => show(state, snapshot?.comments.pendingCount ?? 0, message);
  const raw = parsePanelKey(location.hash);
  if (!raw) return update('missing');
  const id = await snapshotStorageKey(raw), key = await importPanelKey(raw);
  const store = await createSnapshotStore(id);
  channel = new BroadcastChannel(id);

  async function execute(command, args) {
    if (command === 'state') return api.state();
    if (command === 'commands') return api.commands();
    const reply = await api.run(command, args);
    if (!reply.ok) throw Object.assign(Error(reply.message), { reason: reply.reason });
    return reply.result;
  }

  async function present(data) {
    if (!data) return bridge.clearWorkspace();
    const project = { ...data.project, files: data.files, styles: data.styles };
    if (data.entry && !project.evalConfig) project.entryName = data.entry;
    const loaded = await bridge.loadWorkspace(project);
    if (!loaded.ok) throw Error(loaded.error || 'Workspace evaluation failed');
    const language = data.language?.toLowerCase().startsWith('zh') ? 'zh' : 'en';
    if (data.language && language !== api.state().settings.language)
      await execute('set-setting', { name: 'language', value: language });
    if (data.navigation) bridge.restoreNavigation(structuredClone(data.navigation));
    else if (data.cell) await execute('go-cell', { name: data.cell });
    if (data.styleName && bridge.listStyles().some(s => s.name === data.styleName && !s.selected))
      await execute('set-style', { name: data.styleName });
    if (data.layers) {
      const current = new Map(api.state().layers.entries.map(e => [e.entryIndex, e.visible]));
      const solo = data.layers.find(e => e.solo);
      if (solo) await execute('set-layer', { entryIndex: solo.entryIndex, solo: true });
      else for (const { entryIndex, visible } of data.layers) {
        if (current.has(entryIndex) && current.get(entryIndex) !== visible)
          await execute('set-layer', { entryIndex, visible });
      }
    }
    if (data.maxDepth !== undefined && data.maxDepth !== api.state().hierarchy.maxDepth)
      await execute('set-depth', { depth: data.maxDepth });
    await bridge.awaitPresented();
  }

  function viewState() {
    const { design, hierarchy, settings, layers } = api.state();
    return { entry: design.entryName, hierarchy, language: settings.language, maxDepth: hierarchy.maxDepth,
      // layers.styleName is a translated label, whereas set-style expects a preset or file name.
      styleName: bridge.listStyles().find(s => s.selected)?.name,
      layers: layers.entries.map(({ entryIndex, visible, solo }) => ({ entryIndex, visible, solo })) };
  }

  function capture(data) {
    return { ...data, ...viewState(), navigation: bridge.navigation() };
  }

  async function commit(data) {
    committing = true;
    try {
      snapshot = await store.write(capture(data));
      failedSnapshot = undefined;
      channel.postMessage('snapshot');
    } finally {
      committing = false;
    }
  }

  async function handlePush(job) {
    const previous = snapshot && capture(snapshot);
    const candidate = mergePushSnapshot(snapshot ?? failedSnapshot, job);
    pushing = true;
    try {
      await present(candidate);
      await warmServiceWorker();
      await bridge.awaitPresented();
      await commit(candidate);
      return { design: api.state().design };
    } catch (error) {
      await present(previous);
      throw error;
    } finally {
      pushing = false;
    }
  }

  async function request(route, body) {
    const nonce = randomNonce();
    const headers = await makePanelHeaders(key, nonce);
    const response = await fetch('/panel/' + route, {
      method: body ? 'POST' : 'GET', body: body && JSON.stringify(body), headers,
      cache: 'no-store', credentials: 'omit', redirect: 'error', signal: AbortSignal.timeout(body ? 15000 : 2500)
    });
    if (!await verifyPanelResponse(response, key, nonce)) throw Error('Panel authentication failed');
    return response.status === 204 ? null : response.json();
  }

  async function handle(job) {
    let result, failure;
    try {
      if (job.op === 'push') result = await handlePush(job);
      else if (job.op === 'pull') {
        const comments = snapshot?.comments ?? { pendingCount: 0, files: {} };
        result = { files: buildPullFiles(comments), pendingCount: comments.pendingCount, summary: null };
      } else if (job.op === 'exec') {
        result = await execute(job.command, job.args);
        if (snapshot && ['go-cell', 'ascend', 'descend', 'set-setting', 'set-view', 'set-layer',
          'all-layers-on', 'all-layers-off', 'set-style', 'set-depth'].includes(job.command))
          await commit(snapshot);
      } else throw Error('Unknown panel job');
    } catch (e) {
      failure = { reason: e.reason ?? 'failed', error: e.message };
    }
    const ack = await request('result', { id: job.id, ok: !failure, result, ...failure });
    if (failure) return update('error', failure.error);
    conflict = !!ack.conflict;
    if (conflict) return update('conflict');
    if (!ack.ok) return update('error', ack.error);
    if (job.op === 'pull' && snapshot && result.files.length)
      await commit({ ...snapshot, comments: applyPullAck(snapshot.comments, result.files, ack) });
  }

  async function poll() {
    if (!owner || busy) return;
    busy = true;
    clearTimeout(timer);
    try {
      const job = await request('job');
      offlineStreak = 0;
      update('connected');
      if (job) await handle(job);
    } catch (e) {
      if (e instanceof TypeError || e.name === 'TimeoutError') {
        offlineStreak++;
        update(conflict ? 'conflict' : snapshot?.comments.pendingCount ? 'pending' : 'offline');
      } else update('error', e.message);
    } finally {
      busy = false;
      if (pendingSave) scheduleSave();
      schedulePoll();
    }
  }

  async function restore() {
    try {
      const saved = await store.read();
      if (saved && saved.revision !== (snapshot ?? failedSnapshot)?.revision) {
        // Keep the revision and pending comments for a replacement push even if rendering fails.
        failedSnapshot = saved;
        snapshot = undefined;
        await present(saved);
        snapshot = saved;
        failedSnapshot = undefined;
      }
    } catch (e) {
      update('error', e.message);
    }
  }
  // Persist interactive hierarchy and display changes as well as CLI commands. Serialize
  // with polling so a late write cannot replace a freshly pushed design.
  let saveTimer;
  function scheduleSave() {
    clearTimeout(saveTimer);
    pendingSave = busy;
    if (busy) return;
    saveTimer = setTimeout(async () => {
      if (!owner) return;
      if (busy) {
        pendingSave = true;
        return;
      }
      if (Object.entries(viewState()).every(([key, value]) =>
        JSON.stringify(value) === JSON.stringify(snapshot[key]))) return;
      busy = true;
      try {
        await bridge.awaitPresented();
        await commit(snapshot);
      } catch (error) {
        update('error', error.message);
      } finally {
        busy = false;
        schedulePoll();
      }
    }, 150);
  }
  api.on('changed', () => {
    if (owner && snapshot && !pushing && !committing) scheduleSave();
  });
  update('standby');
  await restore();
  watchPanelWake(wake);
  channel.onmessage = ({ data }) => {
    if (owner && data === 'check') wake();
    if (!owner && data === 'snapshot') restore();
  };
  // Queue for the lifetime of the tab, so a background tab cannot take the
  // next command between a viewport change and an export.
  navigator.locks.request(id, async () => {
    await restore();
    owner = true;
    poll();
    await new Promise(resolve => window.addEventListener('pagehide', resolve, { once: true }));
    owner = false;
    clearTimeout(saveTimer);
    clearTimeout(timer);
  }).catch(e => update('error', e.message));
}
