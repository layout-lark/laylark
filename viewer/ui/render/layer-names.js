// Extract human-readable layer names (e.g. nwell, diff, poly, m1, via, m2) from loaded
// Laylark (.lyk) modules and snap.evidence.bound_tech_impl, populating scene.layers[i].names.
//
// Resolution priority for a given (L, D):
//   1. Primary `NAME = layer(L, D)` declarations in the bound tech class (and its inherited
//      base classes across loaded modules).
//   2. Direct aliases (`ALIAS = TARGET`) in the bound tech class chain (appended after any
//      primary declaration so primary names like `diff` / `m5` stay ahead of `tap` / `mtop`).
//   3. Module-level `NAME = layer(L, D)` declarations (and their aliases) when the bound tech
//      class does not declare (L, D) (e.g. standalone `.lyk` files without a tech class).
//
// Laylark PDK convention `l_m1`, `l_nwell`, `l_m1_pin` has the leading `l_` stripped to
// `m1`, `nwell`, `m1_pin`, while non-`l_` names (`METAL`, `VIA`, `POLY`) are preserved.

const CLASS_RE = /^class\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:\(([^)]*)\))?\s*:/;
const LAYER_DECL_RE =
  /^([A-Za-z_][A-Za-z0-9_]*)\s*(?::\s*[^=]+)?=\s*(?:[A-Za-z_][A-Za-z0-9_.]*\.)?layer\(\s*(\d+)\s*,\s*(\d+)\s*(?:,[^)]*)?\)\s*$/;
const ALIAS_DECL_RE =
  /^([A-Za-z_][A-Za-z0-9_]*)\s*(?::\s*[^=]+)?=\s*(?:self\.)?([A-Za-z_][A-Za-z0-9_]*)\s*$/;

// Strip Python/Laylark triple-quoted strings, single-line strings, and `# ...` comments
// while preserving newline structure so indentation and line boundaries stay exact.
function stripStringsAndComments(text) {
  let out = '';
  const n = text.length;
  let i = 0;
  while (i < n) {
    const ch = text[i];
    if (ch === '#') {
      while (i < n && text[i] !== '\n') i++;
      continue;
    }
    if (ch === '"' || ch === "'") {
      if (text[i + 1] === ch && text[i + 2] === ch) {
        const q = ch;
        i += 3;
        while (i < n) {
          if (text[i] === '\\') {
            if (i + 1 < n && text[i + 1] === '\n') out += '\n';
            i += 2;
            continue;
          }
          if (text[i] === q && text[i + 1] === q && text[i + 2] === q) {
            i += 3;
            break;
          }
          if (text[i] === '\n') out += '\n';
          i++;
        }
        out += ' ';
        continue;
      }
      const q = ch;
      i++;
      while (i < n && text[i] !== '\n') {
        if (text[i] === '\\') {
          i += 2;
          continue;
        }
        if (text[i] === q) {
          i++;
          break;
        }
        i++;
      }
      out += ' ';
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

export function normalizeLayerName(raw) {
  if (typeof raw !== 'string') return '';
  const name = raw.trim();
  if (!name) return '';
  if (name.startsWith('l_') && name.length > 2) return name.slice(2);
  return name;
}

function shortClassName(boundTech) {
  if (!boundTech) return null;
  const raw =
    typeof boundTech === 'string'
      ? boundTech
      : boundTech.class || boundTech.implementation || boundTech.name || '';
  if (typeof raw !== 'string' || !raw.trim()) return null;
  const parts = raw.trim().split('.');
  return parts[parts.length - 1] || null;
}

function parseBases(rawBases) {
  if (!rawBases) return [];
  return rawBases
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean)
    .map((s) => s.split('.').pop().trim())
    .filter((s) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(s));
}

function indentOf(line) {
  let n = 0;
  for (let i = 0; i < line.length; i++) {
    if (line[i] === ' ') n++;
    else if (line[i] === '\t') n += 4;
    else break;
  }
  return n;
}

function parseModule(text) {
  const classes = new Map();
  const modulePrimary = [];
  const moduleAliases = [];
  const lines = stripStringsAndComments(text).split(/\r?\n/);

  let curClass = null;
  let classBodyIndent = null;

  for (const rawLine of lines) {
    const clean = rawLine.replace(/\s+$/, '');
    if (!clean.trim()) continue;
    const indent = indentOf(clean);
    const trimmed = clean.trim();

    if (indent === 0) {
      curClass = null;
      classBodyIndent = null;
      const cm = CLASS_RE.exec(trimmed);
      if (cm) {
        const clsName = cm[1];
        const bases = parseBases(cm[2]);
        let cls = classes.get(clsName);
        if (!cls) {
          cls = { name: clsName, bases: [], primary: [], aliases: [] };
          classes.set(clsName, cls);
        }
        for (const b of bases) if (!cls.bases.includes(b)) cls.bases.push(b);
        curClass = cls;
        continue;
      }
      const lm = LAYER_DECL_RE.exec(trimmed);
      if (lm) {
        modulePrimary.push({ raw: lm[1], ld: [Number(lm[2]), Number(lm[3])] });
        continue;
      }
      const am = ALIAS_DECL_RE.exec(trimmed);
      if (am) {
        moduleAliases.push({ raw: am[1], target: am[2] });
      }
      continue;
    }

    if (!curClass) continue;
    if (classBodyIndent === null) {
      // First indented statement establishes the class body indent.
      classBodyIndent = indent;
    }
    if (indent !== classBodyIndent) continue;
    // Skip nested blocks (`def`, `@decorator`, nested `class`, etc.)
    if (/^(?:def|class|if|for|while|with|try|except|finally|elif|else|@)\b/.test(trimmed)) continue;

    const lm = LAYER_DECL_RE.exec(trimmed);
    if (lm) {
      curClass.primary.push({ raw: lm[1], ld: [Number(lm[2]), Number(lm[3])] });
      continue;
    }
    const am = ALIAS_DECL_RE.exec(trimmed);
    if (am) {
      curClass.aliases.push({ raw: am[1], target: am[2] });
    }
  }

  return { classes, modulePrimary, moduleAliases };
}

function addResolvedGroup(ldMap, primaryList, aliasList, { onlyMissing = false } = {}) {
  const rawToLd = new Map();
  const seenPrimaryLd = new Set();

  for (const item of primaryList) {
    const key = item.ld[0] + '/' + item.ld[1];
    if (!rawToLd.has(item.raw)) rawToLd.set(item.raw, key);
    if (onlyMissing && ldMap.has(key) && !seenPrimaryLd.has(key)) continue;
    seenPrimaryLd.add(key);
    const norm = normalizeLayerName(item.raw);
    if (!norm) continue;
    let arr = ldMap.get(key);
    if (!arr) {
      arr = [];
      ldMap.set(key, arr);
    }
    if (!arr.includes(norm)) arr.push(norm);
  }

  // Resolve aliases transitively (up to 8 hops, cycle-safe) and append after primary names.
  const aliasTarget = new Map();
  for (const item of aliasList) {
    if (!aliasTarget.has(item.raw)) aliasTarget.set(item.raw, item.target);
  }
  for (const item of aliasList) {
    let cur = item.target;
    let key = null;
    for (let hop = 0; hop < 8 && cur; hop++) {
      if (rawToLd.has(cur)) {
        key = rawToLd.get(cur);
        break;
      }
      cur = aliasTarget.get(cur);
    }
    if (!key) continue;
    if (onlyMissing && ldMap.has(key) && !seenPrimaryLd.has(key)) continue;
    const norm = normalizeLayerName(item.raw);
    if (!norm) continue;
    let arr = ldMap.get(key);
    if (!arr) {
      arr = [];
      ldMap.set(key, arr);
    }
    if (!arr.includes(norm)) arr.push(norm);
  }
}

// Parse loaded modules + optional bound tech class into Map<"L/D", string[]>.
export function extractTechLayerNames(modules, boundTech) {
  const allClasses = new Map();
  const allModPrimary = [];
  const allModAliases = [];

  for (const mod of modules || []) {
    if (!mod || typeof mod.text !== 'string' || !mod.text) continue;
    const parsed = parseModule(mod.text);
    for (const [clsName, cls] of parsed.classes) {
      let existing = allClasses.get(clsName);
      if (!existing) {
        existing = { name: clsName, bases: [], primary: [], aliases: [] };
        allClasses.set(clsName, existing);
      }
      for (const b of cls.bases) if (!existing.bases.includes(b)) existing.bases.push(b);
      existing.primary.push(...cls.primary);
      existing.aliases.push(...cls.aliases);
    }
    allModPrimary.push(...parsed.modulePrimary);
    allModAliases.push(...parsed.moduleAliases);
  }

  const ldMap = new Map();
  const targetClass = shortClassName(boundTech);

  if (targetClass && allClasses.has(targetClass)) {
    const chainPrimary = [];
    const chainAliases = [];
    const visited = new Set();
    const queue = [targetClass];
    while (queue.length) {
      const clsName = queue.shift();
      if (visited.has(clsName)) continue;
      visited.add(clsName);
      const cls = allClasses.get(clsName);
      if (!cls) continue;
      chainPrimary.push(...cls.primary);
      chainAliases.push(...cls.aliases);
      for (const base of cls.bases) {
        if (!visited.has(base)) queue.push(base);
      }
    }
    addResolvedGroup(ldMap, chainPrimary, chainAliases, { onlyMissing: false });
    addResolvedGroup(ldMap, allModPrimary, allModAliases, { onlyMissing: true });
    return ldMap;
  }

  // No bound tech class matched: use module-level declarations first, then any class fallback.
  addResolvedGroup(ldMap, allModPrimary, allModAliases, { onlyMissing: false });
  if (allClasses.size) {
    const fallbackPrimary = [];
    const fallbackAliases = [];
    for (const cls of allClasses.values()) {
      fallbackPrimary.push(...cls.primary);
      fallbackAliases.push(...cls.aliases);
    }
    addResolvedGroup(ldMap, fallbackPrimary, fallbackAliases, { onlyMissing: true });
  }
  return ldMap;
}

// Populate scene.layers[i].names in place from loaded modules and bound tech metadata.
export function applyTechLayerNames(scene, modules, boundTech) {
  if (!scene || !Array.isArray(scene.layers) || !scene.layers.length) return scene;
  const ldMap = extractTechLayerNames(modules, boundTech);
  if (!ldMap.size) return scene;
  for (const layer of scene.layers) {
    if (!layer || !Array.isArray(layer.ld)) continue;
    const key = layer.ld[0] + '/' + layer.ld[1];
    const extracted = ldMap.get(key);
    if (!extracted || !extracted.length) continue;
    const merged = Array.isArray(layer.names) ? [...layer.names] : [];
    for (const name of extracted) {
      if (!merged.includes(name)) merged.push(name);
    }
    layer.names = merged;
  }
  return scene;
}
