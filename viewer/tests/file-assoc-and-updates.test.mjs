import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  RELEASES_API,
  RELEASES,
  parseVersion,
  compareVersions,
  parseReleaseTag,
  newestRelease,
  fetchReleases,
  checkForUpdates
} from '../ui/render/updates.js';
import { openFileAssociationsDialog } from '../ui/render/file-associations.js';
import { Desktop } from '../ui/shells/desktop.js';

function withMockDom(t, fn, { lang = 'en' } = {}) {
  const prevDoc = globalThis.document;
  const prevWin = globalThis.window;
  const byId = new Map();
  let activeEl = null;

  function makeEl(tag, id = '') {
    const classes = new Set();
    const elNode = {
      tagName: String(tag).toUpperCase(),
      id,
      type: '',
      href: '',
      className: '',
      textContent: '',
      hidden: false,
      disabled: false,
      open: false,
      children: [],
      parentElement: null,
      classList: {
        add(...cs) {
          for (const c of cs) classes.add(c);
          elNode.className = [...classes].join(' ');
        },
        remove(...cs) {
          for (const c of cs) classes.delete(c);
          elNode.className = [...classes].join(' ');
        },
        contains: (c) => classes.has(c)
      },
      focus() {
        activeEl = elNode;
      },
      querySelector(sel) {
        if (sel === 'button.primary') {
          return elNode
            .findByTag('button')
            .find((b) => String(b.className || '').split(/\s+/).includes('primary')) ?? null;
        }
        return null;
      },
      append(...nodes) {
        for (const n of nodes) {
          if (typeof n === 'string') {
            elNode.children.push({ textContent: n });
          } else if (n) {
            n.parentElement = elNode;
            elNode.children.push(n);
            if (n.id) byId.set(n.id, n);
          }
        }
      },
      replaceChildren(...nodes) {
        elNode.children.length = 0;
        elNode.append(...nodes);
      },
      showModal() {
        elNode.open = true;
      },
      close() {
        elNode.open = false;
      },
      click(ev = {}) {
        return elNode.onclick?.({ preventDefault() {}, stopPropagation() {}, ...ev });
      },
      allText() {
        const parts = [];
        const walk = (n) => {
          if (n.hidden) return;
          if (n.textContent && (!n.children || !n.children.length)) parts.push(n.textContent);
          for (const ch of n.children || []) walk(ch);
        };
        walk(elNode);
        return parts.join(' ');
      },
      findById(targetId) {
        if (elNode.id === targetId) return elNode;
        for (const ch of elNode.children || []) {
          const hit = ch.findById?.(targetId);
          if (hit) return hit;
        }
        return null;
      },
      findByTag(targetTag) {
        const want = targetTag.toUpperCase();
        const out = [];
        const walk = (n) => {
          if (n.tagName === want) out.push(n);
          for (const ch of n.children || []) walk(ch);
        };
        walk(elNode);
        return out;
      }
    };
    if (id) byId.set(id, elNode);
    return elNode;
  }

  const body = makeEl('body');
  const openDialogs = () => body.findByTag('dialog').filter((d) => d.open);
  globalThis.document = {
    documentElement: { lang },
    body,
    get activeElement() {
      return activeEl;
    },
    getElementById: (id) => byId.get(id) ?? body.findById(id) ?? null,
    createElement: (tag) => makeEl(tag),
    querySelector: (sel) => (sel === 'dialog[open]' ? openDialogs()[0] ?? null : null)
  };
  globalThis.window = {};

  t.after(() => {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
    if (prevWin === undefined) delete globalThis.window;
    else globalThis.window = prevWin;
  });
  return fn({ makeEl, body, byId, getActiveElement: () => activeEl });
}

test('SemVer 2.0.0 parseVersion, compareVersions, parseReleaseTag, and newestRelease', () => {
  assert.deepEqual(parseVersion('0.2.0'), { core: [0, 2, 0], pre: [] });
  assert.deepEqual(parseVersion('1.2.3-rc.1+build.42'), { core: [1, 2, 3], pre: ['rc', 1] });
  assert.deepEqual(parseVersion('1.0.0-0'), { core: [1, 0, 0], pre: [0] });
  assert.deepEqual(parseVersion('1.0.0-0a+01'), { core: [1, 0, 0], pre: ['0a'] });
  assert.equal(parseVersion('01.2.3'), null);
  assert.equal(parseVersion('1.0.0-01'), null);
  assert.equal(parseVersion('1.0.0-00'), null);
  assert.equal(parseVersion('1.0.0-rc.01'), null);
  assert.equal(parseVersion('1.2'), null);
  assert.equal(parseVersion('v1.2.3'), null);
  assert.equal(parseVersion(''), null);

  // SemVer 2.0.0 precedence order:
  // 1.0.0-alpha < 1.0.0-alpha.1 < 1.0.0-alpha.beta < 1.0.0-beta < 1.0.0-beta.2 < 1.0.0-beta.11 < 1.0.0-rc.1 < 1.0.0
  const ordered = [
    '1.0.0-alpha',
    '1.0.0-alpha.1',
    '1.0.0-alpha.beta',
    '1.0.0-beta',
    '1.0.0-beta.2',
    '1.0.0-beta.11',
    '1.0.0-rc.1',
    '1.0.0',
    '1.0.1',
    '1.1.0',
    '2.0.0'
  ].map(parseVersion);
  for (let i = 0; i < ordered.length; i++) {
    assert.equal(compareVersions(ordered[i], ordered[i]), 0);
    for (let j = i + 1; j < ordered.length; j++) {
      assert.ok(compareVersions(ordered[i], ordered[j]) < 0);
      assert.ok(compareVersions(ordered[j], ordered[i]) > 0);
    }
  }
  // Build metadata does not affect precedence.
  assert.equal(compareVersions(parseVersion('0.2.0+abc'), parseVersion('0.2.0+xyz')), 0);

  // Tag matching: accepts viewer-v* and v*, rejects core-v*, spec-v*, bare versions, bad semver.
  assert.equal(parseReleaseTag('viewer-v0.3.0')?.version, '0.3.0');
  assert.equal(parseReleaseTag('viewer-v0.3.0')?.prefix, 'viewer-v');
  assert.equal(parseReleaseTag('v0.2.5')?.version, '0.2.5');
  assert.equal(parseReleaseTag('v0.2.5')?.prefix, 'v');
  assert.equal(parseReleaseTag('core-v9.9.9'), null);
  assert.equal(parseReleaseTag('spec-v9.9.9'), null);
  assert.equal(parseReleaseTag('0.3.0'), null);
  assert.equal(parseReleaseTag('viewer-v0.3'), null);

  // newestRelease ignores draft, prerelease flag, SemVer pre-release tags (even if prerelease=false),
  // core-v*, spec-v*, and prefers the dedicated viewer-v* track over generic v* tags.
  const viewerTrackWins = newestRelease([
    { tag_name: 'viewer-v9.0.0', draft: true, prerelease: false },
    { tag_name: 'viewer-v8.0.0', draft: false, prerelease: true },
    { tag_name: 'viewer-v7.5.0-rc.1', draft: false, prerelease: false },
    { tag_name: 'core-v7.0.0', draft: false, prerelease: false },
    { tag_name: 'spec-v6.0.0', draft: false, prerelease: false },
    { tag_name: 'v0.9.0', draft: false, prerelease: false },
    { tag_name: 'viewer-v0.2.4', draft: false, prerelease: false },
    { tag_name: 'viewer-v0.3.0', draft: false, prerelease: false }
  ]);
  assert.equal(viewerTrackWins?.version, '0.3.0');
  assert.equal(viewerTrackWins?.tag, 'viewer-v0.3.0');
  assert.equal(viewerTrackWins?.url, `${RELEASES}/tag/viewer-v0.3.0`);

  // Falls back to stable v* tags only when no stable viewer-v* release exists.
  const fallbackV = newestRelease([
    { tag_name: 'viewer-v0.4.0-rc.1', draft: false, prerelease: false },
    { tag_name: 'v0.3.2-beta.1', draft: false, prerelease: false },
    { tag_name: 'v0.2.4', draft: false, prerelease: false },
    { tag_name: 'v0.3.1', draft: false, prerelease: false }
  ]);
  assert.equal(fallbackV?.version, '0.3.1');
  assert.equal(fallbackV?.tag, 'v0.3.1');
  assert.equal(fallbackV?.url, `${RELEASES}/tag/v0.3.1`);
  assert.equal(newestRelease([]), null);
});

test('checkForUpdates handles update-available, up-to-date, ahead, no-release, rate-limit, timeout, offline, browse error, and re-entrancy', async (t) => {
  await withMockDom(t, async ({ makeEl, body, getActiveElement }) => {
    const dlg = makeEl('dialog', 'updatesModal');
    body.append(dlg);
    const browsed = [];
    const session = {
      version: async () => '0.2.0',
      browse: async (url) => {
        browsed.push(url);
      }
    };
    const okFetch = (list) => async (url, init) => {
      assert.equal(url, RELEASES_API);
      assert.equal(init.headers.Accept, 'application/vnd.github+json');
      assert.equal(init.cache, 'no-store');
      assert.ok(init.signal instanceof AbortSignal);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        headers: { get: () => null },
        json: async () => list
      };
    };

    // 1) Update available -> button opens newest.url in default browser and closes dialog
    const r1 = await checkForUpdates(session, {
      fetch: okFetch([{ tag_name: 'viewer-v0.3.0', draft: false, prerelease: false }])
    });
    assert.equal(r1.status, 'update-available');
    assert.equal(dlg.open, true);
    assert.match(dlg.allText(), /0\.3\.0.*0\.2\.0/);
    assert.equal(body.classList.contains('checking'), false);
    const openBtn = dlg.findById('updatesOpenRelease');
    assert.ok(openBtn);
    assert.equal(getActiveElement(), openBtn, 'update-available must focus primary Open Release Page button');
    await openBtn.click();
    assert.deepEqual(browsed, [`${RELEASES}/tag/viewer-v0.3.0`]);
    assert.equal(dlg.open, false);

    // 2) Up to date -> primary Close button receives focus (never the external link) and link calls session.browse
    const r2 = await checkForUpdates(session, {
      fetch: okFetch([{ tag_name: 'v0.2.0', draft: false, prerelease: false }])
    });
    assert.equal(r2.status, 'up-to-date');
    assert.equal(getActiveElement(), dlg.findById('updatesClose'), 'up-to-date must focus Close button, not Releases link');
    assert.match(dlg.allText(), /0\.2\.0.*latest/);
    const links = dlg.findByTag('a');
    assert.equal(links.length, 1);
    let prevented = false;
    await links[0].click({ preventDefault() { prevented = true; } });
    assert.equal(prevented, true);
    assert.equal(browsed.at(-1), RELEASES);
    dlg.close();

    // 3) Ahead of latest release
    const r3 = await checkForUpdates(
      { ...session, version: async () => '0.4.0' },
      { fetch: okFetch([{ tag_name: 'viewer-v0.3.0', draft: false, prerelease: false }]) }
    );
    assert.equal(r3.status, 'ahead');
    assert.match(dlg.allText(), /0\.4\.0.*newer.*0\.3\.0/);
    dlg.close();

    // 4) No releases listed yet
    const r4 = await checkForUpdates(session, {
      fetch: okFetch([{ tag_name: 'core-v0.2.0', draft: false, prerelease: false }])
    });
    assert.equal(r4.status, 'no-release');
    assert.match(dlg.allText(), /no release/i);
    dlg.close();

    // 5) GitHub API 403 rate limit
    const r5 = await checkForUpdates(session, {
      fetch: async () => ({
        ok: false,
        status: 403,
        statusText: 'Forbidden',
        headers: { get: (k) => (k.toLowerCase() === 'x-ratelimit-remaining' ? '0' : null) },
        json: async () => ({})
      })
    });
    assert.equal(r5.status, 'error');
    assert.match(r5.error, /rate limit/i);
    assert.match(dlg.allText(), /rate limit/i);
    dlg.close();

    // 6) Offline / network failure
    const r6 = await checkForUpdates(session, {
      fetch: async () => {
        throw new TypeError('Failed to fetch');
      }
    });
    assert.equal(r6.status, 'error');
    assert.match(r6.error, /could not be reached/i);
    dlg.close();

    // 7) Timeout via AbortController (both connection phase and response.json() body read phase)
    const r7 = await checkForUpdates(session, {
      timeoutMs: 25,
      fetch: (_url, { signal }) =>
        new Promise((_resolve, reject) => {
          signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
        })
    });
    assert.equal(r7.status, 'error');
    assert.match(r7.error, /did not respond/i);
    assert.equal(getActiveElement(), dlg.findById('updatesClose'));
    dlg.close();

    const r7b = await checkForUpdates(session, {
      timeoutMs: 25,
      fetch: async (_url, { signal }) => ({
        ok: true,
        status: 200,
        statusText: 'OK',
        headers: { get: () => null },
        json: () =>
          new Promise((_resolve, reject) => {
            signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
          })
      })
    });
    assert.equal(r7b.status, 'error');
    assert.match(r7b.error, /did not respond/i);
    dlg.close();

    // 8) browse() failure degrades cleanly with inline error and URL (does not close dialog or throw)
    const failingSession = {
      version: async () => '0.2.0',
      browse: async () => {
        throw new Error('Blocked by OS');
      }
    };
    const r8 = await checkForUpdates(failingSession, {
      fetch: okFetch([{ tag_name: 'viewer-v0.5.0', draft: false, prerelease: false }])
    });
    assert.equal(r8.status, 'update-available');
    await dlg.findById('updatesOpenRelease').click();
    assert.equal(dlg.open, true, 'dialog remains open when browse() fails so user can see fallback URL');
    const errEl = dlg.findById('updatesBrowseError');
    assert.equal(errEl.hidden, false);
    assert.match(errEl.textContent, /Blocked by OS/);
    assert.ok(errEl.textContent.includes(`${RELEASES}/tag/viewer-v0.5.0`));

    // 9) Open dialog blocks a second check; closing restores checks, and in-flight check blocks re-entry.
    const blockedByDialog = await checkForUpdates(session, { fetch: okFetch([]) });
    assert.equal(blockedByDialog.status, 'skipped');
    dlg.close();

    let releaseFetch;
    const inflight = checkForUpdates(session, {
      fetch: () =>
        new Promise((resolve) => {
          releaseFetch = () =>
            resolve({ ok: true, status: 200, statusText: 'OK', headers: { get: () => null }, json: async () => [] });
        })
    });
    const reentrant = await checkForUpdates(session, { fetch: okFetch([]) });
    assert.equal(reentrant.status, 'skipped');
    releaseFetch();
    assert.equal((await inflight).status, 'no-release');
    assert.equal(body.classList.contains('checking'), false);
    dlg.close();

    // fetchReleases rejects non-array JSON payloads cleanly.
    await assert.rejects(
      () =>
        fetchReleases({
          fetchImpl: async () => ({
            ok: true,
            status: 200,
            statusText: 'OK',
            headers: { get: () => null },
            json: async () => ({ message: 'not a list' })
          })
        }),
      /not a list/i
    );
  });
});

test('openFileAssociationsDialog adapts to Windows, macOS, and Linux, focuses primary action, and handles errors', async (t) => {
  await withMockDom(t, async ({ makeEl, body, getActiveElement }) => {
    const dlg = makeEl('dialog', 'fileAssociationsModal');
    body.append(dlg);
    let calls = 0;
    let shouldFail = false;
    const winSession = {
      info: { platform: 'windows' },
      openDefaultApps: async () => {
        calls += 1;
        if (shouldFail) throw new Error('File associations are configured in the operating system.');
      }
    };

    assert.equal(await openFileAssociationsDialog(winSession), true);
    assert.equal(dlg.open, true);
    assert.equal(getActiveElement(), dlg.findById('faOpenDefaultApps'));
    const text = dlg.allText();
    assert.ok(text.includes('.lyk') && text.includes('.gds') && text.includes('.gdsii'));
    assert.match(text, /Default apps/i);
    assert.match(text, /portable EXE/i);

    // Blocked while another dialog is already open
    assert.equal(await openFileAssociationsDialog(winSession), false);

    // Clicking Open Default Apps invokes session.openDefaultApps() and closes on success
    await dlg.findById('faOpenDefaultApps').click();
    assert.equal(calls, 1);
    assert.equal(dlg.open, false);

    // Error path keeps dialog open and displays inline error message
    shouldFail = true;
    assert.equal(await openFileAssociationsDialog(winSession), true);
    await dlg.findById('faOpenDefaultApps').click();
    assert.equal(calls, 2);
    assert.equal(dlg.open, true);
    const errEl = dlg.findById('faError');
    assert.equal(errEl.hidden, false);
    assert.match(errEl.textContent, /operating system/i);
    dlg.findById('faClose').click();
    assert.equal(dlg.open, false);

    // Non-Windows defensive guidance: macOS shows Finder instructions and omits Open Default Apps.
    assert.equal(await openFileAssociationsDialog({ info: { platform: 'macos' } }), true);
    assert.equal(dlg.findById('faOpenDefaultApps'), null);
    assert.equal(getActiveElement(), dlg.findById('faClose'));
    assert.match(dlg.allText(), /Finder.*Get Info/i);
    dlg.close();

    // Non-Windows defensive guidance: Linux shows MIME / desktop file manager instructions and omits Open Default Apps.
    assert.equal(await openFileAssociationsDialog({ info: { platform: 'linux' } }), true);
    assert.equal(dlg.findById('faOpenDefaultApps'), null);
    assert.equal(getActiveElement(), dlg.findById('faClose'));
    assert.match(dlg.allText(), /text\/x-laylark.*application\/x-gdsii/i);
    dlg.close();

    // Missing capability returns false cleanly on Windows, Linux, and macOS hosts.
    assert.equal(await openFileAssociationsDialog({ info: { platform: 'windows' } }), false);
    assert.equal(await openFileAssociationsDialog({}), false);
    const origNav = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
    try {
      for (const fakeNav of [
        { platform: 'Linux x86_64', userAgent: 'Node.js/24 (Linux)' },
        { platform: 'MacIntel', userAgent: 'Mozilla/5.0 (Macintosh)' }
      ]) {
        Object.defineProperty(globalThis, 'navigator', { value: fakeNav, configurable: true });
        assert.equal(await openFileAssociationsDialog({}), false);
        assert.equal(await openFileAssociationsDialog({ desktop: true }), true);
        assert.equal(dlg.findById('faOpenDefaultApps'), null);
        dlg.close();
      }
    } finally {
      if (origNav) Object.defineProperty(globalThis, 'navigator', origNav);
      else delete globalThis.navigator;
    }
  });
});

test('Workbench and commands enforce non-deadlocking confirmUnsaved, preemptive cancelOpen, and Windows-only file-associations menu', () => {
  const uiDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../ui');
  const wb = fs.readFileSync(path.join(uiDir, 'workbench.js'), 'utf8');
  const cmd = fs.readFileSync(path.join(uiDir, 'render/commands.js'), 'utf8');

  assert.ok(
    wb.includes('let proceeded = false;') && wb.includes('.finally(() => {\n          if (!proceeded) opts.onAbort?.();'),
    'confirmUnsaved save path must release opts.onAbort in finally when saveActiveEntry throws'
  );
  assert.ok(
    wb.includes('if (!dirty && !dialog() && openProgressState) session.cancelOpen?.();'),
    'incoming desktop open queue must preemptively cancel in-flight large open when clean and modal-free'
  );
  assert.ok(
    cmd.includes("session?.info?.platform === 'windows'"),
    'HTML fallback File menu must gate file-associations on Windows'
  );
});

test('Desktop shell exposes version, browse, openDefaultApps, openEventsReady, onOpenedFiles and boot.js keeps topological order', async () => {
  const invoked = [];
  const listeners = new Map();
  const d = new Desktop(
    async (cmd, args) => {
      invoked.push([cmd, args]);
      if (cmd === 'desktop_info') return { version: '0.2.0', platform: 'windows' };
      return null;
    },
    async (name, fn) => {
      listeners.set(name, fn);
      return () => listeners.delete(name);
    }
  );
  assert.equal(await d.version(), '0.2.0');
  await d.browse(RELEASES);
  await d.openDefaultApps();
  await d.openEventsReady();
  assert.deepEqual(invoked, [
    ['desktop_info', undefined],
    ['plugin:opener|open_url', { url: RELEASES }],
    ['open_default_apps', undefined],
    ['open_events_ready', undefined]
  ]);

  const received = [];
  await d.onOpenedFiles((paths) => received.push(paths));
  listeners.get('opened-files')({ payload: ['/tmp/a.lyk', '/tmp/b.gdsii'] });
  listeners.get('opened-files')({ payload: [] });
  assert.deepEqual(received, [['/tmp/a.lyk', '/tmp/b.gdsii']]);

  // Verify boot.js includes render/file-associations & render/updates in valid topological dependency order.
  const uiDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../ui');
  const bootSrc = fs.readFileSync(path.join(uiDir, 'boot.js'), 'utf8');
  const match = bootSrc.match(/for\s*\(\s*const path of\s*\[([\s\S]*?)\]\s*\)/);
  assert.ok(match, 'boot.js preload list not found');
  const order = [...match[1].matchAll(/'([^']+)'/g)].map((m) => m[1]);
  const indexOfMod = new Map(order.map((p, i) => [p, i]));
  assert.ok(indexOfMod.has('render/file-associations'), 'boot.js must preload render/file-associations');
  assert.ok(indexOfMod.has('render/updates'), 'boot.js must preload render/updates');
  assert.ok(indexOfMod.get('render/chrome') < indexOfMod.get('render/file-associations'));
  assert.ok(indexOfMod.get('render/chrome') < indexOfMod.get('render/updates'));
  for (const mod of order) {
    const filePath = path.join(uiDir, mod + '.js');
    const src = fs.readFileSync(filePath, 'utf8');
    const importRe = /(?:^|\n)\s*import\s+(?:[\s\S]*?\s+from\s+)?['"](\.[^'"]+)['"]/g;
    for (const im of src.matchAll(importRe)) {
      const resolved = path.relative(uiDir, path.resolve(path.dirname(filePath), im[1])).replace(/\\/g, '/').replace(/\.js$/, '');
      if (indexOfMod.has(resolved)) {
        assert.ok(
          indexOfMod.get(resolved) < indexOfMod.get(mod),
          `boot.js topological inversion: '${mod}' imports '${resolved}' before it is preloaded`
        );
      }
    }
  }
});
