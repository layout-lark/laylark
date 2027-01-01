import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import {
  PLAIN_ANALOG_BADGES,
  PLAIN_ANALOG_URL_EN,
  PLAIN_ANALOG_URL_ZH,
  plainAnalogBadge
} from '../ui/render/ecosystem-badges.js';
import { commands } from '../ui/render/commands.js';

function withAboutDom(t, { lang = 'en' } = {}) {
  const prevDoc = globalThis.document;
  const prevWin = globalThis.window;
  const byId = new Map();

  function makeEl(tag, id = '') {
    const attrs = new Map();
    const classes = new Set();
    const node = {
      tagName: String(tag).toUpperCase(),
      id,
      type: '',
      value: '',
      href: '',
      src: '',
      alt: '',
      title: '',
      target: '',
      rel: '',
      method: '',
      decoding: '',
      width: 0,
      height: 0,
      className: '',
      textContent: '',
      hidden: false,
      disabled: false,
      open: false,
      dataset: {},
      children: [],
      style: {},
      classList: {
        add(...cs) {
          for (const c of cs) classes.add(c);
          node.className = [...classes].join(' ');
        },
        remove(...cs) {
          for (const c of cs) classes.delete(c);
          node.className = [...classes].join(' ');
        },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : !!force;
          if (on) classes.add(c);
          else classes.delete(c);
          node.className = [...classes].join(' ');
          return on;
        },
        contains: (c) => classes.has(c)
      },
      setAttribute(k, v) {
        attrs.set(k, String(v));
      },
      getAttribute(k) {
        return attrs.get(k) ?? null;
      },
      removeAttribute(k) {
        attrs.delete(k);
      },
      addEventListener() {},
      removeEventListener() {},
      cloneNode() {
        return makeEl(tag);
      },
      append(...items) {
        for (const item of items) {
          if (typeof item === 'string') node.children.push({ textContent: item });
          else if (item) node.children.push(item);
        }
      },
      replaceChildren(...items) {
        node.children.length = 0;
        node.append(...items);
      },
      showModal() {
        node.open = true;
      },
      close() {
        node.open = false;
      },
      click() {}
    };
    if (id) byId.set(id, node);
    return node;
  }

  const aboutModal = makeEl('dialog', 'aboutModal');
  const backend = makeEl('span', 'backend');
  backend.textContent = 'Native';
  const mark = makeEl('svg', 'mark');
  mark.namespaceURI = 'http://www.w3.org/2000/svg';

  const getEl = (id) => {
    if (!byId.has(id)) makeEl('div', id);
    return byId.get(id);
  };

  globalThis.document = {
    documentElement: { lang },
    body: makeEl('body'),
    getElementById: getEl,
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag),
    querySelector: (sel) => (sel === 'svg' ? mark : null),
    addEventListener() {},
    removeEventListener() {}
  };
  globalThis.window = {
    addEventListener() {},
    removeEventListener() {}
  };

  t.after(() => {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
    if (prevWin === undefined) delete globalThis.window;
    else globalThis.window = prevWin;
  });

  return { aboutModal, doc: globalThis.document };
}

function makeCommands(session) {
  return commands({
    docks: { activate() {}, toggle() {}, layout() {} },
    ui: {
      menu: { open() {}, close() {}, setBar() {} },
      setLanguage() {},
      setCanvasTheme() {},
      setUiTheme() {}
    },
    editor: { active: null, hasSource: () => false },
    renderer: { scene: null, maxDepth: null, setMaxDepth() {} },
    session,
    grid: { shown: true, axes: false, origin: false, mfgOn: false, mfgPitch: 1, dbuOn: false, dbuPitch: 1 },
    schedule() {},
    modal() {},
    refreshLanguage() {},
    refreshCanvas() {},
    descendInPlace() {},
    descendDirect() {},
    ascend() {},
    native: !!session?.desktop
  });
}

test('ecosystem-badges module exports offline data-URI SVGs without innerHTML or external image fetches', () => {
  const src = readFileSync(new URL('../ui/render/ecosystem-badges.js', import.meta.url), 'utf8');
  assert.doesNotMatch(src, /innerHTML|https?:\/\/plain-analog\.github\.io\/badges\//);

  const en = plainAnalogBadge('en');
  const zh = plainAnalogBadge('zh');
  const zhCn = plainAnalogBadge('zh-CN');
  const other = plainAnalogBadge('ja');

  assert.equal(en, PLAIN_ANALOG_BADGES.en);
  assert.equal(other, PLAIN_ANALOG_BADGES.en);
  assert.equal(zh, PLAIN_ANALOG_BADGES.zh);
  assert.equal(zhCn, PLAIN_ANALOG_BADGES.zh);

  assert.equal(en.href, PLAIN_ANALOG_URL_EN);
  assert.equal(en.width, 236);
  assert.equal(en.height, 40);
  assert.equal(zh.href, PLAIN_ANALOG_URL_ZH);
  assert.equal(zh.width, 227);
  assert.equal(zh.height, 40);

  for (const [label, b] of [
    ['en', en],
    ['zh', zh]
  ]) {
    for (const uri of [b.darkSrc, b.lightSrc]) {
      assert.ok(uri.startsWith('data:image/svg+xml;charset=utf-8,'), `${label} must use utf-8 SVG data URI`);
      const svg = decodeURIComponent(uri.slice('data:image/svg+xml;charset=utf-8,'.length));
      assert.ok(svg.startsWith('<svg xmlns="http://www.w3.org/2000/svg"'), `${label} decoded SVG header`);
      assert.ok(svg.includes(`width="${b.width}" height="${b.height}"`), `${label} SVG dimensions`);
      assert.ok(svg.includes(`aria-label="${b.alt}"`), `${label} SVG aria-label`);
      const withoutXmlns = svg.replace('xmlns="http://www.w3.org/2000/svg"', '');
      assert.doesNotMatch(withoutXmlns, /<script|https?:\/\//i, `${label} SVG must remain static and offline`);
    }
  }
});

test('About dialog renders offline dual-theme PlainAnalog badge, switches zh/en, and routes clicks via session.browse on desktop', (t) => {
  const { aboutModal, doc } = withAboutDom(t, { lang: 'en' });
  const browsed = [];
  const desktopCmd = makeCommands({
    desktop: true,
    info: { version: '0.2.4' },
    browse: async (url) => {
      browsed.push(url);
    }
  });

  // English desktop About modal
  desktopCmd.dispatch('about');
  assert.equal(aboutModal.open, true);
  const classOrder = aboutModal.children.map((c) => c.className);
  const bodyIdx = classOrder.indexOf('about-body');
  const ecoIdx = classOrder.indexOf('about-ecosystem');
  const legalIdx = classOrder.indexOf('about-legal mut');
  assert.ok(bodyIdx >= 0 && ecoIdx === bodyIdx + 1 && legalIdx === ecoIdx + 1);

  const enLink = aboutModal.children[ecoIdx].children[0];
  assert.equal(enLink.tagName, 'A');
  assert.equal(enLink.className, 'about-pa-link');
  assert.equal(enLink.href, PLAIN_ANALOG_URL_EN);
  assert.equal(enLink.target, '_blank');
  assert.equal(enLink.rel, 'noopener noreferrer');
  assert.equal(enLink.children.length, 2);
  const [enDark, enLight] = enLink.children;
  assert.equal(enDark.className, 'pa-badge-dark');
  assert.equal(enLight.className, 'pa-badge-light');
  assert.equal(enDark.width, 236);
  assert.equal(enDark.height, 40);
  assert.equal(enLight.width, 236);
  assert.equal(enLight.height, 40);
  assert.equal(enDark.src, PLAIN_ANALOG_BADGES.en.darkSrc);
  assert.equal(enLight.src, PLAIN_ANALOG_BADGES.en.lightSrc);

  let prevented = false;
  enLink.onclick({
    preventDefault() {
      prevented = true;
    }
  });
  assert.equal(prevented, true);
  assert.deepEqual(browsed, [PLAIN_ANALOG_URL_EN]);

  // Switch locale to zh and reopen About modal
  doc.documentElement.lang = 'zh';
  desktopCmd.dispatch('about');
  const zhEco = aboutModal.children.find((c) => c.className === 'about-ecosystem');
  const zhLink = zhEco.children[0];
  assert.equal(zhLink.href, PLAIN_ANALOG_URL_ZH);
  const [zhDark, zhLight] = zhLink.children;
  assert.equal(zhDark.className, 'pa-badge-dark');
  assert.equal(zhLight.className, 'pa-badge-light');
  assert.equal(zhDark.width, 227);
  assert.equal(zhDark.height, 40);
  assert.equal(zhDark.alt, 'PlainAnalog 已收录');
  assert.equal(zhDark.src, PLAIN_ANALOG_BADGES.zh.darkSrc);
  assert.equal(zhLight.src, PLAIN_ANALOG_BADGES.zh.lightSrc);

  let zhPrevented = false;
  zhLink.onclick({
    preventDefault() {
      zhPrevented = true;
    }
  });
  assert.equal(zhPrevented, true);
  assert.deepEqual(browsed, [PLAIN_ANALOG_URL_EN, PLAIN_ANALOG_URL_ZH]);

  // Web / serve session (no session.browse) leaves standard external link behavior intact
  doc.documentElement.lang = 'en';
  const webCmd = makeCommands({ desktop: false, info: { version: '0.2.4' } });
  webCmd.dispatch('about');
  const webEco = aboutModal.children.find((c) => c.className === 'about-ecosystem');
  const webLink = webEco.children[0];
  assert.equal(webLink.href, PLAIN_ANALOG_URL_EN);
  assert.equal(webLink.target, '_blank');
  assert.equal(webLink.rel, 'noopener noreferrer');
  assert.equal(webLink.onclick, undefined);
});

test('About ecosystem badge CSS toggles dark/light on :root.light without line-height: 0 and keeps CSP local-only', () => {
  const css = readFileSync(new URL('../ui/workbench.css', import.meta.url), 'utf8');
  assert.ok(css.includes('.about-pa-link .pa-badge-dark { display: block; }'));
  assert.ok(css.includes('.about-pa-link .pa-badge-light { display: none; }'));
  assert.ok(css.includes(':root.light .about-pa-link .pa-badge-dark { display: none; }'));
  assert.ok(css.includes(':root.light .about-pa-link .pa-badge-light { display: block; }'));
  const m = css.match(/\.about-pa-link\s*\{([^}]*)\}/);
  assert.ok(m, 'missing .about-pa-link CSS rule');
  assert.doesNotMatch(m[1], /line-height\s*:\s*0(?:\D|$)/);

  const stagePy = readFileSync(new URL('../../site/scripts/viewer_stage.py', import.meta.url), 'utf8');
  assert.ok(stagePy.includes("img-src 'self' data: blob:;"));
  const tauriConf = readFileSync(new URL('../desktop/tauri.conf.json', import.meta.url), 'utf8');
  assert.ok(tauriConf.includes("img-src 'self' data: blob:;"));
  assert.doesNotMatch(tauriConf, /plain-analog\.github\.io/);
});
