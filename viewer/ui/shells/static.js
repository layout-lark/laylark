// The static shell: a folder of scenes made ahead of time by viewer/local/export_static.py,
// served by any static file server. `data/static.json` lists the projects, their files and,
// for each entry, the meta and the scene file of its build. Nothing is built or saved: the
// page only views, and its edit mode is off.

const BASE = new URL('data/', location.href);
let index = null;

async function load() {
  if (!index) {
    const r = await fetch(new URL('static.json', BASE));
    if (!r.ok) throw new Error('读不到场景清单 data/static.json（HTTP ' + r.status + '）');
    index = await r.json();
  }
  return index;
}

const find = async id => {
  const p = (await load()).projects.find(x => x.id === id);
  if (!p) throw new Error('没有这个项目：' + id);
  return p;
};

export function createShell() {
  return {
    platform: 'static',
    canBuild: false,
    canSave: false,
    capabilities: {connectivity: false, assertions: false, check_full: false},
    projects: async () => (await load()).projects.map(({id, title, group}) => ({id, title, group})),
    async initial() {
      const q = new URLSearchParams(location.search);
      return q.get('project') ? {project: q.get('project'), entry: q.get('entry')} : null;
    },
    remember() {},
    async open(id) {
      const p = await find(id);
      return {id: p.id, title: p.title, main: p.main, entries: p.entries,
        files: p.files.map(f => ({path: f.path, text: f.text, readonly: true}))};
    },
    styles: async id => (await find(id)).styles || {candidates: [], project: null},
    async build(project, entry, edits) {
      if (edits && Object.keys(edits).length) throw new Error('静态页不能重算');
      const p = await find(project);
      const b = p.builds[entry || p.entries[0] || ''];
      if (!b) throw new Error('这个入口没有预先生成的场景：' + entry);
      if (!b.scene) return {meta: b.meta, buffer: null, offset: 0, bytes: 0};
      const r = await fetch(new URL(b.scene, BASE));
      if (!r.ok) throw new Error('读不到场景 ' + b.scene);
      const buf = await r.arrayBuffer();
      return {meta: b.meta, buffer: buf, offset: 0, bytes: buf.byteLength};
    },
    async save() { throw new Error('静态页不能保存'); },
    async read() { throw new Error('静态页不能重读文件'); },
    setDirty() {},
  };
}
