/* Laylark site: theme, navigation (menu, contents, progress bar), code-layout links, the cases' viewer.
   The theme and navigation follow common.js of RNL's site (https://github.com/rich-netlist/rnl, MIT licence).
   No network requests; without scripts every page is plain links and static drawings. */
(function () {
  'use strict';

  function $(s, r) { return (r || document).querySelector(s); }
  function $$(s, r) { return Array.prototype.slice.call((r || document).querySelectorAll(s)); }
  function icon(name) {
    return '<svg class="ico" aria-hidden="true"><use href="#i-' + name + '"></use></svg>';
  }
  function store(k, v) {
    try {
      if (v === undefined) return localStorage.getItem(k);
      localStorage.setItem(k, v);
    } catch (e) { /* storage unavailable */ }
    return null;
  }

  /* ================= Theme ================= */

  var root = document.documentElement;
  var mq = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : null;
  function effective() {
    var t = root.getAttribute('data-theme');
    if (t === 'dark' || t === 'light') return t;
    return mq && mq.matches ? 'dark' : 'light';
  }
  /* the embedded case viewer follows the page's theme */
  function syncFrames() {
    var t = effective();
    $$('iframe[data-themed]').forEach(function (f) {
      try {
        var doc = f.contentDocument;
        if (!doc || !doc.documentElement) return;
        doc.documentElement.setAttribute('data-theme', t);
        doc.documentElement.style.colorScheme = t;
        var api = f.contentWindow && f.contentWindow.laylark;
        if (api && api.renderer && typeof api.renderer.frame === 'function') api.renderer.frame();
      } catch (e) { /* other origin */ }
    });
  }

  function initTheme() {
    var btn = $('#theme-btn');
    function paintBtn() {
      var dark = effective() === 'dark';
      if (btn) {
        btn.innerHTML = icon(dark ? 'sun' : 'moon');
        btn.setAttribute('aria-label', dark ? 'Switch to light theme' : 'Switch to dark theme');
      }
      syncFrames();
    }
    if (btn) btn.addEventListener('click', function () {
      var next = effective() === 'dark' ? 'light' : 'dark';
      root.setAttribute('data-theme', next);
      store('laylark-site-theme', next);
      paintBtn();
    });
    if (mq && mq.addEventListener) mq.addEventListener('change', paintBtn);
    paintBtn();
  }

  /* ================= Navigation ================= */

  function closeMenu() {
    var nav = $('#primary-nav'), mb = $('#menu-btn');
    if (!nav || !mb) return;
    nav.classList.remove('is-open');
    mb.setAttribute('aria-expanded', 'false');
  }

  function closeToc() {
    var toc = $('#toc'), tb = $('#toc-btn');
    if (!toc || !tb) return;
    if (toc.classList.contains('is-open') && toc.contains(document.activeElement)) tb.focus({ preventScroll: true });
    toc.classList.remove('is-open');
    tb.setAttribute('aria-expanded', 'false');
  }

  function initNav() {
    /* the contents beside the text mark the section in view */
    var tocBox = $('.spec-toc-rail') || $('#toc');
    var links = tocBox ? $$('a[href^="#"]', tocBox) : [];
    var map = {};
    links.forEach(function (a) { map[a.getAttribute('href').slice(1)] = a; });
    if (tocBox && links.length && 'IntersectionObserver' in window) {
      var io = new IntersectionObserver(function (es) {
        es.forEach(function (e) {
          if (!e.isIntersecting) return;
          links.forEach(function (a) { a.classList.remove('here'); });
          var a = map[e.target.id];
          if (a) {
            a.classList.add('here');
            var r = a.getBoundingClientRect(), box = tocBox.getBoundingClientRect();
            if (r.top < box.top + 40 || r.bottom > box.bottom - 40) tocBox.scrollTop += r.top - box.top - tocBox.clientHeight / 3;
          }
        });
      }, { rootMargin: '-10% 0px -80% 0px' });
      Object.keys(map).forEach(function (id) {
        var s = document.getElementById(id);
        if (s) io.observe(s);
      });
    }
    /* keep the active chapter visible in the spec sidebar on deep chapters */
    var specNav = $('.spec-nav');
    var activeCh = specNav && $('a.here', specNav);
    if (specNav && activeCh) {
      var ar = activeCh.getBoundingClientRect(), sr = specNav.getBoundingClientRect();
      if (ar.top < sr.top || ar.bottom > sr.bottom) specNav.scrollTop += ar.top - sr.top - specNav.clientHeight / 3;
    }
    /* the bar under the top bar shows how far the page is read */
    var bar = $('#progress-bar');
    function onScroll() {
      var h = document.documentElement;
      var p = h.scrollTop / Math.max(1, h.scrollHeight - h.clientHeight);
      if (bar) bar.style.width = (Math.max(0, Math.min(1, p)) * 100).toFixed(2) + '%';
    }
    window.addEventListener('scroll', onScroll, { passive: true });
    onScroll();
    /* Opened from disk, a link to a folder would show a directory listing: point it at the page itself */
    if (location.protocol === 'file:') {
      $$('a[href]').forEach(function (a) {
        var h = a.getAttribute('href');
        if (!/^([a-z]+:|#)/i.test(h) && /(^|\/)$|^\.\.?$/.test(h.split('#')[0])) {
          var parts = h.split('#');
          a.setAttribute('href', parts[0].replace(/\/?$/, '/') + 'index.html' + (parts[1] !== undefined ? '#' + parts[1] : ''));
        }
      });
    }
    /* Switching language keeps the reader on the same section */
    $$('[data-lang-link]').forEach(function (a) {
      var base = a.getAttribute('href');
      a.addEventListener('click', function () {
        var on = $('#toc a.here');
        a.setAttribute('href', base.split(/[?#]/)[0] + location.search + (on ? on.getAttribute('href') : location.hash));
      });
    });
    /* The menu of the pages, which the top bar's links become on narrow screens */
    var mb = $('#menu-btn'), nav = $('#primary-nav');
    if (mb && nav) {
      mb.addEventListener('click', function () {
        var open = nav.classList.toggle('is-open');
        mb.setAttribute('aria-expanded', open ? 'true' : 'false');
        if (open) closeToc();
      });
      nav.addEventListener('click', function (e) {
        if (e.target.closest('a')) closeMenu();
      });
      document.addEventListener('click', function (e) {
        if (!nav.contains(e.target) && !mb.contains(e.target)) closeMenu();
      });
      document.addEventListener('keydown', function (e) {
        if (e.key === 'Escape' && nav.classList.contains('is-open')) { closeMenu(); mb.focus({ preventScroll: true }); }
      });
    }
    /* The contents, a panel of its own below 1000px */
    var tb = $('#toc-btn'), toc = $('#toc');
    if (tb && toc) {
      tb.addEventListener('click', function () {
        var open = toc.classList.toggle('is-open');
        tb.setAttribute('aria-expanded', open ? 'true' : 'false');
        if (open) closeMenu();
      });
      toc.addEventListener('click', function (e) {
        if (e.target.closest('a')) closeToc();
      });
      document.addEventListener('keydown', function (e) {
        if (e.key === 'Escape' && toc.classList.contains('is-open')) closeToc();
      });
    }
  }

  /* ================= Code and layout: a line lights what it drew, a shape lights its lines ================= */

  function initDemos() {
    $$('[data-demo]').forEach(function (demo) {
      var svg = $('svg.lay', demo);
      var shapes = $$('[data-l]', svg);
      var lines = $$('.ln[data-l]', demo);
      var pinned = null;
      function linesOf(el) { return el.getAttribute('data-l').split(' '); }
      function show(lineSet) {
        var any = false;
        shapes.forEach(function (s) {
          var hit = linesOf(s).some(function (n) { return lineSet.indexOf(n) >= 0; });
          s.classList.toggle('hot', hit);
          any = any || hit;
        });
        lines.forEach(function (l) { l.classList.toggle('hot', lineSet.indexOf(l.getAttribute('data-l')) >= 0); });
        svg.classList.toggle('has-hot', any);
      }
      function clear() { show(pinned || []); }
      lines.forEach(function (l) {
        var n = [l.getAttribute('data-l')];
        l.addEventListener('mouseenter', function () { show(n); });
        l.addEventListener('mouseleave', clear);
        l.addEventListener('focus', function () { show(n); });
        l.addEventListener('blur', clear);
        l.addEventListener('click', function () { pinned = pinned && pinned[0] === n[0] ? null : n; clear(); });
        l.addEventListener('keydown', function (e) {
          if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); l.click(); }
        });
      });
      shapes.forEach(function (s) {
        s.addEventListener('mouseenter', function () { show(linesOf(s)); });
        s.addEventListener('mouseleave', clear);
        s.addEventListener('click', function () {
          var ls = linesOf(s);
          pinned = pinned && pinned.join() === ls.join() ? null : ls;
          clear();
        });
      });
    });
  }

  /* ================= Cases: open a case in the embedded viewer ================= */

  function initViewer() {
    var frame = $('iframe[data-viewer]');
    if (!frame) return;
    frame.addEventListener('load', syncFrames);
    $$('[data-open-project]').forEach(function (a) {
      a.addEventListener('click', function (e) {
        e.preventDefault();
        var project = a.getAttribute('data-open-project');
        var entry = a.getAttribute('data-open-entry') || undefined;
        var opened = false;
        try {
          var api = frame.contentWindow && frame.contentWindow.laylark;
          if (api && typeof api.open === 'function' && api.state && api.state.projects && api.state.projects.length) {
            api.open(project, entry);
            opened = true;
          }
        } catch (err) { /* reloads via src */ }
        if (!opened) frame.setAttribute('src', a.getAttribute('href'));
        document.getElementById('viewer').scrollIntoView({ behavior: 'smooth', block: 'start' });
      });
    });
  }

  /* ================= Tabs (accessible tablist, as in RNL common.js) ================= */

  function initTabs() {
    $$('[role="tablist"]').forEach(function (list) {
      var tabs = $$('[role="tab"]', list);
      if (!tabs.length) return;
      function select(t, focus, scroll) {
        tabs.forEach(function (x) {
          var on = x === t;
          x.setAttribute('aria-selected', on ? 'true' : 'false');
          x.tabIndex = on ? 0 : -1;
          var id = x.getAttribute('aria-controls');
          if (id) {
            var p = document.getElementById(id);
            if (p) p.hidden = !on;
          }
        });
        if (focus) t.focus();
        if (scroll && t.scrollIntoView) t.scrollIntoView({ behavior: 'auto', inline: 'nearest', block: 'nearest' });
      }
      tabs.forEach(function (t, i) {
        t.addEventListener('click', function () { select(t, false, true); });
        t.addEventListener('keydown', function (e) {
          var j = -1;
          if (e.key === 'ArrowRight') j = (i + 1) % tabs.length;
          else if (e.key === 'ArrowLeft') j = (i - 1 + tabs.length) % tabs.length;
          else if (e.key === 'Home') j = 0;
          else if (e.key === 'End') j = tabs.length - 1;
          if (j >= 0) { e.preventDefault(); select(tabs[j], true, true); }
        });
      });
      var initial = tabs.filter(function (t) { return t.getAttribute('aria-selected') === 'true'; })[0] || tabs[0];
      select(initial, false, false);
    });
  }

  /* ================= Hero logo source easter egg (RNL-style) ================= */

  function initLogoEgg() {
    var panel = $('#hero-logo-panel');
    var toggles = $$('[data-logo-toggle]');
    var closeBtn = $('#hero-logo-close');
    if (!panel || !toggles.length) return;
    var lastTrigger = toggles[0];

    function setOpen(open, returnFocus) {
      panel.hidden = !open;
      toggles.forEach(function (btn) {
        btn.setAttribute('aria-expanded', open ? 'true' : 'false');
      });
      if (open && closeBtn) {
        closeBtn.focus({ preventScroll: true });
      } else if (!open && returnFocus && lastTrigger) {
        lastTrigger.focus({ preventScroll: true });
      }
    }

    toggles.forEach(function (btn) {
      btn.addEventListener('click', function () {
        lastTrigger = btn;
        setOpen(panel.hidden, false);
      });
    });
    if (closeBtn) {
      closeBtn.addEventListener('click', function () { setOpen(false, true); });
    }
    document.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && !panel.hidden) {
        e.preventDefault();
        setOpen(false, true);
      }
    });
  }

  function boot() {
    initTheme();
    initNav();
    initLogoEgg();
    initDemos();
    initTabs();
    initViewer();
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();
})();
