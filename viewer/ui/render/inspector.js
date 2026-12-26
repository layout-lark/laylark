import { el, button, logical } from '../explorer.js';
import { localized, node, t } from './chrome.js';
import { digest } from './digest.js';
import { IDENT, overlap, pick as pickDeep, pickLevel, pickVectorTexts, vectorPickOptions } from './geometry.js';
import { allowsOwnElement, childDisplayMode, effectiveObjectFilter } from './display-filter.js';
import { hitLabel, inspectCards, placementStep } from './panels.js';
import {
  searchPages,
  intervals,
  occurrence,
  bitmapPlacement,
  submissions,
  pickRequest,
  pickQuery,
  pickLayerBatches,
  comparePickHits,
  estimatePickHitArea,
  assembledElementBox,
  createOrdinalMatcher,
  localPickBox,
  hitSignature,
  hitListSignature,
  nextCycleIndex
} from './queries.js';

export const SLOW_QUERY_MS = 500;

// Adapt local geometry hits to the same occurrence identities used by the
// inspector and drill stack. Picking stays local even when provenance comes from the host.
export function localPick(renderer, root, box, mode) {
  const {structs, layers} = renderer.scene;
  const {s} = renderer.view, base = renderer.context?.m ?? IDENT;
  const x = (box[0] + box[2]) / 2, y = (box[1] + box[3]) / 2;
  const tolerance = Math.max(box[2] - box[0], box[3] - box[1]) * s / 2;
  const filter = renderer.objectFilter ? effectiveObjectFilter(renderer.scene, renderer.objectFilter) : null;
  const textOpts = typeof renderer.hitTestVectorText === 'function'
    ? {
        allowText: !filter || filter.text !== false,
        textVis: renderer.textPickVis?.length === layers.length ? renderer.textPickVis : renderer.vis,
        textArea: typeof renderer.viewArea === 'function' && renderer.cv
          ? renderer.viewArea(renderer.cv.clientWidth || 800, renderer.cv.clientHeight || 600)
          : undefined,
        textHitTest: (s, t, m, wx, wy, scale, tolPx, lx, ly) => renderer.hitTestVectorText(s, t, m, wx, wy, scale, tolPx, lx, ly)
      }
    : {
        textVis: renderer.textPickVis?.length === layers.length ? renderer.textPickVis : renderer.vis
      };
  const filterOpts = filter
    ? {
        ...(textOpts ?? {}),
        childMode: (childSi) => childDisplayMode(renderer.scene, filter, childSi),
        allowEl: (s, ord, isText) => allowsOwnElement(filter, s, ord, isText)
      }
    : textOpts;
  const hits = mode === 'level' && renderer.maxDepth !== 0
    ? pickLevel(structs, root, base, [{si:root}], s, renderer.vis, x, y, tolerance, filterOpts)
    : pickDeep(structs, [root], s, renderer.vis, x, y, tolerance, base, null, { ...vectorPickOptions(renderer), ...filterOpts });
  const results = [];
  for (const h of hits) {
    const path = h.path.slice(1).map(({si, ri, i, j}) => {
      const step = placementStep(si, structs[si].refs[ri]);
      if (i != null) Object.assign(step, {col:i, row:j});
      return step;
    });
    const node = h.kind === 'inst' ? path.at(-1).child : h.si;
    if (!renderer.visibleHit({...h, si:node, relDepth:path.length})) continue;
    results.push({
      node,
      path,
      ordinal: h.el ?? null,
      kind: h.kind,
      layers: h.li == null ? [] : [layers[h.li].ld],
      ...(h.kind === 'text' ? { x: h.x, y: h.y, text: h.text, textAttrs: h.textAttrs ?? null } : {})
    });
    if (results.length >= 64) break;
  }
  return {stage:'exact', hits:results};
}

// Supplement host pick results with frontend text OBB hit-testing when vector text
// geometry is already loaded locally (e.g. Web Wasm or partial vector sessions where
// `vectorScopeComplete` is false and backend pick only checks the 0x0 text origin).
export function localVectorTextPick(renderer, root, box, mode) {
  const scene = renderer?.scene;
  if (!scene?.structs?.length || typeof renderer.hitTestVectorText !== 'function') return [];
  const { structs, layers } = scene;
  const s = renderer.view?.s > 0 ? renderer.view.s : 1;
  const base = renderer.context?.m ?? IDENT;
  const x = (box[0] + box[2]) / 2;
  const y = (box[1] + box[3]) / 2;
  const tolerance = Math.max(box[2] - box[0], box[3] - box[1]) * s / 2;
  const filter = renderer.objectFilter ? effectiveObjectFilter(scene, renderer.objectFilter) : null;
  if (filter && filter.text === false) return [];
  const tol = tolerance / Math.max(s, 1e-9);
  const pad = Math.max(tol, 512 / Math.max(s, 1e-9));
  const va = typeof renderer.viewArea === 'function' && renderer.cv
    ? renderer.viewArea(renderer.cv.clientWidth || 800, renderer.cv.clientHeight || 600)
    : null;
  const textArea = va
    ? [va[0] - pad, va[1] - pad, va[2] + pad, va[3] + pad]
    : [x - pad, y - pad, x + pad, y + pad];
  const opts = {
    ...vectorPickOptions(renderer),
    noLod: !!scene.vectorScopeComplete,
    allowText: true,
    textVis: renderer.textPickVis?.length === layers.length ? renderer.textPickVis : renderer.vis,
    textArea,
    textHitTest: (st, t, m, wx, wy, scale, tolPx, lx, ly) =>
      renderer.hitTestVectorText(st, t, m, wx, wy, scale, tolPx, lx, ly),
    ...(filter
      ? {
          childMode: (childSi) => childDisplayMode(scene, filter, childSi),
          allowEl: (st, ord, isText) => allowsOwnElement(filter, st, ord, isText)
        }
      : {})
  };
  const hits = pickVectorTexts(structs, root, s, renderer.vis, x, y, tolerance, base, mode, opts);
  const results = [];
  for (const h of hits) {
    const path = h.path.slice(1).map(({ si, ri, i, j }) => {
      const step = placementStep(si, structs[si].refs[ri]);
      if (i != null) Object.assign(step, { col: i, row: j });
      return step;
    });
    if (!renderer.visibleHit({ ...h, si: h.si, relDepth: path.length })) continue;
    results.push({
      node: h.si,
      path,
      ordinal: h.el == null ? null : String(h.el),
      kind: 'text',
      layers: h.li == null ? [] : [layers[h.li].ld],
      x: h.x,
      y: h.y,
      text: h.text,
      textAttrs: h.textAttrs ?? null
    });
    if (results.length >= 64) break;
  }
  return results;
}

function localDetails(scene, hit) {
  if (hit.ordinal == null) return {};
  const box = assembledElementBox(scene.structs[hit.node], hit.ordinal);
  if (hit.kind === 'text') {
    const pt = box ? box.slice(0, 2) : [hit.x ?? 0, hit.y ?? 0];
    return {
      element: {
        kind: 'text',
        dimensions: box ? { min: box.slice(0, 2), max: box.slice(2) } : { min: pt, max: pt },
        points: [pt],
        ...(hit.text != null ? { text: { utf8: hit.text } } : {})
      }
    };
  }
  if (!box) return {};
  return {element:{kind:hit.kind, dimensions:{min:box.slice(0,2), max:box.slice(2)},
    points:[box.slice(0,2)]}};
}

// Resolve the active scene and drill path at action time. A retained hit may
// survive a pan, but no in-flight operation can publish to another viewport.
export function inspector({
  ui,
  docks,
  editor,
  renderer,
  overlay,
  channel,
  session,
  scheduler,
  capture,
  action,
  schedule,
  valid,
  path: getTrail,
  onError,
  slowMs = SLOW_QUERY_MS
}) {
  const queryStep = (fn) => scheduler.step(1, fn);

  // Show a non-destructive loading indicator in both the bottom-left canvas pill
  // and Inspector panel only when an interactive query exceeds 500 ms.
  const activeCues = new Set();
  const shownCues = new Set();

  function syncQueryStatus() {
    const show = shownCues.size > 0;
    for (const id of ['queryStatus', 'inspectorStatus']) {
      const box = el(id);
      if (!box) continue;
      if (show) {
        if (box.dataset?.zh !== '查询中…' || box.dataset?.en !== 'Querying…' || !box.textContent) {
          localized(box, '查询中…', 'Querying…');
        }
        if (box.hidden) box.hidden = false;
      } else {
        if (!box.hidden) box.hidden = true;
        if (box.textContent !== '') box.textContent = '';
      }
    }
  }

  function clearCues() {
    for (const entry of activeCues) {
      if (!entry.current()) {
        clearTimeout(entry.timer);
        shownCues.delete(entry);
        activeCues.delete(entry);
      }
    }
    syncQueryStatus();
  }

  function withSlowCue(current, fn) {
    const entry = { current, timer: null };
    activeCues.add(entry);
    entry.timer = setTimeout(() => {
      if (!current() || !activeCues.has(entry)) return;
      shownCues.add(entry);
      syncQueryStatus();
    }, slowMs);
    return Promise.resolve()
      .then(fn)
      .finally(() => {
        clearTimeout(entry.timer);
        activeCues.delete(entry);
        if (shownCues.delete(entry)) syncQueryStatus();
      });
  }

  let findGen = 0;
  let searchingGen = 0;
  let pickGen = 0;
  let inspectGen = 0;
  let selectGen = 0;
  let descendGen = 0;
  let lastHitSig = null;
  let activeHitIndex = -1;
  let prePickSel = null;

  function resetCycle() {
    lastHitSig = null;
    activeHitIndex = -1;
  }

  function setActiveHit(sig, idx) {
    lastHitSig = sig;
    activeHitIndex = idx;
    const buttons = el('hits').querySelectorAll('button');
    buttons.forEach((b, i) => {
      const on = i === idx;
      b.classList.toggle('active', on);
      if (on) {
        b.setAttribute('aria-current', 'true');
        b.scrollIntoView?.({ block: 'nearest' });
      } else {
        b.removeAttribute('aria-current');
      }
    });
  }

  function cancelSearch(force = false) {
    if (force || (searchingGen && searchingGen === findGen)) {
      findGen++;
      searchingGen = 0;
      editor.setFindStatus('');
    }
  }

  function clearAllCues() {
    pickGen++;
    inspectGen++;
    selectGen++;
    descendGen++;
    prePickSel = null;
    resetCycle();
    clearCues();
  }

  function mark(matches, { clearSel = false, ranges = null, resolvedByNode = null } = {}) {
    const scene = renderer.scene;
    const structs = new Map(),
      refs = new Set();
    let elemCount = 0,
      visibleElems = 0,
      visibleRefs = 0;
    const visibleLayers = new Set(scene.layers.filter((_, i) => renderer.vis[i]).map((l) => String(l.ld)));
    const assembledLayerMap = (s) => {
      if (!s.layers?.length && !s.texts?.length) return null;
      const map = new Map();
      for (const layer of s.layers ?? []) {
        const ldKey = String(scene.layers[layer.l]?.ld ?? '');
        for (const arr of [layer.rectElArr, layer.triElArr, layer.edgeElArr]) {
          if (!arr) continue;
          for (let k = 0; k < arr.length; k++) map.set(arr[k], ldKey);
        }
      }
      for (const txt of s.texts ?? []) {
        const ldKey = String(scene.layers[txt[0]]?.ld ?? '');
        map.set(txt[4], ldKey);
      }
      return map;
    };
    scene.structs.forEach((s) => {
      if (!s) return;
      const refOrdinals = new Set();
      for (const r of s.refs) {
        refOrdinals.add(r.ordinal);
        if (matches(s.node, r.ordinal)) {
          refs.add(r.src);
          if (renderer.visibleNode(r.s)) visibleRefs++;
        }
      }
      if (s.elements?.length) {
        const ids = new Set();
        s.elements.forEach((e, i) => {
          if (matches(s.node, String(i))) {
            ids.add(String(i));
            elemCount++;
            if (e?.ld && visibleLayers.has(e.ld)) visibleElems++;
          }
        });
        if (ids.size) structs.set(s.node, ids);
      } else if (scene.hasInventory) {
        const nodeRanges = ranges?.get(s.node);
        if (nodeRanges?.length) {
          const resolved = resolvedByNode?.get(s.node) ?? {};
          const matcher = createOrdinalMatcher(nodeRanges, refOrdinals, resolved);
          elemCount += matcher.size;
          if (matcher.size > 0) {
            const { visibleCount } = renderer.compactElementBoxes(s, matcher, visibleLayers);
            visibleElems += visibleCount;
            structs.set(s.node, matcher);
          }
        } else {
          const assembledLd = assembledLayerMap(s);
          if (assembledLd) {
            const ids = new Set();
            for (const [id, ld] of assembledLd) {
              if (!refOrdinals.has(id) && matches(s.node, id)) {
                ids.add(id);
                elemCount++;
                if (visibleLayers.has(ld)) visibleElems++;
              }
            }
            if (ids.size) structs.set(s.node, ids);
          }
        }
      }
    });
    const nextLineHl = structs.size || refs.size ? { structs, refs } : null;
    if (clearSel) {
      const hadSel = !!renderer.sel;
      selectGen++;
      resetCycle();
      el('hits').replaceChildren();
      el('actions').replaceChildren();
      inspectCards();
      renderer.setFocus({ sel: null, lineHl: nextLineHl });
      if (hadSel) channel?.emit('selection', null);
    } else {
      renderer.setFocus({ lineHl: nextLineHl });
    }
    return { elemCount, refCount: refs.size, visibleElems, visibleRefs };
  }

  async function resolveAmbiguousCompactLayers(scene, ranges, visibleLayers, live) {
    if (!scene?.hasInventory || !ranges?.size || !session?.query) return null;
    const tiledLayers = new Set((scene.tiles ?? []).map((tile) => String(scene.layers[tile.l]?.ld ?? '')));
    const resolvedByNode = new Map();
    const MAX_EXACT_PROBES = 64;
    let remaining = MAX_EXACT_PROBES;
    for (const [nodeId, nodeRanges] of ranges) {
      if (!live()) return null;
      const s = scene.structs[nodeId];
      if (!s || s.elements?.length || Array.isArray(s.layerRuns) || !Array.isArray(s.ranges) || !s.physical) {
        continue;
      }
      const assembledLayerKeys = new Set();
      const assembledIds = new Set();
      for (const layer of s.layers ?? []) {
        const ldKey = String(scene.layers[layer.l]?.ld ?? '');
        if (ldKey) assembledLayerKeys.add(ldKey);
        for (const arr of [layer.rectElArr, layer.triElArr, layer.edgeElArr]) {
          if (!arr) continue;
          for (let k = 0; k < arr.length; k++) assembledIds.add(arr[k]);
        }
      }
      for (const txt of s.texts ?? []) {
        const ldKey = String(scene.layers[txt[0]]?.ld ?? '');
        if (ldKey) assembledLayerKeys.add(ldKey);
        assembledIds.add(txt[4]);
      }
      const refOrdinals = new Set((s.refs ?? []).map((r) => r.ordinal));
      const resolvedLayers = new Map();
      let truncated = false;
      let ri = 0,
        pi = 0;
      while (ri < nodeRanges.length && pi < s.ranges.length) {
        const [a, b] = nodeRanges[ri];
        const first = BigInt(s.ranges[pi][0]),
          end = BigInt(s.ranges[pi][1]) + 1n;
        const lo = a > first ? a : first;
        const hi = b < end ? b : end;
        if (lo < hi) {
          const pairs = s.physical.get(pi);
          let hasUnvecVis = false,
            hasUnvecHid = false;
          if (pairs) {
            for (const ld of pairs) {
              const delivered =
                s.vectorPages?.get(ld)?.has(pi) || (assembledLayerKeys.has(ld) && !tiledLayers.has(ld));
              if (delivered) continue;
              if (visibleLayers.has(ld)) hasUnvecVis = true;
              else hasUnvecHid = true;
            }
          }
          if (hasUnvecVis && hasUnvecHid) {
            for (let ord = lo; ord < hi; ord++) {
              const id = String(ord);
              if (refOrdinals.has(id) || assembledIds.has(id)) continue;
              if (remaining <= 0) {
                truncated = true;
                break;
              }
              remaining--;
              const ex = await queryStep(() =>
                live() ? session.query('exact', { node: nodeId, ordinal: id }, live) : undefined
              );
              if (!live()) return null;
              if (ex?.layer) resolvedLayers.set(id, String(ex.layer));
              else truncated = true;
            }
          }
        }
        if (b <= end) ri++;
        else pi++;
      }
      if (resolvedLayers.size || truncated) {
        resolvedByNode.set(nodeId, { resolvedLayers, truncated });
      }
    }
    return resolvedByNode.size ? resolvedByNode : null;
  }

  function clearFocus(hitNotes = [], emit = true) {
    pickGen++;
    inspectGen++;
    selectGen++;
    descendGen++;
    prePickSel = null;
    resetCycle();
    clearCues();
    cancelSearch(true);
    editor.setFindStatus('');
    editor.clearHighlight?.();
    el('incomplete').hidden = true;
    el('incomplete').textContent = '';
    el('hits').replaceChildren(...hitNotes);
    el('actions').replaceChildren();
    inspectCards();
    renderer.setFocus({ sel: null, lineHl: null });
    if (emit) channel?.emit('selection', null);
  }

  async function inspect(hit, current, direct = false, { existingPick = null, commitHits = null, details = false } = {}) {
    const step = direct ? (fn) => fn() : queryStep;
    const iGen = ++inspectGen;
    const myPick = existingPick == null ? ++pickGen : existingPick;
    if (existingPick == null) {
      descendGen++;
      clearCues();
    }
    const inspectLive = () => current() && iGen === inspectGen && myPick === pickGen;
    if (!inspectLive() || !valid()) return false;
    const scene = renderer.scene,
      trail = getTrail();
    const { node: nodeId, ordinal, path, root } = hit;
    if (
      !renderer.visibleHit({
        si: nodeId,
        el: ordinal,
        kind: hit.kind,
        layers: hit.layers,
        path,
        relDepth: Math.max(0, path.length - trail.length)
      })
    )
      return false;

    let finished = false;
    const runInspect = async () => {
      const local = scene.vectorScopeComplete && !details;
      const exact = local ? localDetails(scene, hit) : await step(() => (inspectLive() ? session.query('exact', { node: nodeId, ordinal }, inspectLive) : undefined));
      if (!inspectLive() || !exact) return;
      const occ = occurrence(scene, hit, trail.length, exact.element, renderer.context?.m ?? null);
      if (scene.rgbaMode && occ.diskPlacement) {
        await bitmapPlacement(scene,{...hit,path:hit.path.slice(trail.length)},occ,exact.element,(node,offset)=>step(()=>
          inspectLive() && session.nodeRefs(node,offset,1,scene.inventoryStatus)));
        if (!inspectLive()) return;
      }
      if (scene.coverage && exact.element?.points?.length > 1) {
        Object.assign(occ,bitmapOutline(exact.element),{physical:exact.element.layer,rectangle:exact.element.kind==='rectangle'});
      }
      if (!renderer.visibleHit(occ)) return;

      const placement = ordinal === null && path.length > 0 ? path.at(-1) : null;
      const srcNode = placement ? placement.owner : nodeId;
      const srcOrd = placement ? placement.element : ordinal;
      const srcPath = placement ? path.slice(0, -1) : path;

      let source = null, sGen;
      const cards = () => inspectCards(scene, hit, renderer.sel,
        { element:exact.element, args:exact.args, ...(source ? {source} : {}) });
      const commit = () => {
        sGen = ++selectGen;
        commitHits?.();
        cancelSearch(true);
        editor.setFindStatus('');
        el('incomplete').hidden = true;
        renderer.setFocus({ sel:occ, lineHl:null });
        cards();
        el('actions').replaceChildren();
        if (local) {
          button(el('actions'), t('查看精确属性', 'Load exact details'),
            action(live => inspect(hit, live, false, {details:true}).catch(onError)));
        }
        channel?.emit('selection', hit);
        finished = true;
      };
      // A local pick is already authoritative. Highlight before the source
      // round trip. Remote inspections still commit exact + source together.
      if (local) commit();
      const sourceLive = () => inspectLive() && (!local || sGen === selectGen);
      if (srcOrd != null && !hit.pending && !scene.readonlyGds) {
        try {
          source = await step(() => sourceLive()
            ? session.query('source', {node:srcNode,ordinal:srcOrd,path:srcPath,root,tier:'default'}, sourceLive)
            : undefined);
        } catch (e) {
          if (!sourceLive()) return;
          onError?.(e);
        }
        if (!sourceLive() || !renderer.visibleHit(occ)) return;
        if (local && source) cards();
      }
      if (!local) commit();
      const noSourceProvenance = !!scene?.readonlyGds || (srcOrd !== null && source?.status === 'unavailable');
      if (noSourceProvenance) {
        const note = node('p', '', 'mut');
        localized(
          note,
          '外部只读 GDS 无 Laylark 源码溯源。',
          'No Laylark source provenance for external GDS.'
        );
        el('actions').append(note);
        editor.clearHighlight?.();
      } else if (source) {
        const loc = source.trace?.[0]?.source ?? source.definition;
        if (loc) {
          button(
            el('actions'),
            loc.file + ' · ' + loc.line,
            action(() => {
              if (sGen !== selectGen) return;
              docks.activate(2);
              editor.jump(loc, { focus: true });
            })
          );
          // Update source highlight passively without stealing focus from canvas.
          editor.jump(loc, { focus: false });
        } else {
          editor.clearHighlight?.();
        }

        const s = scene.structs[srcNode];
        const originsDigest = s?.origins ? digest(s.origins) : s?.originsDigest;
        if (source.status === 'ok' && source.cold != null && originsDigest) {
          let replayGen = 0;
          const replay = button(
            el('actions'),
            '',
            action((actCurrent) => {
              const rGen = ++replayGen;
              const rInspect = inspectGen;
              const actLive = () => actCurrent() && sGen === selectGen && rGen === replayGen && rInspect === inspectGen;
              return withSlowCue(actLive, async () => {
                if (!actLive()) return;
                const trace = await queryStep(() =>
                  actLive()
                    ? session.replay({
                        node: srcNode,
                        cold: source.cold,
                        start: srcOrd,
                        end: String(BigInt(srcOrd) + 1n),
                        segment: s.segment,
                        default_provenance: originsDigest
                      })
                    : undefined
                );
                if (!actLive() || !trace) return;
                const complete = await queryStep(() =>
                  actLive()
                    ? session.query('source', { node: srcNode, ordinal: srcOrd, path: srcPath, root, tier: 'complete' }, actLive)
                    : undefined
                );
                if (!actLive() || !complete) return;
                let statusEl = el('actions').querySelector('.replay-status');
                if (!statusEl) {
                  statusEl = node('p', '', 'replay-status good');
                  el('actions').append(statusEl);
                }
                statusEl.dataset.verifiedBytes = String(trace.length);
                statusEl.dataset.completeStatus = complete.status ?? '';
                localized(
                  statusEl,
                  '已验证重放 · ' + trace.length + ' B · ' + complete.status,
                  'Replay verified · ' + trace.length + ' B · ' + complete.status
                );
              }).catch((e) => {
                if (actLive()) onError?.(e);
              });
            })
          );
          localized(replay, '重放元素', 'Replay element');
        }
      } else {
        editor.clearHighlight?.();
      }
    };
    try {
      if (existingPick == null) await withSlowCue(inspectLive, runInspect);
      else await runInspect();
    } catch (e) {
      if (inspectLive()) throw e;
      return false;
    }
    return finished && inspectLive();
  }

  function pickTargets(scene) {
    if (renderer.context) return [[renderer.context.si, renderer.submission ?? 0]];
    if (renderer.root!=null) return [[renderer.root,renderer.submission ?? 0]];
    return submissions(scene, renderer.root, renderer.submission);
  }

  function mergePickLayers(existing, incoming) {
    const map = new Map();
    for (const pair of [...(existing ?? []), ...(incoming ?? [])]) {
      map.set(String(pair), pair);
    }
    return Array.from(map.values()).sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  }

  async function rankMultiBatchHits(scene, collected, depth, baseMatrix, live, runStep) {
    const exactAreaByKey = new Map();
    let exactBudget = 128;
    for (const h of collected) {
      if (h.ordinal == null || h.kind === 'text' || h.kind === 'inst' || h.kind === 'box') continue;
      const key = h.node + ':' + h.ordinal;
      if (exactAreaByKey.has(key)) continue;
      const s = scene.structs[h.node];
      if (s?.elements?.[h.ordinal]?.bbox || assembledElementBox(s, h.ordinal)) continue;
      if (exactBudget <= 0 || !session?.query) continue;
      exactBudget--;
      const ex = await runStep(() =>
        live() ? session.query('exact', { node: h.node, ordinal: h.ordinal }, live) : undefined
      );
      if (!live()) return false;
      if (ex?.area != null) {
        const a = Number(ex.area);
        if (Number.isFinite(a)) exactAreaByKey.set(key, a);
      } else if (ex?.dimensions) {
        const min = ex.dimensions.min.map(Number),
          max = ex.dimensions.max.map(Number);
        exactAreaByKey.set(key, Math.max(0, max[0] - min[0]) * Math.max(0, max[1] - min[1]));
      }
    }
    const areas = new Map();
    for (const h of collected) {
      areas.set(h, estimatePickHitArea(scene, h, depth, baseMatrix, exactAreaByKey));
    }
    collected.sort((a, b) => comparePickHits(a, b, (h) => areas.get(h) ?? Infinity));
    if (collected.length > 64) collected.length = 64;
    return true;
  }

  async function pick(box, current = capture(), popup = null, direct = false, options = {}) {
    const cancelled = () => {
      if (options.agent) throw Error('Pick cancelled by concurrent navigation or update');
    };
    const probe = options.select === false;
    const step = direct ? (fn) => fn() : queryStep;
    const myPick = ++pickGen;
    if (!popup) inspectGen++;
    descendGen++;
    clearCues();
    const pickLive = () => current() && myPick === pickGen;
    if (!pickLive() || !valid()) return cancelled();
    const scene = renderer.scene,
      trail = getTrail();
    if (!popup && !direct) {
      prePickSel =
        renderer.sel?.kind === 'inst' && renderer.sel.path?.[trail.length]
          ? {
              sel: renderer.sel,
              time: performance.now(),
              trailLen: trail.length,
              ctxSi: renderer.context?.si ?? null
            }
          : null;
    } else {
      prePickSel = null;
    }
    const hits = [],
      choices = [],
      hitNodes = [],
      hitNotes = [];
    const mode = options.mode ?? el('mode').value;
    const queryBox = renderer.context ? localPickBox(renderer.context.m, box) : box;
    const request = pickRequest(renderer, queryBox, channel);
    if (!request) {
      if (!probe) clearFocus([], false);
      return;
    }

    let sig = '';
    const commitHits = (idx = -1, preserveScroll = false) => {
      const prevScroll = preserveScroll ? el('hits').scrollTop : 0;
      el('hits').replaceChildren(...hitNodes);
      el('hits').scrollTop = prevScroll;
      setActiveHit(sig, idx);
    };

    let openPopup = false;
    let inspectedFirst = false;
    let completed;
    const batches = scene.vectorScopeComplete ? [request] : pickLayerBatches(request);
    const interactivePick = !direct && !options.exactBox && !options.agent;
    const targets = pickTargets(scene);
    try {
      completed = await withSlowCue(pickLive, async () => {
        const allCollected = [];
        for (const [root, index] of targets) {
          const collected = [];
          const bySig = new Map();
          const seenNotes = new Set();
          for (const batch of batches) {
            const p = scene.vectorScopeComplete ? localPick(renderer, root, box, mode) : await step(() =>
              pickLive()
                ? session.query('pick', pickQuery(root, batch, mode, renderer.maxDepth, renderer.objectFilter, scene), pickLive)
                : undefined
            );
            if (!pickLive() || !p) return;
            if (p.stage !== 'exact' || p.pending || p.truncated) {
              const msg = p.status ?? (p.pending ? 'Pending' : p.truncated ? 'Partial results' : p.stage);
              if (!seenNotes.has(msg)) {
                seenNotes.add(msg);
                const note = document.createElement('p');
                note.textContent = msg;
                hitNotes.push(note);
                hitNodes.push(note);
              }
            }
            if (p.stage !== 'exact' || p.pending) continue;
            for (const h of p.hits) {
              const hit = { ...h, path: [...trail, ...h.path], root: index };
              if (
                (hit.kind === 'text' || hit.kind === 'el') &&
                !renderer.visibleHit({
                  si: hit.node,
                  el: hit.ordinal,
                  kind: hit.kind,
                  layers: hit.layers,
                  path: hit.path,
                  relDepth: Math.max(0, hit.path.length - trail.length)
                })
              ) {
                continue;
              }
              const key = hitSignature(hit);
              const prev = bySig.get(key);
              if (prev) {
                prev.layers = mergePickLayers(prev.layers, hit.layers);
                continue;
              }
              bySig.set(key, hit);
              collected.push(hit);
            }
          }
          if (interactivePick && scene.rgbaMode && !scene.vectorScopeComplete && typeof renderer.pickRgbaTexts === 'function') {
            const rgbaTextHits = renderer.pickRgbaTexts(box, mode);
            const newTexts = [];
            for (const th of rgbaTextHits) {
              if (renderer.root == null && th.root !== index) continue;
              const hit = { ...th, path: [...trail, ...(th.path ?? [])], root: index };
              const key = hitSignature(hit);
              const prev = bySig.get(key);
              if (prev) {
                prev.text ??= hit.text;
                prev.attrs ??= hit.attrs;
                prev.local ??= hit.local;
                prev.m ??= hit.m;
                prev.layers = mergePickLayers(prev.layers, hit.layers);
                continue;
              }
              bySig.set(key, hit);
              newTexts.push(hit);
            }
            if (newTexts.length) {
              collected.unshift(...newTexts);
              if (batches.length === 1 && collected.length > 64) collected.length = 64;
            }
          } else if (interactivePick && !scene.rgbaMode && !scene.vectorScopeComplete) {
            const vectorTextHits = localVectorTextPick(renderer, root, box, mode);
            const newTexts = [];
            for (const th of vectorTextHits) {
              const hit = { ...th, path: [...trail, ...th.path], root: index };
              const key = hitSignature(hit);
              const prev = bySig.get(key);
              if (prev) {
                prev.text ??= hit.text;
                prev.textAttrs ??= hit.textAttrs;
                prev.x ??= hit.x;
                prev.y ??= hit.y;
                prev.layers = mergePickLayers(prev.layers, hit.layers);
                continue;
              }
              bySig.set(key, hit);
              newTexts.push(hit);
            }
            if (newTexts.length) {
              collected.unshift(...newTexts);
              if (batches.length === 1 && collected.length > 64) collected.length = 64;
            }
          }
          if (batches.length > 1 && collected.length > 1) {
            const ok = await rankMultiBatchHits(scene, collected, trail.length, renderer.context?.m ?? null, pickLive, step);
            if (!ok || !pickLive()) return;
          } else if (collected.length > 64) {
            collected.length = 64;
          }
          allCollected.push(...collected);
        }
        const ordered = targets.length > 1
          ? [...allCollected.filter((h) => h.kind === 'text'), ...allCollected.filter((h) => h.kind !== 'text')]
          : allCollected;
        for (const hit of ordered) {
          if (probe) {
            const exact = scene.vectorScopeComplete ? localDetails(scene, hit) : await step(() => pickLive() && session.query('exact', { node: hit.node, ordinal: hit.ordinal }, pickLive));
            if (!exact || !pickLive()) return;
            const occ = occurrence(scene, hit, trail.length, exact.element, renderer.context?.m ?? null);
            if (renderer.visibleHit(occ)) {
              hits.push(occ);
              return true;
            }
            continue;
          }
          const hitIdx = hits.length;
          hits.push(hit);
          const label = hitLabel(scene, hit, mode);
          const runChoose = (commit) =>
            action((actCurrent) => {
              const iGen = inspectGen + 1;
              return inspect(hit, actCurrent, false, { commitHits: commit })
                .catch((e) => {
                  if (actCurrent() && iGen === inspectGen) onError?.(e);
                });
            });
          const choose = runChoose(() => setActiveHit(sig, hitIdx));
          const chooseFromPopup = runChoose(() => commitHits(hitIdx, false));
          const b = document.createElement('button');
          b.type = 'button';
          b.textContent = label;
          b.onclick = () => {
            overlay.focus();
            choose();
          };
          b.dataset.kind = hit.kind;
          hitNodes.push(b);
          choices.push([
            label,
            () => {
              overlay.focus();
              chooseFromPopup();
            }
          ]);
        }
        if (!pickLive()) return;
        if (probe) return true;
        if (!hits.length) {
          clearFocus(hitNotes);
          return true;
        }
        sig = hitListSignature(hits);
        if (popup && choices.length > 1) {
          openPopup = true;
          return true;
        }
        const targetIdx = popup || direct || options.agent ? 0 : nextCycleIndex(lastHitSig, activeHitIndex, sig, hits.length, renderer.sel != null);
        const preserveScroll = !popup && !direct && sig === lastHitSig && activeHitIndex >= 0;
        inspectedFirst = await inspect(hits[targetIdx], current, direct, {
          existingPick: myPick,
          commitHits: () => commitHits(targetIdx, preserveScroll)
        });
        return inspectedFirst;
      });
    } catch (e) {
      if (pickLive()) throw e;
      return cancelled();
    }
    if (!completed) return cancelled();

    if (openPopup) {
      if (!pickLive() || popup.id !== ui.menu.generation) return;
      const items = choices.slice(0, 5);
      if (choices.length > 5 && !channel)
        items.push([
          t('更多…', 'More…'),
          action(() => {
            commitHits(-1, false);
            docks.activate(5);
            el('hits').focus();
            el('p5').scrollTop = 0;
          })
        ]);
      ui.menu.open(items, ...popup.xy);
      return;
    }
    return probe ? hits[0] : inspectedFirst ? renderer.sel : null;
  }

  // Level-mode double-click target resolver: prefers an already-selected descendable cell
  // captured before Click #1 (preventing hit-cycling away), otherwise queries level pick
  // cleanly and descends into the first descendable child instance.
  async function pickForDescend(box, current, onDescend, canDescend = null) {
    if (el('mode').value !== 'level' || !valid() || !current()) return;
    const scene = renderer.scene,
      trail = getTrail();
    const prev = prePickSel;
    prePickSel = null;
    if (
      prev &&
      performance.now() - prev.time <= 500 &&
      prev.trailLen === trail.length &&
      prev.ctxSi === (renderer.context?.si ?? null) &&
      prev.sel.wb &&
      overlap(prev.sel.wb, box)
    ) {
      const step = prev.sel.path?.[trail.length];
      if (step && renderer.visibleHit({ si: step.child, el: null, kind: 'inst', path: [...trail, step], relDepth: 1 })) {
        if (canDescend && !canDescend()) return;
        pickGen++;
        inspectGen++;
        selectGen++;
        descendGen++;
        clearCues();
        onDescend(step, prev.sel.root);
      }
      return;
    }
    // Defer bumping pickGen/inspectGen/selectGen until a descendable cell is confirmed
    // so double-clicking a non-descendable leaf keeps its active #actions callbacks alive.
    const myDescend = ++descendGen;
    const descendLive = () => current() && myDescend === descendGen;
    const queryBox = renderer.context ? localPickBox(renderer.context.m, box) : box;
    const request = pickRequest(renderer, queryBox, channel);
    if (!request) return;
    let target = null;
    try {
      const batches = scene.vectorScopeComplete ? [request] : pickLayerBatches(request);
      await withSlowCue(descendLive, async () => {
        for (const [root, index] of pickTargets(scene)) {
          const collected = [];
          const bySig = new Map();
          for (const batch of batches) {
            const p = scene.vectorScopeComplete ? localPick(renderer, root, box, 'level') : await queryStep(() =>
              descendLive()
                ? session.query('pick', pickQuery(root, batch, 'level', renderer.maxDepth, renderer.objectFilter, scene), descendLive)
                : undefined
            );
            if (!descendLive() || !p) return;
            if (p.stage !== 'exact' || p.pending) continue;
            if (batches.length === 1) {
              const found = p.hits.find((h) => h.ordinal == null && h.kind !== 'el' && h.kind !== 'text' && h.path.length > 0);
              if (found) {
                target = { step: found.path[0], root: index };
                return;
              }
            } else {
              for (const h of p.hits) {
                const hit = { ...h, path: [...trail, ...h.path], root: index };
                const key = hitSignature(hit);
                const prev = bySig.get(key);
                if (prev) {
                  prev.layers = mergePickLayers(prev.layers, hit.layers);
                  continue;
                }
                bySig.set(key, hit);
                collected.push(hit);
              }
            }
          }
          if (batches.length > 1 && collected.length) {
            if (collected.length > 1) {
              const ok = await rankMultiBatchHits(
                scene,
                collected,
                trail.length,
                renderer.context?.m ?? null,
                descendLive,
                queryStep
              );
              if (!ok || !descendLive()) return;
            }
            const found = collected.find(
              (h) => h.ordinal == null && h.kind !== 'el' && h.kind !== 'text' && h.path.length > trail.length
            );
            if (found) {
              target = { step: found.path[trail.length], root: index };
              return;
            }
          }
        }
      });
    } catch (e) {
      if (descendLive()) throw e;
      return;
    }
    if (!target || !descendLive()) return;
    const liveTrail = getTrail();
    if (
      !renderer.visibleHit({
        si: target.step.child,
        el: null,
        kind: 'inst',
        path: [...liveTrail, target.step],
        relDepth: 1
      })
    )
      return;
    if (canDescend && !canDescend()) return;
    pickGen++;
    inspectGen++;
    selectGen++;
    clearCues();
    onDescend(target.step, target.root);
  }

  async function findText(text, limit = 50) {
    if (!editor.active || !valid()) throw Error('No current source');
    const source = editor.getText(), matches = [];
    let start = 0;
    while (matches.length < limit) {
      const from = source.indexOf(text, start);
      if (from < 0) break;
      const line = editor.view.state.doc.lineAt(from);
      matches.push({ file: logical(editor.active), line: line.number, column: from - line.from + 1, from, to: from + text.length });
      start = from + text.length;
    }
    if (!matches.length) return { matches, layout: null };
    editor.setCursor(matches[0].from, matches[0].to);
    const layout = await findInLayout();
    return { matches, layout };
  }

  async function findInLayout() {
    findGen++;
    searchingGen = 0;
    if (!renderer.scene || !editor.active) {
      editor.setFindStatus(t('当前没有可检索的设计', 'No active recording to search'), 'warn');
      return;
    }
    if (!valid()) {
      editor.setFindStatus(
        t('当前源码未保存或已过期，无法在当前修订检索', 'Unsaved or stale revision; cannot search current recording'),
        'warn'
      );
      return;
    }
    // Invalidate earlier in-flight pick/inspect lookups without clearing the current canvas highlight.
    pickGen++;
    inspectGen++;
    descendGen++;
    clearCues();
    const current = capture();
    const searchId = ++findGen;
    const searchFile = logical(editor.active);
    const searchLive = () => current() && searchId === findGen && editor.active && logical(editor.active) === searchFile;
    searchingGen = searchId;
    let settled = false;
    editor.setFindStatus(t('正在版图中查找…', 'Searching layout…'));
    return Promise.resolve()
      .then(async () => {
        if (!searchLive() || !valid()) return;
        let resultSummary = null;
        const partial = await searchPages(
          session,
          searchFile,
          editor.range(),
          async (result) => {
            if (!searchLive()) return;
            const ranges = intervals(result.hits);
            const visibleLayers = new Set(
              renderer.scene.layers.filter((_, i) => renderer.vis[i]).map((l) => String(l.ld))
            );
            const resolvedByNode = await resolveAmbiguousCompactLayers(
              renderer.scene,
              ranges,
              visibleLayers,
              searchLive
            );
            if (!searchLive()) return;
            resultSummary = result;
            settled = true;
            if (searchingGen === searchId) searchingGen = 0;
            const counts = mark(
              (nodeId, id) => {
                const n = BigInt(id);
                return ranges.get(nodeId)?.some(([a, b]) => n >= a && n < b);
              },
              { clearSel: true, ranges, resolvedByNode }
            );
            if (result.status === 'unexecuted') {
              editor.setFindStatus(t('当前行未在本次求值中执行', 'Line was not executed in this recording'), 'warn');
            } else if (result.status === 'empty_emitted' || (!counts.elemCount && !counts.refCount)) {
              editor.setFindStatus(
                t('当前行已执行，但未直接生成版图图形', 'Line executed, but emitted no direct layout shapes'),
                'mut'
              );
            } else if (!counts.visibleElems && !counts.visibleRefs) {
              editor.setFindStatus(
                t(
                  '找到 ' + (counts.elemCount + counts.refCount) + ' 处匹配，但所在图层已隐藏',
                  'Found ' + (counts.elemCount + counts.refCount) + ' matches, but their layers are hidden'
                ),
                'warn'
              );
            } else {
              // Bounded O(1)-memory streaming scan within the displayed hierarchy (`renderer.roots()`).
              const viewArea = renderer.viewArea(overlay.clientWidth, overlay.clientHeight);
              const scan = renderer.inspectHighlight(viewArea, { cx: renderer.view.cx, cy: renderer.view.cy });
              const narrowedScope =
                renderer.drilled ||
                (renderer.root != null &&
                  ((renderer.scene?.roots?.length ?? 0) > 1 || !renderer.scene?.roots?.includes(renderer.root)));
              if (!scan.truncated && scan.inScopeCount === 0) {
                if (renderer.maxDepth != null) {
                  const fullScan = renderer.inspectHighlight(viewArea, {
                    cx: renderer.view.cx,
                    cy: renderer.view.cy,
                    maxDepth: null
                  });
                  if (fullScan.inScopeCount > 0 || fullScan.truncated) {
                    editor.setFindStatus(
                      t(
                        '找到匹配项，但当前显示层次（深度 ' + renderer.maxDepth + '）未展开',
                        'Matches found, but hidden by display depth (' + renderer.maxDepth + ')'
                      ),
                      'warn'
                    );
                    return;
                  }
                }
                if (narrowedScope) {
                  editor.setFindStatus(
                    t(
                      '匹配位于当前下钻单元之外（返回顶层可查看）',
                      'Match is outside the current drilled cell (return to top to view)'
                    ),
                    'warn'
                  );
                  return;
                }
              }
              const partsZh = [];
              const partsEn = [];
              if (counts.visibleElems) {
                partsZh.push(counts.visibleElems + ' 处图形');
                partsEn.push(counts.visibleElems + (counts.visibleElems === 1 ? ' shape' : ' shapes'));
              }
              if (counts.visibleRefs) {
                partsZh.push(counts.visibleRefs + ' 处放置');
                partsEn.push(counts.visibleRefs + (counts.visibleRefs === 1 ? ' placement' : ' placements'));
              }
              let focused = false;
              if (!scan.anyVisible && (scan.unionBox || scan.focusBox)) {
                const vw = Math.max(1, overlay.clientWidth);
                const vh = Math.max(1, overlay.clientHeight);
                let target = scan.focusBox ?? scan.unionBox;
                if (scan.unionBox && !scan.truncated) {
                  const uw = Math.max(1, scan.unionBox[2] - scan.unionBox[0]);
                  const uh = Math.max(1, scan.unionBox[3] - scan.unionBox[1]);
                  const unionScale = Math.max(1e-7, Math.min(1e4, 0.72 * Math.min(vw / uw, vh / uh)));
                  if (scan.maxElementSpan * unionScale >= 4) target = scan.unionBox;
                }
                const tw = Math.max(1, target[2] - target[0]);
                const th = Math.max(1, target[3] - target[1]);
                const desiredScale = 0.72 * Math.min(vw / tw, vh / th);
                renderer.view = {
                  cx: (target[0] + target[2]) / 2,
                  cy: (target[1] + target[3]) / 2,
                  s: renderer.clampScale ? renderer.clampScale(desiredScale) : Math.max(1e-7, Math.min(1e4, desiredScale))
                };
                renderer.frame();
                schedule?.();
                focused = true;
              }
              editor.setFindStatus(
                t(
                  '已高亮 ' + partsZh.join('、') + (focused ? '（已定位）' : ''),
                  'Highlighted ' + partsEn.join(', ') + (focused ? ' (focused)' : '')
                ),
                'good'
              );
            }
          },
          searchLive,
          queryStep
        );
        // Auto-focus may have advanced viewVersion after the results were committed.
        if (!searchLive()) return resultSummary;
        if (partial) {
          settled = true;
          if (searchingGen === searchId) searchingGen = 0;
          editor.setFindStatus(
            t('当前修订检索不完整或不可用', 'Search incomplete or unavailable for this revision'),
            'warn'
          );
          el('incomplete').hidden = false;
          el('incomplete').textContent = partial.status ?? partial.reason ?? partial.stage ?? 'Incomplete';
        } else {
          el('incomplete').hidden = true;
          el('incomplete').textContent = '';
          if (!resultSummary) {
            settled = true;
            if (searchingGen === searchId) searchingGen = 0;
            editor.setFindStatus('');
          }
        }
        return partial ?? resultSummary;
      })
      .catch((e) => {
        if (!searchLive()) return;
        settled = true;
        if (searchingGen === searchId) searchingGen = 0;
        editor.setFindStatus(e.message, 'warn');
        throw e;
      })
      .finally(() => {
        if (searchingGen === searchId) searchingGen = 0;
        if (!settled && searchId === findGen) editor.setFindStatus('');
      });
  }
  el('find').onclick = () => findInLayout().catch(e => onError?.(e));

  return { mark, findText, findInLayout, inspect, pick, pickForDescend, cancelSearch, clearCues: clearAllCues, pruneCues: clearCues };
}

export function bitmapOutline(element) {
  const kind=element.rawKind ?? element.kind;
  if (kind==='aref' || kind==='sref') return {};
  let points=element.points.map(p=>p.map(Number));
  if (kind==='rectangle' && points.length===2) {
    const [[x,y],[r,t]]=points;
    points=[[x,y],[r,y],[r,t],[x,t]];
  }
  return {outline:points,openPath:kind==='path',stroke:kind==='path' ? element : null};
}
