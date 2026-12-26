// Help > Check for Updates: strictly on-demand check against GitHub Releases.
// Never contacts the network automatically on startup or in the background.
import { el, node, t } from './chrome.js';

/** Repository releases list (newest first). */
export const RELEASES_API = 'https://api.github.com/repos/layout-lark/laylark/releases?per_page=30';
/** Public GitHub Releases page; each release tag resolves under `${RELEASES}/tag/${tag}`. */
export const RELEASES = 'https://github.com/layout-lark/laylark/releases';
/** Supported viewer release tag prefixes (ignores unrelated tags such as `core-v*` or `spec-v*`). */
const TAG_PREFIXES = ['viewer-v', 'v'];
/** Maximum wait time for GitHub's API response (ms). */
const DEFAULT_TIMEOUT_MS = 15000;

let checking = false;

/**
 * Parse a Semantic Versioning 2.0.0 string (e.g. "1.2.3-rc.1+build.5"); returns null when invalid.
 *
 * @param {string} text
 * @returns {{ core: number[], pre: (number | string)[] } | null}
 */
export function parseVersion(text) {
  if (typeof text !== 'string') return null;
  const m =
    /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.exec(
      text.trim()
    );
  if (!m) return null;
  const pre = [];
  if (m[4]) {
    for (const id of m[4].split('.')) {
      if (/^\d+$/.test(id)) {
        // SemVer 2.0.0 §9: numeric pre-release identifiers MUST NOT include leading zeroes.
        if (id.length > 1 && id.startsWith('0')) return null;
        pre.push(Number(id));
      } else {
        pre.push(id);
      }
    }
  }
  return { core: [Number(m[1]), Number(m[2]), Number(m[3])], pre };
}

/**
 * Compare two parsed SemVer 2.0.0 versions: negative when `a < b`, positive when `a > b`, 0 when equal.
 * Build metadata is ignored per SemVer 2.0.0.
 */
export function compareVersions(a, b) {
  for (let k = 0; k < 3; k += 1) {
    if (a.core[k] !== b.core[k]) return a.core[k] - b.core[k];
  }
  if (a.pre.length === 0 || b.pre.length === 0) return b.pre.length - a.pre.length;
  for (let k = 0; k < Math.min(a.pre.length, b.pre.length); k += 1) {
    const x = a.pre[k];
    const y = b.pre[k];
    if (x === y) continue;
    if (typeof x !== typeof y) return typeof x === 'number' ? -1 : 1;
    if (typeof x === 'number') return x - y;
    return x < y ? -1 : 1;
  }
  return a.pre.length - b.pre.length;
}

/**
 * Extract a Laylark Viewer version from a GitHub release tag (`viewer-v<semver>` or `v<semver>`).
 * Returns null for unrelated tags (e.g. `core-v0.2.0`, `spec-v0.2.0`) or invalid SemVer.
 */
export function parseReleaseTag(tagName) {
  if (typeof tagName !== 'string') return null;
  for (const prefix of TAG_PREFIXES) {
    if (tagName.startsWith(prefix)) {
      const version = tagName.slice(prefix.length);
      const parsed = parseVersion(version);
      if (parsed) return { prefix, version, parsed };
      return null;
    }
  }
  return null;
}

/**
 * Pick the highest stable (non-draft, non-prerelease, empty SemVer pre-release) Laylark Viewer
 * release from a GitHub Releases array. Prefers the dedicated `viewer-v*` track whenever any
 * stable `viewer-v*` release exists, falling back to `v*` otherwise.
 *
 * @param {{ tag_name?: string, draft?: boolean, prerelease?: boolean }[]} releases
 * @returns {{ version: string, parsed: { core: number[], pre: (number | string)[] }, tag: string, url: string } | null}
 */
export function newestRelease(releases) {
  if (!Array.isArray(releases)) return null;
  let viewerNewest = null;
  let fallbackNewest = null;
  for (const r of releases) {
    if (!r || r.draft || r.prerelease || typeof r.tag_name !== 'string') continue;
    const matched = parseReleaseTag(r.tag_name);
    if (!matched || matched.parsed.pre.length > 0) continue;
    const candidate = {
      version: matched.version,
      parsed: matched.parsed,
      tag: r.tag_name,
      url: `${RELEASES}/tag/${encodeURIComponent(r.tag_name)}`
    };
    if (matched.prefix === 'viewer-v') {
      if (!viewerNewest || compareVersions(candidate.parsed, viewerNewest.parsed) > 0) {
        viewerNewest = candidate;
      }
    } else if (!fallbackNewest || compareVersions(candidate.parsed, fallbackNewest.parsed) > 0) {
      fallbackNewest = candidate;
    }
  }
  return viewerNewest ?? fallbackNewest;
}

/**
 * Fetch the repository's releases from GitHub's API with an AbortController timeout and no-store caching.
 */
export async function fetchReleases({ fetchImpl = globalThis.fetch, timeoutMs = DEFAULT_TIMEOUT_MS } = {}) {
  if (typeof fetchImpl !== 'function') {
    throw new Error(t('当前环境不支持网络请求', 'Fetch is unavailable in this environment'));
  }
  const stop = new AbortController();
  const wait = Number.isFinite(timeoutMs) && timeoutMs > 0 ? timeoutMs : DEFAULT_TIMEOUT_MS;
  const timer = setTimeout(() => stop.abort(), wait);
  try {
    let response;
    try {
      response = await fetchImpl(RELEASES_API, {
        headers: { Accept: 'application/vnd.github+json' },
        cache: 'no-store',
        signal: stop.signal
      });
    } catch {
      const secs = Math.max(1, Math.round(wait / 1000));
      throw new Error(
        stop.signal.aborted
          ? t(`GitHub 在 ${secs} 秒内未响应`, `GitHub did not respond within ${secs} seconds`)
          : t('无法连接 GitHub', 'GitHub could not be reached')
      );
    }
    if (!response.ok) {
      if (response.headers?.get?.('x-ratelimit-remaining') === '0') {
        throw new Error(
          t('GitHub API 请求频率已达上限，请稍后再试', 'GitHub API rate limit exceeded; please try again later')
        );
      }
      const statusText = `${response.status ?? ''} ${response.statusText ?? ''}`.trim();
      throw new Error(t(`GitHub 返回 ${statusText}`, `GitHub returned ${statusText}`));
    }
    let releases;
    try {
      releases = await response.json();
    } catch {
      if (stop.signal.aborted) {
        const secs = Math.max(1, Math.round(wait / 1000));
        throw new Error(t(`GitHub 在 ${secs} 秒内未响应`, `GitHub did not respond within ${secs} seconds`));
      }
      releases = null;
    }
    if (!Array.isArray(releases)) {
      throw new Error(t('GitHub 返回的数据不是有效的发布列表', "GitHub's response is not a list of releases"));
    }
    return releases;
  } finally {
    clearTimeout(timer);
  }
}

function ensureDialog(explicitDialog) {
  if (explicitDialog) return explicitDialog;
  let dlg = el('updatesModal');
  if (!dlg && typeof document !== 'undefined' && document.body) {
    dlg = document.createElement('dialog');
    dlg.id = 'updatesModal';
    document.body.append(dlg);
  }
  return dlg;
}

/**
 * Run an on-demand update check and present the bilingual result dialog.
 * No-ops when another dialog is open or a check is already in flight.
 */
export async function checkForUpdates(session, opts = {}) {
  if (!session || typeof session.version !== 'function' || typeof session.browse !== 'function') {
    return { status: 'skipped' };
  }
  if (checking) return { status: 'skipped' };
  if (!opts.dialog && typeof document !== 'undefined' && document.querySelector?.('dialog[open]')) {
    return { status: 'skipped' };
  }

  checking = true;
  if (typeof document !== 'undefined') document.body?.classList?.add('checking');
  let found;
  try {
    const [running, releases] = await Promise.all([
      Promise.resolve().then(() => session.version()),
      fetchReleases({ fetchImpl: opts.fetch, timeoutMs: opts.timeoutMs })
    ]);
    found = { running: String(running || ''), newest: newestRelease(releases) };
  } catch (e) {
    found = { why: e instanceof Error ? e.message : String(e) };
  } finally {
    checking = false;
    if (typeof document !== 'undefined') document.body?.classList?.remove('checking');
  }

  if (!opts.dialog && typeof document !== 'undefined' && document.querySelector?.('dialog[open]')) {
    return { status: 'skipped' };
  }

  const dlg = ensureDialog(opts.dialog);
  if (!dlg) {
    return found.why !== undefined ? { status: 'error', error: found.why } : { status: 'done', ...found };
  }
  if (dlg.open) dlg.close?.();

  dlg.replaceChildren();
  const h3 = node('h3', t('检查更新', 'Check for Updates'));
  const errEl = node('p', '', 'dialog-error');
  errEl.id = 'updatesBrowseError';
  errEl.hidden = true;

  const openExternal = async (url) => {
    errEl.hidden = true;
    errEl.textContent = '';
    try {
      await session.browse(url);
      return true;
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      errEl.textContent =
        t('无法在默认浏览器中打开页面：', 'Could not open the page in your browser: ') + `${msg} (${url})`;
      errEl.hidden = false;
      return false;
    }
  };

  const makeReleasesLink = () => {
    const p = node('p', '');
    const a = document.createElement('a');
    a.className = 'dialog-link';
    a.href = RELEASES;
    a.textContent = RELEASES.replace(/^https:\/\//, '');
    a.onclick = (e) => {
      e?.preventDefault?.();
      void openExternal(RELEASES);
    };
    p.append(t('发布版本列表：', 'Releases are listed at '), a, t('。', '.'));
    return p;
  };

  const actions = node('div', '', 'dialog-actions');
  const closeBtn = node('button', t('关闭', 'Close'));
  closeBtn.type = 'button';
  closeBtn.id = 'updatesClose';
  closeBtn.onclick = () => dlg.close?.();

  let outcome;
  if (found.why !== undefined) {
    const p = node(
      'p',
      t(`无法检查最新版本：${found.why}。`, `Could not check for the latest version: ${found.why}.`)
    );
    closeBtn.className = 'primary';
    actions.append(node('em'), closeBtn);
    dlg.append(h3, p, makeReleasesLink(), errEl, actions);
    outcome = { status: 'error', error: found.why };
  } else if (!found.newest) {
    const p = node(
      'p',
      t('GitHub 上暂未列出 Laylark Viewer 的正式发布版本。', 'GitHub lists no release of Laylark Viewer yet.')
    );
    closeBtn.className = 'primary';
    actions.append(node('em'), closeBtn);
    dlg.append(h3, p, makeReleasesLink(), errEl, actions);
    outcome = { status: 'no-release', running: found.running };
  } else {
    const { running, newest } = found;
    const order = compareVersions(newest.parsed, parseVersion(running) || { core: [0, 0, 0], pre: [0] });
    if (order > 0) {
      const lead = node(
        'p',
        t(`Laylark Viewer ${newest.version} 已发布。`, `Laylark Viewer ${newest.version} is available.`),
        'dialog-lead'
      );
      const detail = node(
        'p',
        t(
          `当前运行版本为 ${running}。GitHub 发布页提供安装包与更新说明。`,
          `You are running version ${running}. The release page on GitHub has the installers and release notes.`
        )
      );
      const openBtn = node('button', t('打开下载页面', 'Open Release Page'), 'primary');
      openBtn.type = 'button';
      openBtn.id = 'updatesOpenRelease';
      openBtn.onclick = async () => {
        openBtn.disabled = true;
        const ok = await openExternal(newest.url);
        openBtn.disabled = false;
        if (ok) dlg.close?.();
      };
      actions.append(node('em'), closeBtn, openBtn);
      dlg.append(h3, lead, detail, errEl, actions);
      outcome = { status: 'update-available', running, newest };
    } else {
      const leadText =
        order === 0
          ? t(`当前已是最新版本（Laylark Viewer ${running}）。`, `Laylark Viewer ${running} is the latest version.`)
          : t(
              `当前版本 Laylark Viewer ${running} 高于最新发布版（${newest.version}）。`,
              `Laylark Viewer ${running} is newer than the latest release, ${newest.version}.`
            );
      const lead = node('p', leadText, 'dialog-lead');
      closeBtn.className = 'primary';
      actions.append(node('em'), closeBtn);
      dlg.append(h3, lead, makeReleasesLink(), errEl, actions);
      outcome = { status: order === 0 ? 'up-to-date' : 'ahead', running, newest };
    }
  }

  dlg.showModal?.();
  (dlg.querySelector?.('button.primary') ?? closeBtn)?.focus?.();
  return outcome;
}
