import { el, node, t } from './chrome.js';

export function formatAgentCliCommand(status) {
  if (!status?.running || !status.port || !status.key) return '';
  return `laylark-viewer --agent-exec --port ${status.port} --key ${status.key} state`;
}

function loopbackUrl(status) {
  return status?.url || (status?.port ? ['http', `127.0.0.1:${status.port}`].join('://') : '');
}

export function formatAgentInstructions(status, lang = 'en') {
  if (!status?.running || !status.port || !status.key) return '';
  const url = loopbackUrl(status);
  const isZh = typeof lang === 'string' && lang.toLowerCase().startsWith('zh');
  if (isZh) {
    return [
      '已开启 Laylark Viewer 桌面端本机 Agent 桥接（仅 127.0.0.1 回环，需携带密钥）：',
      `- 地址: ${url}`,
      `- 端口: ${status.port}`,
      `- 密钥: ${status.key}（也可通过环境变量 LAYLARK_AGENT_KEY 传入）`,
      '',
      '常用 CLI 命令：',
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} state`,
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} commands`,
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} list-layers`,
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} set-view --json center=[0,0] --json zoom=1`,
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} fit`,
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} set-render-mode --arg mode=coverage`,
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} pick-layers --json x=0 --json y=0`,
      `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} export-png --out view.png`,
      '',
      '提示：复制后请关闭桌面端「连接 Agent」弹窗，再由 Agent 发送控制命令（避免弹窗打开态触发 busy 拦截；state / commands 不受影响）。',
      '',
      'HTTP 接口（Header: Authorization: Bearer <KEY>）：',
      `  GET  ${url}/agent/health`,
      `  POST ${url}/agent/exec   Body: {"command":"state","args":{}}`
    ].join('\n');
  }
  return [
    'Laylark Viewer Desktop local Agent bridge is enabled (127.0.0.1 loopback only, key required):',
    `- URL: ${url}`,
    `- Port: ${status.port}`,
    `- Key: ${status.key} (or set env LAYLARK_AGENT_KEY)`,
    '',
    'CLI commands:',
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} state`,
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} commands`,
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} list-layers`,
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} set-view --json center=[0,0] --json zoom=1`,
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} fit`,
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} set-render-mode --arg mode=coverage`,
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} pick-layers --json x=0 --json y=0`,
    `  laylark-viewer --agent-exec --port ${status.port} --key ${status.key} export-png --out view.png`,
    '',
    'Note: Close the "Connect to Agent" dialog after copying so agent control commands are not blocked by dialog busy state (state/commands work anytime).',
    '',
    'HTTP API (Header: Authorization: Bearer <KEY>):',
    `  GET  ${url}/agent/health`,
    `  POST ${url}/agent/exec   Body: {"command":"state","args":{}}`
  ].join('\n');
}

export async function dispatchAgentBridgeCommand(api, payload, opts = null) {
  const command = typeof payload?.command === 'string' ? payload.command : '';
  const args = payload?.args && typeof payload.args === 'object' ? payload.args : {};
  const shouldRun = typeof opts?.shouldRun === 'function' ? opts.shouldRun : null;
  const cancelMessage = opts?.cancelMessage ?? 'Agent bridge request expired or stopped before execution';
  if (!api) return { ok: false, command, reason: 'unavailable', error: 'Agent API unavailable' };
  if (!command) return { ok: false, command, reason: 'invalid', error: 'Missing command' };
  if (shouldRun && !shouldRun()) {
    return { ok: false, command, reason: 'cancelled', error: cancelMessage };
  }
  try {
    if (command === 'state') return { ok: true, command, result: api.state() };
    if (command === 'commands') return { ok: true, command, result: api.commands() };
    const reply = await api.run(command, args, shouldRun ? { shouldRun, cancelMessage } : null);
    if (!reply?.ok) {
      return {
        ok: false,
        command,
        reason: reply?.reason ?? 'failed',
        error: reply?.message ?? 'Command failed'
      };
    }
    return { ok: true, command, result: reply.result };
  } catch (err) {
    return {
      ok: false,
      command,
      reason: err?.reason ?? 'failed',
      error: err?.message ?? String(err)
    };
  }
}

async function copyText(text) {
  if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {}
  }
  if (typeof document !== 'undefined' && document.createElement) {
    const area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.opacity = '0';
    document.body.append(area);
    area.select();
    let ok = false;
    try {
      ok = document.execCommand('copy');
    } catch {}
    area.remove();
    return ok;
  }
  return false;
}

export function createAgentBridgeController({
  session,
  desktop = false,
  embedded = false,
  getApi = () => (typeof window !== 'undefined' ? window.laylarkViewer : null),
  getLang = () => (typeof document !== 'undefined' ? document.documentElement?.lang || 'en' : 'en'),
  copy = copyText,
  now = () => Date.now(),
  pillEl = null,
  modalEl = null
}) {
  const enabled = !!desktop && !embedded;
  const pill = pillEl ?? (typeof document !== 'undefined' ? el('agentPill') : null);
  const dialog = modalEl ?? (typeof document !== 'undefined' ? el('agentBridgeModal') : null);

  let status = { running: false, epoch: 0, port: null, url: null, key: null };
  let activeEpoch = 0;
  let keyVisible = false;
  let busy = false;
  let errorText = '';
  let copiedKind = '';
  let copiedTimer = null;

  function applyStatus(next) {
    if (!next || typeof next !== 'object') return;
    status = next;
    if (typeof next.epoch === 'number') {
      activeEpoch = next.running ? next.epoch : Math.max(activeEpoch + 1, next.epoch);
    } else if (!next.running) {
      activeEpoch += 1;
    }
  }

  function renderPill() {
    if (!pill) return;
    if (!enabled) {
      pill.hidden = true;
      return;
    }
    pill.hidden = false;
    pill.dataset.state = status.running ? 'on' : 'off';
    pill.textContent = status.running && status.port ? `Agent :${status.port}` : 'Agent';
    const url = loopbackUrl(status);
    pill.title = status.running
      ? t(`Agent 桥接已开启 · ${url}`, `Agent bridge running · ${url}`)
      : t('连接 Agent（未开启）', 'Connect to Agent (Off)');
    pill.setAttribute('aria-label', pill.title);
    pill.onclick = () => openDialog();
  }

  function flashCopied(kind) {
    copiedKind = kind;
    clearTimeout(copiedTimer);
    renderDialog();
    copiedTimer = setTimeout(() => {
      copiedKind = '';
      if (dialog?.open && typeof document !== 'undefined') renderDialog();
    }, 1800);
  }

  function renderDialog() {
    if (!dialog) return;
    dialog.replaceChildren();
    const h3 = node('h3', t('连接 Agent（本机受控桥接）', 'Connect to Agent (Local Bridge)'));
    const intro = node(
      'p',
      t(
        '默认关闭且零端口监听。开启后仅在本机 127.0.0.1 暴露受密钥保护的回环接口，供本地 Coding Agent 查询或控制当前桌面窗口。',
        'Off by default with zero open ports. When started, listens strictly on 127.0.0.1 with a random key so a local Coding Agent can inspect or control this window.'
      ),
      'mut agent-bridge-intro'
    );

    const statusBar = node('div', '', 'agent-bridge-status');
    const badge = node(
      'span',
      status.running
        ? t(`运行中 · 端口 ${status.port}`, `Running · Port ${status.port}`)
        : t('已停止 · 零监听端口', 'Stopped · No open port'),
      'agent-bridge-badge'
    );
    badge.dataset.state = status.running ? 'on' : 'off';

    const toggleBtn = node(
      'button',
      status.running ? t('停止桥接', 'Stop Bridge') : t('开启桥接', 'Start Bridge'),
      status.running ? 'agent-bridge-stop' : 'primary agent-bridge-start'
    );
    toggleBtn.type = 'button';
    toggleBtn.disabled = busy;
    toggleBtn.dataset.agentAction = status.running ? 'stop' : 'start';
    toggleBtn.onclick = () => {
      if (status.running) stop();
      else start();
    };
    statusBar.append(badge, toggleBtn);
    dialog.append(h3, intro, statusBar);

    if (errorText) {
      dialog.append(node('p', errorText, 'agent-bridge-error'));
    }

    if (status.running && status.port && status.key) {
      const url = loopbackUrl(status);
      const details = node('div', '', 'agent-bridge-details');

      const addrRow = node('div', '', 'agent-bridge-row');
      addrRow.append(node('span', t('监听地址', 'Endpoint'), 'agent-bridge-label'));
      const addrCode = node('code', url, 'agent-bridge-code');
      addrCode.dataset.agentField = 'url';
      addrRow.append(addrCode);

      const keyRow = node('div', '', 'agent-bridge-row');
      keyRow.append(node('span', t('访问密钥', 'Access Key'), 'agent-bridge-label'));
      const keyCode = node(
        'code',
        keyVisible ? status.key : '•'.repeat(Math.min(24, status.key.length)),
        'agent-bridge-code'
      );
      keyCode.dataset.agentField = 'key';
      const revealBtn = node('button', keyVisible ? t('隐藏', 'Hide') : t('显示', 'Show'));
      revealBtn.type = 'button';
      revealBtn.dataset.agentAction = 'toggle-key';
      revealBtn.onclick = () => {
        keyVisible = !keyVisible;
        renderDialog();
      };
      const rotateBtn = node('button', t('重置密钥', 'Rotate Key'));
      rotateBtn.type = 'button';
      rotateBtn.disabled = busy;
      rotateBtn.dataset.agentAction = 'rotate-key';
      rotateBtn.onclick = () => rotateKey();
      keyRow.append(keyCode, revealBtn, rotateBtn);

      details.append(addrRow, keyRow);

      const copyRow = node('div', '', 'agent-bridge-actions');
      const copyCliBtn = node(
        'button',
        copiedKind === 'cli' ? t('已复制命令行', 'Copied CLI Command') : t('复制命令行', 'Copy CLI Command')
      );
      copyCliBtn.type = 'button';
      copyCliBtn.dataset.agentAction = 'copy-cli';
      copyCliBtn.onclick = async () => {
        if (await copy(formatAgentCliCommand(status))) flashCopied('cli');
      };

      const copyGuideBtn = node(
        'button',
        copiedKind === 'guide'
          ? t('已复制接入说明', 'Copied Agent Instructions')
          : t('复制给 Agent 的接入说明', 'Copy Instructions for Agent')
      );
      copyGuideBtn.type = 'button';
      copyGuideBtn.dataset.agentAction = 'copy-guide';
      copyGuideBtn.onclick = async () => {
        if (await copy(formatAgentInstructions(status, getLang()))) flashCopied('guide');
      };

      copyRow.append(copyCliBtn, copyGuideBtn);
      details.append(copyRow);
      details.append(
        node(
          'p',
          t(
            '提示：复制后请关闭本弹窗，再由 Agent 发送控制命令（避免弹窗打开状态触发 busy 拦截）。',
            'Tip: Close this dialog after copying so agent control commands are not blocked by dialog busy state.'
          ),
          'mut agent-bridge-intro'
        )
      );
      dialog.append(details);
    }

    const form = document.createElement('form');
    form.method = 'dialog';
    const closeBtn = node('button', t('关闭', 'Close'));
    closeBtn.dataset.agentAction = 'close';
    form.append(closeBtn);
    dialog.append(form);
  }

  async function syncStatus() {
    if (!enabled) return status;
    try {
      const next = await session.agentBridgeStatus?.();
      applyStatus(next);
    } catch {}
    renderPill();
    if (dialog?.open) renderDialog();
    return status;
  }

  async function start() {
    if (!enabled || busy) return status;
    busy = true;
    errorText = '';
    if (dialog?.open) renderDialog();
    try {
      applyStatus(await session.agentBridgeStart());
      keyVisible = false;
    } catch (err) {
      errorText = err?.message ?? String(err);
    } finally {
      busy = false;
      renderPill();
      if (dialog?.open) renderDialog();
    }
    return status;
  }

  async function stop() {
    if (!enabled || busy) return status;
    busy = true;
    errorText = '';
    // Invalidate local session epoch immediately so queued commands waiting in FIFO drop before execution.
    activeEpoch += 1;
    status = { running: false, epoch: activeEpoch, port: null, url: null, key: null };
    if (dialog?.open) renderDialog();
    try {
      applyStatus(await session.agentBridgeStop());
      keyVisible = false;
      copiedKind = '';
      clearTimeout(copiedTimer);
    } catch (err) {
      errorText = err?.message ?? String(err);
    } finally {
      busy = false;
      renderPill();
      if (dialog?.open) renderDialog();
    }
    return status;
  }

  async function rotateKey() {
    if (!enabled || busy || !status.running) return status;
    busy = true;
    errorText = '';
    if (dialog?.open) renderDialog();
    try {
      applyStatus(await session.agentBridgeRotateKey());
    } catch (err) {
      errorText = err?.message ?? String(err);
    } finally {
      busy = false;
      renderPill();
      if (dialog?.open) renderDialog();
    }
    return status;
  }

  function handleStoppedEvent(ev) {
    if (!enabled) return;
    const nextEpoch = typeof ev?.epoch === 'number' ? ev.epoch : activeEpoch + 1;
    activeEpoch = Math.max(activeEpoch + 1, nextEpoch);
    status = { running: false, epoch: activeEpoch, port: null, url: null, key: null };
    keyVisible = false;
    copiedKind = '';
    clearTimeout(copiedTimer);
    renderPill();
    if (dialog?.open) renderDialog();
  }

  async function openDialog() {
    if (!enabled || !dialog) return;
    errorText = '';
    keyVisible = false;
    await syncStatus();
    renderDialog();
    if (!dialog.open) dialog.showModal();
  }

  async function handleExecEvent(ev) {
    if (!enabled || !ev?.reqId) return;
    const evEpoch = typeof ev.epoch === 'number' ? ev.epoch : null;
    const timeoutMs = typeof ev.timeoutMs === 'number' && ev.timeoutMs > 0 ? ev.timeoutMs : 0;
    const deadline = timeoutMs > 0 ? now() + timeoutMs : Infinity;
    const isLive = () => {
      if (evEpoch != null && (!status.running || activeEpoch !== evEpoch)) return false;
      if (now() >= deadline) return false;
      return true;
    };
    const reply = await dispatchAgentBridgeCommand(getApi(), ev, {
      shouldRun: isLive,
      cancelMessage: 'Agent bridge request expired or stopped before execution'
    });
    if (isLive()) {
      await session.agentBridgeReply?.(ev.reqId, reply);
    }
  }

  function relabel() {
    renderPill();
    if (dialog?.open) renderDialog();
  }

  renderPill();

  return {
    get enabled() {
      return enabled;
    },
    get status() {
      return status;
    },
    syncStatus,
    start,
    stop,
    rotateKey,
    openDialog,
    handleExecEvent,
    handleStoppedEvent,
    relabel
  };
}
