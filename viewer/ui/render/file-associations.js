// Desktop File > File Associations dialog: explains Windows installer & portable EXE
// registration for .lyk / .gds / .gdsii and opens Windows Default Apps on user request.
// Defensively adapts messaging and hides the Windows-only action on macOS / Linux.
import { el, node, t } from './chrome.js';

function ensureDialog(explicitDialog) {
  if (explicitDialog) return explicitDialog;
  let dlg = el('fileAssociationsModal');
  if (!dlg && typeof document !== 'undefined' && document.body) {
    dlg = document.createElement('dialog');
    dlg.id = 'fileAssociationsModal';
    document.body.append(dlg);
  }
  return dlg;
}

function detectPlatform(session, explicitPlatform) {
  if (typeof explicitPlatform === 'string' && explicitPlatform) return explicitPlatform.toLowerCase();
  const infoPlatform = session?.info?.platform;
  if (typeof infoPlatform === 'string' && infoPlatform) return infoPlatform.toLowerCase();
  if (typeof navigator !== 'undefined') {
    const ua = `${navigator.userAgentData?.platform ?? ''} ${navigator.platform ?? ''} ${navigator.userAgent ?? ''}`.toLowerCase();
    if (ua.includes('mac') || ua.includes('darwin')) return 'macos';
    if (ua.includes('linux')) return 'linux';
    if (ua.includes('win')) return 'windows';
  }
  return 'windows';
}

export async function openFileAssociationsDialog(session, { dialog = null, platform = null } = {}) {
  if (!session) return false;
  const plat = detectPlatform(session, platform);
  const isWindows = plat === 'windows';
  if (isWindows && typeof session.openDefaultApps !== 'function') return false;
  if (!isWindows && !session.desktop && !session.info?.platform && !platform) return false;
  if (!dialog && typeof document !== 'undefined' && document.querySelector?.('dialog[open]')) {
    return false;
  }
  const dlg = ensureDialog(dialog);
  if (!dlg) return false;
  if (dlg.open) dlg.close?.();

  dlg.replaceChildren();
  const h3 = node('h3', t('文件关联', 'File Associations'));
  const actions = node('div', '', 'dialog-actions');
  const closeBtn = node('button', t('关闭', 'Close'));
  closeBtn.type = 'button';
  closeBtn.id = 'faClose';
  closeBtn.onclick = () => dlg.close?.();

  if (isWindows) {
    const p1 = node(
      'p',
      t(
        'Windows 安装程序已为 .lyk、.gds 与 .gdsii 文件注册 Laylark Viewer（仅写入打开方式候选列表，不会覆盖您现有的默认应用）。',
        'The Windows installer registers Laylark Viewer for .lyk, .gds, and .gdsii files without overwriting your existing default apps.'
      )
    );
    const p2 = node(
      'p',
      t(
        '在 Windows「设置 → 应用 → 默认应用」中找到 Laylark Viewer，即可选择由它默认打开的文件类型。',
        'In Windows Settings, find Laylark Viewer under Apps > Default apps and choose the file types to open with it.'
      )
    );
    const p3 = node(
      'p',
      t(
        '若使用便携单文件 EXE，请在资源管理器中右键目标文件 → 打开方式 → 选择其他应用 → 浏览选择 laylark-viewer.exe → 选择「始终」。',
        'For a standalone portable EXE, right-click a file in Explorer, choose Open with > Choose another app, browse to laylark-viewer.exe, and select Always.'
      )
    );
    const errEl = node('p', '', 'dialog-error');
    errEl.id = 'faError';
    errEl.hidden = true;

    const openBtn = node('button', t('打开默认应用', 'Open Default Apps'), 'primary');
    openBtn.type = 'button';
    openBtn.id = 'faOpenDefaultApps';
    openBtn.onclick = async () => {
      openBtn.disabled = true;
      errEl.hidden = true;
      errEl.textContent = '';
      try {
        await session.openDefaultApps();
        dlg.close?.();
      } catch (error) {
        const msg = error instanceof Error ? error.message : String(error);
        errEl.textContent = t('无法打开默认应用设置：', 'Could not open Default Apps settings: ') + msg;
        errEl.hidden = false;
      } finally {
        openBtn.disabled = false;
      }
    };

    actions.append(node('em'), closeBtn, openBtn);
    dlg.append(h3, p1, p2, p3, errEl, actions);
  } else if (plat === 'macos') {
    const p1 = node(
      'p',
      t(
        'macOS 应用包已声明支持 .lyk、.gds 与 .gdsii 文件类型，可在访达（Finder）中直接右键选择通过 Laylark Viewer 打开。',
        'The macOS app bundle declares support for .lyk, .gds, and .gdsii files in Finder.'
      )
    );
    const p2 = node(
      'p',
      t(
        '如需设为默认应用，请在访达（Finder）中右键目标文件 → 显示简介（Cmd+I）→ 打开方式选择 Laylark Viewer → 点击「全部更改…」。',
        'To make it the default in Finder, right-click a file, choose Get Info (Cmd+I), pick Laylark Viewer under Open with, and click Change All….'
      )
    );
    closeBtn.className = 'primary';
    actions.append(node('em'), closeBtn);
    dlg.append(h3, p1, p2, actions);
  } else {
    const p1 = node(
      'p',
      t(
        'Linux 桌面安装包已为 .lyk（text/x-laylark）与 .gds/.gdsii（application/x-gdsii）注册文件关联。',
        'The Linux desktop package registers .lyk (text/x-laylark) and .gds/.gdsii (application/x-gdsii) file associations.'
      )
    );
    const p2 = node(
      'p',
      t(
        '如需更改默认打开方式，请在桌面文件管理器中右键目标文件 → 属性 → 打开方式，或使用 xdg-mime default 设置默认应用。',
        'To change the default application, open the file properties in your desktop file manager under Open With, or use xdg-mime default.'
      )
    );
    closeBtn.className = 'primary';
    actions.append(node('em'), closeBtn);
    dlg.append(h3, p1, p2, actions);
  }

  dlg.showModal?.();
  (dlg.querySelector?.('button.primary') ?? closeBtn)?.focus?.();
  return true;
}
