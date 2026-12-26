// Choosing the style files for a scene (docs/design/layer-styles.md 3, ruling 9.19). The
// shell lists candidate files on its platform (viewer/local/styles.py for the local
// program); this chooses among them the same way everywhere:
//
//   PDK level, the first candidate without errors of
//     1. explicit     files the user chose (on the command line or in the viewer; a .lyp
//                     comes converted by the shell, `converted: true`);
//     2. project      files the project configuration names in `use`;
//     3. tool_config  the file the bound implementation names in tool_config["viewer"]:
//                     the candidate whose `tool` is the scene's tech.tool_config.viewer;
//     4. none         viewer/styles/default.styles.json, coloured by (L, D) (resolve.js);
//   project level     laylark.styles.json of the workspace, when there is one;
//   user level        the layer panel's own changes, kept by the page.

import {validate} from './validate.js';

// the file the scene's bound implementation names for the viewer, {package, path} or null
export const toolOf = tech => (tech && tech.tool_config && tech.tool_config.viewer) || null;
export const toolKey = t => t ? JSON.stringify([t.package || null, t.path]) : '';

// `found`: {candidates: [{step, name, doc?, error?, converted?, tool?}], project:
// {name, doc}|null} from the shell. Returns {files: [{level, name, doc}], chosen: {step,
// name}|null, problems, missing}; `missing` is true when the scene names a tool_config file
// that is not among the candidates (the shell has not seen a build naming it yet).
export function chooseStyles(found, tech) {
  const problems = [], files = [];
  const report = (c, msg, code = 'S1') => problems.push({file: c.name, level: 'pdk', code, error: true, pointer: '', msg});
  const want = toolKey(toolOf(tech));
  const all = (found && found.candidates) || [];
  const cands = all.filter(c => c.step === 'explicit' || c.step === 'project' ||
    (c.step === 'tool_config' && want && toolKey(c.tool) === want));
  const order = {explicit: 0, project: 1, tool_config: 2};
  const ranked = cands.map((c, i) => ({c, i})).sort((a, b) => order[a.c.step] - order[b.c.step] || a.i - b.i);
  let chosen = null;
  for (const {c} of ranked) {
    if (c.error) { report(c, c.error); continue; }
    const v = validate(c.doc, 'pdk');
    if (!v.ok) {
      for (const p of v.problems) problems.push(Object.assign({file: c.name, level: 'pdk', skipped: true}, p));
      continue;
    }
    files.push({level: 'pdk', name: c.name, doc: c.doc});
    chosen = {step: c.step, name: c.name, converted: !!c.converted};
    break;
  }
  if (found && found.project) {
    if (found.project.error) problems.push({file: found.project.name, level: 'project', code: 'S1', error: true, pointer: '', msg: found.project.error});
    else files.push({level: 'project', name: found.project.name, doc: found.project.doc});
  }
  const missing = !!want && !all.some(c => c.step === 'tool_config' && toolKey(c.tool) === want);
  return {files, chosen, problems, missing};
}

// The user level: the layer panel's switches, one small file per tech package, kept by the
// page (localStorage). `store` is {get(key), set(key, value)}.
export function userKey(tech) {
  return 'laylark-styles-user:' + (tech && tech.package ? tech.package[0] : '-');
}

export function loadUser(store, tech) {
  try {
    const d = JSON.parse(store.get(userKey(tech)) || 'null');
    if (d && d.format === 'laylark-layer-styles/1' && Array.isArray(d.layers)) return d;
  } catch { /* nothing kept */ }
  return {format: 'laylark-layer-styles/1', layers: []};
}

// `doc` with entry `id`'s field set to `value`, or removed when `value` is undefined.
export function setUser(doc, id, field, value) {
  const out = {format: doc.format, layers: doc.layers.map(e => Object.assign({}, e))};
  let e = out.layers.find(x => x.id === id);
  if (!e) out.layers.push(e = {id});
  if (value === undefined) delete e[field]; else e[field] = value;
  out.layers = out.layers.filter(x => Object.keys(x).length > 1);
  return out;
}
