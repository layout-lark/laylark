// The level shown, and drilling down and back, without the DOM.
//
// A level is {entered, path}:
// - `entered`: the structures opened alone ("进入", or the tree's 单独打开), outermost
//   first; empty shows the output roots.
// - `path`: drilled into in place ("原位下钻"): a pick path [{si}, {si, ri, i?, j?}, ...]
//   from the structure shown to the placement drilled into, or null. The view stays; the
//   rest of the layout is dimmed.
// Going back undoes the last step, in-place segments first. Nothing is evaluated again.

export const TOP = Object.freeze({entered: [], path: null});

// the structure placed by the last segment of a path
export const target = (S, g) => g.ri == null ? g.si : S[g.si].refs[g.ri].s;

// the structure the current level is (null: the output roots)
export function levelStruct(S, L) {
  if (L.path) return target(S, L.path[L.path.length - 1]);
  return L.entered.length ? L.entered[L.entered.length - 1] : null;
}

// Drill in place into the placement at the end of `path` (an 'inst' hit's path). The path
// starts at the structure shown, so it already contains the in-place segments so far.
export function drillIn(L, path) {
  if (!path || path.length < 2 || path[path.length - 1].ri == null) return L;
  return {entered: L.entered, path: path.map(g => Object.assign({}, g))};
}

// Show the structure placed at the end of `path` alone.
export function enter(S, L, path) {
  if (!path || !path.length) return L;
  return {entered: L.entered.concat([target(S, path[path.length - 1])]), path: null};
}

export function back(L) {
  if (L.path) return {entered: L.entered, path: L.path.length > 2 ? L.path.slice(0, -1) : null};
  if (L.entered.length) return {entered: L.entered.slice(0, -1), path: null};
  return L;
}

export const atTop = L => !L.path && !L.entered.length;

// The crumbs: [{label, level}] from the output roots to the current level. An in-place
// segment is labelled with the structure it places and, in an array, the element.
export function crumbs(S, L) {
  const out = [{label: '输出根', level: TOP, kind: 'top'}];
  L.entered.forEach((si, k) => out.push({label: S[si].name, kind: 'enter',
    level: {entered: L.entered.slice(0, k + 1), path: null}}));
  if (L.path) for (let k = 1; k < L.path.length; k++) {
    const g = L.path[k];
    out.push({label: S[target(S, g)].name + (g.i != null ? '[' + g.i + ',' + g.j + ']' : ''), kind: 'inplace',
      level: {entered: L.entered, path: L.path.slice(0, k + 1)}});
  }
  return out;
}

// ---- finding the level again in another scene ---------------------------------------------
// The level by structure names; each in-place segment also keeps the placed structure's
// name, so a reference whose index moved is found by what it places.
export function levelKey(S, L) {
  return {
    entered: L.entered.map(si => S[si].name),
    path: L.path ? L.path.map(g => Object.assign({}, g, {name: S[g.si].name, child: S[target(S, g)].name})) : null,
  };
}

// The level of `key` in the structures `S` with output roots `roots`, as deep as it still
// resolves.
export function restoreLevel(S, roots, key) {
  if (!key) return TOP;
  const by = new Map(S.map((s, i) => [s.name, i]));
  const entered = [];
  for (const n of key.entered) { if (!by.has(n)) return {entered, path: null}; entered.push(by.get(n)); }
  if (!key.path) return {entered, path: null};
  const path = [];
  for (const g of key.path) {
    const si = by.get(g.name);
    if (si == null) break;
    if (path.length && target(S, path[path.length - 1]) !== si) break;
    if (g.ri == null) { path.push({si}); continue; }
    const refs = S[si].refs, want = by.get(g.child);
    let ri = refs[g.ri] && refs[g.ri].s === want ? g.ri : refs.findIndex(r => r.s === want);
    if (ri < 0) break;
    const r = refs[ri], seg = {si, ri};
    if (g.i != null && r.cols) { seg.i = Math.min(g.i, r.cols - 1); seg.j = Math.min(g.j, r.rows - 1); }
    path.push(seg);
  }
  // the path must start at the structure shown
  const shown = entered.length ? entered[entered.length - 1] : null;
  if (path.length < 2 || (shown != null ? path[0].si !== shown : !roots.includes(path[0].si))) return {entered, path: null};
  return {entered, path};
}
