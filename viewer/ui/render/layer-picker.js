// Pick Layers tool: exact all-layer point query (vector local + native/bitmap Query Lane)
// and non-blocking floating layer list popup with one-click Hide/Show toggles.
import { el, icon, node, t, tip } from './chrome.js';
import { IDENT, apply, inverse, inTri, mapVirtualOwnOrdinal, scaleOf, segDist, textSubtrees, walk, walkVirtualSpans, MAX_VECTOR_INST, MAX_INST, vectorSubtrees } from './geometry.js';
import { formatUmCoords } from './grid.js';
import { localPickBox, pickLayerBatches, submissions } from './queries.js';
import { allowsOwnElement, childDisplayMode, createObjectFilter, effectiveObjectFilter, isDefaultRenderFilter, wireObjectFilter } from './display-filter.js';
import { entryDisplayName } from '../styles/resolve.js';

// Collect every distinct visible scene layer index covering world box `box` in vector mode,
// pruning each layer immediately on first hit so dense shapes never crowd out other layers.
// When `opts.exact` is true (Agent API exact DBU point queries), uses the exact DBU window
// without interactive screen-pixel inflation so vector and native modes agree.
export function pickLayersLocal(renderer, roots, box, opts = {}) {
  const scene = renderer?.scene;
  if (!scene?.structs || !scene.layers?.length) return [];
  const visibleShapes = new Set();
  const visibleTexts = new Set();
  const visible = new Set();
  for (let li = 0; li < scene.layers.length; li++) {
    const res = renderer.res;
    if (res && Array.isArray(res.passes)) {
      let shapeShown = false;
      let textShown = false;
      for (const p of res.passes) {
        if (!p.layers?.includes(li)) continue;
        const ent = res.entries?.[p.entry];
        if (!ent || ent.disabled || !renderer.entryVis?.[p.entry]) continue;
        if (p.shapes) shapeShown = true;
        if (p.texts && p.text?.visible !== false) textShown = true;
      }
      if (shapeShown) { visibleShapes.add(li); visible.add(li); }
      if (textShown) { visibleTexts.add(li); visible.add(li); }
    } else {
      const shown = res?.layers?.[li]?.entries
        ? res.layers[li].entries.some((ei) => !res.entries[ei]?.disabled && renderer.entryVis?.[ei])
        : renderer.vis?.[li] !== false;
      if (shown) {
        visibleShapes.add(li);
        visible.add(li);
        const textShown = typeof renderer.textStyle === 'function'
          ? renderer.textStyle(li).visible
          : (res?.layers?.[li]?.text?.visible !== false);
        if (textShown) visibleTexts.add(li);
      }
    }
  }
  if (!visible.size) return [];

  const exact = !!opts?.exact;
  const filter = renderer.objectFilter ? effectiveObjectFilter(scene, renderer.objectFilter) : null;
  const found = new Set();
  const base = renderer.context?.m ?? IDENT;
  const px = (box[0] + box[2]) / 2;
  const py = (box[1] + box[3]) / 2;
  const halfX = Math.max(0, (box[2] - box[0]) / 2);
  const halfY = Math.max(0, (box[3] - box[1]) / 2);
  const halfDbu = Math.max(halfX, halfY);
  const s = renderer.view?.s > 0 ? renderer.view.s : 1;
  const edgeTol = exact ? halfDbu : Math.max(halfDbu, 2 / s);
  const textTolPx = exact ? 0 : Math.max(4, halfDbu * s + 2);
  const area = exact
    ? [box[0], box[1], box[2], box[3]]
    : [px - edgeTol, py - edgeTol, px + edgeTol, py + edgeTol];
  const noLod = scene.vectorScopeComplete === true;
  const maxDepth = renderer.maxDepth == null ? null : renderer.maxDepth;
  const ldToLi = new Map();
  for (let li = 0; li < scene.layers.length; li++) {
    const ld = scene.layers[li]?.ld;
    if (ld) ldToLi.set(String(ld), li);
  }
  const hasFrameFilter = !!filter && (filter.cells === 'frame' || filter.externalGds === 'frame');
  const include = (maxDepth != null || hasFrameFilter)
    ? (typeof renderer.drawnNode === 'function'
        ? (si) => renderer.drawnNode(si)
        : (() => {
            const memo = new Map();
            const hasMeta = (si) => {
              if (memo.has(si)) return memo.get(si);
              memo.set(si, false);
              const st = scene.structs[si];
              if (!st) return false;
              let hit = (st.layers ?? []).some((l) => visible.has(l.l))
                || (st.texts ?? []).some((tx) => visible.has(tx[0]));
              if (!hit && st.physical) {
                for (const pairs of st.physical.values()) {
                  for (const key of pairs) {
                    const li = ldToLi.get(String(key));
                    if (li != null && visible.has(li)) { hit = true; break; }
                  }
                  if (hit) break;
                }
              }
              if (!hit && st.refsOnDisk) {
                hit = st.diskLayers
                  ? Array.from(st.diskLayers).some((key) => {
                      const li = ldToLi.get(String(key));
                      return li != null && visible.has(li);
                    })
                  : visible.size > 0;
              }
              const refs = st.refs;
              const childAt = refs?.childAt;
              for (let i = 0; !hit && i < (refs?.length ?? 0); i++) {
                hit = hasMeta(childAt ? childAt(i) : refs[i]?.s);
              }
              for (let i = 0; !hit && i < (st.virtualFlattens?.length ?? 0); i++) {
                hit = hasMeta(st.virtualFlattens[i].donor);
              }
              memo.set(si, hit);
              return hit;
            };
            return hasMeta;
          })())
    : vectorSubtrees(scene.structs, (li) => visible.has(li));

  const checkStruct = (si, m, vfCtx = null) => {
    if (found.size >= visible.size) return;
    const st = scene.structs[si];
    if (!st) return;
    const mi = inverse(m);
    const [lx, ly] = apply(mi, px, py);
    const k = scaleOf(m) || 1;
    let ltX = halfDbu / k;
    let ltY = halfDbu / k;
    if (exact) {
      const c0 = apply(mi, box[0], box[1]);
      const c1 = apply(mi, box[2], box[1]);
      const c2 = apply(mi, box[2], box[3]);
      const c3 = apply(mi, box[0], box[3]);
      ltX = Math.max(Math.abs(c0[0] - lx), Math.abs(c1[0] - lx), Math.abs(c2[0] - lx), Math.abs(c3[0] - lx));
      ltY = Math.max(Math.abs(c0[1] - ly), Math.abs(c1[1] - ly), Math.abs(c2[1] - ly), Math.abs(c3[1] - ly));
    }
    const ltEdge = edgeTol / k;
    const survivingOwn = (ord) => !vfCtx || ord == null || mapVirtualOwnOrdinal(st, vfCtx.chain, ord) != null;

    if (!filter || filter.shapes !== false || filter.pins !== false) {
      for (const l of st.layers ?? []) {
        const li = l.l;
        if (!visibleShapes.has(li) || found.has(li)) continue;
        let hit = false;
        const R = l.rectsArr, RE = l.rectElArr;
        if (R) {
          for (let i = 0; i < R.length; i += 4) {
            const ord = RE ? RE[i / 4] : null;
            if (!survivingOwn(ord)) continue;
            if (filter && !allowsOwnElement(filter, st, ord, false)) continue;
            if (lx >= R[i] - ltX && lx <= R[i + 2] + ltX && ly >= R[i + 1] - ltY && ly <= R[i + 3] + ltY) {
              hit = true;
              break;
            }
          }
        }
        if (!hit && l.trisArr) {
          const T = l.trisArr, TE = l.triElArr;
          for (let i = 0; i < T.length; i += 6) {
            const ord = TE ? TE[i / 6] : null;
            if (!survivingOwn(ord)) continue;
            if (filter && !allowsOwnElement(filter, st, ord, false)) continue;
            if (inTri(T, i, lx, ly)) {
              hit = true;
              break;
            }
          }
        }
        if (!hit && l.edgesArr) {
          const E = l.edgesArr, EE = l.edgeElArr;
          for (let i = 0; i < E.length; i += 4) {
            const ord = EE ? EE[i / 4] : null;
            if (!survivingOwn(ord)) continue;
            if (filter && !allowsOwnElement(filter, st, ord, false)) continue;
            if (segDist(lx, ly, E[i], E[i + 1], E[i + 2], E[i + 3]) <= ltEdge) {
              hit = true;
              break;
            }
          }
        }
        if (hit) {
          found.add(li);
          if (found.size >= visible.size) return;
        }
      }
    }

    if (!filter || filter.text !== false) {
      const useObb = !exact && typeof renderer.hitTestVectorText === 'function';
      for (const txt of st.texts ?? []) {
        const li = txt[0];
        if (!visibleTexts.has(li) || found.has(li)) continue;
        if (!survivingOwn(txt[4])) continue;
        if (filter && !allowsOwnElement(filter, st, txt[4], true)) continue;
        const [hx, hy] = vfCtx ? apply(vfCtx.relM, txt[1], txt[2]) : [txt[1], txt[2]];
        const textM = vfCtx ? vfCtx.hostM : m;
        let hitText;
        if (exact) {
          const p = apply(textM, hx, hy);
          hitText = p[0] >= box[0] && p[0] <= box[2] && p[1] >= box[1] && p[1] <= box[3];
        } else if (useObb) {
          hitText = renderer.hitTestVectorText(st, txt, textM, px, py, s, Math.max(3, textTolPx / 2), hx, hy);
        } else {
          const p = apply(textM, hx, hy);
          hitText = Math.hypot((p[0] - px) * s, (p[1] - py) * s) <= textTolPx;
        }
        if (hitText) {
          found.add(li);
          if (found.size >= visible.size) return;
        }
      }
    }
  };

  const filterSplitsElements = !!filter && (filter.shapes === false || filter.pins === false || filter.text === false);
  const allElementsOff = !!filter && filter.shapes === false && filter.pins === false && filter.text === false;

  const collectStoppedCell = (cell, vfCtx = null) => {
    const survivingOwn = (ord) => !vfCtx || ord == null || mapVirtualOwnOrdinal(cell, vfCtx.chain, ord) != null;
    const hasLoadedGeo = (cell.layers?.length ?? 0) > 0 || (cell.texts?.length ?? 0) > 0;
    const hasUnloadedMeta = !hasLoadedGeo && ((cell.physical?.size ?? 0) > 0 || (cell.diskLayers?.size ?? 0) > 0 || !!cell.refsOnDisk);
    if (hasUnloadedMeta) {
      if (allElementsOff) return;
      if (filterSplitsElements || vfCtx?.hasSkipped) {
        if (opts?.meta) opts.meta.needsBackend = true;
        return;
      }
      if (cell.physical) {
        for (const pairs of cell.physical.values()) {
          for (const key of pairs) {
            const li = ldToLi.get(String(key));
            if (li != null && visible.has(li)) found.add(li);
          }
        }
      }
      if (cell.refsOnDisk && cell.diskLayers) {
        for (const key of cell.diskLayers) {
          const li = ldToLi.get(String(key));
          if (li != null && visible.has(li)) found.add(li);
        }
      } else if (cell.refsOnDisk && opts?.meta) {
        opts.meta.needsBackend = true;
      }
      return;
    }
    if (!filter || filter.shapes !== false || filter.pins !== false) {
      for (const l of cell.layers ?? []) {
        if (!visibleShapes.has(l.l) || found.has(l.l)) continue;
        if ((!filter || (filter.shapes !== false && filter.pins !== false)) && (!vfCtx || !vfCtx.hasSkipped)) {
          found.add(l.l);
          continue;
        }
        const checkArr = (arr) => arr && arr.some((ord) => survivingOwn(ord) && (!filter || allowsOwnElement(filter, cell, ord, false)));
        const hasAny = (l.rectElArr || l.triElArr || l.edgeElArr)
          ? (checkArr(l.rectElArr) || checkArr(l.triElArr) || checkArr(l.edgeElArr))
          : (!filter || filter.shapes !== false);
        if (hasAny) found.add(l.l);
      }
    }
    if (!filter || filter.text !== false) {
      for (const txt of cell.texts ?? []) {
        if (!visibleTexts.has(txt[0]) || found.has(txt[0])) continue;
        if (!survivingOwn(txt[4])) continue;
        if (!filter || allowsOwnElement(filter, cell, txt[4], true)) found.add(txt[0]);
      }
    }
  };

  const collectStoppedSubtree = (si) => {
    if (found.size >= visible.size) return;
    const st = scene.structs[si];
    if (!st) return;
    // Depth-stopped cell: record any visible layers matching the active object filter inside this structure.
    const stack = [si];
    const seen = new Set();
    while (stack.length && found.size < visible.size) {
      const cur = stack.pop();
      if (seen.has(cur)) continue;
      seen.add(cur);
      const cell = scene.structs[cur];
      if (!cell) continue;
      collectStoppedCell(cell, null);
      if (cell.virtualFlattens?.length && found.size < visible.size) {
        walkVirtualSpans(scene.structs, cur, IDENT, (donor, _donorSi, _dm, vfCtx) => {
          if (found.size < visible.size) collectStoppedCell(donor, vfCtx);
        });
      }
      const refs = cell.refs;
      const pushChild = (csi) => {
        if (csi == null) return;
        if (filter && childDisplayMode(scene, filter, csi) !== 'full') return;
        stack.push(csi);
      };
      if (refs?.childAt) {
        for (let i = 0; i < refs.length; i++) pushChild(refs.childAt(i));
      } else if (Array.isArray(refs)) {
        for (const r of refs) pushChild(r?.s);
      }
    }
  };

  walk(
    scene.structs,
    roots,
    s,
    area,
    {
      noLod,
      include,
      childMode: filter ? (csi) => childDisplayMode(scene, filter, csi) : null,
      frameBox: (_wb, si, _m, _path, _tag, reason) => {
        if (reason === 'depth') collectStoppedSubtree(si);
      },
      inst: (si, m, _path, _px, vfCtx) => checkStruct(si, m, vfCtx),
      box: (_wb, si) => collectStoppedSubtree(si)
    },
    false,
    noLod ? MAX_VECTOR_INST : MAX_INST,
    base,
    null,
    maxDepth
  );

  if (!exact && (!filter || filter.text !== false) && typeof renderer.hitTestVectorText === 'function' && found.size < visible.size) {
    const visArr = scene.layers.map((_, li) => visibleTexts.has(li) && !found.has(li));
    const hasTexts = textSubtrees(scene.structs, visArr);
    if (roots.some((r) => hasTexts(r))) {
      const pad = Math.max(edgeTol, 512 / Math.max(s, 1e-9));
      const textArea = typeof renderer.viewArea === 'function' && renderer.cv
        ? renderer.viewArea(renderer.cv.clientWidth || 800, renderer.cv.clientHeight || 600)
        : [px - pad, py - pad, px + pad, py + pad];
      walk(
        scene.structs,
        roots,
        s,
        textArea,
        {
          noLod,
          include: hasTexts,
          childMode: filter ? (csi) => childDisplayMode(scene, filter, csi) : null,
          inst: (si, m, _path, _px, vfCtx) => {
            if (found.size >= visible.size) return;
            const st = scene.structs[si];
            if (!st?.texts?.length) return;
            for (const txt of st.texts) {
              const li = txt[0];
              if (!visibleTexts.has(li) || found.has(li)) continue;
              if (vfCtx && txt[4] != null && mapVirtualOwnOrdinal(st, vfCtx.chain, txt[4]) == null) continue;
              if (filter && !allowsOwnElement(filter, st, txt[4], true)) continue;
              const [hx, hy] = vfCtx ? apply(vfCtx.relM, txt[1], txt[2]) : [txt[1], txt[2]];
              const textM = vfCtx ? vfCtx.hostM : m;
              if (renderer.hitTestVectorText(st, txt, textM, px, py, s, Math.max(3, textTolPx / 2), hx, hy)) {
                found.add(li);
                if (found.size >= visible.size) return;
              }
            }
          },
          box() {},
          frameBox() {}
        },
        false,
        noLod ? MAX_VECTOR_INST : MAX_INST,
        base,
        null,
        maxDepth
      );
    }
  }

  return Array.from(found)
    .sort((a, b) => a - b)
    .map((li) => [...scene.layers[li].ld]);
}

// Map matched [layer, datatype] pairs to deduplicated style-panel rows preserving layer-panel order.
export function resolvePickedLayerRows(scene, res, matchedPairs) {
  if (!scene?.layers?.length || !matchedPairs?.length) return [];
  const matchedKeys = new Set(matchedPairs.map((pair) => `${pair[0]}/${pair[1]}`));
  const rows = [];
  const seenEntries = new Set();
  const entries = res?.entries ?? [];

  for (let ei = 0; ei < entries.length; ei++) {
    const entry = entries[ei];
    if (!entry?.layers?.length || entry.disabled) continue;
    const hitLds = [];
    for (const li of entry.layers) {
      const ld = scene.layers[li]?.ld;
      if (!ld) continue;
      const key = `${ld[0]}/${ld[1]}`;
      if (matchedKeys.has(key)) hitLds.push([...ld]);
    }
    if (!hitLds.length || seenEntries.has(ei)) continue;
    seenEntries.add(ei);
    const fullName = entryDisplayName(entry, scene.layers);
    const shortName = fullName.split(' - ')[0];
    const ldText = hitLds.map((p) => `${p[0]}/${p[1]}`).join(', ');
    rows.push({
      entryIndex: ei,
      name: shortName,
      fullName,
      ldText,
      layers: hitLds
    });
  }

  // Fallback for any matched layer without a resolved style entry.
  if (!entries.length) {
    for (const pair of matchedPairs) {
      const ldText = `${pair[0]}/${pair[1]}`;
      rows.push({
        entryIndex: -1,
        name: ldText,
        fullName: ldText,
        ldText,
        layers: [[...pair]]
      });
    }
  }
  return rows;
}

// Compute popup position inside stage bounds without overflowing any edge.
export function clampPopupPosition(anchorX, anchorY, popupW, popupH, stageW, stageH, pad = 10) {
  const offsetX = 14;
  const offsetY = 14;
  let left = anchorX + offsetX;
  let top = anchorY + offsetY;
  if (left + popupW > stageW - pad) left = anchorX - popupW - offsetX;
  if (top + popupH > stageH - pad) top = anchorY - popupH - offsetY;
  left = Math.max(pad, Math.min(left, Math.max(pad, stageW - popupW - pad)));
  top = Math.max(pad, Math.min(top, Math.max(pad, stageH - popupH - pad)));
  return { left: Math.round(left), top: Math.round(top) };
}

export function createLayerPickerController({
  stage,
  renderer,
  layers,
  session,
  scheduler,
  valid,
  onActivate = null,
  onChange = null
}) {
  let active = false;
  let popupOpen = false;
  let querySeq = 0;
  let lastAnchor = null;
  let lastPoint = null;
  let currentRows = [];
  let isLoading = false;
  let lastError = '';

  const popup = node('div', '', 'layer-pick-popup');
  popup.id = 'layerPickPopup';
  popup.setAttribute('role', 'region');
  popup.hidden = true;
  for (const type of ['pointerdown', 'pointerup', 'dblclick', 'wheel', 'contextmenu']) {
    popup.addEventListener(type, (e) => e.stopPropagation());
  }

  const head = node('div', '', 'layer-pick-head');
  const titleWrap = node('div', '', 'layer-pick-title-wrap');
  const titleEl = node('strong', '', 'layer-pick-title');
  const coordsEl = node('span', '', 'layer-pick-coords');
  titleWrap.append(titleEl, coordsEl);
  const closeBtn = node('button', '', 'layer-pick-close');
  closeBtn.type = 'button';
  closeBtn.id = 'layerPickClose';
  closeBtn.append(icon('close'));
  closeBtn.onclick = () => closePopup();
  head.append(titleWrap, closeBtn);

  const listEl = node('div', '', 'layer-pick-list');
  popup.append(head, listEl);
  stage.append(popup);

  function visibleLayerBuckets(scene) {
    const both = [];
    const shapeOnly = [];
    const textOnly = [];
    if (!scene?.layers?.length) return { both, shapeOnly, textOnly };
    const res = renderer.res;
    for (let li = 0; li < scene.layers.length; li++) {
      let shapeShown = false;
      let textShown = false;
      if (res && Array.isArray(res.passes)) {
        for (const p of res.passes) {
          if (!p.layers?.includes(li)) continue;
          const ent = res.entries?.[p.entry];
          if (!ent || ent.disabled || !renderer.entryVis?.[p.entry]) continue;
          if (p.shapes) shapeShown = true;
          if (p.texts && p.text?.visible !== false) textShown = true;
        }
      } else {
        const shown = res?.layers?.[li]?.entries
          ? res.layers[li].entries.some((ei) => !res.entries[ei]?.disabled && renderer.entryVis?.[ei])
          : renderer.vis?.[li] !== false;
        if (shown) {
          shapeShown = true;
          textShown = typeof renderer.textStyle === 'function'
            ? renderer.textStyle(li).visible
            : (res?.layers?.[li]?.text?.visible !== false);
        }
      }
      if (shapeShown && textShown) both.push(scene.layers[li].ld);
      else if (shapeShown) shapeOnly.push(scene.layers[li].ld);
      else if (textShown) textOnly.push(scene.layers[li].ld);
    }
    return { both, shapeOnly, textOnly };
  }

  function pickTargets(scene) {
    if (renderer.context) return [renderer.context.si];
    if (renderer.root != null) return [renderer.root];
    return submissions(scene, renderer.root, renderer.submission).map(([r]) => r);
  }

  function positionPopup() {
    if (popup.hidden || !lastAnchor) return;
    const stageW = stage.clientWidth || 800;
    const stageH = stage.clientHeight || 600;
    const popW = popup.offsetWidth || 260;
    const popH = popup.offsetHeight || 160;
    const { left, top } = clampPopupPosition(lastAnchor[0], lastAnchor[1], popW, popH, stageW, stageH);
    popup.style.left = left + 'px';
    popup.style.top = top + 'px';
  }

  function renderPopup() {
    if (!popupOpen) return;
    titleEl.textContent = t('拾取层', 'Layers at Point');
    popup.setAttribute('aria-label', t('拾取层列表', 'Picked layers'));
    tip(closeBtn, t('关闭 · Esc', 'Close · Esc'));
    coordsEl.textContent = lastPoint ? formatUmCoords(lastPoint[0], lastPoint[1], renderer.scene?.dbuUm) : '';
    listEl.replaceChildren();

    if (isLoading) {
      listEl.append(node('div', t('正在查询图层…', 'Querying layers…'), 'layer-pick-empty'));
      positionPopup();
      return;
    }
    if (lastError) {
      listEl.append(node('div', lastError, 'layer-pick-empty'));
      positionPopup();
      return;
    }
    if (!currentRows.length) {
      listEl.append(node('div', t('该位置无可见图层', 'No visible layers at this point'), 'layer-pick-empty'));
      positionPopup();
      return;
    }

    for (const row of currentRows) {
      const entry = row.entryIndex >= 0 ? renderer.res?.entries?.[row.entryIndex] : null;
      if (row.entryIndex >= 0 && !entry) {
        closePopup();
        return;
      }
      const disabled = !!entry?.disabled;
      const visible = !disabled && (row.entryIndex >= 0 ? !!renderer.entryVis?.[row.entryIndex] : true);
      const item = node('div', '', 'layer-pick-row' + (disabled ? ' is-disabled' : visible ? '' : ' is-hidden'));
      item.dataset.ld = row.ldText;
      if (row.entryIndex >= 0) item.dataset.entryIndex = String(row.entryIndex);

      if (row.entryIndex >= 0 && typeof layers.sample === 'function') {
        try {
          const sw = layers.sample(row.entryIndex);
          if (sw) {
            sw.className = 'layer-pick-swatch';
            item.append(sw);
          }
        } catch {
          closePopup();
          return;
        }
      }

      const info = node('div', '', 'layer-pick-info');
      const nameSpan = node('span', row.name, 'layer-pick-name');
      nameSpan.title = row.fullName;
      info.append(nameSpan);
      if (row.name !== row.ldText) {
        info.append(node('small', row.ldText, 'layer-pick-ld'));
      }
      item.append(info);

      if (row.entryIndex >= 0) {
        const btn = node('button', '', 'layer-pick-eye-btn');
        btn.type = 'button';
        btn.disabled = disabled;
        btn.dataset.action = disabled ? 'disabled' : (visible ? 'hide' : 'show');
        btn.setAttribute('aria-pressed', String(!visible));
        btn.append(
          icon(visible ? 'eye' : 'eyeOff'),
          node('span', disabled ? t('已禁用', 'Disabled') : visible ? t('隐藏', 'Hide') : t('显示', 'Show'))
        );
        tip(
          btn,
          disabled
            ? t('该图层已禁用', 'This layer is disabled')
            : visible
              ? t('隐藏该图层', 'Hide this layer')
              : t('重新显示该图层', 'Show this layer')
        );
        btn.onclick = () => {
          if (renderer.res?.entries?.[row.entryIndex]?.disabled) return;
          const curVis = !!renderer.entryVis?.[row.entryIndex];
          layers.setVisible(row.entryIndex, !curVis);
          renderPopup();
        };
        item.append(btn);
      }
      listEl.append(item);
    }
    positionPopup();
  }

  function syncUi() {
    stage.classList.toggle('layer-pick-active', active);
    const btn = el('layerPickToggle');
    if (btn) {
      btn.setAttribute('aria-pressed', String(active));
      tip(
        btn,
        active
          ? t('退出拾取层 · Esc', 'Exit pick layers · Esc')
          : t('拾取层 · Shift+右键快捷触发', 'Pick layers · Shift+Right-click')
      );
    }
  }

  function setActive(on) {
    const next = !!on;
    if (active === next) return false;
    active = next;
    if (active) onActivate?.();
    syncUi();
    onChange?.();
    return true;
  }

  function toggle() {
    return setActive(!active);
  }

  function closePopup() {
    querySeq++;
    if (!popupOpen && popup.hidden) return false;
    popupOpen = false;
    isLoading = false;
    lastError = '';
    currentRows = [];
    popup.hidden = true;
    listEl.replaceChildren();
    return true;
  }

  function handleEscape() {
    if (closePopup()) return true;
    if (active) {
      setActive(false);
      return true;
    }
    return false;
  }

  function relabel() {
    syncUi();
    if (popupOpen) renderPopup();
  }

  function isReduceError(err) {
    if (!err) return false;
    if (err.status === 413 || err.error === 'reduce') return true;
    return /reduce/i.test(String(err.message ?? ''));
  }

  async function queryAtBox(box, opts = {}) {
    const scene = renderer.scene;
    if (!scene) return [];
    const targets = pickTargets(scene);
    if (!targets.length) return [];

    // Pure vector mode: zero-RPC exact local point-in-geometry query with per-layer early pruning.
    // Falls back to native exact Query Lane when a depth-stopped cell has unloaded pages under element filtering.
    if (scene.vectorScopeComplete) {
      const meta = { needsBackend: false };
      const pairs = pickLayersLocal(renderer, targets, box, { ...opts, meta });
      if (!meta.needsBackend || !session?.query || (valid && !valid())) {
        return resolvePickedLayerRows(scene, renderer.res, pairs);
      }
    }

    // Native / bitmap / disk-backed mode: exact dedup_layers query via Query Lane (priority 1).
    const buckets = visibleLayerBuckets(scene);
    const baseFilter = renderer.objectFilter ? effectiveObjectFilter(scene, renderer.objectFilter) : createObjectFilter();
    const bucketSpecs = [];
    if (buckets.both.length) bucketSpecs.push({ layers: buckets.both, filter: baseFilter, textOnly: false });
    if (buckets.shapeOnly.length) bucketSpecs.push({ layers: buckets.shapeOnly, filter: { ...baseFilter, text: false }, textOnly: false });
    if (buckets.textOnly.length && baseFilter.text !== false) {
      bucketSpecs.push({ layers: buckets.textOnly, filter: { ...baseFilter, shapes: false }, textOnly: true });
    }
    if (!bucketSpecs.length) return [];
    if (!session?.query || (valid && !valid())) {
      throw Object.assign(Error(t('图层查询当前不可用', 'Layer query is currently unavailable')), {
        reason: 'disabled'
      });
    }
    const queryBox = renderer.context ? localPickBox(renderer.context.m, box) : box;
    const winStr = queryBox.map(String);
    const matched = new Map();
    const mySeq = querySeq;
    const live = () => mySeq === querySeq && renderer.scene === scene && (!valid || valid());

    for (const spec of bucketSpecs) {
      const initialBatches = pickLayerBatches({ window: winStr, layers: spec.layers }, 14000, 512);
      for (const root of targets) {
        const queue = initialBatches.map((b) => b.layers);
        while (queue.length) {
          const batchLayers = queue.shift();
          if (!live()) return null;
          const limit = Math.max(1, Math.min(512, batchLayers.length));
          const qArgs = {
            root,
            window: winStr,
            layers: batchLayers,
            mode: 'through',
            limit,
            max_depth: 64,
            path_scratch: '1048576',
            dedup_layers: true
          };
          if (renderer.maxDepth != null) qArgs.stop_depth = renderer.maxDepth;
          if (spec.filter && !isDefaultRenderFilter(spec.filter)) {
            qArgs.object_filter = wireObjectFilter(spec.filter);
          }
          let reply;
          try {
            reply = await scheduler.step(1, () =>
              live() ? session.query('pick', qArgs, live) : undefined
            );
          } catch (err) {
            if (!live()) return null;
            if (isReduceError(err) && batchLayers.length > 1) {
              const mid = Math.ceil(batchLayers.length / 2);
              queue.unshift(batchLayers.slice(0, mid), batchLayers.slice(mid));
              continue;
            }
            throw err;
          }
          if (!live()) return null;
          if (!reply) {
            throw Object.assign(Error(t('查询图层失败：后端未返回结果', 'Layer query failed: no reply from backend')), {
              reason: 'failed'
            });
          }
          if (reply.stage !== 'exact' || reply.pending) {
            throw Object.assign(
              Error(
                t(
                  '当前位置图层查询不完整（后端数据不可用或未就绪）',
                  'Layer query incomplete (backend data unavailable or pending)'
                )
              ),
              { reason: 'unavailable' }
            );
          }
          for (const hit of reply.hits ?? []) {
            if (spec.textOnly && hit.kind !== 'text') continue;
            for (const pair of hit.layers ?? []) {
              matched.set(`${pair[0]}/${pair[1]}`, pair);
            }
          }
          if (reply.truncated) {
            const remaining = batchLayers.filter((p) => !matched.has(`${p[0]}/${p[1]}`));
            if (remaining.length > 1) {
              const mid = Math.ceil(remaining.length / 2);
              queue.unshift(remaining.slice(0, mid), remaining.slice(mid));
            } else if (remaining.length === 1 && batchLayers.length > 1) {
              queue.unshift(remaining);
            } else {
              throw Object.assign(
                Error(t('图层查询被截断，结果不完整', 'Layer query truncated; results are incomplete')),
                { reason: 'failed' }
              );
            }
          }
        }
      }
    }

    if (scene.rgbaMode && !opts?.exact && typeof renderer.pickRgbaTexts === 'function') {
      for (const th of renderer.pickRgbaTexts(box, 'through', { ignoreSelectable: true })) {
        for (const pair of th.layers ?? []) {
          matched.set(`${pair[0]}/${pair[1]}`, pair);
        }
      }
    }

    const sorted = Array.from(matched.values()).sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    return resolvePickedLayerRows(scene, renderer.res, sorted);
  }

  async function queryAtPoint(worldPt) {
    const [x, y] = worldPt;
    const box = [Math.floor(x), Math.floor(y), Math.ceil(x), Math.ceil(y)];
    const rows = await queryAtBox(box, { exact: true });
    if (rows === null) {
      throw Object.assign(Error(t('图层查询已取消', 'Layer query was cancelled')), { reason: 'cancelled' });
    }
    return rows.map(({ entryIndex, name, ldText, layers: lds }) => ({
      entryIndex,
      name,
      ld: ldText,
      layers: lds
    }));
  }

  async function pickAt(box, screenPt = null) {
    const scene = renderer.scene;
    if (!scene) return [];
    const mySeq = ++querySeq;
    lastPoint = [(box[0] + box[2]) / 2, (box[1] + box[3]) / 2];
    lastAnchor = screenPt ? [screenPt[0], screenPt[1]] : [20, 20];
    lastError = '';
    currentRows = [];
    popupOpen = true;
    popup.hidden = false;

    const showLoadingTimer = scene.vectorScopeComplete
      ? null
      : setTimeout(() => {
          if (mySeq === querySeq && popupOpen && isLoading) renderPopup();
        }, 120);
    isLoading = !scene.vectorScopeComplete;
    if (!isLoading) {
      // Vector mode completes synchronously before first paint.
    } else {
      renderPopup();
    }

    try {
      const rows = await queryAtBox(box);
      if (showLoadingTimer) clearTimeout(showLoadingTimer);
      if (mySeq !== querySeq || !popupOpen) return [];
      isLoading = false;
      currentRows = rows ?? [];
      renderPopup();
      return currentRows;
    } catch (e) {
      if (showLoadingTimer) clearTimeout(showLoadingTimer);
      if (mySeq !== querySeq || !popupOpen) return [];
      isLoading = false;
      lastError = e?.message || t('查询图层失败', 'Layer query failed');
      renderPopup();
      return [];
    }
  }

  // Close popup when clicking anywhere outside the popup or the layerPickToggle button.
  if (typeof document !== 'undefined' && document.addEventListener) {
    document.addEventListener(
      'pointerdown',
      (e) => {
        if (!popupOpen || popup.hidden) return;
        const toggleBtn = el('layerPickToggle');
        if (popup.contains(e.target) || (toggleBtn && toggleBtn.contains(e.target))) return;
        closePopup();
      },
      true
    );
  }

  // Keep Hide/Show buttons in sync if visibility changes externally (right panel, shortcuts, Agent API),
  // and safely close the popup if the layer set is reset or invalidated.
  if (typeof layers?.subscribe === 'function') {
    layers.subscribe((state) => {
      if (!popupOpen) return;
      const liveIndices = Array.isArray(state?.entries)
        ? new Set(state.entries.map((e) => e?.entryIndex).filter((i) => typeof i === 'number'))
        : null;
      const emptyReset = state !== undefined && (!state?.totalCount || !renderer.res?.entries?.length);
      const outOfRange = currentRows.some(
        (r) =>
          r.entryIndex >= 0 &&
          ((liveIndices && !liveIndices.has(r.entryIndex)) || !renderer.res?.entries?.[r.entryIndex])
      );
      if (emptyReset || outOfRange) {
        closePopup();
        return;
      }
      if (!isLoading) renderPopup();
    });
  }

  syncUi();

  return {
    get active() {
      return active;
    },
    get isPopupOpen() {
      return popupOpen;
    },
    popup,
    setActive,
    toggle,
    pickAt,
    queryAtPoint,
    closePopup,
    handleEscape,
    relabel,
    syncUi
  };
}
