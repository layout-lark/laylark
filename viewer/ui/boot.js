import { stylesReady, revealStartup, failStartup } from './startup.js';

// Reuse the inline mark without opening another socket or probing /favicon.ico.
const icon = document.createElement('link');
icon.rel = 'icon';
const markEl = document.getElementById('mark');
if (markEl) {
  const clone = markEl.cloneNode(true);
  clone.removeAttribute('id');
  clone.removeAttribute('hidden');
  clone.removeAttribute('aria-hidden');
  const styleEl = document.createElementNS(markEl.namespaceURI, 'style');
  styleEl.textContent =
    '.mk-m1{fill:#c2410c;fill-opacity:0.94;stroke:#9a3412}' +
    '.mk-m2{fill:#0f766e;fill-opacity:0.84;stroke:#115e59}' +
    '.mk-via{fill:#be123c;stroke:#fffaf2}.mk-via-x{stroke:#fffaf2}' +
    '@media (prefers-color-scheme:dark){' +
    '.mk-m1{fill:#fb923c;stroke:#fdba74}.mk-m2{fill:#2dd4bf;stroke:#99f6e4}' +
    '.mk-via{fill:#fb7185;stroke:#131417}.mk-via-x{stroke:#131417}}';
  clone.insertBefore(styleEl, clone.firstChild);
  const mark = new XMLSerializer().serializeToString(clone);
  icon.href = URL.createObjectURL(new Blob([mark], { type: 'image/svg+xml' }));
  document.head.append(icon);
}

const params = new URLSearchParams(location.search);
const panel = params.get('shell') === 'panel';
const embedded = !panel && params.getAll('embed').includes('1');
const desktop = !panel && !embedded && typeof window !== 'undefined' && !!window.__TAURI_INTERNALS__;
const native = !panel && !embedded && (desktop || /^#[a-f0-9]{64}$/.test(location.hash) || params.get('shell') === 'serve');
try {
  const channel = embedded ? (await import('./shells/embed.js')).connect(params) : null;
  let session;
  if (panel) {
    await stylesReady;
    // The panel host ships this shell separately from the public gallery.
    const panelShell = './shells/panel.js';
    const { startPanel } = await import(panelShell);
    await startPanel();
  } else if (desktop) {
    // Loaded dynamically only inside Tauri 2 desktop builds (omitted from static web staging).
    const desktopShell = './shells/' + 'desktop.js';
    const { Desktop } = await import(desktopShell);
    session = new Desktop();
  } else if (native) {
    // Native HTTP (laylark serve) admits only two sockets (IN_FLIGHT = 2).
    // Finish stylesheet fetch first, then load the shell dependency chain strictly sequentially.
    await stylesReady;
    await import('./render/lldb.js');
    await import('./shells/session.js');
    const { Serve, consumeLaunch } = await import('./shells/serve.js');
    session = new Serve();
    await session.start(consumeLaunch(location, history));
  } else {
    const { Wasm } = await import('./shells/wasm.js');
    session = new Wasm();
  }
  // Native HTTP admits only two sockets. Populate the ES module map in
  // dependency order so parallel module fetches cannot exhaust the listener.
  if (native && !desktop) {
    for (const path of [
      'render/palette',
      'styles/raster',
      'render/chrome',
      'render/color-scheme',
      'render/geometry',
      'render/grid',
      'render/stick-font',
      'render/text-layout',
      'render/display-filter',
      'styles/draw',
      'render/rgba',
      'syntax',
      'render/progressive',
      'render/codemirror',
      'explorer',
      'assertions',
      'render/tiles',
      'render/residency',
      'render/dimming',
      'render/ruler',
      'styles/color',
      'render/renderer',
      'render/canvas2d',
      'render/rgba-gl',
      'render/gpu-geo',
      'render/webgl',
      'render/index',
      'render/scene',
      'render/digest',
      'styles/shortcuts',
      'styles/validate',
      'styles/merge',
      'styles/resolve',
      'render/panels',
      'render/queries',
      'render/inspector',
      'render/docks',
      'render/gestures',
      'render/minimal',
      'render/agent-api',
      'render/file-associations',
      'render/updates',
      'render/commands',
      'render/layer-names',
      'render/layer-editor',
      'render/scope-mode',
      'render/cache-settings',
      'render/envelope-approval',
      'shells/envelope',
      'render/open-dialogs',
      'render/layer-picker'
    ])
      await import('./' + path + '.js');
  }
  if (!panel) {
    await stylesReady;
    const { start } = await import('./workbench.js');
    await start(session, native, channel);
  }
} catch (e) {
  failStartup(e);
}
