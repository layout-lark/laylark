#!/usr/bin/env node
// Reproducible offline CSP-safe CodeMirror 6 bundler for Laylark Viewer.
// Usage:
//   npm --prefix viewer/scripts/codemirror ci
//   node viewer/scripts/codemirror/build.mjs [--node-modules <dir>] [--extract-css <path>]
//
// Produces:
//   viewer/ui/render/codemirror.js (zero runtime <style> mounting, zero external URLs, LF-only).
// Static StyleModule CSS rules are maintained in viewer/ui/workbench.css; pass
// --extract-css to inspect or diff the exact extracted StyleModule rules.
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const dir = path.dirname(fileURLToPath(import.meta.url));
const repoViewer = path.resolve(dir, '../..');
const outJs = path.join(repoViewer, 'ui/render/codemirror.js');

const args = process.argv.slice(2);
const arg = (flag) => {
  const i = args.indexOf(flag);
  return i >= 0 ? args[i + 1] : null;
};
const nodeModules = path.resolve(arg('--node-modules') ?? path.join(dir, 'node_modules'));
const extractCss = arg('--extract-css');

const req = createRequire(path.join(nodeModules, '_anchor.js'));
const esbuild = req('esbuild');

const noticesPath = path.join(repoViewer, 'THIRD_PARTY_NOTICES.txt');
const rawNotices = fs.readFileSync(noticesPath, 'utf8').replace(/\r\n?/g, '\n');
const invStart = rawNotices.indexOf('Bundled Package Inventory');
if (invStart < 0) throw new Error('Expected Bundled Package Inventory section in THIRD_PARTY_NOTICES.txt');
// Embed the complete pinned inventory and verbatim MIT notices directly into the
// staged bundle header so standalone / site deployments ship full third-party notices
// without relying on repo-only files outside viewer/ui/.
const embeddedNotices = rawNotices
  .slice(invStart)
  .replace(/\*\//g, '* /')
  .replace(/CSP-safe no-mount shim in viewer\/scripts\/codemirror\/style-mod-csp\.js/g, 'CSP-safe no-mount shim')
  .trimEnd();

const bannerLines = [
  '/*',
  ' * CodeMirror 6 offline bundle for Laylark Viewer (MIT License).',
  " * Runtime style-mod <style> mounting is disabled for CSP `style-src 'self'`;",
  ' * static styles are pre-extracted into workbench.css.',
  ' *',
  ...embeddedNotices.split('\n').map((line) => (line ? ' * ' + line : ' *')),
  ' */'
];
const banner = bannerLines.join('\n');

await esbuild.build({
  entryPoints: [path.join(dir, 'entry.js')],
  bundle: true,
  format: 'esm',
  platform: 'browser',
  target: ['es2022'],
  minify: true,
  legalComments: 'none',
  nodePaths: [nodeModules],
  banner: { js: banner },
  outfile: outJs,
  plugins: [
    {
      name: 'csp-style-mod',
      setup(build) {
        build.onResolve({ filter: /^style-mod$/ }, () => ({
          path: path.join(dir, 'style-mod-csp.js')
        }));
      }
    }
  ]
});

let jsText = fs.readFileSync(outJs, 'utf8').replace(/\r\n?/g, '\n');
// Strip data:image/svg+xml in baseTheme (blocked by CSP img-src 'self' blob:).
jsText = jsText.replace(
  /`url\('data:image\/svg\+xml,[^`]*`|"url\('data:image\/svg\+xml,[^"]*"|'url\("data:image\/svg\+xml,[^']*'/g,
  '"none"'
);
// Avoid trailing literal tab inside @codemirror/lang-python's template snippet so `git diff --check` stays clean.
jsText = jsText.replace('Je(`if \\${}:\n\t\n`,{label:"if"', 'Je("if ${}:\\n\\t\\n",{label:"if"');
fs.writeFileSync(outJs, jsText, 'utf8');

const forbidden = jsText.match(/innerHTML|localStorage|sessionStorage|document\.cookie|\beval\(|https?:\/\//g);
if (forbidden) throw new Error('Forbidden CSP/storage token in bundle: ' + forbidden.join(', '));
const lines = jsText.split('\n');
lines.forEach((line, i) => {
  if (/[ \t]+$/.test(line)) throw new Error(`Trailing whitespace at codemirror.js:${i + 1}`);
});

const mod = await import(pathToFileURL(outJs).href + '?v=' + Date.now());
const allRules = [];
for (let i = 0; i < mod.__styleModules.length; i++) {
  const rules = mod.__styleModules[i].getRules();
  if (rules.trim()) allRules.push(`/* cm-mod-${i + 1} */\n` + rules);
}
const css = allRules.join('\n\n') + '\n';
if (extractCss) fs.writeFileSync(path.resolve(extractCss), css, 'utf8');
if (/https?:\/\/|data:/.test(css)) throw new Error('Forbidden URL in extracted CSS');
console.log(
  `Built ${path.relative(repoViewer, outJs)}: ${jsText.length} bytes, ${Object.keys(mod).length} exports, ${mod.__styleModules.length} StyleModules (${css.length} CSS bytes)`
);
