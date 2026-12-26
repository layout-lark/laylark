import { el, node, t } from './chrome.js';
import { isEnvelopeText, validatePublicHttpsUrl } from '../shells/envelope.js';

export const PREVIEW_LINES = 200;
export const MAX_WEB_URL_BYTES = 32 * 1024 * 1024;
export const MAX_WEB_URL_TEXT_BYTES = 16 * 1024 * 1024;

const utf8Fatal = new TextDecoder('utf-8', { fatal: true });
const tr = (zh, en) => (typeof document === 'undefined' ? en : t(zh, en));

export function isGdsFilename(name) {
  return typeof name === 'string' && /\.(?:gds|gdsii|gds2)$/i.test(name.trim());
}

export function isGdsBytes(bytes) {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength < 6) return false;
  // Standard GDSII HEADER record: length 0x0006, record type 0x00 (HEADER), data type 0x02 (int16).
  return bytes[0] === 0x00 && bytes[1] === 0x06 && bytes[2] === 0x00 && bytes[3] === 0x02;
}

function isLoopbackHost(host) {
  const lower = String(host || '').toLowerCase();
  return lower === 'localhost' || lower === '127.0.0.1';
}

export function validateWebOpenUrl(rawUrl, pageOrigin = typeof location !== 'undefined' ? location.origin : '') {
  if (typeof rawUrl !== 'string') {
    throw new Error(tr('请输入有效的 URL。', 'Please enter a valid URL.'));
  }
  const trimmed = rawUrl.trim();
  if (!trimmed || trimmed.length > 2048) {
    throw new Error(tr('请输入非空 URL（不超过 2048 字符）。', 'Expected a non-empty URL (max 2048 characters).'));
  }
  if (/[\x00-\x20\x7f]/.test(trimmed)) {
    throw new Error(tr('URL 不能包含空白或控制字符。', 'URL must not contain whitespace or control characters.'));
  }
  if (!/^https?:\/\//i.test(trimmed)) {
    throw new Error(tr('仅支持公开 HTTPS URL（本地开发允许 localhost / 127.0.0.1）。', 'Only public HTTPS URLs are supported (localhost / 127.0.0.1 allowed for local dev).'));
  }
  if (trimmed.includes('#')) {
    throw new Error(tr('URL 不能包含片段标识符 (#)。', 'URL must not include a fragment (#).'));
  }
  let url;
  try {
    url = new URL(trimmed);
  } catch {
    throw new Error(tr('URL 格式无效。', 'Invalid URL syntax.'));
  }
  const afterScheme = trimmed.slice(url.protocol.length + 2);
  const slashIdx = afterScheme.indexOf('/');
  const authority = slashIdx < 0 ? afterScheme : afterScheme.slice(0, slashIdx);
  if (!authority || authority.includes('@') || url.username || url.password) {
    throw new Error(tr('URL 不能包含用户名或密码凭据。', 'URL must not include credentials.'));
  }

  let pageIsLoopback = false;
  if (pageOrigin) {
    try {
      pageIsLoopback = isLoopbackHost(new URL(pageOrigin).hostname);
    } catch {}
  }
  const sameOrigin = !!pageOrigin && url.origin === pageOrigin;
  const devLoopback = pageIsLoopback && isLoopbackHost(url.hostname);
  if (url.protocol === 'http:') {
    if (!devLoopback) {
      throw new Error(
        tr(
          '非本机开发页面不支持明文 HTTP 或本机 loopback 地址，请使用公开 HTTPS URL。',
          'Plain HTTP is only allowed from a local loopback page; remote resources must use public HTTPS.'
        )
      );
    }
    return url;
  }
  if (url.protocol !== 'https:') {
    throw new Error(tr('仅支持 HTTPS URL。', 'Only HTTPS URLs are supported.'));
  }
  if (sameOrigin || devLoopback) {
    return url;
  }
  // Enforce the exact public HTTPS domain policy shared with workspace envelopes.
  return validatePublicHttpsUrl(trimmed);
}

function urlFileName(url) {
  const seg = url.pathname.split('/').filter(Boolean).pop() || '';
  try {
    return decodeURIComponent(seg).replace(/[\\/]/g, '');
  } catch {
    return seg.replace(/[\\/]/g, '');
  }
}

export async function fetchWebUrlBytes(
  rawUrl,
  {
    fetchImpl = globalThis.fetch,
    pageOrigin = typeof location !== 'undefined' ? location.origin : '',
    maxBytes = MAX_WEB_URL_BYTES
  } = {}
) {
  const url = validateWebOpenUrl(rawUrl, pageOrigin);
  if (typeof fetchImpl !== 'function') {
    throw new Error(tr('当前环境不支持网络请求。', 'Fetch API is unavailable in this environment.'));
  }
  const resp = await fetchImpl(url.href, {
    method: 'GET',
    mode: 'cors',
    credentials: 'omit',
    redirect: 'error',
    cache: 'no-store'
  });
  if (!resp.ok) {
    throw new Error(tr(`远端请求失败：HTTP ${resp.status}`, `Remote fetch failed: HTTP ${resp.status}`));
  }
  const cl = resp.headers?.get?.('content-length');
  if (cl != null && /^\d+$/.test(cl.trim()) && Number(cl.trim()) > maxBytes) {
    const mb = Math.round(maxBytes / (1024 * 1024));
    throw Object.assign(
      new Error(
        tr(
          `远端文件超过浏览器上限（${mb} MiB），请下载后使用 Laylark Desktop 桌面端打开。`,
          `Remote file exceeds the browser limit (${mb} MiB). Download it and open with Laylark Desktop.`
        )
      ),
      {
        code: 'URL_SIZE_LIMIT',
        diagnostic: {
          error_code: 'memory_limit',
          memory_limit: true,
          suggest_desktop: true,
          hint_zh: `远端文件超过浏览器下载上限（${mb} MiB），请改用 Laylark Desktop 桌面端打开。`,
          hint_en: `Remote file exceeds the browser download limit (${mb} MiB). Open it with Laylark Desktop instead.`
        }
      }
    );
  }
  let bytes;
  if (resp.body && typeof resp.body.getReader === 'function') {
    const reader = resp.body.getReader();
    const chunks = [];
    let total = 0;
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        const chunk = value instanceof Uint8Array ? value : new Uint8Array(value);
        total += chunk.byteLength;
        if (total > maxBytes) {
          await reader.cancel().catch(() => {});
          const mb = Math.round(maxBytes / (1024 * 1024));
          throw Object.assign(
            new Error(
              tr(
                `远端文件超过浏览器上限（${mb} MiB），请下载后使用 Laylark Desktop 桌面端打开。`,
                `Remote file exceeds the browser limit (${mb} MiB). Download it and open with Laylark Desktop.`
              )
            ),
            {
              code: 'URL_SIZE_LIMIT',
              diagnostic: {
                error_code: 'memory_limit',
                memory_limit: true,
                suggest_desktop: true,
                hint_zh: `远端文件超过浏览器下载上限（${mb} MiB），请改用 Laylark Desktop 桌面端打开。`,
                hint_en: `Remote file exceeds the browser download limit (${mb} MiB). Open it with Laylark Desktop instead.`
              }
            }
          );
        }
        chunks.push(chunk);
      }
    } finally {
      reader.releaseLock?.();
    }
    bytes = new Uint8Array(total);
    let offset = 0;
    for (const c of chunks) {
      bytes.set(c, offset);
      offset += c.byteLength;
    }
  } else {
    const buf = await resp.arrayBuffer();
    if (buf.byteLength > maxBytes) {
      const mb = Math.round(maxBytes / (1024 * 1024));
      throw new Error(
        tr(
          `远端文件超过浏览器上限（${mb} MiB），请下载后使用 Laylark Desktop 桌面端打开。`,
          `Remote file exceeds the browser limit (${mb} MiB). Download it and open with Laylark Desktop.`
        )
      );
    }
    bytes = new Uint8Array(buf);
  }
  return {
    url,
    bytes,
    fileName: urlFileName(url),
    contentType: resp.headers?.get?.('content-type') || ''
  };
}

export function classifyWebUrlPayload(bytes, fileName = '', _contentType = '') {
  if (isGdsFilename(fileName) || isGdsBytes(bytes)) {
    const name = isGdsFilename(fileName) ? fileName : (fileName || 'remote') + '.gds';
    return { kind: 'gds', name, bytes };
  }
  if (bytes.byteLength > MAX_WEB_URL_TEXT_BYTES) {
    const mb = Math.round(MAX_WEB_URL_TEXT_BYTES / (1024 * 1024));
    throw new Error(
      tr(
        `文本 / 清单超过 ${mb} MiB 上限，请改用 Laylark Desktop 桌面端打开。`,
        `Text / manifest exceeds the ${mb} MiB limit. Open it with Laylark Desktop instead.`
      )
    );
  }
  let text;
  try {
    text = utf8Fatal.decode(bytes);
  } catch {
    throw new Error(
      tr(
        '无法识别远端文件内容：既不是有效 GDSII 文件，也不是 UTF-8 Laylark 源码或 JSON 清单。',
        'Unrecognized remote file: neither valid GDSII nor UTF-8 Laylark source or JSON manifest.'
      )
    );
  }
  if (isEnvelopeText(text)) {
    return { kind: 'envelope', name: fileName || 'manifest.json', text };
  }
  const trimmed = text.trimStart();
  if (/\.json$/i.test(fileName) || trimmed.startsWith('{')) {
    try {
      const parsed = JSON.parse(trimmed);
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        if (parsed.schema === 'laylark.eval_config') {
          return { kind: 'eval-config', name: fileName || 'eval-config.json', text };
        }
        if (/\.json$/i.test(fileName)) {
          return { kind: 'json-unknown', name: fileName, text };
        }
      }
    } catch {
      if (/\.json$/i.test(fileName)) {
        throw new Error(tr('远端 JSON 文件语法无效。', 'Remote JSON file is malformed.'));
      }
    }
  }
  const name = /\.lyk$/i.test(fileName) ? fileName : (fileName ? fileName + '.lyk' : 'remote.lyk');
  return { kind: 'lyk', name, text };
}

export function guessClipboardKind(text) {
  if (typeof text !== 'string') return 'lyk';
  const trimmed = text.trim();
  if (!trimmed.startsWith('{')) return 'lyk';
  if (isEnvelopeText(trimmed)) return 'json';
  try {
    const parsed = JSON.parse(trimmed);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) return 'json';
  } catch {}
  return 'lyk';
}

export function previewClipboardText(text, maxLines = PREVIEW_LINES) {
  const raw = typeof text === 'string' ? text : '';
  const lines = raw.split(/\r?\n/);
  if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop();
  const lineCount = raw.length === 0 ? 0 : lines.length;
  const truncated = lineCount > maxLines;
  return {
    preview: truncated ? lines.slice(0, maxLines).join('\n') : lines.join('\n'),
    lines: lineCount,
    chars: raw.length,
    truncated
  };
}

export function createOpenUrlController({ embedded = false, pageOrigin } = {}) {
  let state = null;

  function origin() {
    return pageOrigin ?? (typeof location !== 'undefined' ? location.origin : '');
  }

  function render(dlg) {
    if (!state) return null;
    dlg.replaceChildren();
    const h3 = node('h3', t('打开 URL', 'Open URL'));
    const intro = node(
      'p',
      t(
        '输入公开 HTTPS URL 以加载 .lyk 源文件、独立 .gds 版图或 TOA 工作区封套清单 (.json)。跨源地址将在联网前要求显式批准。',
        'Enter a public HTTPS URL to open a .lyk source file, standalone .gds layout, or TOA workspace envelope (.json). Cross-origin URLs require explicit approval before fetching.'
      ),
      'dialog-note'
    );
    const input = document.createElement('input');
    input.id = 'openUrlInput';
    input.type = 'url';
    input.className = 'open-url-input';
    input.placeholder = 'https:' + '//example.org/design.lyk';
    input.autocomplete = 'off';
    input.spellcheck = false;
    input.value = state.value;
    input.setAttribute('aria-label', t('远端文件 URL', 'Remote resource URL'));

    const err = node('p', state.error || '', 'dialog-error');
    err.id = 'openUrlError';
    err.hidden = !state.error;

    input.oninput = () => {
      state.value = input.value;
      if (state.error) {
        state.error = '';
        err.textContent = '';
        err.hidden = true;
      }
    };

    const form = document.createElement('form');
    form.className = 'open-url-form';
    const actions = node('div', '', 'dialog-actions');
    const cancelBtn = node('button', t('取消', 'Cancel'));
    cancelBtn.type = 'button';
    cancelBtn.id = 'openUrlCancel';
    const okBtn = node('button', t('打开', 'Open'), 'primary');
    okBtn.type = 'submit';
    okBtn.id = 'openUrlSubmit';
    actions.append(node('em'), cancelBtn, okBtn);
    form.append(input, err, actions);

    cancelBtn.onclick = () => {
      dlg.returnValue = 'cancel';
      dlg.close('cancel');
    };
    form.onsubmit = (e) => {
      e.preventDefault();
      try {
        const parsed = validateWebOpenUrl(input.value, origin());
        state.result = parsed.href;
        dlg.returnValue = 'open';
        dlg.close('open');
      } catch (validationErr) {
        state.error = validationErr instanceof Error ? validationErr.message : String(validationErr);
        err.textContent = state.error;
        err.hidden = false;
        input.focus();
      }
    };

    dlg.append(h3, intro, form);
    return input;
  }

  function prompt(initialUrl = '') {
    if (embedded) return Promise.resolve(null);
    const dlg = el('openUrlModal');
    if (!dlg) return Promise.resolve(null);
    if (dlg.open) dlg.close('cancel');
    return new Promise((resolve) => {
      let settled = false;
      const finish = (val) => {
        if (settled) return;
        settled = true;
        state = null;
        resolve(val);
      };
      state = { value: initialUrl || '', error: '', result: null };
      const input = render(dlg);
      dlg.returnValue = 'cancel';
      dlg.onclose = () => finish(dlg.returnValue === 'open' ? state?.result ?? null : null);
      dlg.oncancel = () => {
        dlg.returnValue = 'cancel';
        finish(null);
      };
      dlg.showModal();
      input?.focus();
      input?.select?.();
    });
  }

  function syncDialog() {
    if (embedded || !state) return;
    const dlg = el('openUrlModal');
    if (dlg?.open) render(dlg);
  }

  return { prompt, syncDialog };
}

export function createClipboardDialogController({ embedded = false, readClipboard } = {}) {
  let state = null;

  async function tryReadClipboard() {
    try {
      if (typeof readClipboard === 'function') {
        const text = await readClipboard();
        return { ok: true, text: typeof text === 'string' ? text : '' };
      }
      if (typeof navigator !== 'undefined' && typeof navigator.clipboard?.readText === 'function') {
        const text = await navigator.clipboard.readText();
        return { ok: true, text: typeof text === 'string' ? text : '' };
      }
      return { ok: false, text: '', reason: t('当前浏览器不允许自动读取剪贴板', 'Browser clipboard read is unavailable') };
    } catch (e) {
      const msg = e instanceof Error && e.message ? e.message : String(e ?? '');
      return { ok: false, text: '', reason: msg };
    }
  }

  function formatStats(info) {
    if (!info.chars) {
      return t('尚未检测到文本，请在上方粘贴内容。', 'No text yet — paste content above to preview and load.');
    }
    const more = info.truncated
      ? t(`；仅预览前 ${PREVIEW_LINES} 行`, `; first ${PREVIEW_LINES} lines shown`)
      : '';
    return t(
      `共 ${info.lines} 行，${info.chars} 个字符${more}。`,
      `${info.lines} ${info.lines === 1 ? 'line' : 'lines'}, ${info.chars} ${info.chars === 1 ? 'character' : 'characters'}${more}.`
    );
  }

  function render(dlg) {
    if (!state) return null;
    dlg.replaceChildren();
    const h3 = node('h3', t('从剪贴板加载', 'Load from Clipboard'));
    const warning = node(
      'p',
      t(
        '将用剪贴板中的文本替换当前打开的设计。加载前请先核对下方预览内容与格式。',
        'This text from the clipboard will replace the currently open design. Check the preview and format before loading.'
      ),
      'dialog-warning'
    );

    const info = previewClipboardText(state.text);
    const stats = node('p', formatStats(info), 'dialog-note');
    stats.id = 'clipboardStats';

    let focusTarget;
    let loadBtn;
    const radioMap = new Map();

    const syncLive = () => {
      const nextInfo = previewClipboardText(state.text);
      stats.textContent = formatStats(nextInfo);
      if (!state.userPickedKind && state.text.trim()) {
        state.kind = guessClipboardKind(state.text);
        for (const [k, input] of radioMap) input.checked = k === state.kind;
      }
      if (loadBtn) loadBtn.disabled = !state.text.trim();
    };

    const parts = [h3, warning];
    if (state.manualMode) {
      if (state.notice) {
        parts.push(node('p', state.notice, 'dialog-note'));
      }
      const area = document.createElement('textarea');
      area.id = 'clipboardPasteInput';
      area.className = 'clip-paste';
      area.rows = 10;
      area.spellcheck = false;
      area.placeholder = t(
        '按 Ctrl+V / Cmd+V 在此粘贴 Laylark 源码 (.lyk) 或工作区封套 (.json)…',
        'Press Ctrl+V / Cmd+V here to paste Laylark source (.lyk) or a workspace envelope (.json)…'
      );
      area.value = state.text;
      area.setAttribute('aria-label', t('粘贴剪贴板文本', 'Paste clipboard text'));
      area.oninput = () => {
        state.text = area.value;
        syncLive();
      };
      parts.push(area);
      focusTarget = area;
    } else {
      const box = node('pre', info.preview, 'clip-preview');
      box.id = 'clipboardPreview';
      box.tabIndex = 0;
      box.setAttribute('aria-label', t('剪贴板文本预览', 'Clipboard text preview'));
      parts.push(box);
      focusTarget = box;
    }

    parts.push(stats);

    const fieldset = document.createElement('fieldset');
    fieldset.className = 'clip-kind-group';
    fieldset.append(node('legend', t('按以下格式加载', 'Read it as')));
    const choices = [
      ['lyk', t('Laylark 源码 (clipboard.lyk)', 'Laylark source (clipboard.lyk)')],
      ['json', t('TOA / 工作区封套清单 (clipboard.json)', 'TOA / Workspace Envelope (clipboard.json)')]
    ];
    for (const [val, labelText] of choices) {
      const lbl = document.createElement('label');
      lbl.className = 'dialog-choice';
      const radio = document.createElement('input');
      radio.type = 'radio';
      radio.name = 'clipboard-kind';
      radio.value = val;
      radio.checked = state.kind === val;
      radio.onchange = () => {
        if (!radio.checked) return;
        state.kind = val;
        state.userPickedKind = true;
      };
      radioMap.set(val, radio);
      lbl.append(radio, labelText);
      fieldset.append(lbl);
    }
    parts.push(fieldset);

    const note = node(
      'p',
      t(
        '作为独立临时文档加载，不关联宿主文件夹，也不会写入桌面端“最近打开”列表。',
        'Opened standalone as a temporary document without a host folder and without adding to Recent Files.'
      ),
      'dialog-note'
    );
    parts.push(note);

    const actions = node('div', '', 'dialog-actions');
    if (!state.manualMode) {
      const pasteBtn = node('button', t('手动粘贴 / 编辑', 'Paste / Edit'));
      pasteBtn.type = 'button';
      pasteBtn.id = 'clipboardEditMode';
      pasteBtn.onclick = () => {
        state.manualMode = true;
        const nextFocus = render(dlg);
        nextFocus?.focus();
      };
      actions.append(pasteBtn);
    }
    const cancelBtn = node('button', t('取消', 'Cancel'));
    cancelBtn.type = 'button';
    cancelBtn.id = 'clipboardCancel';
    loadBtn = node('button', t('加载', 'Load'), 'primary');
    loadBtn.type = 'button';
    loadBtn.id = 'clipboardLoad';
    loadBtn.disabled = !state.text.trim();
    actions.append(node('em'), cancelBtn, loadBtn);

    cancelBtn.onclick = () => {
      dlg.returnValue = 'cancel';
      dlg.close('cancel');
    };
    loadBtn.onclick = () => {
      if (!state.text.trim()) return;
      dlg.returnValue = 'load';
      dlg.close('load');
    };

    parts.push(actions);
    dlg.append(...parts);
    return state.manualMode ? focusTarget : loadBtn;
  }

  async function prompt() {
    if (embedded) return null;
    const dlg = el('clipboardModal');
    if (!dlg) return null;
    if (dlg.open) dlg.close('cancel');
    const read = await tryReadClipboard();
    const hasText = read.ok && read.text.trim().length > 0;
    const notice = !read.ok
      ? t(
          '未能自动读取剪贴板（浏览器权限限制或不可用），请直接按 Ctrl+V / Cmd+V 粘贴到下方文本框。',
          'Could not read the clipboard automatically. Press Ctrl+V / Cmd+V into the box below.'
        )
      : !hasText
        ? t(
            '剪贴板当前为空，请直接按 Ctrl+V / Cmd+V 粘贴要加载的源码或封套 JSON。',
            'The clipboard is currently empty. Paste Laylark source or envelope JSON below.'
          )
        : '';

    return new Promise((resolve) => {
      let settled = false;
      const finish = (val) => {
        if (settled) return;
        settled = true;
        state = null;
        resolve(val);
      };
      const initialText = hasText ? read.text : '';
      state = {
        text: initialText,
        kind: guessClipboardKind(initialText),
        userPickedKind: false,
        manualMode: !hasText,
        notice
      };
      const target = render(dlg);
      dlg.returnValue = 'cancel';
      dlg.onclose = () =>
        finish(
          dlg.returnValue === 'load' && state?.text?.trim()
            ? { kind: state.kind, text: state.text }
            : null
        );
      dlg.oncancel = () => {
        dlg.returnValue = 'cancel';
        finish(null);
      };
      dlg.showModal();
      target?.focus();
    });
  }

  function syncDialog() {
    if (embedded || !state) return;
    const dlg = el('clipboardModal');
    if (dlg?.open) render(dlg);
  }

  return { prompt, syncDialog };
}
