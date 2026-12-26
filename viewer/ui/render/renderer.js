import {residentLayers, projectedRects} from './tiles.js';
import {renderedRects} from './residency.js';
import {paint} from '../assertions.js';
import {paintGrid, paintOriginAndAxes, dbuFactor} from './grid.js';
import {createDimSettings, resolveDimMode, resolveDimStrength} from './dimming.js';
import {paintRulers} from './ruler.js';
import {
  DEFAULT_TEXT_SIZE_UM,
  MIN_VISIBLE_TEXT_PX,
  createTextSettings,
  normalizeTextSettings,
  textSettingsKey,
  resolveTextRenderSpec,
  computeTextObb,
  hitTestTextObb,
  fontString,
  paintTextOnCanvas,
  paintSelectedTextObb
} from './text-layout.js';
import {
  createObjectFilter,
  allowsOwnElement,
  allowsHitElement,
  childDisplayMode,
  effectiveObjectFilter,
  geoFilterSignature,
  isExternalMacro,
  renderFilterKey
} from './display-filter.js';
// The renderer: draws an assembled scene on a canvas, with a 2D canvas on top for
// labels and marks. It is a module of its own, with no knowledge of the page around it:
// the page gives it a scene and asks it to fit, zoom, pan, show a structure alone, switch
// layers, pick, select and highlight; `onDraw(stats)` reports each frame.
//
// The hierarchy is not flattened. Each frame walks the placements that meet the view
// (geometry.js): a placement small on screen is drawn as its box (level of detail), an AREF
// is walked only over its visible rows and columns. How the placements are painted is the
// backend's: WebGL2 (webgl.js), each structure's geometry uploaded once and drawn instanced,
// or Canvas 2D (canvas2d.js) where WebGL2 is not available. createRenderer() picks one.
//
// A structure can be drilled into in place (setContext): the view stays, the rest of the
// layout is dimmed, and picking happens inside it. Picking is "deep" (through the whole
// hierarchy) or "level" (the level shown: its own shapes and its direct placements).
//
// Layers are drawn as the resolved styles say (setStyles, viewer/styles/resolve.js): pass
// by pass, each entry switched on or off in the layer panel (setEntryVisible).
//
// A backend implements load(scene), release(), paint(frame, clear), dim(frame),
// highlightChanged() and stylesChanged().

import {
  walk,
  MAX_VECTOR_INST,
  vectorSubtrees,
  vectorPickOptions,
  gdsToOwnOrdinal,
  ownElToGdsKey,
  mapVirtualOwnOrdinal,
  mul,
  pick,
  pickLevel,
  apply,
  bySources,
  countVisibleInLayerRuns,
  rangeContains,
  pathMatrix,
  xbox,
  geomBox,
  viewForBox,
  arrayBox,
  latticeRange,
  latticeRangeWorld,
  inverse,
  composeRef,
  hasAbsSubtree,
  refBox,
  spanBox,
  worldBox,
  IDENT,
  overlap
} from './geometry.js';
import {cssColor, rgba} from './palette.js';
import {hex} from '../styles/color.js';
import {BEAT_MS, lit, dimmed, dimColor, dimAlphaMul, passColors, worldPhase, phaseOffset, dashPx} from '../styles/draw.js';

function getStructTextMeta(s) {
  if (!s?.texts?.length) return null;
  if (s._textMeta && s._textMeta.texts === s.texts) return s._textMeta;
  const byLayer = new Map();
  for (let i = 0; i < s.texts.length; i++) {
    const t = s.texts[i];
    const li = t[0];
    let rec = byLayer.get(li);
    if (!rec) {
      rec = { li, hasDefault: false, maxMagUm: 0, hasAbsMag: false, maxAbsMagUm: 0 };
      byLayer.set(li, rec);
    }
    const attrs = t[5];
    const mag = attrs && Number.isFinite(attrs.mag) && attrs.mag > 0 ? attrs.mag : null;
    if (mag != null) {
      if (attrs.absMag) {
        rec.hasAbsMag = true;
        if (mag > rec.maxAbsMagUm) rec.maxAbsMagUm = mag;
      } else if (mag > rec.maxMagUm) {
        rec.maxMagUm = mag;
      }
    } else {
      rec.hasDefault = true;
    }
  }
  const meta = { texts: s.texts, layers: Array.from(byLayer.values()) };
  s._textMeta = meta;
  return meta;
}

const contextKey = (ctx) =>
  ctx ? ctx.path.map((p) => `${p.si}/${p.ri ?? ''}:${p.i ?? 0},${p.j ?? 0}`).join('>') : '';

function computeLayerVis(self) {
  const r = self.res;
  if (!r) return;
  const E = r.entries;
  const n = r.layers.length;
  self.vis = new Array(n).fill(false);
  self.textVis = new Array(n).fill(false);
  self.textPickVis = new Array(n).fill(false);
  if (Array.isArray(r.passes)) {
    for (const p of r.passes) {
      const ent = E?.[p.entry];
      if (ent?.disabled || !self.entryVis[p.entry]) continue;
      const sel = ent ? ent.selectable !== false : true;
      if (p.shapes && sel) {
        for (const li of p.layers) self.vis[li] = true;
      }
      if (p.texts && p.text?.visible !== false) {
        for (const li of p.layers) {
          self.textVis[li] = true;
          if (sel) self.textPickVis[li] = true;
        }
      }
    }
  } else {
    for (let li = 0; li < n; li++) {
      const l = r.layers[li];
      const ents = l?.entries ?? [];
      const shown = ents.some(ei => !E?.[ei]?.disabled && self.entryVis[ei]);
      const selShown = ents.some(ei => !E?.[ei]?.disabled && self.entryVis[ei] && E?.[ei]?.selectable !== false);
      self.vis[li] = l?.pickable !== undefined ? (selShown && l.pickable) : selShown;
      const tv = shown && l?.text?.visible !== false;
      self.textVis[li] = tv;
      self.textPickVis[li] = tv && selShown;
    }
  }
}

export class Renderer {
  constructor(canvas, overlay) {
    this.cv = canvas; this.ov = overlay; this.ctx = overlay.getContext('2d');
    this.scene = null;
    this.vis = [];                         // per scene layer: shapes can be picked
    this.textVis = [];                     // per scene layer: texts are drawn
    this.textPickVis = [];                 // per scene layer: texts can be picked
    this.res = null;                       // the resolved styles
    this.entryVis = [];                    // per style entry: drawn
    this.view = {cx: 0, cy: 0, s: 1};      // s: CSS px per dbu
    this.root = null;                      // struct index shown alone, or null for the roots
    this.sel = null;                       // the selected hit, with `els` when it is an element
    this.lineHl = null;                    // {structs: Map(si -> Set(el)), refs: Set(src)}
    this.context = null;                   // drilled into in place: {path, si, m}
    this.marks = [];                       // world boxes marked with dashes (instances of a cell)
    this.rubber = null;                    // the zoom box being dragged, screen [x0, y0, x1, y1]
    this.gridSettings = null;              // manufacturing + dbu grid, origin & axes configuration
    this.gridDbu = 1;                      // manufacturing grid pitch in dbu
    this.dimSettings = createDimSettings();// unified dimming configuration (selection & in-place descend)
    this.rulerState = null;                // screen-invariant ruler overlay state
    this.objectFilter = createObjectFilter(); // 7-item object display filter
    this.fixedTextSize = false;            // global override: fixed px size, 0 deg, default align
    this.textSettings = createTextSettings(); // global font family & default/fixed size settings
    this.rgbaTexts = null;                 // desktop RGBA viewport text overlay items
    this.rgbaTextsTruncated = false;
    this.rgbaTextsScope = '';
    this.textsTruncated = false;
    this.onTextTruncateChange = null;
    this.onSelectionChange = null;
    this.maxDepth = null;                  // display hierarchy depth (null = All, 0/1/2/... = stop depth)
    this.stats = {};
    this.pending = false;
    this.interacting = false;
    this._txDirty = true;
    this.slowFrames = 0;
    this.onDraw = null;
    this.tick = 0;                         // the blink beat (styles/draw.js)
    this.blinkTimer = null;
  }

  // ---- scene, layers, level ----------------------------------------------------------
  // Show a new scene. With `keepView` the view stays; the level shown is the roots: the page
  // sets it again with setRoot(), and the styles with setStyles(). With `{ incremental: true }`,
  // styles, visibility, root/context, selection, and view are preserved while layer geometry/tiles
  // update seamlessly frame-by-frame without flicker.
  setScene(scene, keepView, opts = null) {
    const t = performance.now();
    const switchPipeline = !!scene.rgbaMode !== !!this.scene?.rgbaMode;
    const sameGeoFilter = this._geoFilterKey == null || this._geoFilterKey === geoFilterSignature(scene, this.objectFilter);
    const reuse = !switchPipeline && sameGeoFilter && this.geo && (scene.geometryKey ? scene.geometryKey === this.scene?.geometryKey :
      scene.hasVectorContent === false && this.scene?.hasVectorContent === false);
    const plan = reuse ? null : this.prepareGeometry?.(scene);
    this.mixedFrame = null;
    this.vectorNodes = this.pickNodes = null;
    const prevScene = this.scene;
    const rgbaScopeChanged = !scene.rgbaMode || !opts?.incremental ||
      scene.recordingId !== prevScene?.recordingId ||
      scene.generation !== prevScene?.generation ||
      (scene.displayRoot ?? null) !== (prevScene?.displayRoot ?? null);
    if (!scene.rgbaMode) {
      this.rgbaSurface?.dispose();
    }
    if (rgbaScopeChanged) {
      this.rgbaTexts = null;
      this.rgbaTextsTruncated = false;
      this.rgbaTextsScope = '';
    }
    this.pool?.commit(residentLayers(scene));
    if (opts?.incremental && this.res && this.scene) {
      if (reuse) this.dropHighlight();
      else this.release();
      this.scene = scene;
      if (switchPipeline) this.stylesChanged();
      this.blinkClock();
      this.stats = {bytes: 0};
      this.visibleNodes = null;
      this.drawnNodes = null;
      if (reuse) this.stats.bytes = this.geo.bytes;
      else this.load(scene, plan);
      if (this.sel) this.highlightChanged('sel');
      if (this.lineHl) this.highlightChanged('line');
      this.stats.upload = performance.now() - t;
      this.frame();
      return;
    }
    const liveRoot = this.root === undefined ? this.scene?.displayRoot : this.root;
    const liveSubmission = this.submission === undefined ? this.scene?.submission : this.submission;
    const liveContextKey = this.context === undefined ? (this.scene?.contextKey ?? '') : contextKey(this.context);
    const preserve = keepView && scene.revision != null && scene.revision === this.scene?.revision &&
      scene.recordingId === this.scene.recordingId &&
      (scene.submission ?? null) === (liveSubmission ?? null) &&
      (scene.displayRoot ?? null) === (liveRoot ?? null) &&
      (scene.contextKey ?? '') === liveContextKey;
    if (reuse) this.dropHighlight();
    else this.release();
    if (scene.recordingId !== this.scene?.recordingId) this.findings=[];
    if (!preserve) { this.sel = null; this.lineHl = null; }
    this.scene = scene;
    if (!preserve) this.onSelectionChange?.(null);
    this.stats = {bytes: 0};
    this.res = null;
    this.blinkClock();
    this.vis = scene.layers.map(() => true);
    this.textVis = scene.layers.map(() => true);
    this.textPickVis = scene.layers.map(() => true);
    this.visibleNodes = null;
    this.drawnNodes = null;
    if (!preserve) {
      this.root = null;
      this.context = null;
      this.marks = [];
      if (this.textsTruncated) {
        this.textsTruncated = false;
        this.onTextTruncateChange?.(false);
      }
    }
    if (reuse) this.stats.bytes = this.geo.bytes;
    else this.load(scene, plan);
    if (this.sel) this.highlightChanged('sel');
    if (this.lineHl) this.highlightChanged('line');
    this.stats.upload = performance.now() - t;
    if (!keepView) this.fit(); else this.frame();
  }

  clear() {
    this.mixedFrame = null;
    this.rgbaSurface?.dispose();
    this.rgbaTexts = null;
    this.rgbaTextsTruncated = false;
    this.rgbaTextsScope = '';
    if (this.textsTruncated) {
      this.textsTruncated = false;
      this.onTextTruncateChange?.(false);
    }
    this.pool?.clear();
    this.lastFrame = this.lastBgFrame = null;
    this.release();
    this.scene = null; this.sel = null; this.lineHl = null;
    this.onSelectionChange?.(null);
    this.res = null;
    this.stylesChanged();
    this.blinkClock();
    this.visibleNodes = null; this.drawnNodes = null;
    this.frame();
  }

  // The resolved styles of the scene shown (viewer/styles/resolve.js).
  setStyles(res) {
    this.mixedFrame = null;
    this.vectorNodes = this.pickNodes = null;
    this.res = res;
    this.entryVis = res.entries.map(e => !e.disabled && e.visible);
    computeLayerVis(this);
    this.reconcile();
    this.stylesChanged();
    this.blinkClock();
    this.frame();
  }

  // RGBA snapshots use beat zero. A display timer must never invalidate
  // geometry, even during center replacement or surround prefetch.
  blinkClock() {
    const any = !this.scene?.rgbaMode && this.res?.passes.some(p =>
      p.blink && this.entryVis[p.entry] && p.layers.length &&
      (p.shapes && (p.blink.fill || p.blink.frame || p.blink.cross) ||
       p.texts && p.text?.visible !== false && p.blink.text));
    if (!any) {
      if (this.blinkTimer != null) clearInterval(this.blinkTimer);
      this.blinkTimer = null;
      this.tick = 0;
    } else if (this.blinkTimer == null) {
      this.blinkTimer = setInterval(() => {
        if (this.scene?.rgbaMode) return;
        const was = lit(this.tick++);
        if (lit(this.tick) !== was) this.frame();
      }, BEAT_MS);
    }
  }

  setObjectFilter(filter) {
    const prevKey = this.scene ? renderFilterKey(effectiveObjectFilter(this.scene, this.objectFilter)) : '';
    this.objectFilter = createObjectFilter(filter);
    this.hideFindings = !this.objectFilter.assertions;
    this.mixedFrame = null;
    this.vectorNodes = this.pickNodes = null;
    this.visibleNodes = this.drawnNodes = null;
    const nextKey = this.scene ? renderFilterKey(effectiveObjectFilter(this.scene, this.objectFilter)) : '';
    if (this.scene?.rgbaMode && nextKey !== prevKey) {
      this.rgbaTexts = null;
      this.rgbaTextsTruncated = false;
      this.rgbaTextsScope = '';
    }
    this.objectFilterChanged?.();
    if (this.scene) {
      this.reconcile();
      this.frame();
    }
  }

  shapeFilterKeep(scene) {
    const f = effectiveObjectFilter(scene, this.objectFilter);
    if (f.shapes && f.pins) return null;
    const keep = new Map();
    if (!f.shapes && !f.pins) return keep;
    const structs = scene?.structs;
    if (!structs) return null;
    let hasPinMeta = false;
    for (const s of structs) {
      if (s?.pinRanges?.length) {
        hasPinMeta = true;
        break;
      }
    }
    if (!hasPinMeta) return f.shapes ? null : keep;
    structs.forEach((s, si) => {
      if (!s) return;
      if (!s.pinRanges?.length) {
        if (f.shapes) keep.set(si, { has: () => true });
        return;
      }
      keep.set(si, { has: (el) => allowsOwnElement(f, s, el, false) });
    });
    return keep;
  }

  setFixedTextSize(on) {
    const next = !!on;
    if (this.fixedTextSize === next) return;
    this.fixedTextSize = next;
    this.mixedFrame = null;
    if (!this.scene) return;
    if (this.scene.rgbaMode) this.drawOverlayOnly();
    else this.frame();
  }

  setTextSettings(next) {
    const norm = normalizeTextSettings(next);
    if (textSettingsKey(this.textSettings) === textSettingsKey(norm)) return;
    this.textSettings = norm;
    this.mixedFrame = null;
    if (!this.scene) return;
    if (this.scene.rgbaMode) this.drawOverlayOnly();
    else this.frame();
  }

  setRgbaTexts(items, truncated = false, scopeKey = '') {
    this.rgbaTexts = Array.isArray(items) && items.length ? items : null;
    this.rgbaTextsTruncated = !!truncated;
    this.rgbaTextsScope = this.rgbaTexts ? String(scopeKey || '') : '';
    if (this.scene?.rgbaMode) this.drawOverlayOnly();
  }

  measureTextWidth(text, fontPx, fontFamily) {
    if (!text) return 0;
    const ctx = this.ctx;
    if (ctx && typeof ctx.measureText === 'function') {
      const f = fontString(fontPx, fontFamily);
      if (ctx.font !== f) ctx.font = f;
      const w = ctx.measureText(text)?.width;
      if (Number.isFinite(w) && w > 0) return w;
    }
    return text.length * fontPx * 0.62;
  }

  // Switch entry `ei` on or off: what is drawn, and which layers can be picked.
  setEntryVisible(ei, on) {
    if (this.res?.entries?.[ei]?.disabled) on = false;
    this.entryVis[ei] = on;
    this.syncVisibility();
  }

  syncVisibility() {
    this.blinkClock();
    this.vectorNodes = this.pickNodes = null;
    computeLayerVis(this);
    this.reconcile();
    this.frame();
  }

  // Instance picks and source references have no layer of their own.
  // Use the union of still-pickable descendants, including bitmap-only cells.
  visibleNode(si) {
    if (!this.visibleNodes) {
      this.visibleNodes=new Map();
      const tv = this.textPickVis ?? this.vis;
      this.visiblePairs=new Set(this.scene.layers.filter((_,i)=>this.vis[i] || tv[i]).map(l=>String(l.ld)));
    }
    if (!this.visibleNodes.has(si)) {
      const s=this.scene.structs[si];
      if (!s) return false;
      const tv = this.textPickVis ?? this.vis;
      // laylark-scene/1 stores layer indices directly on geometry and texts.
      const own=s.physical
        ? Array.from(s.physical.values()).some(set=>Array.from(set).some(ld=>this.visiblePairs.has(ld)))
        : s.layers.some(l=>this.vis[l.l]) || s.texts.some(t=>tv[t[0]]);
      const diskVis = s.refsOnDisk && (s.diskLayers
        ? Array.from(s.diskLayers).some(ld => this.visiblePairs.has(ld))
        : this.visiblePairs.size > 0);
      this.visibleNodes.set(
        si,
        own || diskVis || s.refs.some(r => this.visibleNode(r.s)) ||
          !!s.virtualFlattens?.some(vf => this.visibleNode(vf.donor))
      );
    }
    return this.visibleNodes.get(si);
  }

  // Drawing visibility of a structure (for LOD / depth boxes), independent of `selectable`.
  // Falls back to `visibleNode()` when no resolved style table (`res.passes`) is installed.
  drawnNode(si) {
    const r = this.res;
    if (!r?.passes) return this.visibleNode(si);
    if (!this.drawnNodes) {
      this.drawnNodes = new Map();
      this.drawnShapeLayers = this.scene.layers.map((_, li) =>
        r.passes.some(p => p.shapes && p.layers.includes(li) && !r.entries?.[p.entry]?.disabled && this.entryVis[p.entry] &&
          (p.fill != null || p.frame != null || p.cross != null))
      );
      this.drawnTextLayers = this.scene.layers.map((_, li) => !!this.textVis?.[li]);
      this.drawnPairs = new Set(
        this.scene.layers
          .filter((_, i) => this.drawnShapeLayers[i] || this.drawnTextLayers[i])
          .map(l => String(l.ld))
      );
    }
    if (!this.drawnNodes.has(si)) {
      const s = this.scene.structs[si];
      if (!s) return false;
      const own = s.physical
        ? Array.from(s.physical.values()).some(set => Array.from(set).some(ld => this.drawnPairs.has(ld)))
        : s.layers.some(l => this.drawnShapeLayers[l.l]) || s.texts.some(t => this.drawnTextLayers[t[0]]);
      const diskDrawn = s.refsOnDisk && (s.diskLayers
        ? Array.from(s.diskLayers).some(ld => this.drawnPairs.has(ld))
        : this.drawnPairs.size > 0);
      this.drawnNodes.set(
        si,
        own || diskDrawn || s.refs.some(r => this.drawnNode(r.s)) ||
          !!s.virtualFlattens?.some(vf => this.drawnNode(vf.donor))
      );
    }
    return this.drawnNodes.get(si);
  }

  relDepthOf(target) {
    if (target?.relDepth != null) return target.relDepth;
    const p = target?.path;
    if (!p?.length) return 0;
    return p[0]?.si != null && p[0]?.ri == null ? p.length - 1 : p.length;
  }

  withinDepth(target) {
    if (this.maxDepth == null) return true;
    const d = this.relDepthOf(target);
    const isInst = target?.kind ? (target.kind === 'inst' || target.kind === 'box') : target?.el == null;
    const limit = this.maxDepth;
    return isInst ? d <= limit : d < limit;
  }

  visibleHit(hit) {
    if (!hit || !this.withinDepth(hit)) return false;
    const {si,el,li,kind,layers,path} = hit;
    const f = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    const isInst = kind ? (kind === 'inst' || kind === 'box') : el == null;
    if (f && Array.isArray(path) && path.length) {
      const baseStart = path[0]?.ri == null && path[0]?.child == null ? 1 : 0;
      let start = baseStart;
      if (hit.relDepth != null) {
        start = Math.max(baseStart, path.length - hit.relDepth);
      } else if (this.context?.path?.length) {
        const ctxSteps = this.context.path.length - (this.context.path[0]?.ri == null ? 1 : 0);
        start = Math.min(path.length, baseStart + ctxSteps);
      }
      for (let i = start; i < path.length; i++) {
        const step = path[i];
        const childSi = step?.child ?? (step?.si != null && step?.ri != null ? this.scene?.structs?.[step.si]?.refs?.[step.ri]?.s : null);
        if (childSi == null) continue;
        const mode = childDisplayMode(this.scene, f, childSi);
        if (mode === 'hide') return false;
        const isLast = i === path.length - 1;
        if (mode === 'frame' && (!isInst || !isLast)) return false;
      }
    }
    if (isInst) return this.visibleNode(si);
    const isText = kind === 'text';
    if (f && !allowsHitElement(f, this.scene, si, el, isText)) return false;
    const pickVis = isText ? (this.textPickVis?.length === this.scene.layers?.length ? this.textPickVis : this.vis) : this.vis;
    if (li!=null) return !!pickVis[li];
    const ld=this.scene.structs[si]?.elements?.[el]?.ld;
    if (ld!=null) return this.scene.layers.some((l,i)=>pickVis[i] && String(l.ld)===ld);
    if (Array.isArray(layers) && layers.length) {
      return layers.some(pair => {
        const key = String(pair);
        return this.scene.layers.some((l,i)=>pickVis[i] && String(l.ld)===key);
      });
    }
    return this.visibleNode(si);
  }

  dimModeFor(reason) {
    return resolveDimMode(this.dimSettings, reason);
  }

  dimStrength() {
    return resolveDimStrength(this.dimSettings);
  }

  // Compute exact per-element local boxes from assembled vector layers/texts
  // when compact `/inventory` leaves `s.elements` empty, AND compute unresolved
  // visible matches (e.g. tile-only layers) without early-returning or expanding
  // large OrdinalMatcher intervals.
  compactElementBoxes(s, ids, visibleLayers) {
    const boxes = new Map();
    const assembledLayerKeys = new Set();
    const assembledMatchedIds = new Map();
    const extend = (id, x0, y0, x1, y1) => {
      const prev = boxes.get(id);
      if (!prev) boxes.set(id, [Math.min(x0, x1), Math.min(y0, y1), Math.max(x0, x1), Math.max(y0, y1)]);
      else {
        if (x0 < prev[0]) prev[0] = x0;
        if (x1 < prev[0]) prev[0] = x1;
        if (y0 < prev[1]) prev[1] = y0;
        if (y1 < prev[1]) prev[1] = y1;
        if (x0 > prev[2]) prev[2] = x0;
        if (x1 > prev[2]) prev[2] = x1;
        if (y0 > prev[3]) prev[3] = y0;
        if (y1 > prev[3]) prev[3] = y1;
      }
    };
    const hasId = (id) => {
      if (ids.has(id)) return true;
      if (typeof id === 'number') return ids.has(String(id));
      if (typeof id === 'string' && !ids.isOrdinalMatcher) {
        const n = Number(id);
        return Number.isSafeInteger(n) && ids.has(n);
      }
      return false;
    };
    const ef = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    const allowShapes = !ef || ef.shapes || ef.pins;
    const allowText = !ef || ef.text;
    const ownKey = (ownEl) => {
      const k = ownElToGdsKey(s, ownEl);
      return typeof k === 'number' && !ids.has(k) && ids.has(String(k)) ? String(k) : k;
    };
    if (allowShapes) for (const layer of s?.layers ?? []) {
      const ldKey = String(this.scene.layers[layer.l]?.ld ?? '');
      if (ldKey) assembledLayerKeys.add(ldKey);
      const isVis = visibleLayers.has(ldKey);
      if (layer.rectElArr && layer.rectsArr) {
        const a = layer.rectsArr, els = layer.rectElArr;
        for (let i = 0; i < els.length; i++) {
          if (ef && !allowsOwnElement(ef, s, els[i], false)) continue;
          const key = ownKey(els[i]);
          if (!hasId(key)) continue;
          assembledMatchedIds.set(key, ldKey);
          if (!isVis) continue;
          const k = i * 4;
          extend(key, a[k], a[k + 1], a[k + 2], a[k + 3]);
        }
      }
      if (layer.triElArr && layer.trisArr) {
        const a = layer.trisArr, els = layer.triElArr;
        for (let i = 0; i < els.length; i++) {
          if (ef && !allowsOwnElement(ef, s, els[i], false)) continue;
          const key = ownKey(els[i]);
          if (!hasId(key)) continue;
          assembledMatchedIds.set(key, ldKey);
          if (!isVis) continue;
          const k = i * 6;
          extend(key, Math.min(a[k], a[k + 2], a[k + 4]), Math.min(a[k + 1], a[k + 3], a[k + 5]),
            Math.max(a[k], a[k + 2], a[k + 4]), Math.max(a[k + 1], a[k + 3], a[k + 5]));
        }
      }
      if (layer.edgeElArr && layer.edgesArr) {
        const a = layer.edgesArr, els = layer.edgeElArr;
        for (let i = 0; i < els.length; i++) {
          if (ef && !allowsOwnElement(ef, s, els[i], false)) continue;
          const key = ownKey(els[i]);
          if (!hasId(key)) continue;
          assembledMatchedIds.set(key, ldKey);
          if (!isVis) continue;
          const k = i * 4;
          extend(key, a[k], a[k + 1], a[k + 2], a[k + 3]);
        }
      }
    }
    if (allowText) for (const txt of s?.texts ?? []) {
      const ldKey = String(this.scene.layers[txt[0]]?.ld ?? '');
      if (ldKey) assembledLayerKeys.add(ldKey);
      if (ef && !allowsOwnElement(ef, s, txt[4], true)) continue;
      const key = ownKey(txt[4]);
      if (!hasId(key)) continue;
      assembledMatchedIds.set(key, ldKey);
      if (!visibleLayers.has(ldKey)) continue;
      extend(key, txt[1], txt[2], txt[1], txt[2]);
    }
    let virtualUnresolved = 0;
    let virtualFallback = null;
    if ((allowShapes || allowText) && s?.virtualFlattens?.length) {
      const extendVf = (id, b, mat) => {
        const tb = xbox(mat, b);
        extend(id, tb[0], tb[1], tb[2], tb[3]);
      };
      const vstack = [];
      for (let i = s.virtualFlattens.length - 1; i >= 0; i--) {
        const vf = s.virtualFlattens[i];
        const vfFirst = BigInt(vf.first), vfEnd = vfFirst + BigInt(vf.count);
        if (ids?.isOrdinalMatcher) {
          let hits = false;
          for (const [a, b] of ids.ranges) {
            if (a < vfEnd && b > vfFirst) { hits = true; break; }
          }
          if (!hits) continue;
        }
        vstack.push({ vf, parentM: IDENT, chain: [] });
      }
      while (vstack.length) {
        const { vf, parentM, chain } = vstack.pop();
        const donor = this.scene?.structs?.[vf.donor];
        if (!donor) continue;
        const nextM = mul(parentM, vf.m);
        const nextChain = chain.concat([{ vf, first: BigInt(vf.first) }]);
        let donorMatchedAny = false;
        if (allowShapes) for (const layer of donor.layers ?? []) {
          const ldKey = String(this.scene.layers[layer.l]?.ld ?? '');
          const isVis = visibleLayers.has(ldKey);
          if (layer.rectElArr && layer.rectsArr) {
            const a = layer.rectsArr, els = layer.rectElArr;
            for (let i = 0; i < els.length; i++) {
              if (ef && !allowsOwnElement(ef, donor, els[i], false)) continue;
              const pid = mapVirtualOwnOrdinal(donor, nextChain, els[i]);
              if (pid == null) continue;
              const key = String(pid);
              if (!hasId(key)) continue;
              donorMatchedAny = true;
              assembledMatchedIds.set(key, ldKey);
              if (!isVis) continue;
              const k = i * 4;
              extendVf(key, [a[k], a[k + 1], a[k + 2], a[k + 3]], nextM);
            }
          }
          if (layer.triElArr && layer.trisArr) {
            const a = layer.trisArr, els = layer.triElArr;
            for (let i = 0; i < els.length; i++) {
              if (ef && !allowsOwnElement(ef, donor, els[i], false)) continue;
              const pid = mapVirtualOwnOrdinal(donor, nextChain, els[i]);
              if (pid == null) continue;
              const key = String(pid);
              if (!hasId(key)) continue;
              donorMatchedAny = true;
              assembledMatchedIds.set(key, ldKey);
              if (!isVis) continue;
              const k = i * 6;
              extendVf(key, [
                Math.min(a[k], a[k + 2], a[k + 4]), Math.min(a[k + 1], a[k + 3], a[k + 5]),
                Math.max(a[k], a[k + 2], a[k + 4]), Math.max(a[k + 1], a[k + 3], a[k + 5])
              ], nextM);
            }
          }
          if (layer.edgeElArr && layer.edgesArr) {
            const a = layer.edgesArr, els = layer.edgeElArr;
            for (let i = 0; i < els.length; i++) {
              if (ef && !allowsOwnElement(ef, donor, els[i], false)) continue;
              const pid = mapVirtualOwnOrdinal(donor, nextChain, els[i]);
              if (pid == null) continue;
              const key = String(pid);
              if (!hasId(key)) continue;
              donorMatchedAny = true;
              assembledMatchedIds.set(key, ldKey);
              if (!isVis) continue;
              const k = i * 4;
              extendVf(key, [a[k], a[k + 1], a[k + 2], a[k + 3]], nextM);
            }
          }
        }
        if (allowText) for (const txt of donor.texts ?? []) {
          if (ef && !allowsOwnElement(ef, donor, txt[4], true)) continue;
          const ldKey = String(this.scene.layers[txt[0]]?.ld ?? '');
          const pid = mapVirtualOwnOrdinal(donor, nextChain, txt[4]);
          if (pid == null) continue;
          const key = String(pid);
          if (!hasId(key)) continue;
          donorMatchedAny = true;
          assembledMatchedIds.set(key, ldKey);
          if (!visibleLayers.has(ldKey)) continue;
          extendVf(key, [txt[1], txt[2], txt[1], txt[2]], nextM);
        }
        if (!donorMatchedAny && !donor.layers?.length && !donor.texts?.length && donor.physical?.size) {
          let hasVis = false;
          for (const pairs of donor.physical.values()) {
            for (const ld of pairs) if (visibleLayers.has(ld)) { hasVis = true; break; }
            if (hasVis) break;
          }
          if (hasVis) {
            virtualUnresolved++;
            const db = donor.ownBbox ?? donor.bbox;
            if (db) {
              const tb = xbox(nextM, db);
              if (!virtualFallback) virtualFallback = tb;
              else {
                if (tb[0] < virtualFallback[0]) virtualFallback[0] = tb[0];
                if (tb[1] < virtualFallback[1]) virtualFallback[1] = tb[1];
                if (tb[2] > virtualFallback[2]) virtualFallback[2] = tb[2];
                if (tb[3] > virtualFallback[3]) virtualFallback[3] = tb[3];
              }
            }
          }
        }
        if (donor.virtualFlattens?.length) {
          for (let i = donor.virtualFlattens.length - 1; i >= 0; i--) {
            vstack.push({ vf: donor.virtualFlattens[i], parentM: nextM, chain: nextChain });
          }
        }
      }
    }

    let unresolvedVisible = 0;
    let truncated = !!ids?.truncated;
    const MAX_SCAN = 100000;

    if (Array.isArray(s?.layerRuns)) {
      const visibleLayerIndices = new Set();
      for (let i = 0; i < (this.scene?.layers?.length ?? 0); i++) {
        if (visibleLayers.has(String(this.scene.layers[i].ld))) visibleLayerIndices.add(i);
      }
      let totalVisible = 0;
      if (ids?.isOrdinalMatcher) {
        totalVisible = countVisibleInLayerRuns(ids.ranges, ids.exclude, s.layerRuns, visibleLayerIndices);
      } else {
        const runs = s.layerRuns;
        let scanned = 0;
        for (const id of ids) {
          if (++scanned > MAX_SCAN) { truncated = true; break; }
          let n;
          try { n = BigInt(id); } catch { continue; }
          let lo = 0, hi = runs.length - 1;
          while (lo <= hi) {
            const mid = (lo + hi) >> 1;
            const [r0, r1, li] = runs[mid];
            if (n < r0) hi = mid - 1;
            else if (n >= r1) lo = mid + 1;
            else {
              if (visibleLayerIndices.has(li)) totalVisible++;
              break;
            }
          }
        }
      }
      unresolvedVisible = Math.max(0, totalVisible - boxes.size);
    } else {
      const rs = s?.ranges;
      if (Array.isArray(rs) && rs.length && s.physical) {
        const tiledLayers = new Set((this.scene?.tiles ?? []).map(t => String(this.scene.layers[t.l]?.ld ?? '')));
        const pageHasUnassembledVisible = (pageIdx) => {
          const pairs = s.physical.get(pageIdx);
          if (!pairs) return false;
          for (const ld of pairs) {
            if (!visibleLayers.has(ld)) continue;
            const delivered = s.vectorPages?.get(ld)?.has(pageIdx) || (assembledLayerKeys.has(ld) && !tiledLayers.has(ld));
            if (!delivered) return true;
          }
          return false;
        };
        const pageOf = (n) => {
          let lo = 0, hi = rs.length - 1;
          while (lo <= hi) {
            const mid = (lo + hi) >> 1;
            const first = BigInt(rs[mid][0]), last = BigInt(rs[mid][1]);
            if (n < first) hi = mid - 1;
            else if (n > last) lo = mid + 1;
            else return mid;
          }
          return -1;
        };
        if (ids?.isOrdinalMatcher) {
          const activePages = new Set();
          let bigUnresolved = 0n;
          let ri = 0, pi = 0;
          const ranges = ids.ranges;
          while (ri < ranges.length && pi < rs.length) {
            const [a, b] = ranges[ri];
            const first = BigInt(rs[pi][0]), end = BigInt(rs[pi][1]) + 1n;
            const lo = a > first ? a : first;
            const hi = b < end ? b : end;
            if (lo < hi && pageHasUnassembledVisible(pi)) {
              activePages.add(pi);
              bigUnresolved += hi - lo;
            }
            if (b <= end) ri++;
            else pi++;
          }
          if (activePages.size && bigUnresolved > 0n) {
            const accounted = new Set();
            const subtractIfActive = (id) => {
              if (accounted.has(id)) return;
              let n;
              try { n = BigInt(id); } catch { return; }
              if (!rangeContains(ranges, n)) return;
              const pg = pageOf(n);
              if (pg >= 0 && activePages.has(pg) && bigUnresolved > 0n) {
                accounted.add(id);
                bigUnresolved -= 1n;
              }
            };
            for (const id of ids.exclude ?? []) subtractIfActive(id);
            for (const id of assembledMatchedIds.keys()) subtractIfActive(id);
            if (ids.resolvedLayers) {
              for (const [id, ld] of ids.resolvedLayers) {
                if (!visibleLayers.has(ld)) subtractIfActive(id);
              }
            }
          }
          unresolvedVisible = bigUnresolved > BigInt(Number.MAX_SAFE_INTEGER)
            ? Number.MAX_SAFE_INTEGER
            : Number(bigUnresolved);
        } else {
          let scanned = 0;
          for (const id of ids) {
            if (assembledMatchedIds.has(id)) continue;
            if (++scanned > MAX_SCAN) { truncated = true; break; }
            if (ids.resolvedLayers?.has(id)) {
              if (visibleLayers.has(ids.resolvedLayers.get(id))) unresolvedVisible++;
              continue;
            }
            let n;
            try { n = BigInt(id); } catch { continue; }
            const ownOrd = s?.virtualFlattens?.length ? gdsToOwnOrdinal(s, n) : n;
            if (ownOrd == null) continue;
            const pg = pageOf(ownOrd);
            if (pg >= 0 && pageHasUnassembledVisible(pg)) unresolvedVisible++;
          }
        }
      }
    }
    if (virtualUnresolved > 0) unresolvedVisible += virtualUnresolved;
    const ownFallback = unresolvedVisible > virtualUnresolved ? (s?.ownBbox ?? s?.bbox ?? null) : null;
    const fallbackBox = ownFallback && virtualFallback
      ? [
          Math.min(ownFallback[0], virtualFallback[0]),
          Math.min(ownFallback[1], virtualFallback[1]),
          Math.max(ownFallback[2], virtualFallback[2]),
          Math.max(ownFallback[3], virtualFallback[3])
        ]
      : (ownFallback ?? virtualFallback ?? (unresolvedVisible > 0 ? (s?.ownBbox ?? s?.bbox ?? null) : null));
    return { boxes, fallbackBox, visibleCount: boxes.size + unresolvedVisible, unresolvedVisible, truncated };
  }

  hasHighlight() {
    return !!((this.sel && !this.sel.diskPlacement) || (this.lineHl && (this.lineHl.structs.size || this.lineHl.refs.size)));
  }

  highlightMatcherOverlaps(els, first, count) {
    const end = first + count;
    if (els.isOrdinalMatcher) {
      for (const [a, b] of els.ranges) if (a < end && b > first) return true;
      return false;
    }
    if (els._sources) {
      return els._sources.some(src => this.highlightMatcherOverlaps(src, first, count));
    }
    if (typeof els[Symbol.iterator] === 'function') {
      for (const id of els) {
        let n;
        try { n = BigInt(id); } catch { continue; }
        if (n >= first && n < end) return true;
      }
      return false;
    }
    return true;
  }

  expandHighlightTargets(si, els, ms, emit) {
    const S = this.scene?.structs;
    const s = S?.[si];
    const ef = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    if (ef && !ef.shapes && !ef.pins) return;
    const filterShape = ef && (!ef.shapes || !ef.pins);
    const wrapOwn = (targetStruct, matcher) =>
      filterShape
        ? {
            size: matcher.size,
            has: (ownEl) => allowsOwnElement(ef, targetStruct, ownEl, false) && matcher.has(ownEl)
          }
        : matcher;
    if (!s?.virtualFlattens?.length) {
      emit(si, wrapOwn(s, els), ms);
      return;
    }
    const hasGds = (key) => {
      if (els.has(key)) return true;
      if (typeof key === 'number') return els.has(String(key));
      if (typeof key === 'string' && !els.isOrdinalMatcher) {
        const n = Number(key);
        return Number.isSafeInteger(n) && els.has(n);
      }
      return false;
    };
    emit(si, wrapOwn(s, {
      size: els.size,
      has: (ownEl) => hasGds(ownElToGdsKey(s, ownEl))
    }), ms);
    const vstack = [];
    for (let i = s.virtualFlattens.length - 1; i >= 0; i--) {
      const vf = s.virtualFlattens[i];
      const vfFirst = BigInt(vf.first), vfCount = BigInt(vf.count);
      if (!this.highlightMatcherOverlaps(els, vfFirst, vfCount)) continue;
      vstack.push({ vf, parentM: IDENT, chain: [] });
    }
    while (vstack.length) {
      const { vf, parentM, chain } = vstack.pop();
      const donor = S[vf.donor];
      if (!donor) continue;
      const nextM = mul(parentM, vf.m);
      const nextChain = chain.concat([{ vf, first: BigInt(vf.first) }]);
      const donorMs = ms ? ms.map(m => mul(m, nextM)) : null;
      emit(vf.donor, wrapOwn(donor, {
        size: els.size,
        has: (donorOwnEl) => {
          const hostKey = mapVirtualOwnOrdinal(donor, nextChain, donorOwnEl);
          return hostKey != null && hasGds(hostKey);
        }
      }), donorMs);
      if (donor.virtualFlattens?.length) {
        for (let i = donor.virtualFlattens.length - 1; i >= 0; i--) {
          vstack.push({ vf: donor.virtualFlattens[i], parentM: nextM, chain: nextChain });
        }
      }
    }
  }

  // Segment-local highlight matchers keyed by owning geometry structure index, translating
  // host GDS ordinals into own-segment ordinals and virtual-flatten donor segment ordinals.
  highlightStructMatchers() {
    const raw = new Map();
    const merge = (a, b) => {
      if (!a) return b;
      return {
        size: (a.size || 0) + (b.size || 0),
        _sources: [...(a._sources ?? [a]), ...(b._sources ?? [b])],
        has: (id) => a.has(id) || b.has(id)
      };
    };
    if (this.lineHl?.structs?.size) {
      for (const [si, els] of this.lineHl.structs) {
        if (els?.size) raw.set(si, els.isOrdinalMatcher ? els : new Set(els));
      }
    }
    if (this.sel?.els?.size) {
      const selSet = new Set(this.sel.els);
      raw.set(this.sel.si, merge(raw.get(this.sel.si), selSet));
    }
    const out = new Map();
    for (const [si, els] of raw) {
      this.expandHighlightTargets(si, els, null, (targetSi, matcher) => {
        out.set(targetSi, merge(out.get(targetSi), matcher));
      });
    }
    return out;
  }

  highlightElements(f) {
    const out = [];
    if (this.lineHl?.structs?.size) {
      for (const [si, els] of this.lineHl.structs) {
        const ms = f.inst.get(si);
        if (ms?.length && els?.size) {
          this.expandHighlightTargets(si, els, ms, (targetSi, matcher, targetMs) => {
            out.push([targetSi, matcher, targetMs]);
          });
        }
      }
    }
    if (this.sel?.els?.size && this.sel.m) {
      this.expandHighlightTargets(this.sel.si, this.sel.els, [this.sel.m], (targetSi, matcher, targetMs) => {
        out.push([targetSi, matcher, targetMs]);
      });
    }
    return out;
  }

  reconcile() {
    this.visibleNodes=null;
    this.drawnNodes=null;
    if (!this.sel || this.visibleHit(this.sel)) return;
    this.select(null);
    this.onDeselect?.();
  }

  // the colour, visibility, size, unit and font of texts on scene layer `li`
  textStyle(li) {
    const r = this.res, l = r?.layers?.[li];
    if (!l) return {color: '#808080', visible: true, size: null, unit: 'px', font: null};
    const E = r.entries;
    if (Array.isArray(r.passes)) {
      const ps = Array.isArray(l.passes)
        ? l.passes
        : r.passes.reduce((acc, p, k) => { if (p?.layers?.includes(li)) acc.push(k); return acc; }, []);
      const live = ps.filter(k => {
        const p = r.passes[k];
        return p && !E?.[p.entry]?.disabled && this.entryVis[p.entry];
      });
      const chosen = live.find(k => r.passes[k].texts && r.passes[k].text?.visible !== false)
        ?? live.find(k => r.passes[k].texts)
        ?? live.find(k => r.passes[k].shapes);
      if (chosen == null) {
        return {
          color: hex(l.text?.color ?? 0x808080),
          visible: false,
          size: l.text?.size ?? null,
          unit: l.text?.unit ?? 'px',
          font: l.text?.font ?? null
        };
      }
      const p = r.passes[chosen];
      const t = p.text;
      let c = t ? t.color : 0x808080;
      if (p.blink?.text && !lit(this.tick)) {
        const b = rgba(cssColor('--canvas', '#f7f8fb'), 1).map(x => Math.round(x * 255));
        c = dimmed(c, (b[0] << 16) | (b[1] << 8) | b[2]);
      }
      return {
        color: hex(c),
        visible: !!(p.texts && t && t.visible !== false),
        size: t ? (t.size ?? null) : null,
        unit: t ? (t.unit ?? 'px') : 'px',
        font: t ? (t.font ?? null) : null
      };
    }
    const shown = Array.isArray(l.entries) ? l.entries.some(e => !E?.[e]?.disabled && this.entryVis[e]) : true;
    if (!l.text) {
      return { color: '#808080', visible: shown, size: null, unit: 'px', font: null };
    }
    let c = l.text.color ?? 0x808080;
    if (l.text.blink && !lit(this.tick)) {
      const b = rgba(cssColor('--canvas', '#f7f8fb'), 1).map(x => Math.round(x * 255));
      c = dimmed(c, (b[0] << 16) | (b[1] << 8) | b[2]);
    }
    return {
      color: hex(c),
      visible: shown && l.text.visible !== false,
      size: l.text.size ?? null,
      unit: l.text.unit ?? 'px',
      font: l.text.font ?? null
    };
  }

  hitTestVectorText(s, t, m, px, py, scale, tolPx = 4, lx = t[1], ly = t[2]) {
    const ts = this.textStyle(t[0]);
    if (!ts.visible) return false;
    const spec = resolveTextRenderSpec({
      m,
      lx,
      ly,
      text: t[3],
      attrs: t[5] ?? null,
      style: ts,
      scale,
      dbuUm: this.scene?.dbuUm,
      fixedSize: this.fixedTextSize,
      textSettings: this.textSettings
    });
    if (spec.tooSmall) return false;
    const tx = (spec.wx - px) * scale;
    const ty = -(spec.wy - py) * scale;
    const obb = computeTextObb(spec, tx, ty, (str, fpx, fam) => this.measureTextWidth(str, fpx, fam));
    return hitTestTextObb(obb, 0, 0, Math.max(3, tolPx));
  }

  pickRgbaTexts(box, mode = 'through', opts = null) {
    if (!this.scene?.rgbaMode || !this.rgbaTexts?.length) return [];
    const objFilter = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    if (objFilter && !objFilter.text) return [];
    const px = (box[0] + box[2]) / 2;
    const py = (box[1] + box[3]) / 2;
    const scale = this.view.s > 0 ? this.view.s : 1;
    const tolPx = Math.max(3, Math.max(box[2] - box[0], box[3] - box[1]) * scale / 2);
    const layerIndexByLd = new Map();
    for (let li = 0; li < this.scene.layers.length; li++) {
      const ld = this.scene.layers[li]?.ld;
      if (ld) layerIndexByLd.set(ld[0] + '/' + ld[1], li);
    }
    const textVisArr = opts?.ignoreSelectable
      ? (this.textVis?.length === this.scene.layers?.length ? this.textVis : this.vis)
      : (this.textPickVis?.length === this.scene.layers?.length ? this.textPickVis : this.vis);
    const out = [];
    for (const it of this.rgbaTexts) {
      const pathLen = it.path?.length ?? 0;
      if (mode === 'level' && this.maxDepth !== 0 && pathLen > 0) continue;
      if (!this.withinDepth({ kind: 'text', relDepth: pathLen })) continue;
      const li = layerIndexByLd.get(it.layer[0] + '/' + it.layer[1]);
      if (li == null || !textVisArr[li]) continue;
      const ts = this.textStyle(li);
      if (!ts.visible) continue;
      const spec = resolveTextRenderSpec({
        m: it.m,
        lx: it.local[0],
        ly: it.local[1],
        text: it.text,
        attrs: it.attrs ?? null,
        style: ts,
        scale,
        dbuUm: this.scene?.dbuUm,
        fixedSize: this.fixedTextSize,
        textSettings: this.textSettings
      });
      if (spec.tooSmall) continue;
      const tx = (spec.wx - px) * scale;
      const ty = -(spec.wy - py) * scale;
      const obb = computeTextObb(spec, tx, ty, (str, fpx, fam) => this.measureTextWidth(str, fpx, fam));
      if (hitTestTextObb(obb, 0, 0, tolPx)) {
        out.push({
          root: it.root,
          node: it.node,
          ordinal: it.ordinal,
          kind: 'text',
          path: it.path ?? [],
          layers: [it.layer],
          text: it.text,
          attrs: it.attrs ?? null,
          local: it.local,
          m: it.m
        });
      }
    }
    return out;
  }

  // Show structure `si` alone (null: the roots); fit unless `keepView`. Optional `context`
  // restores an active in-place descend scope without an intermediate un-dimmed frame.
  setRoot(si, keepView, context = null) {
    this.onInteraction?.();
    if (this.root !== si) {
      this.rgbaTexts = null;
      this.rgbaTextsTruncated = false;
      this.rgbaTextsScope = '';
    }
    this.root = si;
    this.context = context;
    if (keepView) this.frame(); else this.fit();
  }

  // Drill in place into the placement at the end of `path` (a pick path), or back out with
  // null. The view stays.
  setContext(path) {
    this.onInteraction?.();
    if (!path || path.length < 2) { this.context = null; this.frame(); return; }
    const last = path[path.length - 1], r = this.scene.structs[last.si].refs[last.ri];
    this.context = {path, si: r.s, m: pathMatrix(this.scene.structs, path)};
    this.frame();
  }

  // the structures shown as the current level, and the matrix that places them
  level() {
    if (this.context) return {roots: [this.context.si], m: this.context.m, path: this.context.path};
    return {roots: this.roots(), m: null, path: null};
  }

  setMarks(boxes) { this.marks = boxes || []; this.drawOverlayOnly(); }
  setRubber(r) { this.rubber = r; this.drawOverlayOnly(); }

  // Zoom to the screen rectangle (x0, y0)-(x1, y1); false when it is too small.
  zoomToBox(x0, y0, x1, y1) {
    this.onInteraction?.();
    const v = viewForBox(this.view, this.cv.clientWidth, this.cv.clientHeight, x0, y0, x1, y1);
    if (!v) return false;
    v.s = this.clampScale(v.s);
    this.view = v;
    this.frame();
    return true;
  }

  scaleBounds() {
    const W = Math.max(1, this.cv.clientWidth || 800), H = Math.max(1, this.cv.clientHeight || 600);
    // Max zoom-in: short edge of viewport >= 20 dbu; max zoom-out: >= fitScale / 32.
    const maxScale = Math.max(1, Math.min(W, H) / 20);
    const b = this.bounds();
    const fitScale = b ? Math.min(W / Math.max(b[2] - b[0], 1), H / Math.max(b[3] - b[1], 1)) * 0.92 : 1;
    const minScale = Math.max(1e-7, Math.min(fitScale / 32, maxScale));
    return [minScale, maxScale];
  }

  clampScale(s) {
    const [lo, hi] = this.scaleBounds();
    return Math.min(hi, Math.max(lo, s));
  }

  roots() { return this.root != null ? [this.root] : this.scene.roots; }

  // ---- view ------------------------------------------------------------------------------
  size(forceNativeDpr = false) {
    const W = this.cv.clientWidth, H = this.cv.clientHeight, nativeDpr = window.devicePixelRatio || 1;
    const dpr = !forceNativeDpr && this.software && this.interacting && nativeDpr > 1 ? 1 : nativeDpr;
    for (const c of [this.cv, this.ov]) {
      const w = Math.max(1, Math.round(W * dpr)), h = Math.max(1, Math.round(H * dpr));
      if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
    }
    return {W, H, dpr};
  }

  viewArea(W, H) {
    const v = this.view;
    return [v.cx - W / 2 / v.s, v.cy - H / 2 / v.s, v.cx + W / 2 / v.s, v.cy + H / 2 / v.s];
  }

  toWorld(sx, sy) {
    const v = this.view, W = this.cv.clientWidth, H = this.cv.clientHeight;
    return [(sx - W / 2) / v.s + v.cx, (H / 2 - sy) / v.s + v.cy];
  }

  bounds() {
    if (!this.scene) return null;
    const S = this.scene.structs;
    if (this.context) {
      return worldBox(S, this.context.si, this.context.m);
    }
    let b = null;
    for (const r of this.roots()) {
      const x = geomBox(S[r]);
      if (x) b = b ? [Math.min(b[0], x[0]), Math.min(b[1], x[1]), Math.max(b[2], x[2]), Math.max(b[3], x[3])] : x.slice();
    }
    return b;
  }

  fit() {
    const b = this.bounds(), W = this.cv.clientWidth || 1, H = this.cv.clientHeight || 1;
    if (b) {
      const w = Math.max(b[2] - b[0], 1), h = Math.max(b[3] - b[1], 1);
      this.view = {cx: (b[0] + b[2]) / 2, cy: (b[1] + b[3]) / 2, s: Math.min(W / w, H / h) * 0.92};
    }
    this.frame();
  }

  zoomAt(f, sx, sy, interactive = false) {
    this.onInteraction?.();
    const [wx, wy] = this.toWorld(sx, sy);
    this.view.s = this.clampScale(this.view.s * f);
    const [nx, ny] = this.toWorld(sx, sy);
    this.view.cx += wx - nx; this.view.cy += wy - ny;
    this.frame(interactive);
  }

  panBy(dx, dy) {
    this.onInteraction?.();
    this.view.cx -= dx / this.view.s; this.view.cy += dy / this.view.s;
    this.frame(!!this.dragging);
  }

  finishInteraction() {
    if (this.interacting) this.panSource = null;
    this.interacting = false;
    if (this.stageBackground != null) {
      this.cv.parentElement.style.background = this.stageBackground;
      this.stageBackground = null;
    }
    if (this.cv.style?.transform) this.cv.style.transform = '';
  }

  frame(interactive = false) {
    if (!interactive) {
      this._txDirty = true;
      this.finishInteraction();
    } else if (!this._txDirty) this.interacting = true;
    if (this.pending) return;
    this.pending = true;
    requestAnimationFrame(() => {
      if (!this.pending) return;
      this.pending = false;
      const a = this.anchor;
      if (!this.interacting || this._txDirty || !a || a.W !== this.cv.clientWidth ||
          a.H !== this.cv.clientHeight || a.nativeDpr !== (window.devicePixelRatio || 1)) {
        this.draw();
      } else if (!this.previewTransform(a)) this.paintFrame();
    });
  }

  previewTransform(a) {
    if (!this.scene || this.scene.rgbaMode || this.rubber || this.rulerState?.active ||
        !(this.software || this.kind === 'canvas2d' || this.slowFrames >= 2)) return false;
    // Reproject resident tiles (including overscan) directly on the GPU.
    if (this.gl && a.coverage && !this.scene.hasVectorContent && this.scene.tileView) return false;
    const v = this.view, scale = v.s / a.s;
    const x = (a.cx - v.cx) * v.s, y = (v.cy - a.cy) * v.s;
    if (Math.abs(x) > a.W * 0.45 || Math.abs(y) > a.H * 0.45 || scale < 0.45 || scale > 2.2) {
      this.panSource = null; // Repaint the exposed area before taking a new anchor.
      return false;
    }
    if (Array.isArray(a.renderedRects) && this.cv.parentElement) {
      this.stageBackground ??= this.cv.parentElement.style.background;
      this.cv.parentElement.style.background = 'var(--canvas-unrendered)';
    }
    this.cv.style.transformOrigin = '50% 50%';
    this.cv.style.transform = `translate(${x}px, ${y}px) scale(${scale})`;
    this.clearOverlay();
    this.drawOverlay({...a, v});
    return true;
  }

  drawOverlayOnly() {
    if (this.overlayPending) return;
    this.overlayPending = true;
    requestAnimationFrame(() => {
      this.overlayPending = false;
      this.clearOverlay();
      if (!this.scene || !this.lastFrame) return;
      const W = this.ov.clientWidth, H = this.ov.clientHeight, dpr = window.devicePixelRatio || 1;
      const w = Math.round(W*dpr), h = Math.round(H*dpr);
      if (this.ov.width !== w || this.ov.height !== h) {
        this.ov.width = w;
        this.ov.height = h;
      }
      this.drawOverlay({...this.lastFrame, W, H, dpr, v:{...this.view}});
    });
  }

  clearOverlay() {
    this.ctx.setTransform(1, 0, 0, 1, 0, 0);
    this.ctx.clearRect(0, 0, this.ov.width, this.ov.height);
  }

  // Visibility is mutable within a style. Snapshot it alongside focus and dim settings.
  frameState() {
    return {sel:this.sel, lineHl:this.lineHl, res:this.res, scene:this.scene,
      maxDepth:this.maxDepth, fixedTextSize:this.fixedTextSize,
      textSettings:textSettingsKey(this.textSettings),
      dimMode:this.dimModeFor('select'), inPlaceDimMode:this.dimModeFor('inPlace'), dimStrength:this.dimStrength(),
      objectFilter:renderFilterKey(effectiveObjectFilter(this.scene, this.objectFilter)),
      visibility:this.entryVis.join(',') + '/' + this.vis.join(',') + '/' + (this.textVis?.join(',') ?? '')};
  }

  matchesState(state) {
    const current = this.frameState();
    return state && Object.keys(current).every(k => current[k] === state[k]);
  }

  // ---- drawing ---------------------------------------------------------------------------
  // What a frame draws of `roots` placed by `m`: placements by structure, boxes, texts.
  collect(f, roots, m, basePath, allowHighlight = true, depthLimit = this.maxDepth, skipPath = null, skipRootIdx = null) {
    const S = this.scene.structs, hlRefs = allowHighlight && this.lineHl && this.lineHl.refs.size ? this.lineHl.refs : null;
    const area = this.viewArea(f.W, f.H);
    const out = Object.assign({}, f, {
      inst: new Map(), boxes: [], frameBoxes: [], depthTruncated: false, texts: [], textsTruncated: false, refBoxes: [], hlInst: null, selInst: null, hlRefInst: null
    });
    const addInst = (map, si, mm) => {
      let a = map.get(si);
      if (!a) map.set(si, a = []);
      a.push(mm);
    };
    const hlRefStarts = [];
    let include = null;
    const ordinary = this.sel?.els && this.sel.m && !['inst','box'].includes(this.sel.kind);
    const noLod = this.scene.vectorScopeComplete === true;
    const mixed = (this.scene.backdrop ?? this.scene).tiles?.length && !this.context &&
      (!this.sel || ordinary) && !this.lineHl;
    const filter = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    const hasCellFilter = filter && (filter.cells !== 'full' || filter.externalGds !== 'full');
    const childMode = hasCellFilter ? (csi) => childDisplayMode(this.scene, filter, csi) : null;
    if ((noLod || mixed) && depthLimit == null && !hasCellFilter) {
      include = this.vectorNodes ??= vectorSubtrees(S,li=>this.res ? this.res.layers[li]?.entries.some(e=>!this.res.entries?.[e]?.disabled && this.entryVis[e]) : this.vis?.[li] !== false);
    }
    out.truncated = false;
    const maxInst = noLod ? MAX_VECTOR_INST : undefined;
    const allowAnyText = !filter || filter.text !== false;
    const dbuUm = dbuFactor(this.scene?.dbuUm);
    const defaultUm = this.textSettings?.defaultSizeUm ?? DEFAULT_TEXT_SIZE_UM;
    const minHeightDbu = f.v.s > 0 ? MIN_VISIBLE_TEXT_PX / f.v.s : 0;
    const layerTextInfo = allowAnyText
      ? (this.scene.layers || []).map((_, li) => {
          const ts = this.textStyle(li);
          if (!ts.visible) return null;
          const hasStyleSize = Number.isFinite(ts.size) && ts.size > 0;
          const fixedPx = this.fixedTextSize || (hasStyleSize ? ts.unit !== 'um' : !dbuUm);
          const um = hasStyleSize && ts.unit === 'um' ? ts.size : defaultUm;
          return { fixedPx, defaultDbu: dbuUm ? um / dbuUm : um };
        })
      : null;
    const hasAnyVisibleTextLayer = !!(layerTextInfo && layerTextInfo.some(Boolean));
    const structMayDrawText = (s, mm, vfCtx) => {
      if (!hasAnyVisibleTextLayer || !s?.texts?.length) return false;
      const meta = getStructTextMeta(s);
      if (!meta) return false;
      const textM = vfCtx ? vfCtx.hostM : mm;
      const pScale = Math.hypot(textM[0], textM[1]) || 1;
      for (let i = 0; i < meta.layers.length; i++) {
        const lm = meta.layers[i];
        const info = layerTextInfo[lm.li];
        if (!info) continue;
        if (this.fixedTextSize) return true;
        if (lm.hasDefault && (info.fixedPx || info.defaultDbu * pScale >= minHeightDbu)) return true;
        if (lm.hasAbsMag) {
          const absDbu = dbuUm ? lm.maxAbsMagUm / dbuUm : lm.maxAbsMagUm;
          if (absDbu >= minHeightDbu) return true;
        }
        if (lm.maxMagUm > 0) {
          const magDbu = dbuUm ? lm.maxMagUm / dbuUm : lm.maxMagUm;
          if (magDbu * pScale >= minHeightDbu) return true;
        }
      }
      return false;
    };
    walk(S, roots, f.v.s, area, {
      noLod, include, childMode, dpr: f.dpr, maxFrameBoxes: 8000,
      onTruncate: () => { out.truncated = true; },
      inst: (si, mm, path, px, vfCtx) => {
        addInst(out.inst, si, mm);
        if (structMayDrawText(S[si], mm, vfCtx)) {
          if (out.texts.length < 4000) out.texts.push([si, mm, vfCtx]);
          else out.textsTruncated = true;
        }
      },
      box: (wb, si, _mm, _path, _depthStopped) => {
        if (!this.drawnNode(si)) return false;
        out.boxes.push(wb);
      },
      frameBox: (wb, si, _mm, _path, arrayTag, reason) => {
        if (!this.drawnNode(si)) return false;
        if (reason === 'depth') out.depthTruncated = true;
        if (out.frameBoxes.length >= 8000) return 'truncated';
        const baseName = S[si]?.name ?? '';
        out.frameBoxes.push({
          wb,
          label: arrayTag ? baseName + ' [' + arrayTag + ']' : baseName,
          external: isExternalMacro(this.scene, S[si])
        });
      },
      ref: hlRefs ? (r, wb, mm, refDepth) => {
        if (hlRefs.has(r.src) && this.visibleNode(r.s)) {
          const cMode = childMode ? childMode(r.s) : 'full';
          if (cMode === 'hide') return;
          out.refBoxes.push(wb);
          if (cMode !== 'full') return;
          const rem = depthLimit == null ? null : Math.max(0, depthLimit - (refDepth ?? 1));
          if (mm && (rem == null || rem > 0)) {
            if (!r.cols) hlRefStarts.push([r.s, mm, rem]);
            else {
              const abs = ((r.strans || 0) & 6) !== 0 || hasAbsSubtree(S, r.s);
              const cb0 = !abs ? geomBox(S[r.s]) : null;
              const ew = abs ? worldBox(S, r.s, composeRef(mm, r, 0, 0)) : null;
              if (cb0 || ew) {
                const [i0, i1, j0, j1] = abs
                  ? latticeRangeWorld(r, mm, area, ew)
                  : latticeRange(r, inverse(mm), area, cb0);
                let cap = 20000;
                for (let j = j0; j <= j1 && cap > 0; j++) {
                  for (let i = i0; i <= i1 && cap > 0; i++) {
                    hlRefStarts.push([r.s, composeRef(mm, r, i, j), rem]);
                    cap--;
                  }
                }
              }
            }
          }
        }
      } : null,
    }, false, maxInst, m || undefined, basePath, depthLimit, skipPath, skipRootIdx);
    if (!allowHighlight) return out;
    const hlInstStarts = [...hlRefStarts];
    let hasSelInst = false;
    if (this.sel && !this.sel.els && (this.sel.kind === 'inst' || this.sel.kind === 'box') && this.sel.m && S[this.sel.si]) {
      const selDepth = this.relDepthOf(this.sel);
      const selMode = selDepth > 0 && childMode ? childMode(this.sel.si) : 'full';
      const remDepth = depthLimit == null ? null : Math.max(0, depthLimit - selDepth);
      if (selMode === 'full' && (remDepth == null || remDepth > 0)) {
        hlInstStarts.push([this.sel.si, this.sel.m, remDepth]);
        hasSelInst = true;
      }
    }
    if (hlInstStarts.length) {
      out.hlInst = new Map();
      for (const [si, mm, rem] of hlInstStarts) {
        walk(S, [si], f.v.s, area, {
          noLod, childMode,
          inst: (csi, cmm) => addInst(out.hlInst, csi, cmm),
          box() {},
          frameBox() {}
        }, false, maxInst, mm, null, rem);
      }
      if (hlRefStarts.length) out.hlRefInst = out.hlInst;
      if (hasSelInst) out.selInst = out.hlInst;
    }
    return out;
  }

  coverageRects(scene) {
    return renderedRects(scene, li => {
      const entries = this.res?.layers?.[li]?.entries;
      return !entries || entries.some(i => this.entryVis[i]);
    });
  }

  // Use the live projection and placements, but the committed grid and residency.
  backdropFrame(f) {
    const old = this.scene.backdrop;
    return {...f, coverage:old.coverage, renderedRects:this.coverageRects(old), completedTiles:old.completedTiles};
  }

  // A frozen fine preview can still have a coarse grid underneath it.
  // Protect their union, leaving newly exposed margins open for Pass 1.
  *backdropRects(f, w, h) {
    for (let old=this.scene.backdrop; old; old=old.backdrop) {
      const rects = this.coverageRects(old);
      if (!old.coverage || !rects || !old.tileView) {
        yield [0,0,w,h];
        return;
      }
      yield* projectedRects(old.tileView,{...f,renderedRects:rects},w,h);
    }
  }

  // Keep the current projection, selection and geometry. The next gesture
  // frame reprojects the very same blocks the preview already uploaded.
  freezeCoverage(scene) {
    const prevScene = this.scene;
    const rgbaScopeChanged = !scene.rgbaMode || !opts?.incremental ||
      scene.recordingId !== prevScene?.recordingId ||
      scene.generation !== prevScene?.generation ||
      (scene.displayRoot ?? null) !== (prevScene?.displayRoot ?? null);
    if (!scene.rgbaMode) {
      this.rgbaSurface?.dispose();
    }
    if (rgbaScopeChanged) {
      this.rgbaTexts = null;
      this.rgbaTextsTruncated = false;
      this.rgbaTextsScope = '';
    }
    this.pool?.commit(residentLayers(scene));
    this.scene = scene;
    this.cache = this.mixedFrame = this.anchor = null;
  }

  // Borrow the canvas and backend for one paint. Never replace the live
  // scene, install geometry, or promote texture ownership for a partial frame.
  previewCoverage(scene, res, renderToken) {
    const shared = res === this.res;
    const preview = Object.assign(Object.create(this), {
      scene, res, stats:{}, onDraw:null, previewToken:renderToken,
      entryVis:shared ? this.entryVis : res.entries.map(e => !e.disabled && e.visible),
      vis:shared ? this.vis : res.layers.map(l => l.pickable),
      sel:shared ? this.sel : null, lineHl:null, hlGeo:null, findings:[], marks:[],
      interacting:false, mixedFrame:null, cache:null, atlas:shared ? this.atlas : null
    });
    this.cache = this.anchor = null;
    try {
      if (!shared) preview.stylesChanged();
      preview.paintFrame();
    } finally {
      if (!shared && preview.atlas) this.gl.deleteTexture(preview.atlas.tex);
    }
  }

  draw() {
    this.pending = false;
    this.finishInteraction();
    this.paintFrame();
  }

  collectFrameBoxes(f) {
    if (!this.scene) return [];
    const filter = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    const hasFilterFrames = !!filter && (filter.cells === 'frame' || filter.externalGds === 'frame');
    if (this.maxDepth == null && !hasFilterFrames) return [];
    const S = this.scene.structs;
    const area = this.viewArea(f.W, f.H);
    const depthLimit = this.maxDepth == null ? null : this.maxDepth;
    const labelOnly = !!this.scene.rgbaMode;
    const cap = labelOnly ? 2500 : 8000;
    const frameBoxes = [];
    const childMode = filter && (filter.cells !== 'full' || filter.externalGds !== 'full')
      ? (csi) => childDisplayMode(this.scene, filter, csi)
      : null;
    walk(S, this.roots(), f.v.s, area, {
      noLod: false,
      childMode,
      dpr: f.dpr,
      maxFrameBoxes: cap,
      minFrameSize: labelOnly ? [32, 16] : null,
      onDepthTruncate: (si) => { if (this.drawnNode(si)) f.depthTruncated = true; },
      stop: () => labelOnly && frameBoxes.length >= cap && (depthLimit == null || f.depthTruncated),
      inst() {},
      box() {},
      frameBox: (wb, si, _mm, _path, arrayTag, reason) => {
        if (!this.drawnNode(si)) return false;
        if (reason === 'depth') f.depthTruncated = true;
        if (frameBoxes.length >= cap) return false;
        const baseName = S[si]?.name ?? '';
        frameBoxes.push({
          wb,
          label: arrayTag ? baseName + ' [' + arrayTag + ']' : baseName,
          external: isExternalMacro(this.scene, S[si])
        });
      }
    }, false, undefined, undefined, null, depthLimit);
    return frameBoxes;
  }

  paintFrame() {
    this.anchor = null;
    if (this.cv.style?.transform) this.cv.style.transform = '';
    // A device-space bitmap cannot be drawn in a different root's coordinates.
    // Leave the last presented surface intact until that root's pass commits.
    if (this.scene?.rgbaMode) {
      if (this.rgbaSurface?.surface?.root !== this.root) return;
    } else if (this.scene?.coverage && this.root !== this.scene.displayRoot) return;
    const t0 = performance.now();
    const {W, H, dpr} = this.size(this.scene?.rgbaMode || !this.interacting), v = {...this.view};
    this.clearOverlay();
    let f = {W, H, dpr, v, tick: this.tick, inst: new Map(), boxes: [], frameBoxes: [], depthTruncated: false, texts: [], refBoxes: [],
      renderedRects:null, unrendered:cssColor('--canvas-unrendered','#e8ecf2'),
      bg: cssColor('--canvas', '#f7f8fb'), ink: cssColor('--mute', '#5a6680'), sel: cssColor('--sel', '#e0115f')};
    let n = 0, nb = 0;
    if (this.scene) {
      if (this.context) {
        // Pass 1: outer layout backdrop omitting the exact descended occurrence so Pass 2 never double-composites it.
        const skipRootIdx = this.root == null && this.submission != null ? this.submission : null;
        const bgFrame = this.collect(f, this.roots(), null, null, false, null, this.context.path, skipRootIdx);
        this.paint(bgFrame, true, this.dimModeFor('inPlace'));
        n += [...bgFrame.inst.values()].reduce((a, ms) => a + ms.length, 0); nb += bgFrame.boxes.length;
        // Pass 2: descended cell at its exact world placement, owning highlight & depth state.
        f = this.collect(f, [this.context.si], this.context.m, null, true, this.maxDepth);
        f.bgFrameBoxes = bgFrame.frameBoxes;
        f.bgTexts = bgFrame.texts;
        f.bgTextsTruncated = !!bgFrame.textsTruncated;
        this.lastBgFrame = bgFrame;
        f.truncated ||= bgFrame.truncated;
        this.lastFrame = f;
        this.paint(f, false);
      } else {
        this.lastBgFrame = null;
        const coverage = this.scene.rgbaMode || (this.scene.coverage && this.scene.hasVectorContent != null &&
          this.root == null && this.maxDepth == null);
        // Bitmap picks already have world boxes. Only source highlights need a walk.
        const mixed = coverage && (this.scene.hasVectorContent || this.lineHl);
        const panning = mixed && this.scene.hasVectorContent && this.dragging &&
          (this.software || this.slowFrames >= 2) && this.blitPan?.(f);
        const cached = this.mixedFrame;
        if (panning) {
          const {texts,textsTruncated,refBoxes,lineBoxes,frameBoxes,depthTruncated,hlInst} = cached.placements;
          Object.assign(f,{texts,textsTruncated,refBoxes,lineBoxes,frameBoxes,depthTruncated,hlInst});
        } else if (mixed) {
          const key = [v.cx,v.cy,v.s,dpr,W,H].join(',');
          const locating = this.lineHl || ['inst','box'].includes(this.sel?.kind);
          if (cached && this.matchesState(cached.state) &&
              (cached.key === key || (this.interacting && locating))) {
            Object.assign(f,cached.placements);
          } else {
            f = this.collect(f, this.roots(), null, null, true, this.maxDepth);
            const {inst,boxes,frameBoxes,depthTruncated,texts,textsTruncated,refBoxes,hlInst,hlRefInst,selInst} = f;
            this.mixedFrame = {key,state:this.frameState(),
              placements:{inst,boxes,frameBoxes,depthTruncated,texts,textsTruncated,refBoxes,hlInst,hlRefInst,selInst}};
          }
        } else if (!coverage) f = this.collect(f, this.roots(), null, null, true, this.maxDepth);
        else f.frameBoxes = this.collectFrameBoxes(f);
        const truncated = this.maxDepth != null && (this.maxDepth === 0 || !!f.depthTruncated);
        f.coverage = this.root === this.scene.displayRoot && !truncated &&
          !!(this.scene.tiles?.length || (coverage && this.scene.tileView));
        if (f.coverage) {
          f.renderedRects = this.coverageRects(this.scene);
          f.completedTiles = this.scene.completedTiles;
        }
        this.lastFrame = f;                  // what was drawn, for comparing with the reference
        if (!panning) {
          this.paint(f, true);
          if (mixed && this.scene.hasVectorContent && !this.dragging && !this.scene.backdrop) this.savePan?.(f);
        }
      }
      f.frameLabelsOnly = !!this.scene.rgbaMode;
      this.drawOverlay(f);
      if (f.lineBoxes && this.mixedFrame?.placements.inst === f.inst) {
        this.mixedFrame.placements.lineBoxes = f.lineBoxes;
      }
    } else this.paint(f, true);
    this.anchor = {...f, ...v, nativeDpr:window.devicePixelRatio || 1};
    this._txDirty = false;
    this.stats.frame = performance.now() - t0;
    this.slowFrames = this.stats.frame > 18 ? this.slowFrames + 1 : 0;
    for (const ms of f.inst.values()) n += ms.length;
    this.stats.inst = n; this.stats.boxes = nb + f.boxes.length;
    if (this.scene?.vectorScopeComplete && this.lastFrame?.truncated) this.onVectorTruncate?.();
    if (this.onDraw) this.onDraw(this.stats);
  }

  sourceBoxes(f) {
    const S = this.scene.structs;
    const layerIds = this.scene.tiles?.length ? this.scene.tiles.map(t => t.l) : this.scene.layers.keys();
    const layers = new Set(Array.from(layerIds).filter(i => this.vis[i]).map(i => String(this.scene.layers[i].ld)));
    const boxesInWorld = [];
    for (const [si, ids] of this.lineHl.structs) {
      if (boxesInWorld.length >= 2000) break;
      const insts = f.inst.get(si) ?? [];
      if (!insts.length) continue;
      const s = S[si];
      const add = box => {
        for (const m of insts) {
          boxesInWorld.push(xbox(m, box));
          if (boxesInWorld.length >= 2000) break;
        }
      };
      if (s?.elements?.length) {
        for (const id of ids) {
          const element = s.elements[id];
          if (element?.bbox && layers.has(element.ld)) add(element.bbox);
          if (boxesInWorld.length >= 2000) break;
        }
      } else if (s) {
        const {boxes, fallbackBox} = this.compactElementBoxes(s, ids, layers);
        for (const box of boxes.values()) {
          add(box);
          if (boxesInWorld.length >= 2000) break;
        }
        if (fallbackBox && boxesInWorld.length < 2000) add(fallbackBox);
      }
    }
    return boxesInWorld;
  }

  drawOverlay(f) {
    const ctx = this.ctx, v = f.v, S = this.scene.structs, {W, H} = f;
    if (this.gridSettings?.shown) paintGrid(ctx, f, this.gridSettings, this.gridDbu);
    if (this.gridSettings?.axes?.enabled || this.gridSettings?.origin?.enabled) paintOriginAndAxes(ctx, f, this.gridSettings);
    ctx.setTransform(f.dpr, 0, 0, f.dpr, 0, 0);
    const sx = x => (x - v.cx) * v.s + W / 2, sy = y => H / 2 - (y - v.cy) * v.s;
    if (f.bgFrameBoxes?.length || f.frameBoxes?.length) {
      const cellStroke = cssColor('--frame-box', '#087962');
      const cellFill = cssColor('--frame-fill', 'rgba(8, 121, 98, 0.08)');
      const cellLabel = cssColor('--frame-label', '#083d32');
      const extStroke = cssColor('--frame-ext-box', '#b45309');
      const extFill = cssColor('--frame-ext-fill', 'rgba(180, 83, 9, 0.08)');
      const extLabel = cssColor('--frame-ext-label', '#5c2804');
      const drawFrameList = (boxes, alpha, labelOnly = false) => {
        if (!boxes?.length) return;
        ctx.save();
        ctx.globalAlpha = alpha;
        ctx.font = '600 11px ui-monospace, Consolas, monospace';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.lineWidth = 1.25;
        ctx.setLineDash([]);
        const placedLabels = [];
        const overlapsLabel = (lx, ly, lw, lh) => {
          for (let i = 0; i < placedLabels.length; i++) {
            const p = placedLabels[i];
            if (lx < p[2] && lx + lw > p[0] && ly < p[3] && ly + lh > p[1]) return true;
          }
          return false;
        };
        for (const item of boxes) {
          const b = item.wb;
          const rx = sx(b[0]), ry = sy(b[3]), rw = (b[2] - b[0]) * v.s, rh = (b[3] - b[1]) * v.s;
          if ((rw < 0.5 && rh < 0.5) || rx + rw < 0 || ry + rh < 0 || rx > W || ry > H) continue;
          if (!labelOnly) {
            ctx.fillStyle = item.external ? extFill : cellFill;
            ctx.strokeStyle = item.external ? extStroke : cellStroke;
            ctx.fillRect(rx, ry, Math.max(1, rw), Math.max(1, rh));
            ctx.strokeRect(rx + 0.5, ry + 0.5, Math.max(1, rw - 1), Math.max(1, rh - 1));
          }
          if (item.label && rw >= 32 && rh >= 16 && placedLabels.length < 250) {
            const tw = Math.min(rw - 10, ctx.measureText(item.label).width + 8);
            const cx = rx + rw / 2, cy = ry + rh / 2;
            const lx = cx - tw / 2, ly = cy - 8;
            if (!overlapsLabel(lx - 2, ly - 2, tw + 4, 20)) {
              placedLabels.push([lx, ly, lx + tw, ly + 16]);
              ctx.save();
              ctx.setLineDash([]);
              ctx.beginPath();
              ctx.rect(rx + 3, ry + 2, rw - 6, rh - 4);
              ctx.clip();
              ctx.fillStyle = f.bg;
              ctx.globalAlpha = 0.78 * alpha;
              ctx.fillRect(lx, ly, tw, 16);
              ctx.globalAlpha = alpha;
              ctx.fillStyle = item.external ? extLabel : cellLabel;
              ctx.fillText(item.label, cx, cy);
              ctx.restore();
            }
          }
        }
        ctx.restore();
      };
      if (f.bgFrameBoxes?.length) {
        const bgAlpha = this.dimModeFor('inPlace') ? Math.max(0.24, 1 - this.dimStrength() * 0.72) : 1;
        drawFrameList(f.bgFrameBoxes, bgAlpha, false);
      }
      if (f.frameBoxes?.length) drawFrameList(f.frameBoxes, 1, !!f.frameLabelsOnly);
    }
    ctx.font = '11px ui-monospace, Consolas, monospace';
    ctx.textBaseline = 'bottom';
    ctx.textAlign = 'left';
    let n = 0;
    let drawTextsTruncated = false;
    const objFilter = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    if (!objFilter || objFilter.text !== false) {
      const hasSelectionFocus = this.scene.rgbaMode
        ? !!(this.sel || (this.lineHl && (this.lineHl.structs.size || this.lineHl.refs.size)))
        : this.hasHighlight();
      const selectDimMode = hasSelectionFocus ? this.dimModeFor('select') : 0;
      const inPlaceDimMode = this.context ? this.dimModeFor('inPlace') : 0;
      const dimStr = this.dimStrength();
      const parseCssRgbInt = (cssStr, fallback = 0x808080) => {
        if (typeof cssStr !== 'string') return fallback;
        const s = cssStr.trim();
        if (s[0] === '#') {
          if (s.length === 4 || s.length === 5) {
            const r = parseInt(s[1] + s[1], 16);
            const g = parseInt(s[2] + s[2], 16);
            const b = parseInt(s[3] + s[3], 16);
            if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) return (r << 16) | (g << 8) | b;
          } else if (s.length === 7 || s.length === 9) {
            const v = parseInt(s.slice(1, 7), 16);
            if (!Number.isNaN(v)) return v & 0xffffff;
          }
        }
        const m = /^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)/i.exec(s);
        if (m) {
          const r = Math.max(0, Math.min(255, Math.round(Number(m[1]))));
          const g = Math.max(0, Math.min(255, Math.round(Number(m[2]))));
          const b = Math.max(0, Math.min(255, Math.round(Number(m[3]))));
          return (r << 16) | (g << 8) | b;
        }
        try {
          if (typeof document !== 'undefined' && typeof document.createElement === 'function') {
            const cArr = rgba(s, 1);
            return (
              ((Math.round(cArr[0] * 255) & 255) << 16) |
              ((Math.round(cArr[1] * 255) & 255) << 8) |
              (Math.round(cArr[2] * 255) & 255)
            );
          }
        } catch {}
        return fallback;
      };
      let bgInt = null;
      const dimCache = new Map();
      const dimCssColor = (cssStr, mode) => {
        if (!mode || dimStr <= 0) return cssStr;
        const key = `${cssStr}|${mode}`;
        let cached = dimCache.get(key);
        if (cached !== undefined) return cached;
        if (bgInt === null) bgInt = parseCssRgbInt(f.bg || cssColor('--canvas', '#f7f8fb'), 0xf7f8fb);
        const cInt = parseCssRgbInt(cssStr, 0x808080);
        const dimmedRgb = dimColor(cInt, bgInt, mode, dimStr);
        const alpha = dimAlphaMul(mode, dimStr);
        let finalInt = dimmedRgb;
        if (alpha < 1) {
          const br = (bgInt >> 16) & 255, bgc = (bgInt >> 8) & 255, bb = bgInt & 255;
          const nr = Math.round(((dimmedRgb >> 16) & 255) * alpha + br * (1 - alpha));
          const ng = Math.round(((dimmedRgb >> 8) & 255) * alpha + bgc * (1 - alpha));
          const nb = Math.round((dimmedRgb & 255) * alpha + bb * (1 - alpha));
          finalInt = (nr << 16) | (ng << 8) | nb;
        }
        cached = hex(finalInt);
        dimCache.set(key, cached);
        return cached;
      };
      const matricesClose = (a, b) =>
        Array.isArray(a) &&
        Array.isArray(b) &&
        a.length === 6 &&
        b.length === 6 &&
        Math.abs(a[0] - b[0]) <= 1e-4 &&
        Math.abs(a[1] - b[1]) <= 1e-4 &&
        Math.abs(a[2] - b[2]) <= 1e-4 &&
        Math.abs(a[3] - b[3]) <= 1e-4 &&
        Math.abs(a[4] - b[4]) <= 1e-4 &&
        Math.abs(a[5] - b[5]) <= 1e-4;
      const sameTextPath = (a, b) => {
        if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
        for (let i = 0; i < a.length; i++) {
          const sa = a[i], sb = b[i];
          if (
            sa?.owner !== sb?.owner ||
            sa?.child !== sb?.child ||
            String(sa?.element ?? '') !== String(sb?.element ?? '') ||
            (sa?.col ?? null) !== (sb?.col ?? null) ||
            (sa?.row ?? null) !== (sb?.row ?? null)
          ) {
            return false;
          }
        }
        return true;
      };
      const selText = this.sel?.kind === 'text' ? this.sel : null;
      const selNode = selText ? (S[selText.si]?.node ?? selText.si) : null;
      const isSelectedVectorText = (hostSi, hostOrd, textM, tx, ty) => {
        if (!selText) return false;
        const hostNode = S[hostSi]?.node ?? hostSi;
        if (selText.si !== hostSi && selNode !== hostNode) return false;
        if (String(selText.el) !== String(hostOrd)) return false;
        if (Array.isArray(selText.m) && selText.m.length === 6) return matricesClose(textM, selText.m);
        return selText.x === tx && selText.y === ty;
      };
      const isSelectedRgbaText = (it) => {
        if (!selText) return false;
        if (selText.si !== it.node && selNode !== it.node) return false;
        if (String(selText.el) !== String(it.ordinal)) return false;
        if (Array.isArray(selText.m) && selText.m.length === 6 && Array.isArray(it.m) && it.m.length === 6) {
          return matricesClose(it.m, selText.m);
        }
        if (Array.isArray(selText.path) && Array.isArray(it.path)) return sameTextPath(it.path, selText.path);
        return true;
      };

      const planVectorTextBatch = (batch, dimMode, allowFocus, outList) => {
        if (!batch?.length) return;
        for (const [si, m, vfCtx] of batch) {
          const s = S[si];
          const hostSi = vfCtx ? vfCtx.hostSi : si;
          const hostNode = S[hostSi]?.node ?? hostSi;
          const hlSet = allowFocus ? this.lineHl?.structs.get(hostSi) : null;
          const selMayMatch = !!(allowFocus && selText && (selText.si === hostSi || selNode === hostNode));
          const isHlInst = !!(allowFocus && f.hlInst?.get(si)?.some((hm) => matricesClose(hm, m)));
          for (const t of s.texts) {
            if (objFilter && !allowsOwnElement(objFilter, s, t[4], true)) continue;
            let hostOrd = t[4];
            if (vfCtx) {
              if (vfCtx.hasSkipped || hlSet || selMayMatch) {
                hostOrd = mapVirtualOwnOrdinal(s, vfCtx.chain, t[4]);
                if (hostOrd == null) continue;
              }
            } else if ((hlSet || selMayMatch) && s.virtualFlattens?.length) {
              hostOrd = ownElToGdsKey(s, t[4]);
            }
            const ts = this.textStyle(t[0]);
            if (!ts.visible) continue;
            const [tx, ty] = vfCtx ? apply(vfCtx.relM, t[1], t[2]) : [t[1], t[2]];
            const textM = vfCtx ? vfCtx.hostM : m;
            const spec = resolveTextRenderSpec({
              m: textM,
              lx: tx,
              ly: ty,
              text: t[3],
              attrs: t[5] ?? null,
              style: ts,
              scale: v.s,
              dbuUm: this.scene?.dbuUm,
              fixedSize: this.fixedTextSize,
              textSettings: this.textSettings
            });
            if (spec.tooSmall) continue;
            const x = sx(spec.wx), y = sy(spec.wy);
            const pad = spec.crossOnly ? 16 : Math.max(60, Math.min(4096, spec.fontPx * Math.max(2, spec.text.length * 0.9)));
            if (x < -pad || y < -pad || x > W + pad || y > H + pad) continue;
            const textCanHl = this.textVis?.length === this.scene.layers?.length ? this.textVis[t[0]] : this.vis[t[0]];
            const isHl = !!(textCanHl && hlSet && (hlSet.has(hostOrd) || hlSet.has(String(hostOrd))));
            const isSel = selMayMatch && isSelectedVectorText(hostSi, hostOrd, textM, tx, ty);
            if (n >= 3000 && !isHl && !isSel && !isHlInst) {
              drawTextsTruncated = true;
              continue;
            }
            n++;
            const color = isHl ? f.sel : isSel || isHlInst ? ts.color : dimMode ? dimCssColor(ts.color, dimMode) : ts.color;
            outList.push({ spec, x, y, color });
          }
        }
      };

      // Foreground-first quota allocation: active descended cell texts claim budget before
      // dimmed outer backdrop texts, while visual Z-order still paints background underneath.
      const fgDrawList = [];
      const bgDrawList = [];
      planVectorTextBatch(f.texts, selectDimMode, true, fgDrawList);
      if (f.bgTexts?.length) {
        planVectorTextBatch(f.bgTexts, inPlaceDimMode, false, bgDrawList);
      }
      for (let i = 0; i < bgDrawList.length; i++) {
        const it = bgDrawList[i];
        paintTextOnCanvas(ctx, it.spec, it.x, it.y, it.color);
      }
      for (let i = 0; i < fgDrawList.length; i++) {
        const it = fgDrawList[i];
        paintTextOnCanvas(ctx, it.spec, it.x, it.y, it.color);
      }

      if (this.scene.rgbaMode && this.rgbaTexts?.length) {
        const layerIndexByLd = new Map();
        for (let li = 0; li < this.scene.layers.length; li++) {
          const ld = this.scene.layers[li]?.ld;
          if (ld) layerIndexByLd.set(ld[0] + '/' + ld[1], li);
        }
        for (const it of this.rgbaTexts) {
          const li = layerIndexByLd.get(it.layer[0] + '/' + it.layer[1]);
          if (li == null) continue;
          const ts = this.textStyle(li);
          if (!ts.visible) continue;
          const spec = resolveTextRenderSpec({
            m: it.m,
            lx: it.local[0],
            ly: it.local[1],
            text: it.text,
            attrs: it.attrs ?? null,
            style: ts,
            scale: v.s,
            dbuUm: this.scene?.dbuUm,
            fixedSize: this.fixedTextSize,
            textSettings: this.textSettings
          });
          if (spec.tooSmall) continue;
          const x = sx(spec.wx), y = sy(spec.wy);
          const pad = spec.crossOnly ? 16 : Math.max(60, Math.min(4096, spec.fontPx * Math.max(2, spec.text.length * 0.9)));
          if (x < -pad || y < -pad || x > W + pad || y > H + pad) continue;
          const hlSet = this.lineHl?.structs.get(it.node);
          const textCanHl = this.textVis?.length === this.scene.layers?.length ? this.textVis[li] : this.vis[li];
          const isHl = !!(textCanHl && hlSet && (hlSet.has(it.ordinal) || hlSet.has(String(it.ordinal))));
          const isSel = isSelectedRgbaText(it);
          if (n >= 3000 && !isHl && !isSel) {
            drawTextsTruncated = true;
            continue;
          }
          n++;
          const color = isHl ? f.sel : isSel ? ts.color : selectDimMode ? dimCssColor(ts.color, selectDimMode) : ts.color;
          paintTextOnCanvas(ctx, spec, x, y, color);
        }
      }
      ctx.textAlign = 'left';
      ctx.textBaseline = 'bottom';
    }
    const nextTextsTruncated =
      (!objFilter || objFilter.text !== false) &&
      (this.scene.rgbaMode
        ? drawTextsTruncated || !!this.rgbaTextsTruncated
        : drawTextsTruncated || !!f.textsTruncated || !!f.bgTextsTruncated);
    if (this.textsTruncated !== nextTextsTruncated) {
      this.textsTruncated = nextTextsTruncated;
      this.onTextTruncateChange?.(nextTextsTruncated);
    }
    const visible = this.vis.some(Boolean) || !!this.textVis?.some(Boolean);
    if (visible && this.marks.length) {
      ctx.strokeStyle = f.sel;
      ctx.fillStyle = f.sel;
      ctx.lineWidth = 2;
      ctx.setLineDash([6, 4]);
      for (const b of this.marks.slice(0, 5000)) {
        const rx = sx(b[0]), ry = sy(b[3]), rw = Math.max(4, (b[2] - b[0]) * v.s), rh = Math.max(4, (b[3] - b[1]) * v.s);
        ctx.save();
        ctx.globalAlpha = 0.16;
        ctx.fillRect(rx, ry, rw, rh);
        ctx.restore();
        ctx.strokeRect(rx, ry, rw, rh);
      }
      ctx.setLineDash([]);
    }
    if (this.context) {                    // crisp subtle boundary of the cell descended into in place
      const b = this.bounds();
      if (b) {
        ctx.save();
        ctx.lineWidth = 1.5;
        ctx.strokeStyle = f.ink;
        ctx.setLineDash([6, 3]);
        ctx.strokeRect(sx(b[0]), sy(b[3]), Math.max(2, (b[2] - b[0]) * v.s), Math.max(2, (b[3] - b[1]) * v.s));
        ctx.restore();
      }
    }
    // Unified crisp solid-outline focus box path for both Find placement refs and direct Pick cells.
    const strokeFocusBox = (b, minPx = 4) => {
      ctx.strokeRect(sx(b[0]), sy(b[3]), Math.max(minPx, (b[2] - b[0]) * v.s), Math.max(minPx, (b[3] - b[1]) * v.s));
    };
    const focusBoxes = [];
    if (visible && f.refBoxes?.length) focusBoxes.push(...f.refBoxes.slice(0, 5000));
    if (this.sel?.wb && (this.sel.kind === 'box' || this.sel.kind === 'inst')) focusBoxes.push(this.sel.wb);
    if (focusBoxes.length) {
      ctx.strokeStyle = f.sel;
      ctx.lineWidth = 2.5;
      ctx.setLineDash([]);
      for (const b of focusBoxes) strokeFocusBox(b, 4);
    }
    if (this.sel && (this.sel.kind === 'box' || this.sel.kind === 'inst') && this.sel.eb && this.sel.eb !== this.sel.wb) {
      ctx.strokeStyle = f.sel;
      ctx.lineWidth = 1.5;
      ctx.setLineDash([3, 3]);
      strokeFocusBox(this.sel.eb, 0);
      ctx.setLineDash([]);
    }
    const outlines = this.scene.coverage || this.scene.tiles?.length || this.findings?.length;
    if (outlines) {
      ctx.strokeStyle = f.sel;
      ctx.lineWidth = this.findings?.length ? 4 : 2;
      ctx.setLineDash([]);
      if (this.lineHl && this.lineHl.structs.size && visible && this.root === this.scene.displayRoot) {
        f.lineBoxes ??= this.sourceBoxes(f);
        for (const [x,y,X,Y] of f.lineBoxes) {
          ctx.strokeRect(sx(x), sy(Y), Math.max(4, (X-x)*v.s), Math.max(4, (Y-y)*v.s));
        }
      }
      if (this.scene.coverage && this.sel?.kind==='el' && this.sel.m && this.sel.outline?.length) {
        const points=this.sel.outline.map(([x,y])=>{
          const p=apply(this.sel.m,x,y);
          return [sx(p[0]),sy(p[1])];
        });
        const scale=v.s*Math.hypot(this.sel.m[0],this.sel.m[1]);
        traceSelection(ctx,points,this.sel.openPath,this.sel.stroke,scale,()=>{
          paintSelectedShape(ctx,this,f,points);
        });
      } else if (this.sel?.wb && this.sel.kind === 'el') {
        const [x, y, X, Y] = this.sel.wb;
        ctx.strokeRect(sx(x), sy(Y), Math.max(3, (X - x) * v.s), Math.max(3, (Y - y) * v.s));
      }
    }
    if (this.scene.rgbaMode && this.sel?.wb && ['inst','box'].includes(this.sel.kind)) {
      ctx.fillStyle = f.sel;
      ctx.fillText(S[this.sel.si]?.name ?? '', sx(this.sel.wb[0])+2, sy(this.sel.wb[3])-3);
    }
    if (this.sel && this.sel.kind === 'text' && this.sel.m) {
      let li = this.sel.li;
      if (li == null && Array.isArray(this.sel.layers) && this.sel.layers.length) {
        const key = String(this.sel.layers[0]);
        li = this.scene.layers.findIndex(l => String(l.ld) === key);
        if (li < 0) li = null;
      }
      let text = this.sel.text;
      let attrs = this.sel.textAttrs ?? null;
      if (text == null && this.sel.el != null && S[this.sel.si]?.texts?.length) {
        const st = S[this.sel.si];
        const hitKey = String(this.sel.el);
        const foundTxt = st.texts.find(t => String(ownElToGdsKey(st, t[4])) === hitKey || String(t[4]) === hitKey);
        if (foundTxt) {
          text = foundTxt[3];
          attrs ??= foundTxt[5] ?? null;
          if (li == null) li = foundTxt[0];
        }
      }
      const spec = resolveTextRenderSpec({
        m: this.sel.m,
        lx: this.sel.x,
        ly: this.sel.y,
        text: text ?? '',
        attrs,
        style: li != null ? this.textStyle(li) : null,
        scale: v.s,
        dbuUm: this.scene?.dbuUm,
        fixedSize: this.fixedTextSize,
        textSettings: this.textSettings
      });
      const obb = computeTextObb(spec, sx(spec.wx), sy(spec.wy), (str, fpx, fam) => this.measureTextWidth(str, fpx, fam));
      paintSelectedTextObb(ctx, obb, f.sel, this.findings?.length ? 4 : 2);
    }
    if (!this.hideFindings && !this.drilled && visible && this.findings?.length) paint(ctx,this.findings,sx,sy,this.submission);
    if (this.rubber) {
      const [x0, y0, x1, y1] = this.rubber;
      ctx.lineWidth = 1; ctx.strokeStyle = f.sel; ctx.setLineDash([4, 3]);
      ctx.strokeRect(Math.min(x0, x1), Math.min(y0, y1), Math.abs(x1 - x0), Math.abs(y1 - y0));
      ctx.setLineDash([]);
    }
    if (this.rulerState) paintRulers(ctx, f, this.rulerState, this.scene?.dbuUm);
  }

  // ---- picking and highlights --------------------------------------------------------------
  // What is under screen point (sx, sy), topmost first: through the hierarchy (`mode`
  // "deep", geometry.js pick()) or in the level shown only ("level", pickLevel()).
  pick(sx, sy, mode = 'deep') {
    if (!this.scene) return [];
    const [px, py] = this.toWorld(sx, sy), S = this.scene.structs, L = this.level();
    const f = this.objectFilter ? effectiveObjectFilter(this.scene, this.objectFilter) : null;
    const textOpts = {
      allowText: !f || f.text !== false,
      textVis: this.textPickVis?.length === this.scene.layers?.length ? this.textPickVis : this.vis,
      textArea: this.viewArea(this.cv?.clientWidth || 800, this.cv?.clientHeight || 600),
      textHitTest: (s, t, m, wx, wy, scale, tolPx, lx, ly) => this.hitTestVectorText(s, t, m, wx, wy, scale, tolPx, lx, ly)
    };
    const pickOpts = f ? {
      ...textOpts,
      childMode: (csi) => childDisplayMode(this.scene, f, csi),
      allowEl: (s, ord, isText) => allowsOwnElement(f, s, ord, isText)
    } : textOpts;
    if (mode === 'level' && this.maxDepth !== 0) {
      if (L.m) return pickLevel(S, L.roots[0], L.m, L.path, this.view.s, this.vis, px, py, 4, pickOpts);
      return L.roots.flatMap(r => pickLevel(S, r, [1, 0, 0, 1, 0, 0], [{si: r}], this.view.s, this.vis, px, py, 4, pickOpts))
        .sort((a, b) => (a.kind === 'text' ? -1 : a.area) - (b.kind === 'text' ? -1 : b.area));
    }
    const baseOpts = this.scene.vectorScopeComplete
      ? vectorPickOptions(this)
      : (this.maxDepth != null ? { maxDepth: this.maxDepth } : {});
    return pick(S, L.roots, this.view.s, this.vis, px, py, 4, L.m || undefined, L.path, { ...baseOpts, ...pickOpts });
  }

  // The matrix of a path from pick(), for a selection found again after a rebuild.
  matrixOf(path) { return pathMatrix(this.scene.structs, path); }

  // Select one hit from pick() (or null): its pieces are drawn in the selection colour.
  select(hit) {
    this.onInteraction?.();
    this.sel = hit ? Object.assign({}, hit) : null;
    if (this.sel && hit.kind === 'el') this.sel.els = new Set([hit.el]);
    this.highlightChanged('sel');
    this.onSelectionChange?.(this.sel);
    this.frame();
  }

  // Atomically update canvas selection and/or Find-in-Layout highlight in a single frame (no flicker).
  setFocus({ sel, lineHl } = {}) {
    this.onInteraction?.();
    if (sel !== undefined) {
      this.sel = sel ? Object.assign({}, sel) : null;
      if (this.sel && sel.kind === 'el') this.sel.els = new Set([sel.el]);
    }
    if (lineHl !== undefined) this.lineHl = lineHl;
    if (sel !== undefined || lineHl !== undefined) this.highlightChanged();
    if (sel !== undefined) this.onSelectionChange?.(this.sel);
    this.frame();
  }

  // Highlight everything that came from the sources in `srcs` (a Set, or null): elements in
  // every placement, and the boxes of placements those sources made. Returns the counts.
  highlightSources(srcs) {
    if (!srcs || !srcs.size || !this.scene) {
      this.lineHl = null;
      this.highlightChanged('line');
      this.frame();
      return {elements: 0, refs: 0};
    }
    const b = bySources(this.scene.structs, srcs);
    this.lineHl = {structs: b.structs, refs: b.refs};
    this.highlightChanged('line');
    this.frame();
    return {elements: b.elements, refs: b.nrefs};
  }

  // Bounded O(1)-memory streaming scan of highlighted shapes and placement refs in the
  // currently displayed hierarchy (`this.roots()`). Prefilters matching IDs per struct
  // to currently visible layers once (separate from traversal budget), short-circuits
  // immediately on the first visible match, avoids expanding offscreen arrays, and
  // charges the traversal budget on every loop iteration.
  inspectHighlight(area, { cx, cy, maxBoxes = 20000, maxDepth = this.maxDepth } = {}) {
    const empty = {
      inScopeCount: 0,
      anyVisible: false,
      focusBox: null,
      unionBox: null,
      maxElementSpan: 0,
      truncated: false,
      visitedBoxes: 0
    };
    if (!this.scene || !this.lineHl) return empty;
    const S = this.scene.structs, hl = this.lineHl;
    const layers = new Set(this.scene.layers.filter((_, i) => this.vis[i]).map((l) => String(l.ld)));
    const refX = cx ?? this.view.cx, refY = cy ?? this.view.cy;
    const extend = (u, b) =>
      u ? [Math.min(u[0], b[0]), Math.min(u[1], b[1]), Math.max(u[2], b[2]), Math.max(u[3], b[3])] : b.slice();
    const dist = (b) => Math.hypot((b[0] + b[2]) / 2 - refX, (b[1] + b[3]) / 2 - refY);

    // Prefilter matching element IDs to visible layers once per struct (not per instance),
    // keeping metadata preparation cleanly separate from the instance traversal budget.
    const ownMeta = new Map();
    for (const [si, ids] of hl.structs) {
      const s = S[si];
      if (!s) continue;
      let localBox = null, firstBox = null, count = 0, maxSpan = 0, metaTruncated = false;
      const visibleIds = [];
      let boxesById = null;
      if (s.elements?.length) {
        const els = s.elements;
        for (const id of ids) {
          const e = els[id];
          if (!e?.bbox || !layers.has(e.ld)) continue;
          count++;
          localBox = extend(localBox, e.bbox);
          if (!firstBox) firstBox = e.bbox;
          const sp = Math.max(e.bbox[2] - e.bbox[0], e.bbox[3] - e.bbox[1]);
          if (sp > maxSpan) maxSpan = sp;
          if (visibleIds.length < maxBoxes) visibleIds.push(id);
          else metaTruncated = true;
        }
      } else {
        const { boxes, fallbackBox, unresolvedVisible, truncated: compactTrunc } =
          this.compactElementBoxes(s, ids, layers);
        if (compactTrunc) metaTruncated = true;
        if (boxes.size || (fallbackBox && unresolvedVisible > 0)) {
          boxesById = new Map(boxes);
          for (const [id, b] of boxes) {
            count++;
            localBox = extend(localBox, b);
            if (!firstBox) firstBox = b;
            const sp = Math.max(b[2] - b[0], b[3] - b[1]);
            if (sp > maxSpan) maxSpan = sp;
            if (visibleIds.length < maxBoxes) visibleIds.push(id);
            else metaTruncated = true;
          }
          if (fallbackBox && unresolvedVisible > 0) {
            boxesById.set('__fallback__', fallbackBox);
            count += unresolvedVisible;
            localBox = extend(localBox, fallbackBox);
            if (!firstBox) firstBox = fallbackBox;
            const sp = Math.max(fallbackBox[2] - fallbackBox[0], fallbackBox[3] - fallbackBox[1]);
            if (sp > maxSpan) maxSpan = sp;
            if (visibleIds.length < maxBoxes) visibleIds.push('__fallback__');
            else metaTruncated = true;
          }
        }
      }
      if (count) ownMeta.set(si, { localBox, firstBox, count, maxSpan, visibleIds, metaTruncated, boxesById });
    }

    const subtreeBox = new Map();
    const boxMemo = new Map();
    const visiting = new Set();
    const computeSub = (si, rem, L = null) => {
      if (rem != null && rem <= 0) return null;
      const absNode = L != null && hasAbsSubtree(S, si);
      const key = (rem == null ? String(si) : si + ':' + rem) + (absNode ? ':' + L.join(',') : '');
      if (subtreeBox.has(key)) return subtreeBox.get(key);
      if (visiting.has(key)) return null;
      visiting.add(key);
      const s = S[si];
      const Lm = absNode ? [L[0], L[1], L[2], L[3], 0, 0] : null;
      const ownB = ownMeta.get(si)?.localBox ?? null;
      let box = ownB ? (absNode ? xbox(Lm, ownB) : ownB.slice()) : null;
      if (s) {
        for (let ri = 0; ri < s.refs.length; ri++) {
          const r = s.refs[ri];
          if (!absNode) {
            const cb0 = geomBox(S[r.s]);
            if (hl.refs.has(r.src) && this.visibleNode(r.s) && cb0) {
              box = extend(box, r.cols ? (r.abox ?? arrayBox(r, cb0)) : xbox(r.m, cb0));
            }
            if (rem == null || rem > 1) {
              const cSub = computeSub(r.s, rem == null ? null : rem - 1, null);
              if (cSub) {
                box = extend(box, r.cols ? arrayBox(r, cSub) : xbox(r.m, cSub));
              }
            }
          } else {
            if (hl.refs.has(r.src) && this.visibleNode(r.s)) {
              const rb = refBox(S, si, ri, Lm, null, null, boxMemo);
              if (rb) box = extend(box, rb);
            }
            if (rem == null || rem > 1) {
              const cm = composeRef(Lm, r, 0, 0);
              const cAbs = hasAbsSubtree(S, r.s);
              const cSub = computeSub(r.s, rem == null ? null : rem - 1, cAbs ? [cm[0], cm[1], cm[2], cm[3]] : null);
              if (cSub) {
                const e = cAbs
                  ? [cSub[0] + cm[4], cSub[1] + cm[5], cSub[2] + cm[4], cSub[3] + cm[5]]
                  : xbox(cm, cSub);
                if (!r.cols) box = extend(box, e);
                else {
                  const wdc = [L[0] * r.dc[0] + L[2] * r.dc[1], L[1] * r.dc[0] + L[3] * r.dc[1]];
                  const wdr = [L[0] * r.dr[0] + L[2] * r.dr[1], L[1] * r.dr[0] + L[3] * r.dr[1]];
                  box = extend(box, spanBox(e, r.cols, r.rows, wdc, wdr));
                }
              }
            }
          }
        }
      }
      visiting.delete(key);
      subtreeBox.set(key, box);
      return box;
    };
    const lvl = this.level();
    const roots = lvl.roots;
    const baseM = lvl.m ?? IDENT;
    const baseL = [baseM[0], baseM[1], baseM[2], baseM[3]];
    for (const r of roots) computeSub(r, maxDepth, hasAbsSubtree(S, r) ? baseL : null);

    let visitedBoxes = 0;
    let truncated = false;
    let inScopeCount = 0;
    let anyVisible = false;
    let focusBox = null;
    let unionBox = null;
    let maxElementSpan = 0;

    const record = (b, span = Math.max(b[2] - b[0], b[3] - b[1])) => {
      unionBox = extend(unionBox, b);
      if (span > maxElementSpan) maxElementSpan = span;
      if (!focusBox || dist(b) < dist(focusBox)) focusBox = b;
    };

    const scan = (si, m, depth) => {
      if (anyVisible) return;
      const rem = maxDepth == null ? null : maxDepth - depth;
      if (rem != null && rem <= 0) return;
      if (visitedBoxes >= maxBoxes) { truncated = true; return; }
      visitedBoxes++;
      const sAbs = hasAbsSubtree(S, si);
      const sub = computeSub(si, rem, sAbs ? [m[0], m[1], m[2], m[3]] : null);
      if (!sub) return;
      unionBox = extend(
        unionBox,
        sAbs ? [sub[0] + m[4], sub[1] + m[5], sub[2] + m[4], sub[3] + m[5]] : xbox(m, sub)
      );
      const s = S[si];
      const own = ownMeta.get(si);
      if (own) {
        inScopeCount += own.count;
        const ownW = xbox(m, own.localBox);
        unionBox = extend(unionBox, ownW);
        record(xbox(m, own.firstBox), own.maxSpan);
        if (own.metaTruncated) truncated = true;
        if (area && overlap(ownW, area)) {
          const els = s.elements;
          for (const id of own.visibleIds) {
            if (visitedBoxes >= maxBoxes) { truncated = true; break; }
            visitedBoxes++;
            const box = own.boxesById ? own.boxesById.get(id) : els[id]?.bbox;
            if (!box) continue;
            const eb = xbox(m, box);
            record(eb);
            if (overlap(eb, area)) {
              anyVisible = true;
              return;
            }
          }
        }
      }
      for (let ri = 0; ri < s.refs.length; ri++) {
        const r = s.refs[ri];
        if (anyVisible) return;
        if (visitedBoxes >= maxBoxes) { truncated = true; return; }
        visitedBoxes++;
        if (hl.refs.has(r.src) && this.visibleNode(r.s)) {
          const rb = refBox(S, si, ri, m, null, null, boxMemo);
          if (rb) {
            inScopeCount++;
            record(rb);
            if (area && overlap(rb, area)) {
              anyVisible = true;
              return;
            }
          }
        }
        if (rem != null && rem <= 1) continue;
        const rAbs = ((r.strans || 0) & 6) !== 0 || hasAbsSubtree(S, r.s);
        const cAbs = hasAbsSubtree(S, r.s);
        const m0 = composeRef(m, r, 0, 0);
        const cSub = computeSub(r.s, rem == null ? null : rem - 1, cAbs ? [m0[0], m0[1], m0[2], m0[3]] : null);
        if (!cSub) continue;
        if (!r.cols) {
          scan(r.s, m0, depth + 1);
          continue;
        }
        let ab, ew;
        if (!rAbs) {
          ab = xbox(m, arrayBox(r, cSub));
        } else {
          ew = cAbs ? [cSub[0] + m0[4], cSub[1] + m0[5], cSub[2] + m0[4], cSub[3] + m0[5]] : xbox(m0, cSub);
          const wdc = [m[0] * r.dc[0] + m[2] * r.dc[1], m[1] * r.dc[0] + m[3] * r.dc[1]];
          const wdr = [m[0] * r.dr[0] + m[2] * r.dr[1], m[1] * r.dr[0] + m[3] * r.dr[1]];
          ab = spanBox(ew, r.cols, r.rows, wdc, wdr);
        }
        unionBox = extend(unionBox, ab);
        const memberMatrix = (i, j) => composeRef(m, r, i, j);
        let scannedAny = false;
        if (area && overlap(ab, area)) {
          const [i0, i1, j0, j1] = rAbs
            ? latticeRangeWorld(r, m, area, ew)
            : latticeRange(r, inverse(m), area, cSub);
          for (let j = j0; j <= j1 && !anyVisible; j++) {
            for (let i = i0; i <= i1 && !anyVisible; i++) {
              if (visitedBoxes >= maxBoxes) { truncated = true; break; }
              visitedBoxes++;
              scannedAny = true;
              scan(r.s, memberMatrix(i, j), depth + 1);
            }
          }
          if (anyVisible) return;
        }
        if (!scannedAny) {
          // Offscreen or gap AREF: probe only the single nearest array member in O(1).
          const [ni0, ni1, nj0, nj1] = rAbs
            ? latticeRangeWorld(r, m, [refX, refY, refX, refY], ew)
            : latticeRange(r, inverse(m), [refX, refY, refX, refY], cSub);
          const ci = Math.max(0, Math.min(r.cols - 1, ni0 <= ni1 ? ni0 : ni0));
          const cj = Math.max(0, Math.min(r.rows - 1, nj0 <= nj1 ? nj0 : nj0));
          scan(r.s, memberMatrix(ci, cj), depth + 1);
        }
      }
    };

    for (const r of roots) scan(r, baseM, 0);
    return { inScopeCount, anyVisible, focusBox, unionBox, maxElementSpan, truncated, visitedBoxes };
  }

  // Union bounding box of highlighted shapes and placement refs in the displayed hierarchy.
  highlightBounds() {
    return this.inspectHighlight(null).unionBox;
  }

  // ---- for the backends ------------------------------------------------------------------
  load() {}
  release() {}
  paint() {}
  dim() {}
  dropHighlight() {}
  highlightChanged() {}
  stylesChanged() {}
}

// Draw the two offset rails of a PATH with miter joins and GDS end extensions.
export function traceSelection(ctx,points,open,stroke,scale,paintShape) {
  const p=points.filter(([x,y],i)=>!i || x!==points[i-1][0] || y!==points[i-1][1]);
  const h=Math.abs(stroke?.width ?? 0)*scale/2;
  ctx.beginPath();
  if (!open || !h || p.length<2) {
    p.forEach(([x,y],i)=>ctx[i?'lineTo':'moveTo'](x,y));
    if (!open) ctx.closePath();
  } else {
    const dir=p.slice(1).map(([x,y],i)=>{
      const dx=x-p[i][0],dy=y-p[i][1],len=Math.hypot(dx,dy);
      return [dx/len,dy/len];
    });
    const rail=(i,side)=>{
      const a=dir[i-1] ?? dir[0], b=dir[i] ?? a;
      const den=1+a[0]*b[0]+a[1]*b[1];
      const [nx,ny]=den<1e-6 ? [-a[1],a[0]] : [-(a[1]+b[1])/den,(a[0]+b[0])/den];
      const ext=stroke.pathtype===2?h:stroke.pathtype===4?Number(i?stroke.end:stroke.start)*scale:0;
      const e=i===0?-ext:i===p.length-1?ext:0;
      return [p[i][0]+nx*h*side+a[0]*e,p[i][1]+ny*h*side+a[1]*e];
    };
    const cap=(i,[x,y],side)=>{
      if (stroke.pathtype!==1) return;
      const theta=Math.atan2(y,x)+side*Math.PI/2;
      ctx.arc(...p[i],h,theta,theta-Math.PI,true);
    };
    ctx.moveTo(...rail(0,1));
    for(let i=1;i<p.length;i++) ctx.lineTo(...rail(i,1));
    cap(p.length-1,dir.at(-1),1);
    for(let i=p.length-1;i>=0;i--) ctx.lineTo(...rail(i,-1));
    cap(0,dir[0],-1);
    ctx.closePath();
  }
  paintShape?.();
  ctx.stroke();
}

// Preserve the exact contour as the current path for the final selection stroke.
// Pattern rows run top-down while world phase counts up from the lower left.
export function paintSelectedShape(ctx,renderer,f,points) {
  const {res,scene,sel,entryVis}=renderer;
  if (!res) return;
  const layers=new Set((sel.physical?[sel.physical]:sel.layers??[]).map(String));
  const k=Math.max(1,Math.round(f.dpr)), W=ctx.canvas.width,H=ctx.canvas.height;
  const surface=renderer.rgbaSurface?.surface;
  const phase=surface && surface.s===f.v.s && surface.dpr===f.dpr && surface.scale===1
    ? surface.relative(f.v).map((v,i)=>BigInt(surface.anchorWorldPx[i])-BigInt(Math.round((i?H:W)/2-v)))
    : worldPhase(f.v,W,H,f.dpr);
  const [r,g,b]=rgba(f.bg,1).map(v=>Math.round(v*255));
  for (const ps of res.passes) {
    if (!ps.shapes || !entryVis[ps.entry] || !ps.layers.some(i=>layers.has(String(scene.layers[i].ld)))) continue;
    const c=passColors(ps,f.tick,(r<<16)|(g<<8)|b);
    ctx.save();
    if (c.fill!=null && (!sel.openPath || sel.stroke?.width)) {
      const pat=res.patterns[ps.pattern];
      ctx.fillStyle=hex(c.fill);
      if (pat) {
        const tile=document.createElement('canvas');
        tile.width=pat.w*k; tile.height=pat.h*k;
        const ink=tile.getContext('2d');
        ink.fillStyle=hex(c.fill);
        pat.rows.forEach((row,y)=>[...row].forEach((bit,x)=>{
          if (bit==='*') ink.fillRect(x*k,y*k,k,k);
        }));
        const pattern=ctx.createPattern(tile,'repeat');
        const [x,y]=phaseOffset(phase,tile.width,tile.height);
        pattern.setTransform(new DOMMatrix().scale(1/f.dpr).translate(-x,H+y));
        ctx.fillStyle=pattern;
      }
      ctx.globalAlpha=ps.opacity??1;
      ctx.fill('evenodd');
      ctx.globalAlpha=1;
    }
    ctx.lineWidth=Math.max(1,ps.width??1)*k/f.dpr;
    const dash=res.lines[ps.line];
    if (dash) {
      const unit=dashPx(ps,k)/f.dpr;
      ctx.setLineDash([...dash].flatMap(bit=>bit==='*'?[unit,0]:[0,unit]));
    }
    if (c.frame!=null) { ctx.strokeStyle=hex(c.frame); ctx.stroke(); }
    if (c.cross!=null && sel.rectangle) {
      const cross=new Path2D();
      for(let i=0;i<2;i++) {cross.moveTo(...points[i]);cross.lineTo(...points[i+2]);}
      ctx.strokeStyle=hex(c.cross);
      ctx.stroke(cross);
    }
    ctx.restore();
  }
}
