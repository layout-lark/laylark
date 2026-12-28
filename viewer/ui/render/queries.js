import {
  IDENT,
  arrayBox,
  composeRef,
  countVisibleInLayerRuns,
  createOrdinalMatcher,
  geomBox,
  hasAbsSubtree,
  inverse,
  latticeRange,
  latticeRangeWorld,
  overlap,
  pathMatrix,
  rangeContains,
  spanBox,
  worldBox,
  xbox
} from './geometry.js';
export { countVisibleInLayerRuns, createOrdinalMatcher, rangeContains };
import { isD4BitmapRef, inventoryRefs } from './scene.js';
import { effectiveObjectFilter, isDefaultRenderFilter, wireObjectFilter } from './display-filter.js';
import { textAttrsFromExact, textStringFromLogical } from './text-layout.js';

// Priority-ordered single-in-flight transport scheduler.
// HTTP keeps at most one session RPC/control call active at once (respecting
// laylark-serve's 2-socket limit and monotonic request IDs), while letting
// interactive user queries (priority 1) preempt background draw steps (priority 2)
// and deferring status polling (priority 3) whenever interactive work is active.
export function createScheduler(concurrentQueries = null) {
  // Only the desktop RGBA transport has an independent render worker.
  // Keep view changes and read tickets ordered on its query lane.
  const queries = concurrentQueries && createScheduler();
  let active = false;
  const lanes = [[], [], [], []];

  function pump() {
    if (active) return;
    let next = null;
    for (const lane of lanes) {
      if (lane.length) {
        next = lane.shift();
        break;
      }
    }
    if (!next) return;
    active = true;
    Promise.resolve()
      .then(next.fn)
      .then(next.resolve, next.reject)
      .finally(() => {
        active = false;
        pump();
      });
  }

  function step(priority, fn) {
    if (priority === 1 && queries && (queries.busy || concurrentQueries())) return queries.step(1, fn);
    const p = Math.max(0, Math.min(3, priority));
    return new Promise((resolve, reject) => {
      lanes[p].push({ fn, resolve, reject });
      pump();
    });
  }

  return {
    step,
    exclusive: (fn) => step(0, fn),
    get hasHighPriority() {
      return !!queries?.busy || lanes[0].length > 0 || lanes[1].length > 0 || lanes[2].length > 0;
    },
    get busy() {
      return active || !!queries?.busy || lanes[0].length > 0 || lanes[1].length > 0 || lanes[2].length > 0;
    }
  };
}

// Low-priority background artifact hydration controller bound to a stable recording
// identity (`recordingId:generation:revision`), surviving scene shell clones across
// pan/zoom/drill while yielding to interactive queries and aborting early on reload.
export function createArtifactsHydrator({
  scheduler,
  hydrate,
  getRecordingKey,
  onStateChange = () => {},
  onHydrated = () => {}
}) {
  let state = 'idle';
  let activeToken = 0;
  let activeKey = null;
  let activeSnap = null;
  let promise = null;

  function setState(next) {
    state = next;
    onStateChange(next);
  }

  function reset() {
    activeToken += 1;
    activeKey = null;
    activeSnap = null;
    promise = null;
    setState('idle');
  }

  function start(snap, key) {
    const token = ++activeToken;
    activeKey = key;
    activeSnap = snap;
    setState('loading');
    const step = (fn) =>
      scheduler.step(3, () => {
        if (token !== activeToken || getRecordingKey() !== key) return undefined;
        return fn();
      });
    const task = Promise.resolve()
      .then(() => hydrate(snap, step))
      .then((full) => {
        if (!full || token !== activeToken || getRecordingKey() !== key) return false;
        snap.manifest = full.manifest;
        snap.report = full.report;
        snap.evidence = full.evidence;
        snap.deferredArtifacts = false;
        if (promise === task) promise = null;
        onHydrated(snap, key);
        setState('ready');
        return true;
      })
      .catch(() => {
        if (token !== activeToken || getRecordingKey() !== key) return false;
        if (promise === task) promise = null;
        setState('error');
        return false;
      });
    promise = task;
    return task;
  }

  function retry() {
    if (state !== 'error' || !activeSnap || !activeKey || getRecordingKey() !== activeKey) {
      return null;
    }
    return start(activeSnap, activeKey);
  }

  return {
    start,
    retry,
    reset,
    get state() {
      return state;
    },
    get key() {
      return activeKey;
    },
    get snap() {
      return activeSnap;
    },
    get promise() {
      return promise;
    }
  };
}

// Keep the replacement inventory alive until a draw finishes on a stable view.
// A newer edit owns the next revision and cancels the loop.
export async function converge(current, view, draw) {
  while (current()) {
    const id = view();
    await draw(id);
    if (id === view()) return;
  }
}

// Disk-backed placements are ordinal ordered. Resolve only the selected
// chain, never materialize an entire parent just to transform an outline.
export async function bitmapPlacement(scene,hit,occ,element,read) {
  let m=IDENT;
  for (const step of hit.path) {
    const owner=scene.structs[step.owner];
    let ref=owner.refs.find(r=>r.ordinal===step.element && r.s===step.child);
    let lo=0, hi=owner.refCount;
    while (!ref && owner.refsOnDisk && lo<hi) {
      const mid=lo+Math.floor((hi-lo)/2);
      const page=await read(step.owner,mid);
      if (!page) return;
      const row=inventoryRefs(step.owner,page.refs,page.srefs)[0];
      if (!row) return;
      const delta=BigInt(row.ordinal)-BigInt(step.element);
      if (!delta && row.s===step.child) ref=row;
      else if (delta<0n) lo=mid+1;
      else hi=mid;
    }
    if (!ref) return;
    m=composeRef(m,ref,step.col,step.row);
  }
  const d=element?.dimensions;
  occ.m=m;
  if (d) occ.wb=xbox(m,[...d.min,...d.max].map(Number));
  else if (occ.kind==='text' && Number.isFinite(occ.x) && Number.isFinite(occ.y)) occ.wb=xbox(m,[occ.x,occ.y,occ.x,occ.y]);
  else occ.wb=worldBox(scene.structs,occ.si,m);
}

export function occurrence(scene, hit, depth, element, baseMatrix = null) {
  let diskPlacement = false;
  const path = [];
  const hasExplicitMatrix = Array.isArray(hit.m) && hit.m.length === 6 && !baseMatrix;
  for (const step of hit.path.slice(depth)) {
    const owner = scene.structs[step.owner];
    const ri = owner?.refs?.findIndex((r) => r.ordinal === step.element && r.s === step.child) ?? -1;
    if (ri < 0) {
      if (owner?.refsOnDisk || hasExplicitMatrix) {
        diskPlacement = true;
        break;
      }
      throw Error('Unknown placement');
    }
    path.push({ si: step.owner, ri, i: step.col, j: step.row });
  }
  const m = hasExplicitMatrix ? hit.m : (diskPlacement ? null : pathMatrix(scene.structs, path, baseMatrix ?? IDENT)),
    si = hit.node;
  const d = element?.dimensions;
  const rawPt = element?.points?.[0] ?? hit.local ?? [hit.x ?? 0, hit.y ?? 0];
  const rawX = Number(rawPt?.[0]);
  const rawY = Number(rawPt?.[1]);
  const hasPoint = Number.isFinite(rawX) && Number.isFinite(rawY);
  const x = hasPoint ? rawX : 0;
  const y = hasPoint ? rawY : 0;
  const kind = hit.ordinal == null ? 'inst' : (element?.rawKind ?? element?.kind ?? hit.kind) === 'text' ? 'text' : 'el';
  const text = kind === 'text' ? (hit.text ?? (element?.text != null ? textStringFromLogical(element.text) : undefined)) : undefined;
  const textAttrs = kind === 'text' ? (hit.textAttrs ?? hit.attrs ?? textAttrsFromExact(element)) : undefined;
  const bounds = d ? [...d.min, ...d.max].map(Number) : (kind === 'text' && hasPoint ? [x, y, x, y] : scene.structs[si].bbox);
  return {
    si,
    m,
    root: hit.root,
    path: hit.path,
    relDepth: Math.max(0, hit.path.length - depth),
    el: hit.ordinal,
    layers: hit.layers,
    kind,
    x,
    y,
    ...(text !== undefined ? { text } : {}),
    ...(textAttrs !== undefined ? { textAttrs } : {}),
    wb: m ? (d || (kind === 'text' && hasPoint) ? xbox(m, bounds) : worldBox(scene.structs, si, m)) : null,
    ...(diskPlacement && !m ? { diskPlacement: true } : {})
  };
}

// Compose the next in-place descend context from the current context (or null) and a placement step.
export function stepContext(structs, prevContext, step) {
  const owner = structs[step.owner];
  if (!owner) return null;
  const ri = owner.refs.findIndex((r) => r.ordinal === step.element && r.s === step.child);
  if (ri < 0) return null;
  const seg = { si: step.owner, ri, i: step.col || 0, j: step.row || 0 };
  const path = prevContext ? [...prevContext.path, seg] : [{ si: step.owner }, seg];
  const m = composeRef(prevContext ? prevContext.m : IDENT, owner.refs[ri], seg.i, seg.j);
  return { path, si: step.child, m };
}

// Transform a world dbu pick box into a descended in-place cell's integer local coordinates.
export function localPickBox(contextMatrix, box) {
  if (!contextMatrix) return box;
  const lb = xbox(inverse(contextMatrix), box);
  return [Math.floor(lb[0]), Math.floor(lb[1]), Math.ceil(lb[2]), Math.ceil(lb[3])];
}

// Composable multi-level descend/ascend navigation stack supporting X (in-place),
// Shift+X (direct), Shift+B (ascend), and breadcrumb jumps.
export function cloneContext(ctx) {
  return ctx ? { path: ctx.path.map((s) => ({ ...s })), si: ctx.si, m: ctx.m.slice() } : null;
}

export function descendStep(state, structs, step, submission, mode) {
  const prev = {
    root: state.root,
    submission: state.submission,
    context: cloneContext(state.context),
    view: state.view ? { ...state.view } : null
  };
  const nextSubmission = submission ?? state.submission;
  const nextTrail = [...state.trail, step];
  if (mode === 'inplace') {
    const nextCtx = stepContext(structs, state.context, step);
    if (!nextCtx) return null;
    return {
      trail: nextTrail,
      stack: [...state.stack, { mode: 'inplace', step, prev }],
      root: state.root,
      submission: nextSubmission,
      context: nextCtx,
      fit: false,
      restoreView: null
    };
  }
  return {
    trail: nextTrail,
    stack: [...state.stack, { mode: 'direct', step, prev }],
    root: step.child,
    submission: nextSubmission,
    context: null,
    fit: true,
    restoreView: null
  };
}

export function ascendTo(state, targetDepth, sceneRoots = []) {
  if (targetDepth >= 0 && targetDepth === state.trail.length) return null;
  const depth = Math.max(0, targetDepth);
  if (state.stack.length && depth < state.trail.length) {
    let stack = state.stack.slice();
    let trail = state.trail.slice();
    let popped = null;
    let restoreView = null;
    while (trail.length > depth && stack.length) {
      popped = stack.pop();
      trail.pop();
      if (popped.mode === 'direct' && popped.prev.view) restoreView = { ...popped.prev.view };
    }
    if (popped && trail.length === depth) {
      return {
        trail,
        stack,
        root: popped.prev.root,
        submission: popped.prev.submission,
        context: cloneContext(popped.prev.context),
        fit: false,
        restoreView
      };
    }
  }
  const trail = state.trail.slice(0, depth);
  const sub = targetDepth < 0 ? null : state.submission;
  return {
    trail,
    stack: [],
    root: trail.at(-1)?.child ?? (sub != null ? sceneRoots[sub] ?? null : null),
    submission: sub,
    context: null,
    fit: true,
    restoreView: null
  };
}

export function submissions(scene, root, index) {
  return index == null ? scene.roots.map((node, i) => [node, i]) : [[root, index]];
}

export function intervals(hits) {
  const nodes = new Map();
  for (const { node, first, end } of hits)
    if (first != null) {
      if (!nodes.has(node)) nodes.set(node, []);
      nodes.get(node).push([BigInt(first), BigInt(end)]);
    }
  for (const [node, ranges] of nodes) {
    const merged = [];
    for (const [a, b] of ranges.sort(([x], [y]) => (x < y ? -1 : x > y ? 1 : 0))) {
      const last = merged.at(-1);
      if (!last || a > last[1]) merged.push([a, b]);
      else if (b > last[1]) last[1] = b;
    }
    nodes.set(node, merged);
  }
  return nodes;
}

export function guard(read) {
  const before = read();
  return () => {
    const now = read();
    return before.every((v, i) => now[i] === v);
  };
}

// Published buttons belong to a pick, not to the viewport in which it
// happened. Each click starts a new operation bound to the current view.
export function queryGuards(context, view) {
  const capture = () => guard(() => [...context(), view()]);
  function action(invoke) {
    const retained = guard(context);
    return () => {
      if (retained()) return invoke(capture());
    };
  }
  return { capture, action };
}

export async function searchPages(session, file, lines, confirmed, current = () => true, runStep = (fn) => fn()) {
  const hits = [];
  let offset = '0';
  for (;;) {
    const page = await runStep(() =>
      current() ? session.query('search', { file, lines, offset, limit: 128, tier: 'default' }, current) : undefined
    );
    if (!current() || !page) return;
    if (
      page.pending ||
      page.reason ||
      page.stage === 'coarse' ||
      !['hit', 'unexecuted', 'empty_emitted'].includes(page.status) ||
      !Array.isArray(page.hits)
    )
      return page;
    hits.push(...page.hits);
    if (page.next === null) {
      await confirmed({ ...page, hits });
      return null;
    }
    if (!page.next || hits.length >= 4096) return page;
    offset = page.next;
  }
}

export function reports({ manifest, evidence, report }, revision) {
  const { schema, schema_version, logical_roots, master_count, masters } = manifest;
  const { diagnostics, warnings, status, completed, implementation_defined, units } = report;
  const counts = Object.fromEntries(Object.entries(warnings ?? {}).map(([k, g]) => [k, g?.items?.length ?? 0]));
  return {
    manifest: {
      schema,
      schema_version,
      revision,
      logical_roots,
      mounts: evidence?.source_inputs?.roots ?? [],
      master_count,
      masters
    },
    evidence: {
      schema: evidence.schema,
      schema_version: evidence.schema_version,
      revision,
      status,
      completed,
      diagnostics,
      warnings: counts,
      units,
      implementation_defined,
      record: evidence
    }
  };
}

// Host generation and displayed revision are separate. A failed display
// still consumes its input snapshot, but never replaces the visible scene.
export class Recordings {
  changed(status) {
    return this.handled !== status.generation;
  }
  async display(snapshot, draw) {
    this.handled = snapshot.generation;
    await draw();
  }
}

export function hasTransformedRefs(scene) {
  return !!scene?.structs?.some((s) => s?.refs?.some((r) => r.transformed));
}

export function hasUnsupportedBitmapTransforms(scene) {
  if (!scene?.structs) return false;
  const bad = (r) => (r.unsupportedBitmap !== undefined ? r.unsupportedBitmap : !isD4BitmapRef(r));
  const seeds = scene.displayRoot != null ? [scene.displayRoot] : Array.isArray(scene.roots) ? scene.roots : null;
  if (!seeds) return scene.structs.some((s) => s?.refs?.some(bad));
  const visited = new Set();
  const stack = [...seeds];
  while (stack.length) {
    const id = stack.pop();
    if (visited.has(id)) continue;
    visited.add(id);
    const s = scene.structs[id];
    if (!s) continue;
    if (s.refsOnDisk && scene.inventoryMeta) {
      if ((scene.inventoryMeta.nonD4 ?? 0) > 0 || (scene.inventoryMeta.fractionalArrays ?? 0) > 0) return true;
    }
    if (!s.refs) continue;
    if (s.refs.childAt) {
      if (s.refs.exceptions.some(bad)) return true;
      const child=s.refs.childAt, n=s.refs.length;
      const children=new Set();
      for (let i=0;i<n;i++) children.add(child(i));
      for (const id of children) if (!visited.has(id)) stack.push(id);
      continue;
    }
    for (const r of s.refs) {
      if (bad(r)) return true;
      if (r.s != null) stack.push(r.s);
    }
  }
  return false;
}

export function isCoverageUnavailable(error) {
  return /reduce|64 KiB|coverage unavailable|control .*503/i.test(error?.message ?? '');
}

export function recovery(error) {
  return isCoverageUnavailable(error)
    ? error.message +
        ' · Try a smaller design or simplify instance transforms. Remove rotations or scaling and retry.'
    : error.message;
}

// Pointer gestures have already been rounded to dbu. Host boxes are exact.
export function pickRequest(renderer, box, channel) {
  const tv = renderer.textPickVis;
  const layers = renderer.scene.layers
    .filter((_, i) => renderer.vis[i] || !!tv?.[i])
    .map((l) => l.ld);
  if (!layers.length) {
    channel?.emit('selection', null);
    return null;
  }
  return { window: box.map(String), layers };
}

export function pickQuery(root, request, mode, maxDepth = null, objectFilter = null, scene = null) {
  const query = { root, ...request, mode, limit: 64, max_depth: 64, path_scratch: '1048576' };
  if (maxDepth != null) query.stop_depth = maxDepth;
  const eff = objectFilter ? effectiveObjectFilter(scene, objectFilter) : null;
  if (eff && !isDefaultRenderFilter(eff)) {
    query.object_filter = wireObjectFilter(eff);
  }
  return query;
}

export function hitSignature(h) {
  const path = (h?.path ?? [])
    .map((p) => `${p.owner ?? ''}:${p.element ?? ''}:${p.child ?? ''}:${p.col ?? ''}:${p.row ?? ''}`)
    .join('/');
  return `${h?.root ?? ''}|${h?.node ?? ''}|${h?.kind ?? ''}|${h?.ordinal ?? ''}|${path}`;
}

export function hitListSignature(hits) {
  return (hits ?? []).map(hitSignature).join('\n');
}

export function nextCycleIndex(prevSig, prevIndex, nextSig, count, hasSelection = true) {
  if (!count) return -1;
  if (hasSelection && prevSig != null && prevSig === nextSig && prevIndex >= 0 && prevIndex < count) {
    return (prevIndex + 1) % count;
  }
  return 0;
}

// Viewport-aware local page collection for direct cell descent (Target::Page).
// Retains up to `maxPages` deliverable pages even when `incomplete` (visible same-layer
// refsOnDisk descendant) or `overflow` (>maxPages / step cap) is raised, and prunes
// offscreen or unrelated-layer refsOnDisk descendants cleanly.
export function collectLocalPages(
  scene,
  rootNode,
  ldKey,
  viewArea = null,
  { maxPages = 256, maxVisits = 20000, maxDepth = null } = {}
) {
  const S = scene?.structs;
  const roots = Array.isArray(rootNode) ? rootNode : [rootNode];
  if (!S || !roots.length) return { pages: [], incomplete: false, overflow: false };
  const pageSet = new Map();
  let incomplete = false;
  let overflow = false;
  let visits = 0;
  const boxMemo = new Map();
  const dynamicMemo = new Map();
  const visitingDyn = new Set();
  const isDynamic = (nid) => {
    if (dynamicMemo.has(nid)) return dynamicMemo.get(nid);
    if (visitingDyn.has(nid)) return false;
    visitingDyn.add(nid);
    const s = S[nid];
    let dyn = !!(s?.refsOnDisk || s?.pageBounds);
    if (!dyn && Array.isArray(s?.refs)) {
      for (const r of s.refs) {
        if (r?.s != null && isDynamic(r.s)) {
          dyn = true;
          break;
        }
      }
    }
    visitingDyn.delete(nid);
    dynamicMemo.set(nid, dyn);
    return dyn;
  };
  const doneStatic = new Set();

  const collectOwnPages = (s, m) => {
    if (!s.physical) return;
    let localArea = null;
    if (viewArea && s.pageBounds) {
      const det = m[0] * m[3] - m[1] * m[2];
      if (Math.abs(det) > 1e-18) localArea = xbox(inverse(m), viewArea);
    }
    for (const [pageIdx, pairs] of s.physical.entries()) {
      if (!pairs.has(ldKey)) continue;
      const key = s.node + ':' + pageIdx;
      if (pageSet.has(key)) continue;
      if (localArea && s.pageBounds) {
        const pb = s.pageBounds[pageIdx];
        if (pb && !overlap(pb, localArea)) continue;
      }
      if (pageSet.size >= maxPages) {
        overflow = true;
        return;
      }
      pageSet.set(key, [s.node, pageIdx]);
    }
  };

  // A whole-scope fetch needs each local page once, independent of
  // placement transforms and array sizes. Revisit only at a shallower depth.
  if (!viewArea) {
    const seen = new Map();
    const visit = (id, depth) => {
      const s = S[id];
      if (!s || overflow || seen.get(id) <= depth) return;
      if (maxDepth != null && depth >= maxDepth) return;
      if (++visits > maxVisits) { overflow = true; return; }
      seen.set(id, depth);
      collectOwnPages(s, IDENT);
      if (s.refsOnDisk && (!s.diskLayers || s.diskLayers.has(ldKey))) incomplete = true;
      if (maxDepth != null && depth + 1 >= maxDepth) return;
      for (let i = 0; i < (s.refs?.length ?? 0); i++)
        visit(s.refs.childAt ? s.refs.childAt(i) : s.refs[i].s, depth + 1);
    };
    for (const id of roots) visit(id, 0);
    return { pages: [...pageSet.values()], incomplete, overflow };
  }

  const walkNode = (nid, m, depth) => {
    if (depth > 256) return;
    if (maxDepth != null && depth >= maxDepth) return;
    if (visits >= maxVisits) {
      overflow = true;
      return;
    }
    const s = S[nid];
    if (!s) return;
    if (viewArea) {
      const wb = worldBox(S, nid, m, boxMemo);
      if (wb && !overlap(wb, viewArea)) return;
    }
    const dyn = isDynamic(nid);
    if (!dyn) {
      if (doneStatic.has(nid)) return;
      doneStatic.add(nid);
    }
    visits++;
    collectOwnPages(s, m);
    if (s.refsOnDisk && (!s.diskLayers || s.diskLayers.has(ldKey))) {
      incomplete = true;
    }
    if (maxDepth != null && depth + 1 >= maxDepth) return;
    if (!Array.isArray(s.refs) || !s.refs.length) return;
    for (const r of s.refs) {
      if (visits >= maxVisits) {
        overflow = true;
        return;
      }
      const child = r?.s != null ? S[r.s] : null;
      if (!child) continue;
      const abs = ((r.strans || 0) & 6) !== 0 || hasAbsSubtree(S, r.s);
      const cb0 = !abs ? geomBox(child) : null;
      if (!r.cols) {
        walkNode(r.s, composeRef(m, r, 0, 0), depth + 1);
        continue;
      }
      if (!viewArea || (!abs && !cb0)) {
        const total = r.cols * r.rows;
        if (!isDynamic(r.s) && doneStatic.has(r.s)) continue;
        if (total > maxVisits - visits) {
          walkNode(r.s, composeRef(m, r, 0, 0), depth + 1);
          if (total > 1 && isDynamic(r.s)) overflow = true;
          continue;
        }
        for (let j = 0; j < r.rows; j++) {
          for (let i = 0; i < r.cols; i++) {
            if (!isDynamic(r.s) && doneStatic.has(r.s)) break;
            if (visits >= maxVisits) {
              overflow = true;
              return;
            }
            walkNode(r.s, composeRef(m, r, i, j), depth + 1);
          }
          if (!isDynamic(r.s) && doneStatic.has(r.s)) break;
        }
        continue;
      }
      let ab, ew;
      if (!abs) {
        const aBox = r.abox ?? arrayBox(r, cb0);
        ab = xbox(m, aBox);
        if (!overlap(ab, viewArea)) continue;
      } else {
        const m0 = composeRef(m, r, 0, 0);
        ew = worldBox(S, r.s, m0, boxMemo);
        if (!ew) continue;
        const wdc = [m[0] * r.dc[0] + m[2] * r.dc[1], m[1] * r.dc[0] + m[3] * r.dc[1]];
        const wdr = [m[0] * r.dr[0] + m[2] * r.dr[1], m[1] * r.dr[0] + m[3] * r.dr[1]];
        ab = spanBox(ew, r.cols, r.rows, wdc, wdr);
        if (!overlap(ab, viewArea)) continue;
      }
      if (!isDynamic(r.s) && doneStatic.has(r.s)) continue;
      const det = m[0] * m[3] - m[1] * m[2];
      const [i0, i1, j0, j1] = abs
        ? latticeRangeWorld(r, m, viewArea, ew)
        : Math.abs(det) > 1e-18
          ? latticeRange(r, inverse(m), viewArea, cb0)
          : [0, r.cols - 1, 0, r.rows - 1];
      for (let j = j0; j <= j1; j++) {
        for (let i = i0; i <= i1; i++) {
          if (!isDynamic(r.s) && doneStatic.has(r.s)) break;
          if (visits >= maxVisits) {
            overflow = true;
            return;
          }
          walkNode(r.s, composeRef(m, r, i, j), depth + 1);
        }
        if (!isDynamic(r.s) && doneStatic.has(r.s)) break;
      }
    }
  };

  walkNode(rootNode, IDENT, 0);
  const pages = Array.from(pageSet.values()).sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  return { pages, incomplete, overflow };
}

// Pack pick layers by serialized JSON byte budget (<= 14 KB, well below HTTP 16 KB BODY limit)
// so typical multi-hundred-layer designs execute in a single native W16 query without re-ranking drift.
export function pickLayerBatches(request, maxBytes = 14000, maxLayers = Infinity) {
  if (!request || !Array.isArray(request.layers) || request.layers.length <= 1) return [request];
  // Reserve headroom for ticket + query envelope fields (op/revision/view/request/group/root/window/mode/limit/depths).
  const overhead = JSON.stringify({ ...request, layers: [] }).length + 420;
  const limit = Math.max(overhead + 32, maxBytes);
  const countLimit = Number.isFinite(maxLayers) && maxLayers >= 1 ? Math.floor(maxLayers) : Infinity;
  const batches = [];
  let cur = [];
  let size = overhead;
  for (const pair of request.layers) {
    const itemBytes = JSON.stringify(pair).length + (cur.length ? 1 : 0);
    if (cur.length && (size + itemBytes > limit || cur.length >= countLimit)) {
      batches.push({ ...request, layers: cur });
      cur = [pair];
      size = overhead + JSON.stringify(pair).length;
    } else {
      cur.push(pair);
      size += itemBytes;
    }
  }
  if (cur.length) batches.push({ ...request, layers: cur });
  return batches;
}

const PICK_KIND_RANK = { text: 0, el: 1, box: 2, inst: 3 };

function cmpBigOpt(a, b) {
  if (a == null && b == null) return 0;
  if (a == null) return -1;
  if (b == null) return 1;
  const ba = BigInt(a),
    bb = BigInt(b);
  return ba < bb ? -1 : ba > bb ? 1 : 0;
}

function cmpStep(a, b) {
  if (a.owner !== b.owner) return a.owner - b.owner;
  const elCmp = cmpBigOpt(a.element, b.element);
  if (elCmp) return elCmp;
  if (a.child !== b.child) return a.child - b.child;
  const seqCmp = cmpBigOpt(a.place_seq, b.place_seq);
  if (seqCmp) return seqCmp;
  const fcCmp = cmpBigOpt(a.flatten_copy, b.flatten_copy);
  if (fcCmp) return fcCmp;
  const aArr = a.kind === 'AREF' || a.col != null;
  const bArr = b.kind === 'AREF' || b.col != null;
  if (aArr !== bArr) return aArr ? 1 : -1;
  if (aArr) {
    if ((a.col ?? 0) !== (b.col ?? 0)) return (a.col ?? 0) - (b.col ?? 0);
    if ((a.row ?? 0) !== (b.row ?? 0)) return (a.row ?? 0) - (b.row ?? 0);
  }
  return 0;
}

// Match W16 `rank(hit)`: (kind != Text, area, path, node, ordinal, layer, kind).
export function comparePickHits(a, b, areaOf = (h) => h?._area ?? Infinity) {
  const aNonText = a.kind !== 'text' ? 1 : 0;
  const bNonText = b.kind !== 'text' ? 1 : 0;
  if (aNonText !== bNonText) return aNonText - bNonText;
  const aa = areaOf(a);
  const ba = areaOf(b);
  if (aa !== ba) {
    if (!Number.isFinite(aa)) return 1;
    if (!Number.isFinite(ba)) return -1;
    return aa < ba ? -1 : 1;
  }
  const ap = a.path ?? [],
    bp = b.path ?? [];
  const n = Math.min(ap.length, bp.length);
  for (let i = 0; i < n; i++) {
    const c = cmpStep(ap[i], bp[i]);
    if (c) return c;
  }
  if (ap.length !== bp.length) return ap.length - bp.length;
  if (a.node !== b.node) return a.node - b.node;
  const ordCmp = cmpBigOpt(a.ordinal, b.ordinal);
  if (ordCmp) return ordCmp;
  const al = a.layers?.[0] ?? [0, 0];
  const bl = b.layers?.[0] ?? [0, 0];
  if (al[0] !== bl[0]) return al[0] - bl[0];
  if (al[1] !== bl[1]) return al[1] - bl[1];
  return (PICK_KIND_RANK[a.kind] ?? 9) - (PICK_KIND_RANK[b.kind] ?? 9);
}

export function assembledElementBox(s, id) {
  if (!s) return null;
  let box = null;
  const extend = (x0, y0, x1, y1) => {
    const lx = Math.min(x0, x1),
      ly = Math.min(y0, y1),
      hx = Math.max(x0, x1),
      hy = Math.max(y0, y1);
    if (!box) box = [lx, ly, hx, hy];
    else {
      if (lx < box[0]) box[0] = lx;
      if (ly < box[1]) box[1] = ly;
      if (hx > box[2]) box[2] = hx;
      if (hy > box[3]) box[3] = hy;
    }
  };
  for (const layer of s.layers ?? []) {
    if (layer.rectElArr && layer.rectsArr) {
      const els = layer.rectElArr,
        a = layer.rectsArr;
      for (let i = 0; i < els.length; i++) {
        if (els[i] !== id) continue;
        const k = i * 4;
        extend(a[k], a[k + 1], a[k + 2], a[k + 3]);
      }
    }
    if (layer.triElArr && layer.trisArr) {
      const els = layer.triElArr,
        a = layer.trisArr;
      for (let i = 0; i < els.length; i++) {
        if (els[i] !== id) continue;
        const k = i * 6;
        extend(
          Math.min(a[k], a[k + 2], a[k + 4]),
          Math.min(a[k + 1], a[k + 3], a[k + 5]),
          Math.max(a[k], a[k + 2], a[k + 4]),
          Math.max(a[k + 1], a[k + 3], a[k + 5])
        );
      }
    }
    if (layer.edgeElArr && layer.edgesArr) {
      const els = layer.edgeElArr,
        a = layer.edgesArr;
      for (let i = 0; i < els.length; i++) {
        if (els[i] !== id) continue;
        const k = i * 4;
        extend(a[k], a[k + 1], a[k + 2], a[k + 3]);
      }
    }
  }
  for (const txt of s.texts ?? []) {
    if (txt[4] === id) extend(txt[1], txt[2], txt[1], txt[2]);
  }
  return box;
}

export function estimatePickHitArea(scene, hit, depth = 0, baseMatrix = null, exactAreaByKey = null) {
  if (!hit) return Infinity;
  if (hit.kind === 'text') return 0;
  let m = baseMatrix ?? IDENT;
  let disk = false;
  for (const step of (hit.path ?? []).slice(depth)) {
    const owner = scene?.structs?.[step.owner];
    const ri = owner?.refs?.findIndex((r) => r.ordinal === step.element && r.s === step.child) ?? -1;
    if (ri < 0) {
      disk = true;
      break;
    }
    m = composeRef(m, owner.refs[ri], step.col || 0, step.row || 0);
  }
  const scale2 = disk ? 1 : Math.abs(m[0] * m[3] - m[1] * m[2]);
  const s = scene?.structs?.[hit.node];
  if (hit.ordinal == null || hit.kind === 'inst' || hit.kind === 'box') {
    const wb = !disk ? worldBox(scene.structs, hit.node, m) : null;
    if (wb) return Math.max(0, wb[2] - wb[0]) * Math.max(0, wb[3] - wb[1]);
    const lb = geomBox(s);
    if (lb) return Math.max(0, lb[2] - lb[0]) * Math.max(0, lb[3] - lb[1]) * scale2;
    return 0;
  }
  const key = hit.node + ':' + hit.ordinal;
  if (exactAreaByKey?.has(key)) {
    const localArea = exactAreaByKey.get(key);
    if (Number.isFinite(localArea)) return localArea * scale2;
  }
  const elBox = s?.elements?.[hit.ordinal]?.bbox ?? assembledElementBox(s, hit.ordinal);
  if (elBox) return Math.max(0, elBox[2] - elBox[0]) * Math.max(0, elBox[3] - elBox[1]) * scale2;
  return Infinity;
}
