import { el, node, t } from './chrome.js';
import { formatByteSize } from './cache-settings.js';

function shortHash(sha) {
  return typeof sha === 'string' && sha.length >= 12 ? sha.slice(0, 12) + '…' : String(sha || '');
}

function entrySummaryText(entry) {
  if (!entry || typeof entry !== 'object') return '';
  if (entry.mode === 'single_cell') {
    return [entry.root, entry.file, entry.cell].filter(Boolean).join(' · ');
  }
  const base = [entry.root, entry.file].filter(Boolean).join('/');
  return entry.entryName ? `${base} · @entry ${entry.entryName}` : base;
}

export function createEnvelopeApprovalController({ embedded = false } = {}) {
  let activeState = null;

  function normalizeInspection(raw) {
    if (!raw || typeof raw !== 'object') return null;
    const remoteOrigins = Array.isArray(raw.remoteOrigins)
      ? raw.remoteOrigins
      : Array.isArray(raw.remote_origins)
        ? raw.remote_origins
        : [];
    const rawRemote = Array.isArray(raw.remoteFiles)
      ? raw.remoteFiles
      : Array.isArray(raw.remote_files)
        ? raw.remote_files
        : [];
    const remoteFiles = rawRemote.map((f) => ({
      vpath: f.vpath ?? f.virtual_path ?? '',
      src: f.src ?? f.url ?? '',
      origin: f.origin ?? '',
      size: f.size ?? 0,
      sha256: f.sha256 ?? ''
    }));
    const rawLocal = Array.isArray(raw.localDirs)
      ? raw.localDirs
      : Array.isArray(raw.local_directories)
        ? raw.local_directories
        : [];
    const localDirs = rawLocal.map((d) => ({
      id: d.id ?? d.key ?? '',
      path: d.path ?? '',
      files: (Array.isArray(d.files) ? d.files : []).map((f) => ({
        relPath: f.relPath ?? f.rel_path ?? '',
        size: f.size ?? 0,
        sha256: f.sha256 ?? ''
      }))
    }));
    const rawEntry = raw.entry ?? raw.entrySummary ?? raw.entry_summary ?? null;
    const entry =
      rawEntry && typeof rawEntry === 'object'
        ? {
            mode: rawEntry.mode ?? null,
            root: rawEntry.root ?? null,
            file: rawEntry.file ?? null,
            entryName: rawEntry.entryName ?? rawEntry.entry_name ?? null,
            cell: rawEntry.cell ?? null
          }
        : null;
    const rawInline = Array.isArray(raw.inlineFiles)
      ? raw.inlineFiles
      : Array.isArray(raw.inline_files)
        ? raw.inline_files
        : [];
    const inlineFiles = rawInline.map((f) => ({
      vpath: f.vpath ?? f.virtualPath ?? f.virtual_path ?? '',
      size: f.size ?? 0,
      sha256: f.sha256 ?? ''
    }));
    return {
      entry,
      remoteOrigins,
      remoteFiles,
      inlineFiles,
      localDirs,
      totalFiles: raw.totalFiles ?? raw.total_files ?? remoteFiles.length,
      totalBytes: raw.totalBytes ?? raw.total_bytes ?? 0
    };
  }

  function renderDialog(dlg, state) {
    const { sourceName, manifestUrl, manifestOrigin } = state;
    const inspection = normalizeInspection(state.inspection);
    dlg.replaceChildren();

    const h3 = node(
      'h3',
      manifestUrl && !inspection
        ? (state.title || t('批准加载远端资源', 'Approve Remote Resource'))
        : t('批准打开外部工作区封套', 'Approve Workspace Envelope')
    );

    const meta = node('div', '', 'env-meta');
    if (sourceName || manifestUrl) {
      const row = node('div', '', 'env-meta-row');
      row.append(
        node('span', t('来源', 'Source'), 'env-meta-lbl'),
        node('code', manifestUrl || sourceName, 'env-meta-val')
      );
      meta.append(row);
    }
    if (inspection) {
      const entryText = entrySummaryText(inspection.entry);
      if (entryText) {
        const row = node('div', '', 'env-meta-row');
        row.append(
          node('span', t('入口', 'Entry'), 'env-meta-lbl'),
          node('code', entryText, 'env-meta-val')
        );
        meta.append(row);
      }
      const statRow = node('div', '', 'env-meta-row');
      statRow.append(
        node('span', t('规模', 'Scope'), 'env-meta-lbl'),
        node(
          'span',
          t(
            `${inspection.totalFiles} 个文件 · 共 ${formatByteSize(inspection.totalBytes)}`,
            `${inspection.totalFiles} files · ${formatByteSize(inspection.totalBytes)} total`
          ),
          'env-meta-val'
        )
      );
      meta.append(statRow);
    }

    const sections = [];

    const origins = [];
    if (manifestOrigin) origins.push(manifestOrigin);
    for (const o of inspection?.remoteOrigins ?? []) {
      if (!origins.includes(o)) origins.push(o);
    }
    const remoteFiles = inspection?.remoteFiles ?? [];
    if (origins.length || remoteFiles.length) {
      const fs = document.createElement('fieldset');
      fs.className = 'perf-group env-group';
      fs.append(
        node(
          'legend',
          t(`远端 HTTPS 源站与文件（${remoteFiles.length}）`, `Remote HTTPS Origins & Files (${remoteFiles.length})`)
        )
      );
      const pills = node('div', '', 'env-origins');
      for (const o of origins) pills.append(node('code', o, 'env-origin-pill'));
      fs.append(pills);
      if (remoteFiles.length) {
        const list = node('div', '', 'env-file-list');
        for (const f of remoteFiles) {
          const item = node('div', '', 'env-file-row');
          item.title = `${f.src}\nSHA-256: ${f.sha256}`;
          item.append(
            node('code', f.vpath, 'env-file-path'),
            node('span', formatByteSize(f.size), 'env-file-size'),
            node('code', shortHash(f.sha256), 'env-file-sha')
          );
          list.append(item);
        }
        fs.append(list);
      }
      sections.push(fs);
    }

    const localDirs = inspection?.localDirs ?? [];
    if (localDirs.length) {
      const fs = document.createElement('fieldset');
      fs.className = 'perf-group env-group';
      fs.append(
        node('legend', t(`受控本机目录快照（${localDirs.length}）`, `Scoped Local Snapshot Directories (${localDirs.length})`))
      );
      const list = node('div', '', 'env-file-list');
      for (const d of localDirs) {
        const dirRow = node('div', '', 'env-dir-row');
        dirRow.title = d.path;
        dirRow.append(
          node('strong', d.id),
          node('code', d.path, 'env-file-path'),
          node('span', t(`${d.files?.length ?? 0} 文件`, `${d.files?.length ?? 0} files`), 'env-file-size')
        );
        list.append(dirRow);
        for (const f of d.files ?? []) {
          const fRow = node('div', '', 'env-file-row env-file-sub');
          fRow.title = `${d.path}/${f.relPath}\nSHA-256: ${f.sha256}`;
          fRow.append(
            node('code', f.relPath, 'env-file-path'),
            node('span', formatByteSize(f.size), 'env-file-size'),
            node('code', shortHash(f.sha256), 'env-file-sha')
          );
          list.append(fRow);
        }
      }
      fs.append(list);
      sections.push(fs);
    }

    const inlineFiles = inspection?.inlineFiles ?? [];
    if (inlineFiles.length) {
      const fs = document.createElement('fieldset');
      fs.className = 'perf-group env-group';
      fs.append(
        node(
          'legend',
          t(`内联文本文件（${inlineFiles.length}）`, `Inline Text Files (${inlineFiles.length})`)
        )
      );
      const list = node('div', '', 'env-file-list');
      for (const f of inlineFiles) {
        const item = node('div', '', 'env-file-row');
        item.title = `${f.vpath}\nSHA-256: ${f.sha256}`;
        item.append(
          node('code', f.vpath, 'env-file-path'),
          node('span', formatByteSize(f.size), 'env-file-size'),
          node('code', shortHash(f.sha256), 'env-file-sha')
        );
        list.append(item);
      }
      fs.append(list);
      sections.push(fs);
    }

    const warn = node(
      'p',
      t(
        '获准内容可供本次整个求值使用（包括远端代码）；不同意将直接取消且不发起任何联网。所有文件以只读内存快照求值，不回写且不持久缓存项目。',
        'Approved content is visible to the entire evaluation (including remote code). Declining cancels immediately with zero network requests. Evaluation stays read-only with no persistent project cache.'
      ),
      'env-warn'
    );

    const actions = node('div', '', 'perf-actions');
    const cancelBtn = node('button', t('取消', 'Cancel'));
    cancelBtn.type = 'button';
    cancelBtn.id = 'envelopeApproveCancel';
    const approveBtn = node('button', t('批准并打开', 'Approve & Open'), 'primary');
    approveBtn.type = 'button';
    approveBtn.id = 'envelopeApproveOk';
    cancelBtn.onclick = () => {
      dlg.returnValue = 'cancel';
      dlg.close('cancel');
    };
    approveBtn.onclick = () => {
      dlg.returnValue = 'approve';
      dlg.close('approve');
    };
    actions.append(node('em'), cancelBtn, approveBtn);

    dlg.append(h3, meta, ...sections, warn, actions);
    return cancelBtn;
  }

  function prompt(details) {
    if (embedded) return Promise.resolve(false);
    const dlg = el('envelopeApproveModal');
    if (!dlg) return Promise.resolve(false);
    if (dlg.open) dlg.close('cancel');
    return new Promise((resolve) => {
      let settled = false;
      const finish = (ok) => {
        if (settled) return;
        settled = true;
        activeState = null;
        resolve(ok);
      };
      activeState = details;
      const cancelBtn = renderDialog(dlg, details);
      dlg.returnValue = 'cancel';
      dlg.onclose = () => finish(dlg.returnValue === 'approve');
      dlg.oncancel = () => {
        dlg.returnValue = 'cancel';
        finish(false);
      };
      dlg.showModal();
      cancelBtn.focus();
    });
  }

  function syncDialog() {
    if (embedded || !activeState) return;
    const dlg = el('envelopeApproveModal');
    if (dlg?.open) renderDialog(dlg, activeState);
  }

  return { prompt, syncDialog };
}
