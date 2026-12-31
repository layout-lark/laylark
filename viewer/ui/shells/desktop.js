import { Session, electrical, viewport, checkReport } from './session.js';
import { decode, publish, records } from '../render/lldb.js';
import { decodeLayerPacket, normalizeDesktopPathKey } from '../render/progressive.js';

const utf8 = new TextDecoder('utf-8', { fatal: true });

export function isDesktop() {
  return typeof window !== 'undefined' && !!window.__TAURI_INTERNALS__;
}

function defaultInvoke(cmd, args) {
  return window.__TAURI_INTERNALS__.invoke(cmd, args);
}

function defaultListen(event, handler) {
  const listen = window.__TAURI__?.event?.listen;
  return typeof listen === 'function' ? listen(event, handler) : Promise.resolve(() => {});
}

function defaultChannel() {
  return typeof window !== 'undefined' ? window.__TAURI__?.core?.Channel ?? null : null;
}

function decodeError(path, raw) {
  let payload = null;
  if (typeof raw === 'string') {
    try {
      payload = JSON.parse(raw);
    } catch {}
  } else if (raw && typeof raw === 'object') {
    payload = raw;
  }
  const status = typeof payload?.status === 'number' ? payload.status : 500;
  const message =
    typeof payload?.message === 'string'
      ? payload.message
      : typeof raw === 'string' && raw
        ? raw
        : raw instanceof Error
          ? raw.message
          : path + ' · Desktop error';
  return Object.assign(Error(message), {
    status,
    payload,
    error: typeof payload?.error === 'string' ? payload.error : null,
    diagnostics: Array.isArray(payload?.diagnostics) ? payload.diagnostics : null,
    activeCleared: !!payload?.activeCleared,
    restored: payload?.restored ?? null,
    approvalRequired: !!payload?.approvalRequired,
    inspection: payload?.inspection && typeof payload.inspection === 'object' ? payload.inspection : null
  });
}

function inferRecentKind(p) {
  if (/\.json$/i.test(p)) return 'config';
  if (/\.lyk$/i.test(p)) return 'file';
  if (/\.(?:gds|gdsii|gds2)$/i.test(p)) return 'gds';
  return 'folder';
}

export function sanitizeRecentFiles(list, isWindows = false) {
  if (!Array.isArray(list)) return [];
  const out = [];
  const seen = new Set();
  for (const item of list) {
    let entry = null;
    if (typeof item === 'string') {
      const p = item.trim();
      if (!p) continue;
      const name = p.split(/[\\/]/).filter(Boolean).pop() || p;
      const kind = inferRecentKind(p);
      entry = { path: p, displayName: name, kind, entryName: null };
    } else if (item && typeof item === 'object' && typeof item.path === 'string') {
      const p = item.path.trim();
      if (!p) continue;
      const name =
        typeof item.displayName === 'string' && item.displayName.trim().length > 0
          ? item.displayName.trim()
          : p.split(/[\\/]/).filter(Boolean).pop() || p;
      const kind =
        item.kind === 'folder' || item.kind === 'config' || item.kind === 'file' || item.kind === 'gds' || item.kind === 'envelope'
          ? item.kind
          : inferRecentKind(p);
      const entryName =
        typeof item.entryName === 'string' && item.entryName.trim().length > 0 ? item.entryName.trim() : null;
      entry = { path: p, displayName: name, kind, entryName };
    }
    if (!entry) continue;
    const key = normalizeDesktopPathKey(entry.path, isWindows);
    if (!key || seen.has(key)) continue;
    seen.add(key);
    out.push(entry);
    if (out.length >= 10) break;
  }
  return out;
}

export function sanitizeOpenedGds(list, isWindows = false) {
  if (!Array.isArray(list)) return [];
  const out = [];
  const seen = new Set();
  for (const item of list) {
    let entry = null;
    if (typeof item === 'string') {
      const p = item.trim();
      if (!p) continue;
      const name = p.split(/[\\/]/).filter(Boolean).pop() || p;
      entry = { path: p, displayName: name, pathKey: normalizeDesktopPathKey(p, isWindows) };
    } else if (item && typeof item === 'object' && typeof item.path === 'string') {
      const p = item.path.trim();
      if (!p) continue;
      const name =
        typeof item.displayName === 'string' && item.displayName.trim().length > 0
          ? item.displayName.trim()
          : p.split(/[\\/]/).filter(Boolean).pop() || p;
      const pathKey =
        typeof item.pathKey === 'string' && item.pathKey.length > 0
          ? item.pathKey
          : normalizeDesktopPathKey(p, isWindows);
      entry = { path: p, displayName: name, pathKey };
      if (typeof item.bytes === 'number' && Number.isFinite(item.bytes) && item.bytes >= 0) entry.bytes = item.bytes;
      if (typeof item.structures === 'number' && Number.isFinite(item.structures) && item.structures >= 0)
        entry.structures = item.structures;
      if (typeof item.layers === 'number' && Number.isFinite(item.layers) && item.layers >= 0)
        entry.layers = item.layers;
      if (Array.isArray(item.roots)) {
        const roots = item.roots.filter((r) => typeof r === 'string' && r.trim()).map((r) => r.trim());
        if (roots.length) entry.roots = roots;
      }
    }
    if (!entry) continue;
    const key = entry.pathKey || normalizeDesktopPathKey(entry.path, isWindows);
    if (!key || seen.has(key)) continue;
    seen.add(key);
    out.push(entry);
    if (out.length >= 32) break;
  }
  return out;
}

export function sanitizeResourceLibrary(raw, isWindows = false) {
  const roots = [];
  const seenRoots = new Set();
  const seenIds = new Set();
  if (Array.isArray(raw?.roots)) {
    for (const item of raw.roots) {
      if (!item || typeof item !== 'object' || typeof item.path !== 'string') continue;
      const p = item.path.trim();
      if (!p) continue;
      const key = normalizeDesktopPathKey(p, isWindows);
      if (!key || seenRoots.has(key)) continue;
      seenRoots.add(key);
      const label =
        typeof item.label === 'string' && item.label.trim().length > 0
          ? item.label.trim()
          : p.split(/[\\/]/).filter(Boolean).pop() || p;
      const rawId = typeof item.id === 'string' ? item.id.trim() : '';
      let id = rawId && /^[A-Za-z0-9_-]{1,64}$/.test(rawId) && !seenIds.has(rawId) ? rawId : '';
      if (!id) {
        const slug = label.toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 32) || 'lib';
        id = slug;
        let n = 2;
        while (seenIds.has(id)) id = slug + '_' + n++;
      }
      seenIds.add(id);
      const slots = [];
      if (Array.isArray(item.slots)) {
        for (const s of item.slots) {
          if (typeof s !== 'string') continue;
          const clean = s.trim().replace(/^@/, '');
          if (clean && clean !== 'workspace' && /^[A-Za-z0-9_-]{1,64}$/.test(clean) && !slots.includes(clean)) {
            slots.push(clean);
            if (slots.length >= 16) break;
          }
        }
      }
      roots.push({ id, label, path: p, slots });
      if (roots.length >= 64) break;
    }
  }
  const searchPaths = [];
  const seenPaths = new Set();
  if (Array.isArray(raw?.searchPaths)) {
    for (const item of raw.searchPaths) {
      if (typeof item !== 'string') continue;
      const p = item.trim();
      if (!p) continue;
      const key = normalizeDesktopPathKey(p, isWindows);
      if (!key || seenPaths.has(key)) continue;
      seenPaths.add(key);
      searchPaths.push(p);
      if (searchPaths.length >= 64) break;
    }
  }
  return { roots, searchPaths };
}

export class Desktop extends Session {
  #invoke;
  #listen;
  #Channel;
  #epoch = 0;

  constructor(invoke = defaultInvoke, listen = defaultListen, ChannelCtor = null) {
    super();
    this.#invoke = invoke;
    this.#listen = listen;
    this.#Channel = ChannelCtor;
    this.desktop = true;
    this.supportsRgbaStream = true;
    this.opened = null;
    this.info = null;
    this.recent = [];
    this.openedGds = [];
    this.resourceLibrary = { roots: [], searchPaths: [] };
    this.performance = null;
    this.settings = {};
  }

  get isWindows() {
    if (this.info?.platform) return this.info.platform === 'windows';
    return typeof navigator !== 'undefined' && /win/i.test(navigator.platform || navigator.userAgent || '');
  }

  get supportsParallelRender() {
    return typeof (this.#Channel ?? defaultChannel()) === 'function';
  }

  async renderRgba(request,consume) {
    const Channel = this.#Channel ?? defaultChannel(), channel = new Channel(), epoch = this.#epoch;
    let sequence = 0, attempt = request.attempt, terminal, error;
    channel.onmessage = raw => {
      const bytes = raw instanceof ArrayBuffer ? new Uint8Array(raw) : new Uint8Array(raw.buffer,raw.byteOffset,raw.byteLength);
      let seq;
      try {
        const size = new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength).getUint32(0,true);
        const h = JSON.parse(utf8.decode(bytes.subarray(4,4+size)));
        seq = h.sequence;
        if (h.token!==request.token || h.generation!==request.generation || h.sequence!==++sequence ||
            h.codec!==0 || terminal || epoch!==this.#epoch) throw Error('Stale RGBA packet');
        if (h.attempt < attempt) return;
        if (h.attempt > attempt) { attempt = h.attempt; consume({kind:'restart'}); }
        if (h.kind==='progress') {
          if (!error) consume(h);
        } else if (h.kind==='final' || h.kind==='preview_flush') {
          const data = bytes.subarray(4+size), [x,y,r,t]=h.rect, [a,b,c,d]=request.rectRelPx;
          if (x!==a || r!==c || y<b || t>d || t<=y || data.length!==(r-x)*(t-y)*4)
            throw Error('Invalid RGBA patch');
          if (!error) consume({...h,data});
        } else terminal=h.kind;
      } catch (e) {
        error=e;
        this.cancelRender(request.token);
      } finally {
        void this.#invoke('ack_rgba',{token:request.token,sequence:seq ?? sequence+1}).catch(()=>this.cancelRender(request.token));
      }
    };
    const summary = await this.#invoke('render_rgba',{request,onPatch:channel});
    if (error) throw error;
    const expected = summary.cancelled ? 'cancelled' : summary.unsupported ? 'unsupported'
      : request.stage==='center' ? 'center_done' : 'complete';
    if (terminal!==expected) throw Error('Missing RGBA terminal');
    return summary;
  }

  get epoch() {
    return this.#epoch;
  }

  get recordingId() {
    return this.stamp ? this.#epoch + '/' + this.stamp.revision : undefined;
  }

  async #call(path, body, renderToken) {
    let raw;
    try {
      const args = {
        path,
        body: body === undefined ? undefined : JSON.stringify(body)
      };
      if (Number.isInteger(renderToken) && renderToken > 0) args.renderToken = renderToken;
      raw = await this.#invoke('core_call', args);
    } catch (e) {
      throw decodeError(path, e);
    }
    if (raw instanceof ArrayBuffer || ArrayBuffer.isView(raw)) {
      const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw.buffer ?? raw, raw.byteOffset ?? 0, raw.byteLength ?? raw.byteLength);
      if (path === 'check') return checkReport(utf8.decode(bytes));
      return bytes;
    }
    return raw;
  }

  async start() {
    const [info, loaded, initialTarget] = await Promise.all([
      this.#invoke('desktop_info').catch(() => null),
      this.loadSettings().catch(() => ({ values: {} })),
      this.#invoke('initial_target').catch(() => null)
    ]);
    this.info = info;
    this.settings = loaded?.values && typeof loaded.values === 'object' ? loaded.values : {};
    this.recent = sanitizeRecentFiles(this.settings.recentFiles, this.isWindows);
    this.openedGds = sanitizeOpenedGds(this.settings.openedGds, this.isWindows);
    this.resourceLibrary = sanitizeResourceLibrary(this.settings.resourceLibrary, this.isWindows);
    this.performance = this.settings.performance ?? null;
    return { info, settings: this.settings, initialTarget };
  }

  async #attachControl(reqEpoch) {
    const opened = await this.control({
      op: 'open',
      request: this.next(),
      lldb_version: 1,
      vectors: 15,
      planes: 511,
      filter_groups: false,
      electrical,
      viewport: viewport()
    });
    if (reqEpoch !== this.#epoch) throw Error('Stale open reply');
    this.planes = opened.planes & 511;
    this.update(opened);
    return opened;
  }

  async openTarget(path, entryName = null, approval = null) {
    let summary;
    const args = { path, entryName };
    if (approval && typeof approval === 'object') {
      args.approval = {
        approvedOrigins: Array.isArray(approval.approvedOrigins) ? approval.approvedOrigins : [],
        envelopeSha256: typeof approval.envelopeSha256 === 'string' ? approval.envelopeSha256 : null,
        approvedLocal: !!approval.approvedLocal
      };
    }
    try {
      summary = await this.#invoke('open_target', args);
    } catch (e) {
      const err = decodeError('open_target', e);
      if (err.restored) {
        const restoredEpoch = ++this.#epoch;
        this.opened = err.restored;
        try {
          await this.#attachControl(restoredEpoch);
        } catch {
          await this.#invoke('close_target').catch(() => {});
          if (this.#epoch === restoredEpoch) {
            this.#epoch++;
            this.opened = null;
            this.stamp = null;
          }
          err.restored = null;
          err.activeCleared = true;
        }
      } else if (err.activeCleared) {
        this.#epoch++;
        this.opened = null;
        this.stamp = null;
      }
      throw err;
    }
    if (summary && typeof summary === 'object' && summary.approvalRequired) {
      return summary;
    }
    const reqEpoch = ++this.#epoch;
    this.opened = summary;
    try {
      await this.#attachControl(reqEpoch);
    } catch (e) {
      await this.#invoke('close_target').catch(() => {});
      if (this.#epoch === reqEpoch) {
        this.#epoch++;
        this.opened = null;
        this.stamp = null;
      }
      const err = decodeError('control', e);
      err.activeCleared = true;
      throw err;
    }
    const reloaded = await this.loadSettings().catch(() => null);
    if (reqEpoch === this.#epoch && reloaded?.values) {
      this.recent = sanitizeRecentFiles(reloaded.values.recentFiles, this.isWindows);
      this.openedGds = sanitizeOpenedGds(reloaded.values.openedGds, this.isWindows);
      this.resourceLibrary = sanitizeResourceLibrary(reloaded.values.resourceLibrary, this.isWindows);
      if (reloaded.values.performance) this.performance = reloaded.values.performance;
    }
    return summary;
  }

  async openClipboard(kind, text, approval = null) {
    let summary;
    const args = { kind, text };
    if (approval && typeof approval === 'object') {
      args.approval = {
        approvedOrigins: Array.isArray(approval.approvedOrigins) ? approval.approvedOrigins : [],
        envelopeSha256: typeof approval.envelopeSha256 === 'string' ? approval.envelopeSha256 : null,
        approvedLocal: !!approval.approvedLocal
      };
    }
    try {
      summary = await this.#invoke('open_clipboard', args);
    } catch (e) {
      const err = decodeError('open_clipboard', e);
      if (err.restored) {
        const restoredEpoch = ++this.#epoch;
        this.opened = err.restored;
        try {
          await this.#attachControl(restoredEpoch);
        } catch {
          await this.#invoke('close_target').catch(() => {});
          if (this.#epoch === restoredEpoch) {
            this.#epoch++;
            this.opened = null;
            this.stamp = null;
          }
          err.restored = null;
          err.activeCleared = true;
        }
      } else if (err.activeCleared) {
        this.#epoch++;
        this.opened = null;
        this.stamp = null;
      }
      throw err;
    }
    if (summary && typeof summary === 'object' && summary.approvalRequired) {
      return summary;
    }
    const reqEpoch = ++this.#epoch;
    this.opened = summary;
    try {
      await this.#attachControl(reqEpoch);
    } catch (e) {
      await this.#invoke('close_target').catch(() => {});
      if (this.#epoch === reqEpoch) {
        this.#epoch++;
        this.opened = null;
        this.stamp = null;
      }
      const err = decodeError('control', e);
      err.activeCleared = true;
      throw err;
    }
    return summary;
  }

  async closeTarget() {
    await this.#invoke('close_target');
    this.#epoch++;
    this.opened = null;
    this.stamp = null;
  }

  control(c, renderToken) {
    return this.#call('control', c, renderToken);
  }

  async view(v) {
    const reqEpoch = this.#epoch;
    const request = this.next();
    const r = await this.control({ ...v, request });
    if (
      reqEpoch !== this.#epoch ||
      !this.stamp ||
      r.request !== request ||
      BigInt(r.view) !== BigInt(this.stamp.view) + 1n
    ) {
      throw Error('Stale view reply');
    }
    this.update(r);
  }

  async render(begin, _inventory, _bitmap, opts) {
    const b = await this.control(begin, opts?.renderToken);
    return b instanceof Uint8Array ? records(b) : b;
  }

  cancelOpen() {
    return this.#invoke('cancel_open').catch(() => {});
  }

  cancelPendingEnvelope() {
    return this.#invoke('cancel_pending_envelope').catch(() => {});
  }

  cancelRender(token) {
    if (!Number.isInteger(token) || token <= 0) return Promise.resolve();
    return this.#invoke('cancel_render', { token }).catch(() => {});
  }

  async renderLayersParallel(jobs, { renderToken, current = () => true, onLayer, onTile, vectorBytesLeft }) {
    const ChannelCtor = this.#Channel ?? defaultChannel();
    if (typeof ChannelCtor !== 'function') throw Error('Parallel render channel unavailable');
    const reqEpoch = this.#epoch;
    let passActive = true;
    const stillCurrent = () => passActive && reqEpoch === this.#epoch && current();
    const channel = new ChannelCtor();

    let receivedCount = 0;
    let expectedCount = null;
    let batchCancelled = false;
    const seenIndices = new Set();
    let doneSettled = false;
    let resolveDone;
    let rejectDone;
    const donePromise = new Promise((resolve, reject) => {
      resolveDone = (val = { cancelled: batchCancelled }) => {
        if (doneSettled) return;
        doneSettled = true;
        resolve(val);
      };
      rejectDone = (err) => {
        if (doneSettled) return;
        doneSettled = true;
        reject(err);
      };
    });
    const maybeComplete = () => {
      if (expectedCount !== null && receivedCount >= expectedCount) {
        resolveDone({ cancelled: batchCancelled });
      }
    };

    const streamed = new Map();
    channel.onmessage = raw => {
      try {
        if (!stillCurrent()) {
          batchCancelled = true;
          resolveDone({ cancelled: true });
          return;
        }
        const pkt = decodeLayerPacket(raw);
        if (!pkt) {
          passActive = false;
          rejectDone(Error('Malformed parallel render packet'));
          return;
        }
        if (pkt.kind === 'partial_batch') {
          for (const part of pkt.packets) receive(part);
        } else receive(pkt);
      } catch (err) {
        passActive = false;
        rejectDone(err instanceof Error ? err : Error(String(err)));
      }
    };
    function receive(pkt) {
        if (!stillCurrent()) return;
        if (pkt.kind === 'done') {
          if (expectedCount !== null) {
            passActive = false;
            rejectDone(Error('Duplicate parallel render end-of-batch sentinel'));
            return;
          }
          if (pkt.cancelled) {
            if (pkt.expectedCount > jobs.length) {
              passActive = false;
              rejectDone(Error('Invalid cancelled parallel render sentinel'));
              return;
            }
            batchCancelled = true;
            expectedCount = pkt.expectedCount;
            maybeComplete();
            return;
          }
          if (pkt.expectedCount !== jobs.length) {
            passActive = false;
            rejectDone(
              Error(`Incomplete parallel render batch: expected ${jobs.length} layers, got ${pkt.expectedCount}`)
            );
            return;
          }
          expectedCount = pkt.expectedCount;
          maybeComplete();
          return;
        }
        const job = jobs[pkt.index];
        // A delayed preview cannot invalidate or overwrite a terminal layer.
        if (pkt.kind === 'partial' && seenIndices.has(pkt.index)) return;
        if (!job || seenIndices.has(pkt.index)) {
          passActive = false;
          rejectDone(Error('Invalid or duplicate parallel layer index'));
          return;
        }
        if (pkt.kind === 'partial') {
          if (!onTile) return;
          const blocks = [];
          const data = new DataView(pkt.payload.buffer, pkt.payload.byteOffset, pkt.payload.length);
          for (let i = 0; i < data.byteLength;) {
            const end = i + 56 + data.getUint32(i + 32, true);
            const b = decode(pkt.payload.subarray(i, end));
            if (!b.family || b.step !== pkt.step || String(b.layer) !== String(job.layer))
              throw Error('Invalid preview block');
            blocks.push(b);
            i = end;
          }
          let layer = streamed.get(pkt.index);
          if (!layer || pkt.attempt > layer.attempt) {
            layer = {attempt:pkt.attempt,step:pkt.step,tiles:[],area:0};
            streamed.set(pkt.index,layer);
          }
          if (pkt.attempt !== layer.attempt || layer.step !== pkt.step) return;
          const [x,y,r,t] = pkt.area;
          layer.area += (r-x)*(t-y);
          const keep = onTile({index:pkt.index, layerIndex:job.layerIndex, attempt:pkt.attempt,
            area:pkt.area, step:pkt.step, blocks});
          if (keep !== false) layer.tiles.push({area:pkt.area,blocks});
          else layer.capped = true;
          return; // Only terminal packets count toward Done.
        }
        seenIndices.add(pkt.index);
        receivedCount++;
        if (pkt.kind === 'ready') {
          const jobKey = {
            revision: '1',
            view: '1',
            request: String(pkt.index + 1),
            tx_id: String(pkt.index + 1),
            layer: job.layer,
            group: 0,
            covered_box: job.coveredBox,
            step: pkt.step,
            target: pkt.bitmap ? 'tiles' : 'vectors',
            ...(pkt.bitmap ? { plane_mask: 511 } : { kinds: 15 }),
            expected: null
          };
          try {
            let set;
            if (pkt.streamed) {
              const layer = streamed.get(pkt.index);
              const [x,y,r,t] = job.coveredBox.map(Number);
              if (!layer || layer.step !== pkt.step || layer.area !== (r-x)*(t-y))
                throw Error('Incomplete streamed layer');
              const blocks = layer.tiles.flatMap(tile => tile.blocks);
              // Keep the preview arrays as the texture keys through commit.
              blocks.tileParts = layer.tiles.map(tile => tile.blocks);
              set = {begin:jobKey,blocks,areas:layer.capped ? layer.tiles.map(tile=>tile.area) : null};
            } else set = publish(records(pkt.payload), jobKey, stillCurrent, 511, vectorBytesLeft?.());
            streamed.delete(pkt.index);
            onLayer({
              index: pkt.index,
              layerIndex: job.layerIndex,
              status: 'ready',
              set,
              step: pkt.step,
              bitmap: pkt.bitmap
            });
          } catch (err) {
            onLayer({ index: pkt.index, layerIndex: job.layerIndex, status: 'error', error: err });
          }
        } else if (pkt.kind === 'reduce') {
          onLayer({ index: pkt.index, layerIndex: job.layerIndex, status: 'reduce' });
        } else if (pkt.kind === 'unsupported') {
          onLayer({ index: pkt.index, layerIndex: job.layerIndex, status: 'unsupported', reason: utf8.decode(pkt.payload) });
        } else if (pkt.kind === 'cancelled') {
          batchCancelled = true;
          onLayer({ index: pkt.index, layerIndex: job.layerIndex, status: 'cancelled' });
        } else {
          const msg = pkt.payload.byteLength ? utf8.decode(pkt.payload) : 'Parallel layer render error';
          onLayer({ index: pkt.index, layerIndex: job.layerIndex, status: 'error', error: Error(msg) });
        }
        maybeComplete();
    }
    const payloadJobs = jobs.map((j) => ({
      layer: j.layer,
      bitmap: !!j.bitmap,
      preferVectors: !!j.preferVectors,
      wholeScope: !!j.wholeScope,
      previewStep: j.previewStep ?? null,
      ...(j.focusBox && {focusBox:j.focusBox}),
      coveredBox: j.coveredBox
    }));
    let watchdog = null, summary;
    try {
      try {
        summary = await this.#invoke('render_layers_parallel', {
          jobs: payloadJobs,
          streamTiles: !!onTile,
          renderToken,
          onLayer: channel
        });
      } catch (e) {
        passActive = false;
        resolveDone({ cancelled: true });
        throw decodeError('render_layers_parallel', e);
      }
      if (!doneSettled) {
        if (!stillCurrent()) {
          batchCancelled = true;
          resolveDone({ cancelled: true });
        } else {
          watchdog = setInterval(() => {
            if (!stillCurrent()) {
              batchCancelled = true;
              resolveDone({ cancelled: true });
            }
          }, 25);
        }
      }
      const result = await donePromise;
      return summary?.stats ? { ...result, stats: summary.stats } : result;
    } finally {
      passActive = false;
      if (watchdog !== null) clearInterval(watchdog);
      channel.onmessage = () => {};
    }
  }

  check(root, level) {
    // Native accepts a JSON u64. Never round a depth through Number.
    const value = level?.depth !== undefined ? JSON.rawJSON(level.depth) : level;
    return this.#call('check', { root, level: value });
  }

  async status() {
    const reqEpoch = this.#epoch;
    const s = await this.#call('status');
    return { ...s, inventoryRevision: s.generation, epoch: reqEpoch, generation: reqEpoch + ':' + s.generation };
  }

  async refresh() {
    const reqEpoch = this.#epoch;
    const s = await this.#call('refresh');
    return { ...s, epoch: reqEpoch, generation: reqEpoch + ':' + s.generation };
  }

  file({ root, file }) {
    return this.#call('file', { root, file });
  }

  save(base, text) {
    return this.#call('save', { base, text });
  }

  async entry(entry_name) {
    const reqEpoch = this.#epoch;
    const s = await this.#call('entry', { entry_name });
    if (reqEpoch === this.#epoch && this.opened) {
      this.opened = { ...this.opened, entryName: entry_name };
    }
    return { ...s, epoch: reqEpoch, generation: reqEpoch + ':' + s.generation };
  }

  async assembly(patch) {
    const reqEpoch = this.#epoch;
    const s = await this.#call('assembly', patch ?? {});
    return { ...s, epoch: reqEpoch, generation: reqEpoch + ':' + s.generation };
  }

  exportAssembly() {
    return this.#call('assembly/export');
  }

  async exportEvalConfig() {
    try {
      return await this.#invoke('export_eval_config');
    } catch (e) {
      throw decodeError('export_eval_config', e);
    }
  }

  replay(i) {
    return this.#call('replay_interval', { ...i, node: String(i.node) });
  }

  #deferredStubsFromMeta(meta) {
    const logical_roots = Array.isArray(meta?.logical_roots)
      ? meta.logical_roots.map((id) => ({ logical_root_id: id }))
      : [];
    return {
      manifest: { logical_roots, master_count: 0, masters: [] },
      report: { status: 'ok', completed: true, diagnostics: [], warnings: {} },
      evidence: {
        effective_dbu_um: meta?.effective_dbu_um ?? { num: '1', den: '1000', text: '0.001' },
        effective_grid_um: meta?.effective_grid_um ?? { num: '1', den: '1000', text: '0.001' },
        bound_tech_impl: meta?.bound_tech_impl ?? null,
        source_inputs: meta?.source_inputs ?? { roots: [], sources: [], netlists: [], external_gds: [] },
        logical_roots,
        generations: []
      }
    };
  }

  async snapshot() {
    const reqEpoch = this.#epoch;
    const status = await this.status();
    if (reqEpoch !== this.#epoch) throw Error('Recording changed during load');
    const result = { status };
    if (status.invalidation && this.stamp) this.update({ ...status.invalidation, view: this.stamp.view });
    result.load = await this.#call('load');
    if (reqEpoch !== this.#epoch) throw Error('Recording changed during load');
    if (result.load?.no_recording) {
      const end = await this.status();
      if (reqEpoch !== this.#epoch || end.generation !== status.generation) {
        throw Error('Recording changed during load');
      }
      result.noRecording = true;
      return result;
    }
    if (result.load?.has_inventory && result.load?.deferred_artifacts && result.load?.meta) {
      Object.assign(result, this.#deferredStubsFromMeta(result.load.meta));
      result.deferredArtifacts = true;
      result.inventory = await this.#call('inventory');
      if (reqEpoch !== this.#epoch) throw Error('Recording changed during load');
    } else {
      for (const k of ['manifest', 'report', 'evidence']) {
        result[k] = await this.#call(k);
        if (reqEpoch !== this.#epoch) throw Error('Recording changed during load');
      }
      if (result.load?.has_inventory) {
        result.inventory = await this.#call('inventory');
        if (reqEpoch !== this.#epoch) throw Error('Recording changed during load');
      } else {
        for (const k of ['record', 'gds']) {
          result[k] = await this.#call(k);
          if (reqEpoch !== this.#epoch) throw Error('Recording changed during load');
        }
      }
    }
    const end = await this.status();
    if (reqEpoch !== this.#epoch || end.generation !== status.generation) {
      throw Error('Recording changed during load');
    }
    return result;
  }

  async hydrateArtifacts(snap, step = (fn) => fn()) {
    const reqEpoch = this.#epoch;
    const expectedGen = snap?.status?.generation;
    const out = {};
    for (const k of ['manifest', 'report', 'evidence']) {
      out[k] = await step(() => this.#call(k));
      if (out[k] === undefined) return null;
      if (reqEpoch !== this.#epoch) throw Error('Recording changed during artifact hydration');
    }
    const end = await step(() => this.status());
    if (end === undefined) return null;
    if (reqEpoch !== this.#epoch || (expectedGen != null && end.generation !== expectedGen)) {
      throw Error('Recording changed during artifact hydration');
    }
    return out;
  }

  pickOpenFile() {
    return this.#invoke('pick_open_file');
  }

  pickOpenGdsFiles() {
    return this.#invoke('pick_open_gds_files').then((list) => (Array.isArray(list) ? list : []));
  }

  pickOpenFolder() {
    return this.#invoke('pick_open_folder');
  }

  pickMountFolder(slot) {
    return this.#invoke('pick_mount_folder', { slot: String(slot ?? '') });
  }

  pickNetlistFile(name, defaultPath = '') {
    return this.#invoke('pick_netlist_file', {
      name: String(name ?? ''),
      defaultPath: defaultPath ? String(defaultPath) : null
    });
  }

  pickResourceRootFolder() {
    return this.#invoke('pick_resource_root_folder');
  }

  pickSearchPathFolder() {
    return this.#invoke('pick_search_path_folder');
  }

  async getResourceLibrary() {
    const lib = await this.#invoke('get_resource_library');
    this.resourceLibrary = sanitizeResourceLibrary(lib, this.isWindows);
    this.settings.resourceLibrary = this.resourceLibrary;
    return this.resourceLibrary;
  }

  async saveResourceLibrary(library) {
    let saved;
    try {
      saved = await this.#invoke('save_resource_library', { library });
    } catch (e) {
      throw decodeError('save_resource_library', e);
    }
    this.resourceLibrary = sanitizeResourceLibrary(saved, this.isWindows);
    this.settings.resourceLibrary = this.resourceLibrary;
    return this.resourceLibrary;
  }

  async addResourceRoot(path, label = null, slots = []) {
    let saved;
    try {
      saved = await this.#invoke('add_resource_root', {
        path: String(path ?? ''),
        label: label ? String(label) : null,
        slots: Array.isArray(slots) ? slots : []
      });
    } catch (e) {
      throw decodeError('add_resource_root', e);
    }
    this.resourceLibrary = sanitizeResourceLibrary(saved, this.isWindows);
    this.settings.resourceLibrary = this.resourceLibrary;
    return this.resourceLibrary;
  }

  async removeResourceRoot(idOrPath) {
    const saved = await this.#invoke('remove_resource_root', { idOrPath: String(idOrPath ?? '') });
    this.resourceLibrary = sanitizeResourceLibrary(saved, this.isWindows);
    this.settings.resourceLibrary = this.resourceLibrary;
    return this.resourceLibrary;
  }

  async addSearchPath(path) {
    let saved;
    try {
      saved = await this.#invoke('add_search_path', { path: String(path ?? '') });
    } catch (e) {
      throw decodeError('add_search_path', e);
    }
    this.resourceLibrary = sanitizeResourceLibrary(saved, this.isWindows);
    this.settings.resourceLibrary = this.resourceLibrary;
    return this.resourceLibrary;
  }

  async removeSearchPath(path) {
    const saved = await this.#invoke('remove_search_path', { path: String(path ?? '') });
    this.resourceLibrary = sanitizeResourceLibrary(saved, this.isWindows);
    this.settings.resourceLibrary = this.resourceLibrary;
    return this.resourceLibrary;
  }

  pickOpenManifest() {
    return this.#invoke('pick_open_manifest');
  }

  pickCacheDir() {
    return this.#invoke('pick_cache_dir');
  }

  async listOpenedGds() {
    const list = await this.#invoke('list_opened_gds');
    this.openedGds = sanitizeOpenedGds(list, this.isWindows);
    return this.openedGds;
  }

  async addOpenedGds(entries) {
    const clean = sanitizeOpenedGds(entries, this.isWindows);
    const list = await this.#invoke('add_opened_gds', { entries: clean });
    this.openedGds = sanitizeOpenedGds(list, this.isWindows);
    return this.openedGds;
  }

  async removeOpenedGds(path) {
    const list = await this.#invoke('remove_opened_gds', { path });
    this.openedGds = sanitizeOpenedGds(list, this.isWindows);
    return this.openedGds;
  }

  async getPerformanceSettings() {
    const perf = await this.#invoke('get_performance_settings');
    if (perf && typeof perf === 'object') this.performance = perf;
    return perf;
  }

  async savePerformanceSettings(settings) {
    let saved;
    try {
      saved = await this.#invoke('save_performance_settings', { settings });
    } catch (e) {
      throw decodeError('save_performance_settings', e);
    }
    if (saved && typeof saved === 'object') {
      this.performance = saved;
      this.settings.performance = saved;
    }
    return saved;
  }

  async memoryStats() {
    try {
      return await this.#invoke('core_memory_stats');
    } catch {
      return null;
    }
  }

  async nodeRefs(node, offset, limit, { inventoryRevision: revision, epoch }) {
    if (epoch !== this.#epoch) throw Error('Recording changed during reference load');
    const recording = this.recordingId;
    const page = await this.#call('node_refs', { node, offset, limit, revision });
    if (epoch !== this.#epoch || recording !== this.recordingId) throw Error('Recording changed during reference load');
    return page;
  }

  gdsCacheStats() {
    return this.#invoke('gds_cache_stats');
  }

  gdsCacheClear() {
    return this.#invoke('gds_cache_clear');
  }

  async exportGds() {
    try {
      return await this.#invoke('export_gds');
    } catch (e) {
      throw decodeError('export_gds', e);
    }
  }

  async saveStyleFile(suggestedName, content) {
    try {
      return await this.#invoke('save_style_file', { suggestedName, content });
    } catch (e) {
      throw decodeError('save_style_file', e);
    }
  }

  async viewportTexts(request) {
    const epoch = this.#epoch;
    const reply = await this.#invoke('viewport_texts', { request });
    if (epoch !== this.#epoch) return { items: [], truncated: false };
    return reply;
  }

  loadSettings() {
    return this.#invoke('load_settings');
  }

  saveSetting(key, value) {
    this.settings[key] = value;
    return this.#invoke('save_setting', { key, value }).catch(() => {});
  }

  async clearRecent() {
    await this.#invoke('clear_recent_files');
    this.recent = [];
  }

  setTitle(title) {
    return this.#invoke('set_title', { title }).catch(() => {});
  }

  setDirty(dirty) {
    return this.#invoke('set_dirty', { dirty: !!dirty }).catch(() => {});
  }

  syncMenu(lang, hasDesign, entries = null, activeEntry = null, readonlyGds = false) {
    return this.#invoke('sync_menu', {
      lang,
      hasDesign: !!hasDesign,
      entries: Array.isArray(entries) ? entries : null,
      activeEntry: typeof activeEntry === 'string' && activeEntry ? activeEntry : null,
      readonlyGds: !!readonlyGds,
      ...(this.readonlyEnvelope ? { readonlyEnvelope: true } : {})
    }).catch(() => {});
  }

  setMenuEnabled(id, enabled) {
    return this.#invoke('set_menu_enabled', { id, enabled: !!enabled }).catch(() => {});
  }

  finishStartup() {
    return this.#invoke('finish_startup').catch(() => {});
  }

  openEventsReady() {
    return this.#invoke('open_events_ready').catch(() => {});
  }

  async version() {
    const getVersion = typeof window !== 'undefined' ? window.__TAURI__?.app?.getVersion : null;
    if (typeof getVersion === 'function') {
      try {
        const v = await getVersion();
        if (typeof v === 'string' && v) return v;
      } catch {}
    }
    if (typeof this.info?.version === 'string' && this.info.version) return this.info.version;
    const info = await this.#invoke('desktop_info').catch(() => null);
    if (info && typeof info === 'object') this.info = info;
    return typeof info?.version === 'string' ? info.version : '';
  }

  browse(url) {
    return this.#invoke('plugin:opener|open_url', { url });
  }

  openDefaultApps() {
    return this.#invoke('open_default_apps');
  }

  onOpenedFiles(handler) {
    return this.onEvent('opened-files', (paths) => {
      if (Array.isArray(paths) && paths.length) handler(paths);
    });
  }

  quit() {
    return this.#invoke('quit').catch(() => {});
  }

  agentBridgeStatus() {
    return this.#invoke('agent_bridge_status');
  }

  agentBridgeStart() {
    return this.#invoke('agent_bridge_start');
  }

  agentBridgeStop() {
    return this.#invoke('agent_bridge_stop');
  }

  agentBridgeRotateKey() {
    return this.#invoke('agent_bridge_rotate_key');
  }

  agentBridgeReply(reqId, result) {
    return this.#invoke('agent_bridge_reply', { reqId, result }).catch(() => false);
  }

  onEvent(name, handler) {
    return this.#listen(name, (event) => handler(event?.payload));
  }
}
