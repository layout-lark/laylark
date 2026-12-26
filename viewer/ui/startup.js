// Unified startup splash lifecycle for Web, Desktop, Serve, Embed, and Panel shells.
// Keeps first paint strictly unblocked while activating the main stylesheet asynchronously
// and handing off smoothly from the Windows native splash surface on Desktop.

const hasDom = typeof document !== 'undefined' && typeof window !== 'undefined';

export function nextPaint() {
  if (!hasDom || typeof requestAnimationFrame !== 'function') return Promise.resolve();
  return new Promise((resolve) => {
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      resolve();
    };
    const timer = setTimeout(finish, 50);
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        clearTimeout(timer);
        finish();
      })
    );
  });
}

let stylesLoaded = false;

export function applyInitialStartupTheme(search = hasDom ? location.search : '') {
  if (!hasDom) return;
  const themeParam = new URLSearchParams(search).get('theme');
  const mediaLight =
    typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: light)') : null;
  const light = themeParam === 'light' || (themeParam === 'system' && !!mediaLight?.matches);
  const root = document.documentElement;
  root.classList.toggle('light', light);
  root.classList.toggle('dark', !light);
}

applyInitialStartupTheme();

export function activateStylesheet(id = 'viewer-style') {
  if (!hasDom) {
    stylesLoaded = true;
    return Promise.resolve();
  }
  const link = document.getElementById(id);
  if (!link) {
    stylesLoaded = true;
    return Promise.resolve();
  }
  return new Promise((resolve, reject) => {
    const loaded = () => {
      stylesLoaded = true;
      link.media = 'all';
      resolve();
    };
    if (link.sheet) {
      loaded();
      return;
    }
    link.addEventListener('load', loaded, { once: true });
    link.addEventListener(
      'error',
      () => reject(new Error('The viewer stylesheet could not be loaded.')),
      { once: true }
    );
    link.media = 'print';
    link.rel = 'stylesheet';
  });
}

export const stylesReady = activateStylesheet('viewer-style');
// Prevent unhandled rejection if boot catches stylesheet errors after awaiting stylesReady.
stylesReady.catch(() => {});

const isDesktopShell = () => hasDom && !!window.__TAURI_INTERNALS__;

let nativeHandoff = null;
export function handoffNativeStartup() {
  if (!isDesktopShell()) return Promise.resolve();
  return (nativeHandoff ??= (async () => {
    await nextPaint();
    await window.__TAURI_INTERNALS__.invoke('finish_startup').catch(() => {});
  })());
}

// On Desktop, once the HTML #startup splash paints, remove the native Win32 cover
// so the unified HTML splash takes over cleanly until the workbench is ready.
if (hasDom) {
  const params = new URLSearchParams(location.search);
  const bypassSplash = params.get('shell') === 'panel' || params.getAll('embed').includes('1');
  if (bypassSplash) {
    // Remove splash overlay immediately in embed/panel modes without stalling ready protocol.
    document.getElementById('startup')?.remove();
    document.body?.classList?.remove('starting');
  } else if (isDesktopShell()) {
    void handoffNativeStartup().catch(() => {});
  }
}

export function setStartupStatus(text) {
  if (!hasDom) return;
  const el = document.getElementById('startup-status');
  if (el) el.textContent = text ? String(text) : '';
}

export function setStartupVersion(version) {
  if (!hasDom || !version) return;
  const el = document.getElementById('startup-version');
  if (el) el.textContent = String(version);
}

export function revealStartup() {
  if (!hasDom) return Promise.resolve();
  document.getElementById('startup')?.remove();
  document.body?.classList?.remove('starting');
  return handoffNativeStartup();
}

export function failStartup(error) {
  if (!hasDom) return;
  const message = error instanceof Error ? error.message : String(error ?? 'Startup failed');
  const state = document.getElementById('state');
  if (state) state.textContent = message;
  const startup = document.getElementById('startup');
  if (!stylesLoaded && startup) {
    // Stylesheet itself failed to load: show the error on the inline-styled splash screen.
    const status = document.getElementById('startup-status');
    if (status) {
      status.textContent = message;
      status.classList.add('startup-error');
    } else {
      const p = document.createElement('small');
      p.className = 'startup-error';
      p.textContent = message;
      startup.append(p);
    }
    void handoffNativeStartup();
    return;
  }
  void revealStartup();
  const banner = document.getElementById('banner');
  if (banner) {
    banner.hidden = false;
    banner.textContent = message;
  }
}
