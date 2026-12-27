import { el, node, positionRailMenu, t } from './chrome.js';

export const MIN_MEMORY_LIMIT_MB = 256;
export const MAX_MEMORY_LIMIT_MB = 32768;
export const DEFAULT_MEMORY_LIMIT_MB = 1024;

export const MIN_PAGE_CACHE_MB = 24;
export const MAX_PAGE_CACHE_MB = 512;
export const DEFAULT_PAGE_CACHE_MB = 128;

export const MIN_VECTOR_AUTO_THRESHOLD = 1_000;
export const MAX_VECTOR_AUTO_THRESHOLD = 50_000_000;
export const DEFAULT_VECTOR_AUTO_THRESHOLD = 100_000;
export const VECTOR_AUTO_PRESETS = [10_000, 50_000, 100_000, 250_000, 500_000,
  1_000_000, 2_000_000, 5_000_000, 10_000_000];

export const MAX_WORKERS = 256;

export const MIN_DISK_CACHE_MAX_MB = 512;
export const MAX_DISK_CACHE_MAX_MB = 16384;
export const DEFAULT_DISK_CACHE_MAX_MB = 2048;

export const MEMORY_PRESETS_MB = [512, 1024, 2048, 4096, 8192, 16384];
export const PAGE_CACHE_PRESETS_MB = [24, 64, 128, 256, 512];
export const DISK_CACHE_PRESETS_MB = [512, 1024, 2048, 4096, 8192, 16384];

function clampInt(value, min, max, fallback) {
  const n = typeof value === 'number' ? value : Number(value);
  if (!Number.isFinite(n)) return fallback;
  return Math.max(min, Math.min(max, Math.round(n)));
}

function precisionHint(value) {
  if (value===1) return t('将不超过 1px 的单元和阵列块填成色块（物理像素）','Fill cells and array blocks up to 1px (physical pixel)');
  if (value===254) return t('将不超过 8px 的单元和阵列块填成色块（逻辑像素）','Fill cells and array blocks up to 8px (logical pixels) with color');
  return t(`隐藏不超过 ${value}px 的单元、阵列块和图形（逻辑像素）`,`Hide cells, array blocks and shapes up to ${value}px (logical pixels)`);
}

export function precisionChoices() {
  return [[1,t('精确','Fine')],[254,t('高清','HD')],
    [16,t('简略','Light')],[64,t('极简','Minimal')]];
}

function autoHint() {
  return t('位图渲染优先缓存对象，内存不足时使用层位图。','Bitmap rendering caches objects when memory allows and uses layer bitmaps otherwise.');
}

function modes(rgba = true) {
  if (!rgba) {
    return [['auto', t('自动', 'Auto')], ['vectors', t('矢量', 'Vector')], ['direct', t('位图', 'Bitmap')]];
  }
  return [['auto',t('自动','Auto')],['vectors',t('矢量','Vector')],
    ['direct',t('层位图','Layer bitmap')],['cached',t('对象位图','Object bitmap')]];
}

export function resourceLimits(desktop, compact, gl, nav=globalThis.navigator) {
  const size=gl?.getParameter?.(gl.MAX_TEXTURE_SIZE) || 4096;
  const low=compact || (nav?.deviceMemory??4)<=2 || (nav?.hardwareConcurrency??4)<=2 || size<4096;
  const mb=desktop?512:Math.min(low?48:128,(nav?.deviceMemory??4)*32,size*size/262144);
  return {bytes:mb*1048576,threshold:desktop?Infinity:low?25000:Math.min(100000,mb*1000),
    surround:desktop&&!compact};
}

export function memoryRows(stats,gpu) {
  const fmt=n=>n==null?'—':formatByteSize(n);
  const hit=stats.pageCacheHits??0, count=hit+(stats.pageCacheMisses??0);
  return [
    [t('进程工作集','Working set'),fmt(stats.processWorkingSetBytes)],
    [t('进程专用内存','Private bytes'),fmt(stats.processPrivateBytes)],
    [t('核心受管预算','Managed budget'),fmt(stats.managedUsedBytes)+' / '+fmt(stats.managedLimitBytes)],
    [t('共享解码缓存','Shared decode cache'),fmt((stats.pageEntriesBytes??0)+(stats.pageChunksBytes??0)+(stats.pageRefsBytes??0))+' / '+fmt(stats.sharedCacheLimitBytes)],
    [t('几何页 / 引用块 / 紧凑引用','Pages / chunks / SimpleRefs'),[stats.pageEntriesBytes,stats.pageChunksBytes,stats.pageRefsBytes].map(fmt).join(' / ')],
    [t('命中率 / 重建次数','Hit rate / rebuilds'),(count?(100*hit/count).toFixed(1)+'%':'—')+' / '+(stats.pageCacheRebuilds??0)],
    [t('对象位图掩码','Object bitmap masks'),fmt(stats.maskCacheBytes)],
    [t('GPU 表面估算','Estimated GPU surfaces'),fmt(gpu?.bytes)]
  ];
}

export function defaultPerformanceSettings() {
  return {
    precisionPx: 254, engineMode: 'auto',
    vectorAutoThreshold: DEFAULT_VECTOR_AUTO_THRESHOLD,
    memoryLimitMb: DEFAULT_MEMORY_LIMIT_MB,
    pageCacheMb: DEFAULT_PAGE_CACHE_MB,
    workers: 0,
    diskCacheEnabled: true,
    diskCacheDir: null,
    diskCacheMaxMb: DEFAULT_DISK_CACHE_MAX_MB
  };
}

export function sanitizePerformanceSettings(raw) {
  const d = defaultPerformanceSettings();
  if (!raw || typeof raw !== 'object') return d;
  const dir = typeof raw.diskCacheDir === 'string' && raw.diskCacheDir.trim() ? raw.diskCacheDir.trim() : null;
  return {
    ...('precisionPx' in raw || 'engineMode' in raw ? {
      precisionPx: [1,16,64,254].includes(raw.precisionPx) ? raw.precisionPx : ({0:1,2:1,8:16,255:64}[raw.precisionPx] ?? 254),
      engineMode: ['auto','vectors','direct','cached'].includes(raw.engineMode) ? raw.engineMode : 'auto'
    } : {}),
    vectorAutoThreshold: clampInt(raw.vectorAutoThreshold ?? d.vectorAutoThreshold,
      MIN_VECTOR_AUTO_THRESHOLD, MAX_VECTOR_AUTO_THRESHOLD, d.vectorAutoThreshold),
    memoryLimitMb: clampInt(raw.memoryLimitMb, MIN_MEMORY_LIMIT_MB, MAX_MEMORY_LIMIT_MB, d.memoryLimitMb),
    pageCacheMb: clampInt(raw.pageCacheMb, MIN_PAGE_CACHE_MB, MAX_PAGE_CACHE_MB, d.pageCacheMb),
    workers: clampInt(raw.workers, 0, MAX_WORKERS, d.workers),
    diskCacheEnabled: typeof raw.diskCacheEnabled === 'boolean' ? raw.diskCacheEnabled : d.diskCacheEnabled,
    diskCacheDir: dir,
    diskCacheMaxMb: clampInt(raw.diskCacheMaxMb, MIN_DISK_CACHE_MAX_MB, MAX_DISK_CACHE_MAX_MB, d.diskCacheMaxMb)
  };
}

export function formatMbLabel(mb) {
  if (mb >= 1024 && mb % 1024 === 0) return mb / 1024 + ' GiB';
  return mb + ' MiB';
}

export function formatByteSize(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n < 0) return '0 B';
  if (n < 1024) return Math.round(n) + ' B';
  if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KiB';
  if (n < 1024 * 1024 * 1024) return (n / (1024 * 1024)).toFixed(1) + ' MiB';
  return (n / (1024 * 1024 * 1024)).toFixed(2) + ' GiB';
}

export function memoryStatus(stats, pool) {
  const label = t('缓存与内存设置', 'Cache & Memory Settings');
  if (!stats) return { text: label, title: label };
  if (stats.processWorkingSetBytes != null) return {
    text: 'WS '+formatByteSize(stats.processWorkingSetBytes),
    title: memoryRows(stats,pool).map(row=>row.join(' · ')).join('\n')
  };
  const gpu = pool?.bytes ?? 0, limit = pool?.limit ?? 0;
  const mib = n => Math.round(n / 1048576);
  const disk = stats.diskCacheEnabled ? t('磁盘 ✓', 'Disk ✓') : t('磁盘关', 'Disk off');
  return {
    text: `${mib(stats.managedUsedBytes + gpu)} / ${mib(stats.managedLimitBytes + limit)} MiB · ${disk}`,
    title: [label, `Core ${formatByteSize(stats.managedUsedBytes)} / ${formatByteSize(stats.managedLimitBytes)}`,
      `GPU ${formatByteSize(gpu)} / ${formatByteSize(limit)}`,
      `Disk ${formatByteSize(stats.diskCacheUsedBytes)} / ${formatByteSize(stats.diskCacheMaxBytes)}`].join('\n')
  };
}

export function createCacheSettingsController({ session, desktop = false, embedded = false, hasDesign = () => false, onReload = null,
  precisionAvailable = true, gpuStats = () => null, onThresholdChange = null, scopeReadout = () => '', modal = null }) {
  const local=desktop && !embedded;
  const rgba=!!(local && session?.supportsRgbaStream);
  const normalizeMode=m=>(!rgba && m==='cached' ? 'direct' : m || 'auto');
  let current = sanitizePerformanceSettings(local ? session?.performance ?? session?.settings?.performance : null);
  current.engineMode = normalizeMode(current.engineMode);
  let lastStats = null, memory;
  const rail = typeof document!=='undefined' && el('precisionRail');
  const toggle = rail && el('precisionToggle'), menu = rail && el('precisionMenu');
  function close() {
    menu.hidden=true;
    toggle.setAttribute('aria-expanded','false');
  }
  function refresh() {
    if (!rail) return;
    rail.hidden=false;
    const value=current.precisionPx ?? 254, mode=normalizeMode(current.engineMode);
    const engineChoices=modes(rgba);
    const vector=mode==='vectors', desc=(engineChoices.find(([id])=>id===mode) ?? engineChoices[0])[1];
    const label=precisionChoices().find(([n])=>n===value)[1];
    const enShort = { Minimal: 'Min', Vector: 'Vec', Bitmap: 'Bmp' };
    const rawLabel = vector ? t('矢量','Vector') : precisionAvailable ? label :
      mode==='auto' ? t('自动','Auto') : t('位图','Bitmap');
    toggle.textContent = enShort[rawLabel] ?? rawLabel;
    toggle.dataset.mode=mode;
    toggle.title=desc+' · '+(!precisionAvailable?t('固定精度','Fixed precision'):
      vector?t('位图精度已保留','Bitmap precision retained'):precisionHint(value));
    toggle.setAttribute('aria-label',toggle.title);
    const row=(key,choices)=>{
      const group=node('div','','render-options');
      group.dataset.cols=String(choices.length);
      for (const [n,label] of choices) {
        const b=node('button',label), precision=key==='precisionPx';
        b.type='button';
        b.dataset[precision?'precision':'engine']=String(n);
        b.title=precision?precisionHint(n):rgba && n==='auto' ? autoHint() : label;
        if (precision && (vector || !precisionAvailable)) {
          b.disabled=true;
          group.title=precisionAvailable?t('位图模式生效','Available in bitmap mode'):t('此服务使用固定精度','This server uses fixed precision');
          b.title=group.title;
        }
        if (!rgba && !precision && n==='direct') b.title=session?.supportsRgbaStream
          ? t('单画布图层位图渲染','Single-canvas layer bitmap rendering')
          : t('兼容位图，资源不足时简化显示','Compatibility bitmap with simplified fallback');
        b.setAttribute('aria-pressed',String((precision?value:mode)===n));
        b.onclick=async()=>{
          close();
          if ((precision?value:mode)===n) return;
          toggle.disabled=true;
          try {
            const next={...current,[key]:n};
            current=sanitizePerformanceSettings(local ? await session.savePerformanceSettings?.(next) ?? next : next);
            current.engineMode=normalizeMode(current.engineMode);
            refresh();
            onThresholdChange?.(current.vectorAutoThreshold,key==='engineMode');
          } catch(e) { modal?.(e.message); }
          finally { toggle.disabled=false; }
        };
        group.append(b);
      }
      return group;
    };
    menu.replaceChildren(row('engineMode',engineChoices),row('precisionPx',precisionChoices()));
  }
  if (rail) {
    refresh();
    toggle.onclick=()=>{
      const opening=menu.hidden;
      if (opening) {
        refresh();
        document.dispatchEvent(new CustomEvent('panel-popover-open',{detail:{source:toggle}}));
      }
      menu.hidden=!opening;
      toggle.setAttribute('aria-expanded',String(opening));
      if (opening) positionRailMenu(rail,menu);
    };
    document.addEventListener('panel-popover-open',e=>{if (e.detail?.source!==toggle) close();});
    document.addEventListener('pointerdown',e=>{if (!rail.contains(e.target)) close();},true);
    document.addEventListener('keydown',e=>{
      if (e.key==='Escape' && !menu.hidden) { e.stopPropagation(); close(); toggle.focus(); }
    },true);
  }

  if (!local) return {enabled:false,openDialog(){},syncDialog:refresh,current:()=>({...current,engineMode:normalizeMode(current.engineMode)}),syncMode};
  function syncMode(mode) {
    current={...current,engineMode:normalizeMode(mode)};
    refresh();
  }
  function renderModal(draft, stats, statusNote = '') {
    const dlg = el('cacheSettingsModal');
    if (!dlg) return;
    dlg.replaceChildren();

    const h3 = node('h3', t('缓存与内存设置', 'Cache & Memory Settings'));

    // Section 1: Memory & Concurrency
    const memGroup = document.createElement('fieldset');
    memGroup.className = 'perf-group';
    memGroup.append(node('legend', t('内存与并发', 'Memory & Concurrency')));

    // Memory Budget
    const memRow = node('div', '', 'perf-row');
    const memLbl = document.createElement('label');
    memLbl.htmlFor = 'perfMemPreset';
    memLbl.textContent = t('内存预算上限', 'Memory Budget');
    const memInline = node('div', '', 'perf-inline');
    const memPreset = document.createElement('select');
    memPreset.id = 'perfMemPreset';
    for (const mb of MEMORY_PRESETS_MB) {
      const opt = new Option(
        formatMbLabel(mb) + (mb === DEFAULT_MEMORY_LIMIT_MB ? ' (' + t('默认', 'Default') + ')' : ''),
        String(mb)
      );
      memPreset.add(opt);
    }
    memPreset.add(new Option(t('自定义…', 'Custom…'), 'custom'));
    const memInput = document.createElement('input');
    memInput.id = 'perfMemCustom';
    memInput.type = 'number';
    memInput.className = 'perf-num';
    memInput.min = String(MIN_MEMORY_LIMIT_MB);
    memInput.max = String(MAX_MEMORY_LIMIT_MB);
    memInput.step = '128';
    memInput.value = String(draft.memoryLimitMb);
    memInput.setAttribute('aria-label', t('内存预算 (MiB)', 'Memory budget (MiB)'));
    const memUnit = node('span', 'MiB', 'perf-unit');
    memPreset.value = MEMORY_PRESETS_MB.includes(draft.memoryLimitMb) ? String(draft.memoryLimitMb) : 'custom';
    memInline.append(memPreset, memInput, memUnit);
    memRow.append(memLbl, memInline);

    const memWarn = node('p', '', 'perf-warn');
    memWarn.hidden = true;

    const validateMem = () => {
      const n = Number(memInput.value);
      if (!Number.isFinite(n) || n < MIN_MEMORY_LIMIT_MB || n > MAX_MEMORY_LIMIT_MB) {
        memWarn.textContent = t(
          `请输入 ${MIN_MEMORY_LIMIT_MB} – ${MAX_MEMORY_LIMIT_MB} MiB 之间的数值`,
          `Enter a value between ${MIN_MEMORY_LIMIT_MB} and ${MAX_MEMORY_LIMIT_MB} MiB`
        );
        memWarn.hidden = false;
        return false;
      }
      memWarn.hidden = true;
      draft.memoryLimitMb = Math.round(n);
      return true;
    };

    memPreset.onchange = () => {
      if (memPreset.value !== 'custom') {
        draft.memoryLimitMb = Number(memPreset.value);
        memInput.value = String(draft.memoryLimitMb);
        memWarn.hidden = true;
      } else {
        memInput.focus();
      }
      syncReloadBtn();
    };
    memInput.oninput = () => {
      const n = Number(memInput.value);
      memPreset.value = MEMORY_PRESETS_MB.includes(n) ? String(n) : 'custom';
      validateMem();
      syncReloadBtn();
    };

    // Page Cache
    const pageRow = node('div', '', 'perf-row');
    const pageLbl = document.createElement('label');
    pageLbl.htmlFor = 'perfPageCache';
    pageLbl.textContent = t('页与外置图元缓存', 'Page & Blob Cache');
    const pageSel = document.createElement('select');
    pageSel.id = 'perfPageCache';
    for (const mb of PAGE_CACHE_PRESETS_MB) {
      pageSel.add(
        new Option(
          formatMbLabel(mb) + (mb === DEFAULT_PAGE_CACHE_MB ? ' (' + t('默认', 'Default') + ')' : ''),
          String(mb)
        )
      );
    }
    if (!PAGE_CACHE_PRESETS_MB.includes(draft.pageCacheMb)) {
      pageSel.add(new Option(formatMbLabel(draft.pageCacheMb), String(draft.pageCacheMb)));
    }
    pageSel.value = String(draft.pageCacheMb);
    pageSel.onchange = () => {
      draft.pageCacheMb = Number(pageSel.value);
    };
    pageRow.append(pageLbl, pageSel);

    // Worker Threads
    const cores = Math.max(1, Number(stats?.cpuCores) || Number(navigator?.hardwareConcurrency) || 4);
    const workerRow = node('div', '', 'perf-row');
    const workerLbl = document.createElement('label');
    workerLbl.htmlFor = 'perfWorkers';
    workerLbl.textContent = t('并行工作线程数', 'Worker Threads');
    const workerSel = document.createElement('select');
    workerSel.id = 'perfWorkers';
    workerSel.add(new Option(t(`自动 (${cores} 核)`, `Auto (${cores} cores)`), '0'));
    for (let i = 1; i <= cores; i++) {
      workerSel.add(new Option(String(i), String(i)));
    }
    if (draft.workers > cores) {
      workerSel.add(new Option(String(draft.workers), String(draft.workers)));
    }
    workerSel.value = String(draft.workers);
    workerSel.onchange = () => {
      draft.workers = Number(workerSel.value);
    };
    workerRow.append(workerLbl, workerSel);

    memGroup.append(memRow, memWarn, pageRow, workerRow);

    const modeGroup = node('fieldset', '', 'perf-group');
    modeGroup.append(node('legend', t('渲染模式切换', 'Render Mode Threshold')));
    if (session.supportsRgbaStream) {
      const select = (key, title, entries) => {
        const line = node('div', '', 'perf-row'), label = node('label', title), control = node('select');
        label.htmlFor = control.id = 'perf' + key[0].toUpperCase() + key.slice(1);
        for (const [value,name] of entries) {
          const option=new Option(name, String(value));
          if (key==='precisionPx') option.title=precisionHint(value);
          if (key==='engineMode' && value==='auto') option.title=autoHint();
          control.add(option);
        }
        control.value = String(draft[key] ?? defaultPerformanceSettings()[key]);
        if (key==='precisionPx') control.title=precisionHint(Number(control.value));
        control.onchange = () => {
          draft[key] = key === 'precisionPx' ? Number(control.value) : control.value;
          if (key==='precisionPx') control.title=precisionHint(draft[key]);
        };
        line.append(label,control);
        modeGroup.append(line);
      };
      select('precisionPx', t('位图精度','Bitmap precision'), precisionChoices());
      select('engineMode', t('渲染模式','Render mode'), modes());
      const engine=modeGroup.querySelector('#perfEngineMode'), precision=modeGroup.querySelector('#perfPrecisionPx');
      const sync=()=>{
        engine.title=engine.value==='auto'?autoHint():'';
        precision.disabled=engine.value==='vectors';
        precision.title=precision.disabled?t('位图模式生效','Available in bitmap mode'):precisionHint(Number(precision.value));
      };
      engine.addEventListener('change',sync);
      sync();
    }
    const row = node('div', '', 'perf-row');
    const label = node('label', t('自动矢量上限（图形数）', 'Auto Vector Threshold (elements)'));
    const controls = node('div', '', 'perf-inline');
    const preset = node('select');
    label.htmlFor = preset.id = 'perfVectorPreset';
    for (const n of VECTOR_AUTO_PRESETS) {
      const suffix = n === DEFAULT_VECTOR_AUTO_THRESHOLD ? t('（默认）', ' (Default)') : '';
      preset.add(new Option(n.toLocaleString() + suffix, String(n)));
    }
    preset.add(new Option(t('自定义…', 'Custom…'), 'custom'));
    const input = node('input', '', 'perf-num');
    input.id = 'perfVectorThreshold';
    input.type = 'number';
    input.min = String(MIN_VECTOR_AUTO_THRESHOLD);
    input.max = String(MAX_VECTOR_AUTO_THRESHOLD);
    input.required = true;
    input.setAttribute('aria-label', label.textContent);
    input.value = String(draft.vectorAutoThreshold);
    const readout = node('div', '', 'perf-note');
    readout.id = 'perfScopeReadout';
    input.oninput = () => {
      const n = input.valueAsNumber;
      preset.value = VECTOR_AUTO_PRESETS.includes(n) ? String(n) : 'custom';
      readout.textContent = input.validity.valid ? scopeReadout(n)
        : t('请输入 1,000 至 50,000,000 之间的整数', 'Enter an integer from 1,000 to 50,000,000');
      if (input.validity.valid) draft.vectorAutoThreshold = n;
    };
    preset.onchange = () => {
      if (preset.value === 'custom') {
        input.focus();
        input.select();
      } else {
        input.value = preset.value;
        input.oninput();
      }
    };
    input.oninput();
    controls.append(preset, input);
    row.append(label, controls);
    modeGroup.append(row, readout);

    // Section 2: Disk Index Cache (Local Only)
    const diskGroup = document.createElement('fieldset');
    diskGroup.className = 'perf-group';
    diskGroup.append(node('legend', t('磁盘索引缓存（仅本机）', 'Disk Index Cache (Local Only)')));

    const diskChkLbl = document.createElement('label');
    diskChkLbl.className = 'perf-chk';
    const diskChk = document.createElement('input');
    diskChk.type = 'checkbox';
    diskChk.id = 'perfDiskEnabled';
    diskChk.checked = !!draft.diskCacheEnabled;
    diskChk.onchange = () => {
      draft.diskCacheEnabled = diskChk.checked;
      syncDiskControls();
    };
    diskChkLbl.append(diskChk, node('span', t('启用本地磁盘索引缓存', 'Enable local disk index cache')));

    // Cache directory
    const dirRow = node('div', '', 'perf-row');
    const dirLbl = document.createElement('label');
    dirLbl.htmlFor = 'perfCacheDir';
    dirLbl.textContent = t('缓存目录', 'Cache Directory');
    const dirWrap = node('div', '', 'perf-dir-row');
    const dirInput = document.createElement('input');
    dirInput.id = 'perfCacheDir';
    dirInput.type = 'text';
    dirInput.readOnly = true;
    dirInput.className = 'perf-dir-input';
    dirInput.value = draft.diskCacheDir || stats?.defaultDir || '';
    dirInput.title = dirInput.value;
    const browseBtn = node('button', t('更改目录…', 'Browse…'));
    browseBtn.type = 'button';
    browseBtn.id = 'perfBrowseDir';
    browseBtn.onclick = async () => {
      const picked = await session.pickCacheDir?.();
      if (picked) {
        draft.diskCacheDir = picked;
        dirInput.value = picked;
        dirInput.title = picked;
        syncDiskControls();
        updateUsageText();
      }
    };
    const resetDirBtn = node('button', t('恢复默认', 'Reset Default'));
    resetDirBtn.type = 'button';
    resetDirBtn.id = 'perfResetDir';
    resetDirBtn.disabled = !draft.diskCacheDir;
    resetDirBtn.onclick = () => {
      draft.diskCacheDir = null;
      dirInput.value = stats?.defaultDir || '';
      dirInput.title = dirInput.value;
      syncDiskControls();
      updateUsageText();
    };
    dirWrap.append(dirInput, browseBtn, resetDirBtn);
    dirRow.append(dirLbl, dirWrap);

    // Max disk cache size
    const maxRow = node('div', '', 'perf-row');
    const maxLbl = document.createElement('label');
    maxLbl.htmlFor = 'perfDiskMax';
    maxLbl.textContent = t('最大磁盘空间 (LRU)', 'Max Disk Space (LRU)');
    const maxSel = document.createElement('select');
    maxSel.id = 'perfDiskMax';
    for (const mb of DISK_CACHE_PRESETS_MB) {
      maxSel.add(
        new Option(
          formatMbLabel(mb) + (mb === DEFAULT_DISK_CACHE_MAX_MB ? ' (' + t('默认', 'Default') + ')' : ''),
          String(mb)
        )
      );
    }
    if (!DISK_CACHE_PRESETS_MB.includes(draft.diskCacheMaxMb)) {
      maxSel.add(new Option(formatMbLabel(draft.diskCacheMaxMb), String(draft.diskCacheMaxMb)));
    }
    maxSel.value = String(draft.diskCacheMaxMb);
    maxSel.onchange = () => {
      draft.diskCacheMaxMb = Number(maxSel.value);
      updateUsageText();
    };
    maxRow.append(maxLbl, maxSel);

    // Usage row + Clear Cache button
    const isDirDraftDirty = () => (draft.diskCacheDir ?? '') !== (current.diskCacheDir ?? '');
    const usageRow = node('div', '', 'perf-usage');
    const usageText = node('span', '', 'perf-usage-text');
    usageText.id = 'perfCacheUsage';
    const updateUsageText = () => {
      if (isDirDraftDirty()) {
        usageText.textContent = t(
          '缓存目录已修改，请先保存后再查看或清空新目录缓存',
          'Cache directory changed — save first before viewing or clearing the new directory'
        );
        return;
      }
      const used = formatByteSize(stats?.usedBytes ?? 0);
      const max = formatByteSize(draft.diskCacheMaxMb * 1024 * 1024);
      const count = stats?.entryCount ?? 0;
      const baseText = t(
        `已用 ${used} / ${max} · ${count} 个已缓存版图`,
        `Used ${used} / ${max} · ${count} cached layout${count === 1 ? '' : 's'}`
      );
      usageText.textContent = statusNote ? `${baseText} (${statusNote})` : baseText;
    };

    const clearBtn = node('button', t('清空缓存', 'Clear Cache'));
    clearBtn.type = 'button';
    clearBtn.id = 'perfClearCache';
    clearBtn.onclick = async () => {
      if (isDirDraftDirty()) return;
      clearBtn.disabled = true;
      try {
        const nextStats = await session.gdsCacheClear?.();
        if (nextStats) {
          lastStats = nextStats;
          stats = nextStats;
        }
        statusNote = t('已清空', 'Cleared');
        updateUsageText();
      } catch (err) {
        modal?.(err.message);
      } finally {
        syncDiskControls();
      }
    };
    usageRow.append(usageText, clearBtn);

    const syncDiskControls = () => {
      const off = !draft.diskCacheEnabled;
      const dirtyDir = isDirDraftDirty();
      browseBtn.disabled = off;
      resetDirBtn.disabled = off || !draft.diskCacheDir;
      maxSel.disabled = off;
      clearBtn.disabled = dirtyDir;
      clearBtn.title = dirtyDir
        ? t('请先保存新目录后再清空缓存', 'Save the new cache directory before clearing cache')
        : '';
    };
    syncDiskControls();
    updateUsageText();

    diskGroup.append(diskChkLbl, dirRow, maxRow, usageRow);

    const note = node(
      'p',
      t(
        '保存后，下一次位图渲染即使用新内存上限。重新打开文件可按新上限分配设计数据。',
        'The next RGBA render uses the saved memory limit. Reopen to apply it to design storage too.'
      ),
      'perf-note'
    );

    const actions = node('div', '', 'perf-actions');
    const cancelBtn = node('button', t('取消', 'Cancel'));
    cancelBtn.type = 'button';
    cancelBtn.onclick = () => dlg.close('cancel');

    const saveBtn = node('button', t('保存', 'Save'), 'primary');
    saveBtn.type = 'button';
    saveBtn.id = 'perfSaveBtn';

    const saveReloadBtn = node('button', t('保存并重载', 'Save & Reload'));
    saveReloadBtn.type = 'button';
    saveReloadBtn.id = 'perfSaveReloadBtn';

    const syncReloadBtn = () => {
      saveReloadBtn.hidden = !(hasDesign() && draft.memoryLimitMb !== current.memoryLimitMb);
    };
    syncReloadBtn();

    const commit = async (reloadAfter) => {
      if (!validateMem() || !input.reportValidity()) return;
      saveBtn.disabled = true;
      saveReloadBtn.disabled = true;
      try {
        const clean = sanitizePerformanceSettings(draft);
        const saved = (await session.savePerformanceSettings?.(clean)) ?? clean;
        const previous = current;
        current = sanitizePerformanceSettings(saved);
        refresh();
        dlg.close('save');
        if (reloadAfter && onReload) onReload();
        else if (previous.vectorAutoThreshold !== current.vectorAutoThreshold || previous.precisionPx !== current.precisionPx || previous.engineMode !== current.engineMode) onThresholdChange?.(current.vectorAutoThreshold,previous.engineMode !== current.engineMode);
      } catch (err) {
        modal?.(err.message);
      } finally {
        saveBtn.disabled = false;
        saveReloadBtn.disabled = false;
      }
    };

    saveBtn.onclick = () => commit(false);
    saveReloadBtn.onclick = () => commit(true);

    actions.append(node('em'), cancelBtn, saveReloadBtn, saveBtn);
    dlg.append(h3);
    if (memory) {
      const ledger=node('fieldset','','perf-group');
      ledger.id='memoryLedger';
      ledger.append(node('legend',t('实时内存','Process memory')));
      for (const [label,val] of memoryRows(memory,gpuStats())) {
        const row=node('div','','perf-row');
        row.append(node('span',label),node('strong',val));
        ledger.append(row);
      }
      ledger.append(node('small',t('WebView 子进程由系统另计。缓存与预算有重叠，请勿相加。','WebView processes are separate. Cache and budget figures overlap.')));
      dlg.append(ledger);
    }
    dlg.append(memGroup, modeGroup, diskGroup, note, actions);
  }

  async function openDialog() {
    const dlg = el('cacheSettingsModal');
    if (!dlg || dlg.open) return;
    const [perf, stats, usage] = await Promise.all([
      session.getPerformanceSettings?.().catch(() => null),
      session.gdsCacheStats?.().catch(() => null),
      session.memoryStats?.().catch(() => null)
    ]);
    memory=usage;
    if (perf) {
      current = {...sanitizePerformanceSettings(perf),engineMode:normalizeMode(current.engineMode??perf.engineMode)};
      refresh();
    }
    if (stats) lastStats = stats;
    const draft = { ...current };
    renderModal(draft, lastStats);
    dlg.showModal();
  }

  function syncDialog() {
    refresh();
    const dlg = el('cacheSettingsModal');
    if (dlg?.open) renderModal({ ...current }, lastStats);
  }

  return {
    enabled: true, syncMode,
    openDialog,
    syncDialog,
    applyStored(raw) {
      const previous=current;
      current = sanitizePerformanceSettings(raw);
      current.engineMode = normalizeMode(current.engineMode);
      refresh();
      const changed=previous.engineMode!==current.engineMode;
      if(changed || previous.precisionPx!==current.precisionPx || previous.vectorAutoThreshold!==current.vectorAutoThreshold)
        onThresholdChange?.(current.vectorAutoThreshold,changed);
    },
    current: () => ({ ...current, engineMode: normalizeMode(current.engineMode) })
  };
}
