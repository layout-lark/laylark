// Stage viewer/ui into viewer/desktop/gen/frontend so index.html keeps
// its /assets/workbench.css and /assets/boot.js paths unchanged across
// laylark serve, web, and Tauri 2 desktop builds.
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync
} from 'node:fs';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const desktopDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const uiDir = path.resolve(desktopDir, '..', 'ui');
const outDir = path.join(desktopDir, 'gen', 'frontend');


function syncFile(bytes, dst) {
  if (existsSync(dst)) {
    try {
      const existing = readFileSync(dst);
      if (existing.equals(bytes)) return;
    } catch {}
  }
  mkdirSync(path.dirname(dst), { recursive: true });
  writeFileSync(dst, bytes);
}

function collectFiles(root, prefix = '', out = new Set()) {
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    if (entry.name.startsWith('.') || entry.name === '__pycache__') continue;
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    const full = path.join(root, entry.name);
    if (entry.isDirectory()) collectFiles(full, rel, out);
    else if (entry.isFile()) out.add(rel);
  }
  return out;
}

function pruneStale(dir, keep, prefix = '') {
  if (!existsSync(dir)) return;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      pruneStale(full, keep, rel);
      if (readdirSync(full).length === 0) rmSync(full, { recursive: true, force: true });
    } else if (!keep.has(rel)) {
      rmSync(full, { force: true });
    }
  }
}

const files = new Map();
for (const rel of collectFiles(uiDir)) {
  const dest = ['index.html', 'panel-sw.js'].includes(rel) ? rel : 'assets/' + rel;
  files.set(dest, readFileSync(path.join(uiDir, rel)));
}
for (const name of ['index.js', 'client.js', 'worker.js', 'abi.js']) {
  const rel = 'packages/runtime/' + name;
  files.set(rel, readFileSync(path.resolve(desktopDir, '../..', rel)));
}
const wasm = process.env.LAYLARK_WASM_PATH ??
  path.resolve(desktopDir, '../../impl/target/wasm32-unknown-unknown/wasm/laylark_wasm.wasm');
if (existsSync(wasm) || process.env.LAYLARK_WASM_PATH) {
  const bytes = readFileSync(wasm);
  const exports = new Set(WebAssembly.Module.exports(new WebAssembly.Module(bytes)).map(e => e.name));
  if (!['memory', 'll_abi_version', 'll_session_new', 'll_request'].every(name => exports.has(name)))
    throw Error('Invalid viewer Wasm artifact');
  files.set('assets/laylark_wasm.wasm', bytes);
}
// GUI-only builds can supply Wasm alongside the executable at panel launch.
const digest = createHash('sha256');
const core = new Set(['/assets/laylark_wasm.wasm', '/assets/panel-manifest.json']);
for (const rel of [...files.keys()].sort()) {
  if (rel === 'assets/shells/desktop.js' || !/\.(html|js|css|json|svg|wasm|png|ico|woff2)$/.test(rel)) continue;
  if (rel.endsWith('.html') && rel !== 'index.html') continue;
  core.add('/' + rel);
  digest.update(rel).update('\0').update(createHash('sha256').update(files.get(rel)).digest());
}
const buildId = digest.digest('hex').slice(0, 24);
files.set('assets/panel-manifest.json', Buffer.from(JSON.stringify({ version: 1, buildId, core: [...core].sort() })));
for (const [rel, bytes] of files) syncFile(bytes, path.join(outDir, rel));
pruneStale(outDir, files);
