/* Laylark site: theme, navigation (menu, contents, progress bar), code-layout links, the cases' viewer.
   The theme and navigation follow common.js of RNL's site (https://github.com/rich-netlist/rnl, MIT licence).
   Local assets only; without scripts every page is plain links and static drawings. */
(function () {
  'use strict';

  function $(s, r) { return (r || document).querySelector(s); }
  function $$(s, r) { return Array.prototype.slice.call((r || document).querySelectorAll(s)); }
  // Publish-only hook for a hosting page. No telemetry leaves this document.
  document.addEventListener('DOMContentLoaded', function () {
    if ($('meta[name="laylark-analytics"]')) {
      window.dispatchEvent(new CustomEvent('laylark:pageview', {detail: location.pathname}));
    }
  });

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
        var theme = doc.getElementById('theme');
        if (theme && doc.documentElement.classList.contains('light') !== (t === 'light')) theme.click();
      } catch (e) { /* other origin */ }
    });
  }

  function initTheme() {
    var btn = $('#theme-btn');
    function paintBtn() {
      var dark = effective() === 'dark';
      if (btn) {
        btn.innerHTML = icon(dark ? 'sun' : 'moon');
        btn.setAttribute('aria-label', dark ? '<en>Switch to light theme</en>' : '<en>Switch to dark theme</en>');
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
      var svgs = $$('svg.lay', demo);
      if (!svgs.length) return;
      var shapes = $$('svg.lay [data-l]', demo);
      var lines = $$('.ln[data-l]', demo);
      var scroller = $('.demo-code .code pre', demo);
      var pinned = null;
      function linesOf(el) { return el.getAttribute('data-l').split(' '); }
      function scrollToLine(lineSet) {
        if (!scroller || scroller.scrollHeight <= scroller.clientHeight + 1) return;
        var target = null;
        for (var i = 0; i < lines.length; i++) {
          if (lineSet.indexOf(lines[i].getAttribute('data-l')) >= 0) {
            target = lines[i];
            break;
          }
        }
        if (!target) return;
        var sRect = scroller.getBoundingClientRect();
        var tRect = target.getBoundingClientRect();
        var rawTop = scroller.scrollTop + (tRect.top - sRect.top) - (scroller.clientHeight - tRect.height) / 2;
        var maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
        var top = Math.max(0, Math.min(maxTop, rawTop));
        var reduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        if (scroller.scrollTo) {
          scroller.scrollTo({ top: top, behavior: reduced ? 'auto' : 'smooth' });
        } else {
          scroller.scrollTop = top;
        }
      }
      function show(lineSet) {
        svgs.forEach(function (svg) {
          var any = false;
          $$('[data-l]', svg).forEach(function (s) {
            var hit = linesOf(s).some(function (n) { return lineSet.indexOf(n) >= 0; });
            s.classList.toggle('hot', hit);
            any = any || hit;
          });
          svg.classList.toggle('has-hot', any);
        });
        lines.forEach(function (l) { l.classList.toggle('hot', lineSet.indexOf(l.getAttribute('data-l')) >= 0); });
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
          var unpin = pinned && pinned.join() === ls.join();
          pinned = unpin ? null : ls;
          clear();
          if (!unpin) scrollToLine(ls);
        });
      });
      svgs.forEach(function (svg) {
        svg.addEventListener('click', function (e) {
          var el = e.target;
          while (el && el !== svg) {
            if (el.getAttribute && el.getAttribute('data-l')) return;
            el = el.parentNode;
          }
          if (pinned) {
            pinned = null;
            clear();
          }
        });
      });

      /* Optional RNL-style segmented PDK switcher inside a cross-PDK demo */
      var btns = $$('[data-pdk-btn]', demo);
      var panes = $$('[data-pdk-pane]', demo);
      if (btns.length && panes.length) {
        var openLink = $('[data-pdk-open]', demo);
        var entryEl = $('[data-pdk-entry]', demo);
        var checksEl = $('[data-pdk-checks]', demo);
        var capEl = $('[data-pdk-cap]', demo);
        function selectPdk(key, focusBtn) {
          btns.forEach(function (b) {
            var on = b.getAttribute('data-pdk-btn') === key;
            b.setAttribute('aria-pressed', on ? 'true' : 'false');
            if (on && focusBtn) b.focus();
          });
          panes.forEach(function (p) {
            var on = p.getAttribute('data-pdk-pane') === key;
            p.hidden = !on;
            if (on) {
              if (openLink && p.getAttribute('data-open-href')) openLink.setAttribute('href', p.getAttribute('data-open-href'));
              if (entryEl && p.getAttribute('data-entry')) entryEl.textContent = p.getAttribute('data-entry');
              if (checksEl && p.getAttribute('data-checks')) checksEl.textContent = p.getAttribute('data-checks');
              if (capEl && p.getAttribute('data-cap')) capEl.textContent = p.getAttribute('data-cap');
            }
          });
        }
        btns.forEach(function (b, idx) {
          b.addEventListener('click', function () {
            selectPdk(b.getAttribute('data-pdk-btn'), false);
          });
          b.addEventListener('keydown', function (e) {
            var j = -1;
            if (e.key === 'ArrowRight') j = (idx + 1) % btns.length;
            else if (e.key === 'ArrowLeft') j = (idx - 1 + btns.length) % btns.length;
            else if (e.key === 'Home') j = 0;
            else if (e.key === 'End') j = btns.length - 1;
            if (j >= 0) {
              e.preventDefault();
              selectPdk(btns[j].getAttribute('data-pdk-btn'), true);
            }
          });
        });
      }
    });
  }

  /* ================= Cases: open a case in the embedded viewer ================= */

  function viewerLang() {
    var loc = root.getAttribute('data-locale') || root.getAttribute('lang') || 'en';
    return loc.toLowerCase().indexOf('zh') === 0 ? 'zh' : 'en';
  }

  function withViewerLang(rawHref) {
    if (!rawHref) return rawHref;
    var qIdx = rawHref.indexOf('?');
    var hIdx = rawHref.indexOf('#');
    var hash = hIdx >= 0 ? rawHref.slice(hIdx) : '';
    var beforeHash = hIdx >= 0 ? rawHref.slice(0, hIdx) : rawHref;
    if (/(?:[?&])lang=/.test(beforeHash)) return rawHref;
    var sep = qIdx >= 0 && (hIdx < 0 || qIdx < hIdx) ? '&' : '?';
    return beforeHash + sep + 'lang=' + viewerLang() + hash;
  }

  function initViewerLinks() {
    $$('a[href*="viewer/index.html"]').forEach(function (a) {
      a.setAttribute('href', withViewerLang(a.getAttribute('href')));
    });
  }

  function initViewer() {
    var container = $('[data-viewer]');
    if (!container) return;
    var standalone = $('[data-standalone]');
    var active;
    var sequence = 0;
    async function openCase(url) {
      var current = ++sequence;
      if (active) active.dispose();
      var localizedUrl = withViewerLang(url);
      standalone.href = localizedUrl;
      var viewer = new URL(localizedUrl, location.href);
      var id = viewer.searchParams.get('case');
      try {
        var api = await import(new URL('packages/viewer/index.js', viewer));
        var response = await fetch(new URL('cases/' + id + '.json', viewer));
        if (!response.ok) throw Error(response.statusText);
        var workspace = await response.json();
        if (current !== sequence) return;
        container.replaceChildren();
        active = api.mount(container, viewer, function (event) {
          if (event.type === 'ready') {
            syncFrames();
            active.send({type: 'load', data: {files: workspace.files}});
          }
        });
        active.frame.setAttribute('data-themed', '');
      } catch (error) {
        if (current === sequence) container.textContent = error.message;
      }
    }
    $$('[data-open-project], .case .thumb-frame').forEach(function (a) {
      a.addEventListener('click', function (e) {
        if (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
        e.preventDefault();
        openCase(a.href);
        document.getElementById('viewer').scrollIntoView({ behavior: 'smooth', block: 'start' });
      });
    });
    openCase(standalone.href);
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

  /* ================= Segmented tier switchers (benchmarks precision tiers) ================= */

  function initTierSwitch() {
    $$('[data-tier-switch]').forEach(function (rootEl) {
      var btns = $$('[data-tier-btn]', rootEl);
      var scope = rootEl.parentNode || document;
      var panes = $$('[data-tier-pane]', scope);
      var specs = $$('[data-tier-spec]', rootEl);
      if (!btns.length || !panes.length) return;
      function selectTier(key, focusBtn) {
        btns.forEach(function (b) {
          var on = b.getAttribute('data-tier-btn') === key;
          b.setAttribute('aria-pressed', on ? 'true' : 'false');
          if (on && focusBtn) b.focus();
        });
        panes.forEach(function (p) { p.hidden = p.getAttribute('data-tier-pane') !== key; });
        specs.forEach(function (s) { s.hidden = s.getAttribute('data-tier-spec') !== key; });
      }
      btns.forEach(function (b, idx) {
        b.addEventListener('click', function () { selectTier(b.getAttribute('data-tier-btn'), false); });
        b.addEventListener('keydown', function (e) {
          var j = -1;
          if (e.key === 'ArrowRight') j = (idx + 1) % btns.length;
          else if (e.key === 'ArrowLeft') j = (idx - 1 + btns.length) % btns.length;
          else if (e.key === 'Home') j = 0;
          else if (e.key === 'End') j = btns.length - 1;
          if (j >= 0) { e.preventDefault(); selectTier(btns[j].getAttribute('data-tier-btn'), true); }
        });
      });
    });
  }

  function boot() {
    initTheme();
    initNav();
    initLogoEgg();
    initDemos();
    initTabs();
    initTierSwitch();
    initViewerLinks();
    initViewer();
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();
})();
