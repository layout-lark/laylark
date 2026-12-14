// The local shell: the page that the local program (viewer/local/serve.py) serves. Projects
// are on this machine; a build runs the Python prototype there; Save writes the project's
// files. Requests follow viewer/protocol.md.

import {hasKey, request} from './local-key.js';

const LAST = 'laylark-viewer-last';

async function json(path, body) {
  const init = body === undefined ? {} : {
    method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(body)};
  const r = await request(path, init);
  const data = await r.json().catch(() => ({error: 'HTTP ' + r.status}));
  if (r.status === 403) throw new Error('本机程序不认这个页面的密钥：请用本机程序打印的网址重新打开');
  if (!r.ok && r.status !== 409) throw new Error(data.error || 'HTTP ' + r.status);
  return data;
}

export function createShell() {
  if (!hasKey()) throw new Error('这个页面没有本机程序的密钥：请用本机程序打印的网址打开');
  let dirty = false;
  window.addEventListener('beforeunload', e => { if (dirty) e.preventDefault(); });
  return {
    platform: 'local',
    canBuild: true,
    canSave: true,
    capabilities: {connectivity: false, assertions: false, check_full: false},
    projects: () => json('/api/projects'),
    async initial() {
      const q = new URLSearchParams(location.search);
      if (q.get('project') || q.get('entry')) return {project: q.get('project'), entry: q.get('entry')};
      try { return JSON.parse(localStorage.getItem(LAST) || 'null'); } catch { return null; }
    },
    remember(project, entry) {
      try { localStorage.setItem(LAST, JSON.stringify({project, entry})); } catch { /* none kept */ }
    },
    open: id => json('/api/project?id=' + encodeURIComponent(id)),
    styles: id => json('/api/styles?id=' + encodeURIComponent(id)),
    async build(project, entry, edits, signal) {
      const r = await request('/api/build', {
        method: 'POST', headers: {'Content-Type': 'application/json'}, signal,
        body: JSON.stringify({project, entry, edits})});
      if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || 'HTTP ' + r.status);
      const buf = await r.arrayBuffer();
      const n = new DataView(buf).getUint32(4, true);
      const meta = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 8, n)));
      return {meta, buffer: meta.ok ? buf : null, offset: 8 + n, bytes: buf.byteLength};
    },
    save: (project, files, overwrite) => json('/api/save', {project, files, overwrite}),
    read: async (project, paths) => (await json('/api/read', {project, paths})).files,
    setDirty(d) { dirty = d; },
    async benchScene(name) {
      const r = await request('/api/bench-scene?name=' + encodeURIComponent(name));
      if (!r.ok) throw new Error('没有这个合成场景：' + name);
      return r.arrayBuffer();
    },
  };
}
