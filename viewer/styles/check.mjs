// Check layer style files: node viewer/styles/check.mjs [--level pdk|project|user] FILE...
// Prints one JSON object per file, {file, ok, level, problems}, and exits 1 when a file has
// errors. Used by the converters' tests; the same checks the viewer runs (validate.js).

import fs from 'node:fs';
import {validate, levelOf} from './validate.js';

const args = process.argv.slice(2);
let level = 'pdk', bad = false;
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--level') { level = args[++i]; continue; }
  const file = args[i];
  let doc, out;
  try { doc = JSON.parse(fs.readFileSync(file, 'utf8')); }
  catch (e) { out = {file, ok: false, problems: [{code: 'S1', error: true, pointer: '', msg: String(e.message)}]}; }
  if (!out) {
    const v = validate(doc, level);
    out = {file, ok: v.ok, level: levelOf(v.features), problems: v.problems};
  }
  if (!out.ok) bad = true;
  console.log(JSON.stringify(out));
}
process.exit(bad ? 1 : 0);
