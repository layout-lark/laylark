"""Checks of site/build.py with the Rust CLI and a path-remapped Wasm module.

    python -B -m unittest discover -s site -p "test_*.py"

Several follow RNL's site/test_i18n.py (https://github.com/rich-netlist/rnl, MIT licence).
"""
import ast
import hashlib
import html
import json
import os
import re
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE / "scripts"))
import build  # noqa: E402
import migrate_site  # noqa: E402
import spec_md  # noqa: E402
try:
    import stage_public_release  # noqa: E402
except ModuleNotFoundError:
    stage_public_release = None
import viewer_stage  # noqa: E402
from site_i18n import CONFIG, Languages  # noqa: E402


def third_language(catalogs):
    """The site's registry with a third language, Japanese, whose catalogs are in `catalogs`."""
    config = json.loads(CONFIG.read_text(encoding="utf-8"))
    config["languages"].append({"code": "ja", "name": "日本語", "short": "JA", "html_lang": "ja",
                                "names": {"en": "Japanese"}, "nav_breakpoint": 760})
    folder = Path(catalogs) / "ja" / "site"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "messages.json").write_text(json.dumps({"intro": "ホーム"}, ensure_ascii=False), encoding="utf-8")
    (folder / "page.html.json").write_text(json.dumps(
        {"Hello": "こんにちは", "Later": None, "Gone": "", "menu|Open": "開く"}, ensure_ascii=False), encoding="utf-8")
    return Languages(config, catalogs=[Path(catalogs), CONFIG.parent])


class Localization(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.i18n = third_language(directory.name)

    def test_catalog_null_and_empty(self):
        text = "<p><en>Hello</en> <en>Later</en> <en>Gone</en>|</p>"
        self.assertEqual(self.i18n.localize(text, "ja", "page.html"), "<p>こんにちは Later |</p>")
        self.assertEqual(self.i18n.localize(text, "en", "page.html"), "<p>Hello Later Gone|</p>")
        self.assertEqual(self.i18n.coverage(text, "ja", "page.html"), (2, 3))

    def test_context_and_attributes(self):
        text = '<a title="<en ctx=menu>Open</en>"><en>Open</en></a>'
        self.assertEqual(self.i18n.localize(text, "ja", "page.html"), '<a title="開く">Open</a>')

    def test_shared_messages_fall_back_to_english(self):
        self.assertEqual(self.i18n.message("ja", "intro"), "ホーム")
        self.assertEqual(self.i18n.message("ja", "tools"), "Tools")
        self.assertEqual(self.i18n.message("zh", "tools"), "工具")

    def test_malformed_groups(self):
        for text in ("<zh>缺少英文</zh>", "<zh>Broken<en>English</en>", "<en>Nested <ja>日本語</ja></en>", "<en>Open"):
            with self.subTest(text=text):
                self.assertTrue(self.i18n.errors(text, "fixture"))
        self.assertEqual(self.i18n.errors("<en>Fine</en> <zh>中文</zh><en>Fine too</en>", "fixture"), [])

    def test_unpublished_language_is_not_offered(self):
        self.assertNotIn("ja", self.i18n.published)
        menu = self.i18n.menu("en", lambda code: f"../{code}/")
        self.assertNotIn('data-language="ja"', menu)
        self.assertIn('data-language="ja"', self.i18n.menu("ja", lambda code: f"../{code}/"))

    def test_notice_below_and_above_the_threshold(self):
        self.assertEqual(self.i18n.notice("ja", 10, 10), "")
        self.assertIn("not yet available in Japanese; it is shown in English", self.i18n.notice("ja", 1, 10))
        self.assertIn("is-partial", self.i18n.notice("ja", 9, 10))
        self.assertIn('lang="en"', self.i18n.notice("ja", 9, 10))


class Catalogs(unittest.TestCase):
    def test_catalog_errors(self):
        with tempfile.TemporaryDirectory() as d:
            i18n = third_language(d)
            (Path(d) / "ja" / "site" / "page.html.json").write_text(json.dumps(
                {"A <b>bold</b> word": "<b>太字", "{{llms}} link": "{{other}}"}), encoding="utf-8")
            errors = i18n.catalog_errors("ja", "page.html")
            self.assertEqual(len(errors), 2)

    def test_migration_moves_the_translation_out(self):
        text = "<p><zh>你好</zh><en>Hello</en></p>"
        new, added = migrate_site.plan("x.html", text, {})
        self.assertEqual(new, "<p><en>Hello</en></p>")
        self.assertEqual(added, {"zh": {"Hello": "你好"}})

    def test_data_files_hold_english_only(self):
        self.assertEqual(build.translations_beside({"t": {"en": "A", "zh": "甲"}}, "f"), ["f.t"])
        self.assertEqual(build.translations_beside({"t": {"en": "A"}, "u": [{"en": "B"}]}, "f"), [])


class Leaks(unittest.TestCase):
    def test_english_page_has_no_chinese(self):
        self.assertTrue(build.check_leaks("<p>Hello 你好</p>", "x.html (en)", "en"))
        # the names of the languages in the menu are allowed
        self.assertEqual(build.check_leaks('<a lang="zh-CN" href="x">简体中文</a><p>Hello</p>', "x.html (en)", "en"), [])

    def test_no_content_marked_as_another_language(self):
        self.assertTrue(build.check_leaks('<p lang="zh-CN">别的内容</p>', "x.html (en)", "en"))


class Markers(unittest.TestCase):
    def test_unknown_marker(self):
        class Ctx:
            pass
        with self.assertRaises(build.BuildError):
            build.expand("{{nothing}}", Ctx(), "t")

    def test_line_ranges(self):
        self.assertEqual(build._lines_arg("hero"), ("hero", None, None))
        self.assertEqual(build._lines_arg("hero:3-7"), ("hero", 3, 7))
        self.assertEqual(build._lines_arg("float.err:3"), ("float.err", 3, 3))


class Highlight(unittest.TestCase):
    def test_lines_close_their_spans(self):
        lines = build.highlight('x = """a\nb"""  # c\nplace(box((0, 0), (1, 1)), layer=M1)\n')
        self.assertEqual(len(lines), 3)
        for line in lines:
            self.assertEqual(line.count("<span"), line.count("</span>"))
        self.assertIn('<span class="c-bi">place</span>', lines[2])

    def test_0_2_highlight_vocabulary(self):
        for removed in ("REQUIRED", "BOUNDARY", "gds", "use", "package"):
            self.assertNotIn(removed, build._CONST)
            self.assertNotIn(removed, build._BUILTIN)
        for const in ("ABSTRACT", "DBU", "GRID"):
            self.assertIn(const, build._CONST)
        for name in (
            "layer", "set_bbox", "name_layer", "num", "sel", "waiver",
            "trunc", "fixed_num_str",
            "assert_keepout", "assert_width", "assert_space", "assert_enclosure",
            "assert_area", "assert_symmetric", "assert_inside_ring", "assert_isolated",
            "assert_connected", "assert_param_match", "assert_count",
            "Layer", "Shape", "Box", "Polygon", "Path", "Text", "Region",
            "RecordShape", "Pin", "Structure", "Placement", "LayerMap",
            "Connectivity", "DerivedLayer", "ConnectRule", "NetlistView", "Selection",
        ):
            self.assertIn(name, build._BUILTIN)


class WasmHygiene(unittest.TestCase):
    def test_rejects_host_paths_before_writing_viewer_assets(self):
        with tempfile.TemporaryDirectory() as tmp:
            wasm = Path(tmp) / "input.wasm"
            out = Path(tmp) / "viewer"
            repo = Path(build.REPO)
            for location in (b"C:\\" + b"Users" + rb"\sample\.cargo\registry", b"c:/" + b"USERS/sample/project",
                             b"/" + b"Users/sample/project", b"/" + b"home/sample/source", b"/root/sample/source",
                             b"/single_cell/tech/root\0/root/sample/source",
                             b"/single_cell/tech/root/root/sample",
                             b"/opt/cache/registry", b"/mnt/profile/project",
                             repo.as_posix().encode() + b"/impl/src"):
                with self.subTest(location=location), patch.dict(
                        os.environ, CARGO_HOME="/opt/cache", USERPROFILE="/mnt/profile"):
                    wasm.write_bytes(b"\0asm\x01\0\0\0\xff" + location + b"\0")
                    with self.assertRaisesRegex(viewer_stage.WasmError, "--remap-path-prefix"):
                        viewer_stage.stage_viewer(repo, out, wasm)
                    self.assertFalse(out.exists())

    def test_allows_pooled_rfc6901_single_cell_root_pointers(self):
        with tempfile.TemporaryDirectory() as tmp:
            wasm = Path(tmp) / "pooled.wasm"
            out = Path(tmp) / "viewer"
            pooled = b"positive database unit/single_cell/tech/root/single_cell/rootordinary"
            wasm.write_bytes(b"\0asm\x01\0\0\0\0" + bytes([len(pooled) + 1, len(pooled)]) + pooled)
            viewer_stage.stage_viewer(Path(build.REPO), out, wasm)
            self.assertEqual((out / "assets/laylark_wasm.wasm").read_bytes(), wasm.read_bytes())

    def test_remapped_module_is_copied_verbatim(self):
        with tempfile.TemporaryDirectory() as tmp:
            wasm = Path(tmp) / "input.wasm"
            out = Path(tmp) / "viewer"
            # Minimal v1 module with a custom section carrying a remapped path.
            name = b"/cargo/registry/src/example.rs"
            wasm.write_bytes(b"\0asm\x01\0\0\0\0" + bytes([len(name) + 1, len(name)]) + name)
            viewer_stage.stage_viewer(Path(build.REPO), out, wasm)
            self.assertEqual((out / "assets/laylark_wasm.wasm").read_bytes(), wasm.read_bytes())


class Gallery(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.temp.cleanup)
        cls.out = Path(cls.temp.name) / "viewer"
        cls.toolchain = build.Toolchain()
        cls.toolchain.run_brand_logo()
        cls.scenes = cls.toolchain.build_viewer(cls.out)

    def test_workspaces(self):
        cases = json.loads(build.read_src("cases.json"))
        self.assertEqual(len(cases), len(self.scenes))
        for case in cases:
            with self.subTest(case=case["id"]):
                payload = json.loads((self.out / "cases" / (case["id"] + ".json")).read_bytes())
                files = payload["files"]
                config = json.loads(files["eval-config.json"])
                self.assertEqual(config["entry_name"], case["entry"])
                self.assertEqual(config["roots"]["app"]["mounts"]["cells"], "library")
                self.assertIn(".subckt ota", files["app/ota.spi"])
                for name, text in files.items():
                    if name.endswith(".lyk"):
                        self.assertTrue(text.startswith("from __future__ import laylark_0_2"))
                view, styles = self.scenes[case["project"], case["entry"]]
                self.assertEqual(styles, payload["style"])
                self.assertEqual(view["entry"], case["entry"])
                svg = build.scene_thumb_svg(view, styles)
                self.assertIn('class="pdk"', svg)
                self.assertIn("--cl:#", svg)
                self.assertIn("--cd:#", svg)
                self.assertIn("0 0 240 175", build.scene_thumb_svg(view, styles, compact=True))

    def test_local_worker(self):
        assets = self.out / "assets"
        self.assertEqual((assets / "laylark_wasm.wasm").read_bytes()[:4], b"\0asm")
        self.assertTrue((assets / "render/lldb.js").is_file())
        self.assertTrue((self.out / "packages/viewer/embed.js").is_file())
        self.assertTrue((self.out / "packages/runtime/worker.js").is_file())
        self.assertIn("wasm-unsafe-eval", (self.out / "index.html").read_text("utf-8"))
        for js in self.out.rglob("*.js"):
            text = js.read_text("utf-8")
            for rel in re.findall(r"""(?:from |import\(|new URL\()[\x27"](\.[^\x27"]+)[\x27"]""", text):
                if "+" not in rel and not rel.endswith("/"):
                    self.assertTrue((js.parent / rel).is_file(), (js, rel))

    def test_homepage_cross_pdk_demo(self):
        with tempfile.TemporaryDirectory() as tmp:
            site = build.Site(self.toolchain, self.scenes, tmp, ["en", "zh"], publish=True)
            for code, open_label in (("en", "Open in viewer"), ("zh", "在查看器打开")):
                ctx = build.Context(site, code, {"id": "intro", "file": "index.html"})
                demo = ctx.m_pdk_demo()
                self.assertEqual(build.check_leaks(demo, f"pdk-demo ({code})", code), [])
                self.assertIn('data-pdk-btn="sky130" aria-pressed="true"', demo)
                self.assertIn('data-pdk-btn="gf180mcu" aria-pressed="false"', demo)
                self.assertIn(f'data-pdk-open href="../viewer/index.html?case=inv-sky&amp;lang={code}"', demo)
                self.assertIn('data-pdk-pane="gf180mcu"', demo)
                self.assertIn(f'data-open-href="../viewer/index.html?case=inv-gf&amp;lang={code}"', demo)
                self.assertIn("@entry(tech=Sky130, ...)", demo)
                self.assertIn("@entry(tech=Gf180, ...)", demo)
                self.assertIn(open_label, demo)
                self.assertIn("INV_STAGE", demo)
                self.assertIn("assert_area", demo)
                self.assertEqual(len(re.findall(r'<svg class="lay live pdk-live"', demo)), 2)
                self.assertGreater(len(re.findall(r'class="s pdk"[^>]*data-l="\d', demo)), 20)

    def test_dark_theme_low_luminance_color_lift(self):
        def lum(h):
            r, g, b = int(h[1:3], 16), int(h[3:5], 16), int(h[5:7], 16)
            return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0

        for low in ("#0000ff", "#800000", "#5e00e6"):
            light, dark = build._adapt_color(low, "dark")
            self.assertEqual(light, low)
            self.assertNotEqual(dark, low)
            self.assertGreater(lum(dark), lum(low) + 0.05, msg=(low, dark))
        # Mid/high-luminance hues keep their authentic dark-theme hex unchanged
        self.assertEqual(build._adapt_color("#ff00ff", "dark")[1], "#ff00ff")


class Sources(unittest.TestCase):
    def test_sources_check(self):
        """Every group has its English and no translation beside it; the catalogs are well formed;
        the data files match docs/spec; no page leaks another language."""
        self.assertEqual(build.main(["--check"]), 0)

    def test_examples_and_data_match_0_2(self):
        for p in (Path(build.EXAMPLES)).glob("*.lyk"):
            txt = p.read_text(encoding="utf-8")
            self.assertIn("from __future__ import laylark_0_2", txt, msg=f"{p.name} missing laylark_0_2 marker")
            self.assertNotIn("laylark_1_0", txt, msg=f"{p.name} still uses laylark_1_0")
            self.assertNotIn("gds(", txt, msg=f"{p.name} still uses removed gds()")
            self.assertNotIn("REQUIRED", txt, msg=f"{p.name} still uses removed REQUIRED")
            self.assertNotIn("BOUNDARY", txt, msg=f"{p.name} still uses removed BOUNDARY")
        for fn in ("index.html", "language.html", "gallery.html", "benchmarks.html", "tools.html", "agents.html", "llms.txt"):
            txt = build.read_src(fn)
            self.assertNotIn("laylark_1_0", txt, msg=f"{fn} still references laylark_1_0")
            self.assertNotIn("--full", txt, msg=f"{fn} still references removed --full flag")
            self.assertNotIn("screening", txt, msg=f"{fn} still references removed screening mode")
        spec = json.loads(build.read_src("spec.json"))
        app_b = next(c for c in spec["chapters"] if c["file"] == "appendix-b-assertions")
        self.assertEqual(app_b["kind"]["en"], "Normative")
        cases = json.loads(build.read_src("cases.json"))
        pairs = {(c["project"], c["entry"]) for c in cases}
        for required in (
            ("opdk-inv", "sky_inv"),
            ("opdk-inv", "gf_inv"),
            ("opdk-sky130", "sky"),
            ("opdk-gf180mcu", "gf"),
            ("opdk-ota2", "sky_ota2"),
            ("opdk-ota2", "gf_ota2"),
            ("arrays", "sky_array"),
            ("arrays", "gf_array"),
        ):
            self.assertIn(required, pairs)
        tools_src = build.read_src("tools.html")
        self.assertGreaterEqual(tools_src.count('href="../viewer/index.html?lang={{viewer-lang}}"'), 2)
        # Viewer sections precede CLI and headless rendering on the Tools page (RNL-style layout)
        order = [tools_src.index(f'id="{sid}"') for sid in ("viewer", "web", "desktop", "cli", "render", "artifacts")]
        self.assertEqual(order, sorted(order))

    def test_tools_page_downloads_and_version_resolution(self):
        with tempfile.TemporaryDirectory() as tmp:
            site = build.Site(None, None, tmp, ["en", "zh"], publish=True,
                              viewer_version="0.2.9", core_version="0.2.8")
            site._brand_cache["24"] = "<svg/>"
            site._brand_cache["22"] = "<svg/>"
            for code in ("en", "zh"):
                page = site.render_page("tools", "tools.html", code)
                self.assertEqual(build.check_leaks(page, f"tools.html ({code})", code), [])
                for asset in (
                    "releases/tag/viewer-v0.2.9",
                    "releases/download/viewer-v0.2.9/Laylark-Viewer-0.2.9-windows-x64-setup.exe",
                    "releases/download/viewer-v0.2.9/Laylark-Viewer-0.2.9-windows-x64.msi",
                    "releases/download/viewer-v0.2.9/Laylark-Viewer-0.2.9-windows-x64.exe",
                    "releases/download/viewer-v0.2.9/Laylark-Viewer-0.2.9-linux-x86_64.AppImage",
                    "releases/download/viewer-v0.2.9/Laylark-Viewer-0.2.9-linux-x86_64.deb",
                    "releases/download/viewer-v0.2.9/Laylark-Viewer-0.2.9-macos-arm64.dmg",
                    "releases/download/viewer-v0.2.9/Laylark-Viewer-0.2.9-macos-x86_64.dmg",
                    "releases/download/viewer-v0.2.9/SHA256SUMS.txt",
                    "releases/latest/download/laylark-x86_64-pc-windows-msvc.zip",
                    "releases/latest/download/laylark-x86_64-unknown-linux-musl.tar.gz",
                    "releases/latest/download/laylark-aarch64-apple-darwin.tar.gz",
                    "releases/latest/download/laylark-x86_64-apple-darwin.tar.gz",
                    "releases/latest/download/SHA256SUMS.txt",
                ):
                    self.assertIn(asset, page, msg=f"{code}/tools.html missing {asset}")
                self.assertIn("Laylark Core 0.2.8", page)


    def test_homepage_advantage_tabs_and_panels(self):
        src = build.read_src("index.html")
        m_adv = re.search(r'<section id="advantages"[^>]*>.*?</section>', src, re.S)
        self.assertIsNotNone(m_adv, "missing #advantages section")
        adv = m_adv.group(0)
        self.assertIn('role="tablist" id="adv-tabs"', adv)
        tabs = re.findall(
            r'<button[^>]*role="tab"[^>]*id="([^"]+)"[^>]*aria-controls="([^"]+)"[^>]*aria-selected="(true|false)"',
            adv,
        )
        panels = re.findall(
            r'<div[^>]*role="tabpanel"[^>]*id="([^"]+)"[^>]*aria-labelledby="([^"]+)"([^>]*)>',
            adv,
        )
        self.assertEqual(len(tabs), 6)
        self.assertEqual(len(panels), 6)
        self.assertEqual(tabs[0], ("t-perf", "adv-perf", "true"))
        selected = [t for t in tabs if t[2] == "true"]
        self.assertEqual(len(selected), 1)
        for (tid, cid, sel), (pid, lbl, tail) in zip(tabs, panels):
            self.assertEqual(cid, pid)
            self.assertEqual(lbl, tid)
            if sel == "true":
                self.assertNotIn("hidden", tail)
            else:
                self.assertIn("hidden", tail)
        # First performance highlight tab links out to benchmarks.html without embedding full data tables
        m_perf = re.search(r'<div role="tabpanel" id="adv-perf".*?<!-- 02 Exact', adv, re.S)
        self.assertIsNotNone(m_perf)
        self.assertIn('href="benchmarks.html"', m_perf.group(0))
        self.assertNotIn("<table", m_perf.group(0))
        # Canonical assertion status is 'violation', never 'violated'
        self.assertNotIn("violated", src)
        # License settled to MIT + CC-BY-4.0 (no License TBD remaining)
        self.assertNotIn("License TBD", build.read_src("_layout.html"))
        self.assertIn("MIT", build.read_src("_layout.html"))
        self.assertIn("CC-BY-4.0", build.read_src("_layout.html"))
        # Legacy placeholder favicon removed (generated at build time from brand/laylark-logo.lyk)
        self.assertFalse((Path(build.SRC) / "assets" / "favicon.svg").exists())

    def test_homepage_positioning_and_comparison(self):
        src = build.read_src("index.html")
        zh_cat = json.loads((Path(build.SITE) / "i18n/zh/site/index.html.json").read_text(encoding="utf-8"))

        # Upgraded positioning + slim 1-sentence hero lead
        self.assertIn("An AI-native, safe, high-performance layout generation language", src)
        self.assertEqual(
            zh_cat["An AI-native, safe, high-performance layout generation language"],
            "AI-Native 的安全、高性能版图生成语言",
        )
        m_hero = re.search(r'<section class="hero".*?</section>', src, re.S)
        self.assertIsNotNone(m_hero)
        self.assertIn('href="benchmarks.html"', m_hero.group(0))
        self.assertIn("Write deterministic IC layouts in Python syntax", m_hero.group(0))

        # No redundant .lead subtitles inside section headers
        for head in re.findall(r'<header class="sheet-head">.*?</header>', src, re.S):
            self.assertNotIn('class="lead"', head)

        # Streamlined 6-section homepage order (full benchmarks live on benchmarks.html)
        self.assertNotIn('<section id="benchmarks"', src)
        section_ids = ("example", "advantages", "compare", "what", "status", "more")
        positions = [src.index(f'<section id="{sid}"') for sid in section_ids]
        self.assertEqual(positions, sorted(positions))

        # Six guarantees tabs (L.neg tab removed)
        self.assertIn("Six guarantees, shown side by side", src)
        self.assertEqual(zh_cat["Six guarantees, shown side by side"], "六项核心优势，直观对照")
        self.assertNotIn('id="t-neg"', src)
        self.assertNotIn('id="adv-neg"', src)
        m_tabs = re.search(r'<div class="tabs"[^>]*id="adv-tabs"[^>]*>(.*?)</div>', src, re.S)
        self.assertIsNotNone(m_tabs)
        tab_ids = re.findall(r'id="(t-[^"]+)"', m_tabs.group(1))
        self.assertEqual(tab_ids, ["t-perf", "t-num", "t-sandbox", "t-pdk", "t-checks", "t-trace"])

        # Homepage performance tab: Viewer-first HD (<=8 px) 3-way XL2 + Core dual-panel
        m_perf = re.search(r'<div role="tabpanel" id="adv-perf".*?<!-- 02 Exact', src, re.S)
        self.assertIsNotNone(m_perf)
        perf_html = m_perf.group(0)
        self.assertNotIn("bench-kpis", perf_html)
        for metric in (
            "HD · ≤8 px", "3.99 s", "13.48 s", "33.09 s", "35.49 s", "Calibre Normal (32T)",
            "0.58×", "0.79×", "1.24×", "1.37×", "498 ms", "565 ms", "789 ms", "984 ms",
            "21.9 MB", "180 MB", "725 MB", "&gt;600 s", "G1", "G2", "G3", "XL2",
        ):
            self.assertIn(metric, perf_html, msg=f"#adv-perf missing {metric}")
        for stale_old in ("10.01 s", "87.30 s", "8.72×", "4.79 s", "47.71 s", "7.55 s", "15.78 s"):
            self.assertNotIn(stale_old, src, msg=f"index.html still has stale figure {stale_old}")

        # #compare: title updated to layout generation approaches; Cross-PDK row drops L.neg
        m_cmp = re.search(r'<section id="compare"[^>]*>.*?</section>', src, re.S)
        self.assertIsNotNone(m_cmp, "missing #compare section")
        cmp_html = m_cmp.group(0)
        self.assertIn("Comparison of layout generation approaches", cmp_html)
        self.assertEqual(zh_cat["Comparison of layout generation approaches"], "版图生成方案对比")
        self.assertNotIn("L.neg", cmp_html)
        rows = re.findall(r'<tbody>(.*?)</tbody>', cmp_html, re.S)
        self.assertEqual(len(rows), 1)
        row_headers = re.findall(r'<th scope="row">(.*?)</th>', rows[0], re.S)
        self.assertEqual(len(row_headers), 6)
        self.assertIn("AI-native constraints", row_headers[0])
        self.assertIn("Bounded safe sandbox", row_headers[1])
        self.assertIn("End-to-end speed", row_headers[2])
        self.assertIn("Exact math &amp; grid", row_headers[3])
        self.assertIn("Cross-PDK interface", row_headers[4])
        self.assertIn("4-state checks", row_headers[5])
        # Homepage performance tab uses clean naming (no Laylark V2 / Laylark 0.2.1)
        self.assertNotIn("Laylark V2", src)
        self.assertNotIn("Laylark 0.2.1", src)

    def test_benchmarks_page_and_navigation(self):
        self.assertIn(("benchmarks", "benchmarks.html", "benchmarks"), build.PAGES)
        src = build.read_src("benchmarks.html")
        zh_cat = json.loads((Path(build.SITE) / "i18n/zh/site/benchmarks.html.json").read_text(encoding="utf-8"))

        # Viewer-first, then Core, then Methodology; no mixed top KPI overview block, no redundant header leads
        self.assertNotIn('<section id="overview"', src)
        self.assertNotIn("bench-kpis", src)
        for head in re.findall(r'<header class="sheet-head">.*?</header>', src, re.S):
            self.assertNotIn('class="lead"', head)
        sec_order = [src.index(f'<section id="{sid}"') for sid in ("viewer", "core", "methodology")]
        self.assertEqual(sec_order, sorted(sec_order))

        # Four warm-blueprint inline SVG scene illustrations (Viewer + G1 + G2 + G3)
        self.assertEqual(len(re.findall(r'<svg class="s-svg"', src)), 4)

        # Clean bar labels; exact tool versions in 3-way table headers, hero chip & methodology; zero stale old numbers
        self.assertNotIn("Laylark V2", src)
        self.assertNotIn("0.2.0", src)
        for stale_old in ("10.01 s", "87.30 s", "8.72×", "4.79 s", "47.71 s", "56.27 s", "527 ms", "7.55 s", "15.78 s"):
            self.assertNotIn(stale_old, src, msg=f"benchmarks.html still has stale figure {stale_old}")
        for bar_lbl in re.findall(r'<span class="bar-lbl">([^<]+)</span>', src):
            self.assertNotIn("0.2.1", bar_lbl)
            self.assertNotIn("0.2.2", bar_lbl)
            self.assertNotIn("0.2.3", bar_lbl)
        self.assertIn('<span class="chip">Laylark 0.2.3</span>', src)
        self.assertIn("Calibre DESIGNrev 2025.2", src)
        self.assertIn("KLayout 0.30.14", src)
        self.assertIn("Laylark 0.2.3 vs same-host", src)
        self.assertIn("Laylark 0.2.3 同机对照", json.dumps(zh_cat, ensure_ascii=False))

        # Precision tier segmented switcher (HD interactive default + Fine 1 px unified)
        self.assertIn('data-tier-switch', src)
        self.assertIn('data-tier-btn="hd" aria-pressed="true"', src)
        self.assertIn('data-tier-btn="fine" aria-pressed="false"', src)
        self.assertIn('data-tier-pane="hd"', src)
        self.assertIn('data-tier-pane="fine" hidden', src)
        self.assertIn("HD ≤8px", src)
        self.assertIn("Fine ≤1px", src)

        # Repo links, collapsible secondary panels (Precision semantics/-HC/1T/p0 + Core microbenchmarks), and verified metrics
        self.assertGreaterEqual(src.count("https://github.com/layout-lark/laylark-bench"), 3)
        self.assertEqual(len(re.findall(r'<details class="bench-more">', src)), 2)
        self.assertIn("is-timeout", src)
        self.assertIn("is-tool3", src)
        for metric in (
            # Interactive HD (<=8 px) XL2 charts + S–XL2 ladder (Laylark 0.2.3)
            "3.99 s", "5.78 s", "13.48 s", "33.09 s", "35.49 s",
            "498 ms", "565 ms", "635 ms", "789 ms", "984 ms", "994 ms", "611 ms",
            "0.58×", "0.66×", "0.79×", "1.24×", "1.37×", "2.04×",
            "1.30 GB", "1.45 GB", "1.75 GB", "2.75 GB", "3.05 GB", "4.53 GB",
            "3.49 s", "3.57 s", "4.28 s", "8.21 s",
            # Unified Fine (1 px) XL2 charts + S–XL2 ladder
            "8.90 s", "15.47 s", "17.76 s", "38.25 s",
            "247 ms", "395 ms", "435 ms", "525 ms",
            "0.62×", "0.70×", "0.84×", "1.25×",
            "1.37 GB", "1.56 GB", "1.87 GB", "2.78 GB",
            "6.57 s", "7.18 s", "8.88 s",
            # Supplementary baselines (-HC / KL 1T / CLI Exact p=0 / honest caveats)
            "6.90 s", "112.2 s", "70.68 s",
            # Core G1 / G2 / G3 >1 GiB generation (wall time + normalized RSS/GDS)
            "25.02 s", "0.18×", "11.07 s", "16.55 s", "0.02×", "50.87 s", "0.54×", "128.3 s", "&gt;600 s", "TIMEOUT",
            # Collapsible cell microbenchmarks
            "8.6 ms", "97.4 ms", "9.6 ms", "2.32 s", "216 ms", "90.5 ms", "297 ms", "31.2 ms", "+15.3%", "1,054", "182.9",
        ):
            self.assertIn(metric, src, msg=f"benchmarks.html missing verified metric {metric}")

        # Public benchmark disclosure must never leak internal hostnames, foundry names, process nodes, or review terms
        for forbidden in (
            "thu" + "-qi", "ts" + "mc", "sm" + "ic", "um" + "c", "g" + "f22", "28nm", "180nm",
            "166." + "111.", "wave a", "step 3.5", "round 2", "round 3",
        ):
            self.assertNotIn(forbidden, src.lower())
            self.assertNotIn(forbidden, json.dumps(zh_cat, ensure_ascii=False).lower())

        # Offline bilingual render check for benchmarks.html (0 language leaks, topbar nav active)
        with tempfile.TemporaryDirectory() as tmp:
            site = build.Site(None, None, tmp, ["en", "zh"], publish=True,
                              viewer_version="0.2.9", core_version="0.2.8")
            site._brand_cache["24"] = "<svg/>"
            site._brand_cache["22"] = "<svg/>"
            for code, nav_label in (("en", "Benchmarks"), ("zh", "性能")):
                page = site.render_page("benchmarks", "benchmarks.html", code)
                self.assertEqual(build.check_leaks(page, f"benchmarks.html ({code})", code), [])
                self.assertIn(f'class="is-on" aria-current="page" href="benchmarks.html">{nav_label}</a>', page)
                self.assertIn("https://github.com/layout-lark/laylark-bench", page)

    def test_plain_analog_ecosystem_badges(self):
        layout_src = build.read_src("_layout.html")
        index_src = build.read_src("index.html")
        css_src = build.read_src("assets/site.css")
        self.assertIn("{{pa-badge-topbar}}", layout_src)
        self.assertIn("{{pa-badge-footer}}", layout_src)
        self.assertIn("{{pa-badge-card}}", index_src)

        # Dual-theme CSS rules respond to both manual #theme-btn ([data-theme="dark"]) and OS dark mode
        self.assertIn(':root[data-theme="dark"] .pa-badge .pa-badge-light { display: none; }', css_src)
        self.assertIn(':root[data-theme="dark"] .pa-badge .pa-badge-dark { display: block; }', css_src)
        self.assertIn(':root:not([data-theme="light"]) .pa-badge .pa-badge-light { display: none; }', css_src)
        self.assertIn(':root:not([data-theme="light"]) .pa-badge .pa-badge-dark { display: block; }', css_src)
        self.assertRegex(css_src, r"@media\s*\(max-width:\s*1240px\)\s*\{\s*\.pa-badge-topbar\s*\{\s*display:\s*none;\s*\}\s*\}")
        # Never set line-height: 0 on .pa-badge so offline alt text remains readable
        m_pa = re.search(r"\.pa-badge\s*\{([^}]*)\}", css_src)
        self.assertIsNotNone(m_pa)
        self.assertNotRegex(m_pa.group(1), r"line-height\s*:\s*0(?:\D|$)")
        self.assertIn("display: inline-flex", m_pa.group(1))

        # Build-time expansion branches strictly on zh / zh-* vs non-zh (e.g. en, ja)
        for code, is_zh in (("zh", True), ("zh-Hant", True), ("en", False), ("ja", False)):
            href = "https://plain-analog.github.io/zh/" if is_zh else "https://plain-analog.github.io/"
            tb = build.pa_badge("topbar", code)
            card = build.pa_badge("card", code)
            foot = build.pa_badge("footer", code)
            self.assertIn(f'href="{href}" rel="noopener"', tb)
            self.assertIn(f'href="{href}" rel="noopener"', card)
            self.assertIn(f'href="{href}" rel="noopener"', foot)
            if is_zh:
                self.assertIn('included-zh-light.svg" width="146" height="24" alt="PlainAnalog 收录"', tb)
                self.assertIn('included-zh-dark.svg" width="146" height="24" alt="PlainAnalog 收录"', tb)
                self.assertIn('card-included-zh-light.svg" width="227" height="40" alt="PlainAnalog 已收录"', card)
                self.assertIn('card-included-zh-dark.svg" width="227" height="40" alt="PlainAnalog 已收录"', card)
                self.assertIn('card-included-zh-light.svg" width="227" height="40" alt="PlainAnalog 已收录" decoding="async" loading="lazy"', foot)
                self.assertIn('card-included-zh-dark.svg" width="227" height="40" alt="PlainAnalog 已收录" decoding="async" loading="lazy"', foot)
            else:
                self.assertIn('included-light.svg" width="170" height="24" alt="PlainAnalog Included"', tb)
                self.assertIn('included-dark.svg" width="170" height="24" alt="PlainAnalog Included"', tb)
                self.assertIn('card-included-light.svg" width="236" height="40" alt="Included in PlainAnalog Design Flow"', card)
                self.assertIn('card-included-dark.svg" width="236" height="40" alt="Included in PlainAnalog Design Flow"', card)
                self.assertIn('card-included-light.svg" width="236" height="40" alt="Included in PlainAnalog Design Flow" decoding="async" loading="lazy"', foot)
                self.assertIn('card-included-dark.svg" width="236" height="40" alt="Included in PlainAnalog Design Flow" decoding="async" loading="lazy"', foot)
                self.assertEqual(build.check_leaks(tb + card + foot, f"pa-badge ({code})", "en"), [])

        # Rendered pages expand topbar + footer badges cleanly with zero leaks
        with tempfile.TemporaryDirectory() as tmp:
            site = build.Site(None, None, tmp, ["en", "zh"], publish=True,
                              viewer_version="0.2.9", core_version="0.2.8")
            site._brand_cache["24"] = "<svg/>"
            site._brand_cache["22"] = "<svg/>"
            for code in ("en", "zh"):
                page = site.render_page("tools", "tools.html", code)
                self.assertEqual(build.check_leaks(page, f"tools.html ({code})", code), [])
                self.assertIn('class="pa-badge pa-badge-topbar"', page)
                self.assertIn('class="pa-badge pa-badge-footer"', page)
                self.assertEqual(page.count('class="pa-badge-light"'), 2)
                self.assertEqual(page.count('class="pa-badge-dark"'), 2)


class BrandLogo(unittest.TestCase):
    def test_brand_logo_all_four_entries_check_full(self):
        expected = {
            "official_logo": 5,
            "official_small": 5,
            "tapeout_dual": 2,
            "mono_single": 2,
        }
        toolchain = build.Toolchain()
        master = (Path(build.BRAND) / "laylark-logo.lyk").read_text("utf-8")
        self.assertEqual(master.replace("laylark_0_1", "laylark_0_2"),
                         Path(build.LOGO_LYK).read_text("utf-8"))
        for entry, count in expected.items():
            with self.subTest(entry=entry):
                sc = toolchain.run(entry, build.LOGO_LYK, entry)["checks"]
                self.assertEqual(sc, {"satisfied": count, "unchecked": 0, "violation": 0, "waived": 0})

    def test_brand_svg_and_favicon_generation(self):
        toolchain = build.Toolchain()
        toolchain.run_brand_logo()
        pal = build.load_brand_palette()
        hero = build.brand_mark_svg(toolchain.runs["brand:official_logo"], pal, size="hero")
        small = build.brand_mark_svg(toolchain.runs["brand:official_small"], pal, size="24")
        fav = build.brand_favicon_svg(toolchain.runs["brand:official_small"], pal)
        css = build.brand_css(pal)
        ico = build.brand_ico(toolchain.runs["brand:official_small"], pal)
        self.assertEqual(ico[:6], bytes([0, 0, 1, 0, 1, 0]))
        self.assertEqual(len(ico), 22 + 40 + 48 * (48 * 4 + 8))
        self.assertTrue(bytes.fromhex("0c41c2ff") in ico)
        for svg in (hero, small, fav):
            self.assertIn('viewBox="1.5 -24 22.5 22.5"', svg)
            self.assertIn('class="mk-m1"', svg)
            self.assertIn('class="mk-m2"', svg)
            self.assertIn('class="mk-via"', svg)
            self.assertIn('class="mk-via-x"', svg)
            self.assertIn('fill-rule="evenodd"', svg)
        # Hero retains wing feather slots (more path segments than official_small)
        self.assertGreater(len(hero), len(small))
        self.assertNotIn('width="hero"', hero)
        self.assertIn('width="24" height="24"', small)
        # Warm Blueprint light and dark colors from brand/laylark-logo.styles.json
        for color in ("#c2410c", "#0f766e", "#be123c", "#fb923c", "#2dd4bf", "#fb7185"):
            self.assertIn(color, fav)
            self.assertIn(color, css)


class SpecReaderAndPublish(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.toolchain = build.Toolchain()
        cls.toolchain.run_examples()
        cls.toolchain.run_brand_logo()

    def test_appendix_c_fenced_source_is_verbatim(self):
        path = Path(build.SPEC_DIR) / "appendix-c-format.md"
        raw = path.read_text("utf-8")
        clean = spec_md.clean_public_spec_markdown(raw, path.name)
        example = re.search(r"```python\n(.*?RAW_NOTE.*?)\n```", raw, re.S).group(1)
        self.assertIn("and blank line'''\n\n\n@cell", example)
        self.assertIn(example, clean)
        rendered, _, _ = spec_md.render_markdown(clean, highlight_fn=build.highlight)
        self.assertIn(example, html.unescape(re.sub(r"<[^>]+>", "", rendered)))

    def test_spec_sanitizer_and_markdown_renderer(self):
        spec = json.loads(build.read_src("spec.json"))
        ch_files = {c["file"] for c in spec["chapters"]}
        self.assertEqual(len(ch_files), 31)

        # Hard regexes blocking all internal review/decision traceability, internal docs, and malformed punctuation
        trace_common = (
            r"［依据：|［补定义］|［\u4e3b\u7ba1|［工程协调收窄|［待随|大纲中标明|3dc739e|"
            r"\b[RG]\s+P\d+|[RG]\s*缺失清单|（依据：|"
            r"ISSUES-" + r"batch\d*\.md|问题清单|此前汇总核查|20\.4\s*节|A\.11\.2|汇总审计记录索引|"
            r"第\s*1\s*批第|此前各批|assertions-v0\.md|check-format\.md|SPEC-ISSUES|"
            r"决定文件|决定记录|评审记录|\bI[1-5]-\d+\b|\bB\d+-\d+\b|\bR\d+-\d+\b|"
            r"\bP-\d+(?:\.\d+)?\b|\bP0-\d+\b|E[1-6]R|\bW\d[ab]\b|\bD\d+[a-z_]+\b|\bU1[ab]\b|"
            r"E[1-6]R?\s*K\d+|\bK(?:5|7|10|11)\b|\bN[245]\b|开源工艺(?:缺口|第[一二三四五六七八九十]+轮\u88c1\u5b9a)|"
            r"V1\s*缺口|原型读法|复核\s*R|\u4e3b\u7ba1|作者\s*2026|原则\s*(?:2\.\d+|第\s*\d+\s*节)|"
            r"先导实验|规范大纲|按大纲第|E5\s*实验|E6\s*B3|展平边界（E6）"
        )
        forbidden_trace_zh_re = re.compile(trace_common + r"|§9(?:\.\d+|\s+A\d+)")
        forbidden_trace_en_re = re.compile(trace_common + r"|§9(?:\.(?:0|[7-9]|\d{2,})\b|\s+A\d+)")
        malformed_punct_re = re.compile(r"。；|；。|。。|（）|（；|；）|，，|、）|（、|：）")
        raw_latex_re = re.compile(r"\$|\\text\{|\\ge\b|\\le\b|\\times\b|\\operatorname\{")

        # Math symbol, cross-edition link & English H1 parser regression checks
        self.assertIn("⊋", spec_md.render_math(r"A \supsetneq B"))
        self.assertIn("⊊", spec_md.render_math(r"A \subsetneq B"))
        self.assertEqual(spec_md._rewrite_href("zh/00-scope.md", {"00-scope"}), "zh/00-scope.html")
        self.assertEqual(spec_md._rewrite_href("../00-scope.md#s-0-1", {"00-scope"}), "../00-scope.html#s-0-1")
        self.assertEqual(spec_md._rewrite_href("zh/other.md", {"00-scope"}), "zh/other.md")
        self.assertEqual(
            spec_md.parse_spec_heading("# Chapter 00. Scope and Conventions (Normative)"),
            ("en", "Chapter 0", "Scope and Conventions"),
        )
        self.assertEqual(
            spec_md.parse_spec_heading("# Chapter 17 — Conformance (Informative)"),
            ("en", "Chapter 17", "Conformance"),
        )
        self.assertEqual(
            spec_md.parse_spec_heading("# Appendix C. Canonical Format (C.1 normative; C.2–C.3 informative)"),
            ("en", "Appendix C", "Canonical Format"),
        )
        self.assertEqual(
            spec_md.parse_spec_heading("# Appendix D. (Deleted — Reserved)"),
            ("en", "Appendix D", "(deleted)"),
        )
        self.assertEqual(
            spec_md.parse_spec_heading("# Appendix D (Removed)"),
            ("en", "Appendix D", "(deleted)"),
        )
        self.assertEqual(
            spec_md.parse_spec_heading("# Chapter 9. External GDS (gds_file)"),
            ("en", "Chapter 9", "External GDS (gds_file)"),
        )

        # Direct unit check for _split_table_row() preserving pipes inside `$...$` math and code spans
        sample_row = r"| `E16-2` | cond (`&`/`\|`/`-`) with $|N_{\text{must}}| \ge 2$ and $[|S_{\text{must}}|, |S_{\text{may}}|]$ | 16.4 |"
        self.assertEqual(len(spec_md._split_table_row(sample_row)), 3)

        spec_dirs = [Path(build.SPEC_DIR)]
        if (Path(build.SPEC_DIR) / "zh").is_dir():
            spec_dirs.append(Path(build.SPEC_DIR) / "zh")

        for sdir in spec_dirs:
            for c in spec["chapters"]:
                fn = c["file"] + ".md"
                raw = (sdir / fn).read_text(encoding="utf-8")
                parsed_h1 = spec_md.parse_spec_heading(raw.splitlines()[0])
                self.assertIsNotNone(parsed_h1, msg=f"{sdir / fn} unrecognized H1")
                forbidden_trace_re = forbidden_trace_en_re if parsed_h1[0] == "en" else forbidden_trace_zh_re
                clean = spec_md.clean_public_spec_markdown(raw, fn)
                no_code_md = re.sub(r"^```.*?^```", "", clean, flags=re.M | re.S)
                self.assertIsNone(forbidden_trace_re.search(no_code_md),
                                  msg=f"{fn} leaked internal trace: {forbidden_trace_re.findall(no_code_md)[:5]}")
                self.assertIsNone(malformed_punct_re.search(no_code_md),
                                  msg=f"{fn} malformed punctuation: {malformed_punct_re.findall(no_code_md)[:5]}")

                # Every Markdown table row must have the exact same column count as its header
                lines = clean.splitlines()
                i = 0
                while i < len(lines):
                    if spec_md._is_table_start(lines, i):
                        hcols = len(spec_md._split_table_row(lines[i]))
                        i += 2
                        while i < len(lines) and lines[i].strip() and "|" in lines[i]:
                            rcols = len(spec_md._split_table_row(lines[i]))
                            self.assertEqual(rcols, hcols, msg=f"{fn}:{i + 1} table split mismatch ({rcols} != {hcols})")
                            i += 1
                    else:
                        i += 1

                rendered, toc, title = spec_md.render_markdown(
                    clean, highlight_fn=build.highlight, chapter_files=ch_files,
                    add_error_ids=(c["file"] == "20-errors"),
                )
                self.assertTrue(title, msg=f"{fn} missing h1 title")

                # Scan ALL non-<code>/<pre> HTML text across the entire chapter (not just closed math spans)
                no_pre_html = re.sub(r"<pre\b[^>]*>.*?</pre>", "", rendered, flags=re.S)
                non_code_html = re.sub(r"<code\b[^>]*>.*?</code>", " CODE ", no_pre_html, flags=re.S)
                plain_html = re.sub(r"</?(?:td|th|tr|li|p|div|h[1-6])\b[^>]*>", "\n", no_pre_html)
                plain_html = re.sub(r"<sub>", "_", plain_html)
                plain_html = re.sub(r"<[^>]+>", "", plain_html)
                self.assertIsNone(raw_latex_re.search(non_code_html),
                                  msg=f"{fn} leaked raw $/LaTeX in HTML: {raw_latex_re.findall(non_code_html)[:5]}")
                self.assertIsNone(forbidden_trace_re.search(plain_html),
                                  msg=f"{fn} leaked internal trace in HTML: {forbidden_trace_re.findall(plain_html)[:5]}")
                self.assertIsNone(malformed_punct_re.search(plain_html),
                                  msg=f"{fn} malformed punctuation in HTML: {malformed_punct_re.findall(plain_html)[:5]}")
                # Verify every rendered HTML table body row matches its header column count
                for tbl in re.findall(r"<table>.*?</table>", rendered, re.S):
                    th_cnt = len(re.findall(r"<th\b", tbl))
                    for tr in re.findall(r"<tbody>(.*?)</tbody>", tbl, re.S):
                        for row_html in re.findall(r"<tr\b[^>]*>.*?</tr>", tr, re.S):
                            self.assertEqual(len(re.findall(r"<td\b", row_html)), th_cnt, msg=f"{fn} HTML td/th mismatch")
                for m in re.finditer(r'<span class="math">.*?</span>|<div class="math-block">.*?</div>', rendered, re.S):
                    self.assertEqual(re.findall(r"\\[A-Za-z]+", m.group(0)), [], msg=f"{fn}: {m.group(0)}")
                if c["file"] == "20-errors":
                    self.assertEqual(len(re.findall(r'<tr id="E\d+-\d+">', rendered)), 130)
                    # E16-2 row must keep all 5 columns intact (not split on |N_must|)
                    m_e162 = re.search(r'<tr id="E16-2">(.*?)</tr>', rendered, re.S)
                    self.assertIsNotNone(m_e162)
                    self.assertEqual(len(re.findall(r"<td\b", m_e162.group(1))), 5)
                    self.assertIn("16.2.2", m_e162.group(1))
                if c["file"] == "appendix-i-prelude":
                    m_py = re.search(r"```python\n(.*?)\n```", clean, re.S)
                    self.assertIsNotNone(m_py)
                    prelude_bytes = (m_py.group(1) + "\n").encode("utf-8")
                    self.assertEqual(len(prelude_bytes), 1191)
                    self.assertEqual(hashlib.md5(prelude_bytes).hexdigest(), "7095291bba5ab78d7a3f0021c7bbeb1b")
        # Relative .md links rewrite to .html
        self.assertIn('href="05-cells.html#s-5-2"', spec_md.render_inline("[Ch 5](05-cells.md#s-5-2)", ch_files))

    def test_write_spec_and_publish_toggle(self):
        spec = json.loads(build.read_src("spec.json"))
        for publish in (False, True):
            with self.subTest(publish=publish), tempfile.TemporaryDirectory() as tmp:
                site = build.Site(self.toolchain, None, tmp, ["en", "zh"], publish=publish)
                mode, has_zh_sub, _ = site._spec_bundle()
                site.write_spec()
                spec_dir = Path(tmp) / "spec"
                # Exactly 31 chapters + index.html + builtins.html + laylark_builtins.pyi (+ zh/ when en_root + zh/)
                edition_files = (
                    {c["file"] + ".html" for c in spec["chapters"]}
                    | {"index.html", "builtins.html", "laylark_builtins.pyi"}
                )
                expected_files = edition_files | ({"zh"} if (mode == "en_root" and has_zh_sub) else set())
                actual_files = {p.name for p in spec_dir.iterdir()}
                self.assertEqual(actual_files, expected_files)
                if mode == "en_root" and has_zh_sub:
                    self.assertEqual({p.name for p in (spec_dir / "zh").iterdir()}, edition_files)
                # Cleaned public .pyi matches clean_public_builtins_pyi() byte-for-byte
                expected_pyi = spec_md.clean_public_builtins_pyi(Path(build.BUILTINS_PYI).read_text(encoding="utf-8"))
                self.assertEqual((spec_dir / "laylark_builtins.pyi").read_text(encoding="utf-8"), expected_pyi)
                idx = (spec_dir / "index.html").read_text(encoding="utf-8")
                self.assertIn("7095291bba5ab78d7a3f0021c7bbeb1b", idx)
                self.assertEqual(idx.count(build.ANALYTICS_BEACON), int(publish))
                self.assertNotIn("cloudflareinsights.com", idx)
                if mode == "en_root":
                    self.assertIn("110 active · 20 retired", idx)
                    if has_zh_sub:
                        zh_idx = (spec_dir / "zh" / "index.html").read_text(encoding="utf-8")
                        self.assertIn("110 有效 · 20 作废保留", zh_idx)
                else:
                    self.assertIn("110 有效 · 20 作废保留", idx)
                self.assertIn("MIT", idx)
                self.assertIn("CC-BY-4.0", idx)
                for c in spec["chapters"]:
                    self.assertIn(f'href="{c["file"]}.html"', idx)
                # builtins.html TOC entries must strip raw Markdown backticks
                builtins_html = (spec_dir / "builtins.html").read_text(encoding="utf-8")
                m_rail = re.search(r'<aside class="spec-toc-rail".*?</aside>', builtins_html, re.S)
                self.assertIsNotNone(m_rail)
                self.assertIn("5. Predeclared Runtime Prelude Reference (BaseTech)", m_rail.group(0))
                self.assertNotIn("`", m_rail.group(0))
                # Publish vs Draft toggle on spec pages, root home(), and language page
                root_html = build.home(publish=publish)
                en_lang = site.render_page("language", "language.html", "en")
                self.assertEqual(build.check_leaks(en_lang, "language.html (en)", "en"), [])
                for c in spec["chapters"]:
                    self.assertIn(f'href="../spec/{c["file"]}.html"', en_lang)
                if publish:
                    self.assertNotIn("noindex", idx)
                    self.assertNotIn("draft-tag", idx)
                    self.assertNotIn("noindex", root_html)
                    self.assertNotIn("noindex", en_lang)
                    self.assertNotIn("draft-tag", en_lang)
                    self.assertNotIn("Local unpublished draft", en_lang)
                    self.assertIn("Code and site under MIT", en_lang)
                else:
                    self.assertIn('name="robots" content="noindex"', idx)
                    self.assertIn("draft-tag", idx)
                    self.assertIn('name="robots" content="noindex"', root_html)
                    self.assertIn('name="robots" content="noindex"', en_lang)
                    self.assertIn("draft-tag", en_lang)
                    self.assertIn("Local unpublished draft", en_lang)
                # Generated favicon asset exists in assets(); publish mode strips .draft-tag CSS & site draft comments
                en_assets = site.assets("en")
                self.assertIn("assets/favicon.svg", en_assets)
                self.assertIn('viewBox="1.5 -24 22.5 22.5"', en_assets["assets/favicon.svg"])
                self.assertNotIn("site draft", en_assets["assets/site.css"].lower())
                self.assertNotIn("site draft", en_assets["assets/site.js"].lower())
                if publish:
                    self.assertNotIn("draft-tag", en_assets["assets/site.css"])
                else:
                    self.assertIn(".draft-tag", en_assets["assets/site.css"])

    def test_clean_public_builtins_pyi(self):
        raw = Path(build.BUILTINS_PYI).read_text(encoding="utf-8")
        cleaned = spec_md.clean_public_builtins_pyi(raw)

        def ast_sig(src):
            t = ast.parse(src)
            out = []
            for node in ast.walk(t):
                if isinstance(node, ast.ClassDef):
                    out.append(("class", node.name))
                elif isinstance(node, ast.FunctionDef):
                    out.append(("def", node.name, [a.arg for a in node.args.args], [a.arg for a in node.args.kwonlyargs]))
                elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
                    out.append(("ann", node.target.id))
            return out

        self.assertEqual(ast_sig(raw), ast_sig(cleaned))
        forbidden = re.compile(
            r"§9\.(?:1\d|2\d)|\[CONFIRMED|\bR[1-3]\b|R1/R2|R2/R3|L1-L4|\bL[1-4]\b|"
            r"P0-\d+|P-\d+|Plan\s+N-A|R8-\d+|R2-\d+|R4-\d+|726af7a|8b53668|9af49f9|d98fa2b|"
            r"f8ee98c2|fc7833a29f5df17012d23586ec08bd8c|" + "docs/" + r"design/|toolchain\.md|geom/values\.py|"
            + "prototype/" + r"laylark|Round\s+[123]|pre-R1|654ce445|item\s+\d+|rule\s+[①-⑨]"
        )
        self.assertIsNone(forbidden.search(cleaned), msg=f"leaked pyi tag: {forbidden.findall(cleaned)[:5]}")
        self.assertIn("7095291bba5ab78d7a3f0021c7bbeb1b", cleaned)
        self.assertIn("Read back text labels on `layer` in the active `@cell` (§9.2).", cleaned)
        # Regression guard: legitimate () code spans, balanced parens, and sentence capitalization preserved
        for tok in (
            "`tuple[()]`", "`@abstract()`", "`pi == ()`", "`tech().render_pin(obj)`",
            "`arg_hash()`", "`waiver(cls=\"short\")`", "`waiver(cls=\"open\")`",
            "`waiver(cls=\"same_net\")`", "Named `DerivedLayer` keys",
        ):
            self.assertIn(tok, cleaned, msg=f"cleaned .pyi lost {tok}")
        self.assertNotIn("``", cleaned)
        self.assertNotIn("`arg_hash`):", cleaned)

    def test_real_examples_and_provenance(self):
        runs = self.toolchain.runs
        self.assertEqual(set(build.EXPECTED_ERRORS), {k[:-4] for k in runs if k.endswith(".err")})
        for name, code in build.EXPECTED_ERRORS.items():
            self.assertIn(f"error[{code}]", runs[name + ".err"]["error"])
        self.assertEqual(runs["numbers"]["log"][0], "True int num")
        self.assertEqual(runs["stdlib_check"]["checks"]["satisfied"], 2)
        hero = runs["hero.en"]
        draws = build.flatten(hero["view"], hero["file"])
        self.assertEqual(sum(d["lines"] == [12, 19] for d in draws), 6)
        self.assertEqual(sum(d["lines"] == [13, 19] for d in draws), 6)
        for rows in build.status().values():
            for name, done, total, missing, stale in rows:
                self.assertEqual((done, missing, stale), (total, [], []), name)


@unittest.skipIf(stage_public_release is None, "stage_public_release.py is dev-only staging tooling")
class PublicReleaseStaging(unittest.TestCase):
    def test_refuses_staging_inside_dev_repo_or_public_checkout(self):
        with self.assertRaises(stage_public_release.StagingError):
            stage_public_release._assert_safe_out_dir(Path(build.REPO) / "tmp-stage")
        with self.assertRaises(stage_public_release.StagingError):
            stage_public_release._assert_safe_out_dir(Path(tempfile.gettempdir()) / "repositories" / "laylark")

    def test_publish_workspaces_and_no_external_scripts(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "release"
            stats = stage_public_release.stage_public_release(out)
            self.assertEqual(stats["viewer_scenes"], len(json.loads(build.read_src("cases.json"))))
            for p in (out / "site").rglob("*.html"):
                rel = p.relative_to(out / "site").as_posix()
                txt = p.read_text("utf-8")
                if rel.startswith("viewer/"):
                    self.assertNotRegex(txt, r"""(?:src|poster)=["'](?:https?:)?//""", msg=rel)
                else:
                    self.assertNotRegex(txt, r"""<script\b[^>]*\bsrc=["'](?:https?:)?//""", msg=rel)
                    self.assertNotRegex(txt, r"""\bposter=["'](?:https?:)?//""", msg=rel)
                    for m in re.finditer(r"""<([a-z0-9-]+)\b[^>]*\bsrc=["']((?:https?:)?//[^"']+)["']""", txt, re.I):
                        tag, url = m.group(1).lower(), m.group(2)
                        self.assertEqual(tag, "img", msg=f"{rel}: unexpected external <{tag} src={url!r}>")
                        self.assertTrue(
                            url.startswith("https://plain-analog.github.io/badges/v1/"),
                            msg=f"{rel}: unexpected external image URL {url!r}",
                        )
            for code, viewer_cta in (("en", "Open Online Viewer"), ("zh", "打开在线查看器")):
                idx_page = (out / "site" / code / "index.html").read_text("utf-8")
                self.assertIn('class="pa-badge pa-badge-topbar"', idx_page)
                self.assertIn('class="pa-badge pa-badge-card"', idx_page)
                self.assertIn('class="pa-badge pa-badge-footer"', idx_page)
                self.assertEqual(idx_page.count('class="pa-badge-light"'), 3)
                self.assertEqual(idx_page.count('class="pa-badge-dark"'), 3)
                self.assertIn('data-pdk-btn="sky130"', idx_page)
                self.assertIn('data-pdk-btn="gf180mcu"', idx_page)
                self.assertIn(f'../viewer/index.html?case=inv-sky&amp;lang={code}', idx_page)
                self.assertIn(f'../viewer/index.html?case=inv-gf&amp;lang={code}', idx_page)
                tools_page = (out / "site" / code / "tools.html").read_text("utf-8")
                self.assertGreaterEqual(tools_page.count(f'href="../viewer/index.html?lang={code}"'), 2)
                self.assertIn(viewer_cta, tools_page)
            self.assertIn("laylark_0_2", (out / "brand/laylark-logo.lyk").read_text("utf-8"))
            chapters = json.loads(build.read_src("spec.json"))["chapters"]
            self.assertEqual(len(chapters), 31)
            spec_mode, has_zh_sub, _ = stage_public_release._load_chapters(Path(build.SPEC_DIR))
            zh_md_dir = out / ("docs/spec/zh" if (spec_mode == "en_root" and has_zh_sub) else "docs/spec")
            zh_html_dir = out / ("site/spec/zh" if (spec_mode == "en_root" and has_zh_sub) else "site/spec")
            for chapter in chapters:
                stem = chapter["file"]
                md = (out / "docs/spec" / (stem + ".md")).read_text("utf-8")
                page = (out / "site/spec" / (stem + ".html")).read_text("utf-8")
                for text in (md, html.unescape(re.sub(r"<[^>]+>", "", page))):
                    with self.subTest(chapter=stem):
                        self.assertIsNone(re.search(r"演进\u88c1\u5b9a|r2\s*(?:更新|新增|拍板)|2026-12-18", text))
                if spec_mode == "zh_root" or has_zh_sub:
                    zh_md = (zh_md_dir / (stem + ".md")).read_text("utf-8")
                    zh_page = (zh_html_dir / (stem + ".html")).read_text("utf-8")
                    for text in (zh_md, html.unescape(re.sub(r"<[^>]+>", "", zh_page))):
                        with self.subTest(zh_chapter=stem):
                            self.assertIsNone(re.search(r"演进\u88c1\u5b9a|r2\s*(?:更新|新增|拍板)|2026-12-18", text))
                            if stem == "appendix-a-builtins":
                                self.assertIn("（不含 root_id）", text.replace("`", ""))
                            if stem == "16-assertions":
                                self.assertIn("（六种严格互斥形态）", text)
                                self.assertIn("（推荐用于不可变库源码跨根豁免）", text)

            # Recheck the on-disk module even if it changed after a successful build.
            wasm = out / "site/viewer/assets/laylark_wasm.wasm"
            with wasm.open("ab") as stream:
                stream.write(b"C:\\" + b"Users" + rb"\sample\.cargo\registry\src")
            with self.assertRaisesRegex(stage_public_release.StagingError, "Wasm contains a host path"):
                stage_public_release.verify_staged_release(out, stage_public_release.DEFAULT_BASE_URL)

    def test_stage_tree_and_self_checks_without_site_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "public-stage"
            stats = stage_public_release.stage_public_release(out, build_site=False)
            self.assertEqual(stats["prelude_md5"], "7095291bba5ab78d7a3f0021c7bbeb1b")
            self.assertTrue((out / "README.md").is_file())
            self.assertIn("MIT License", (out / "LICENSE").read_text(encoding="utf-8"))
            self.assertIn("Creative Commons Attribution 4.0 International Public License",
                          (out / "docs" / "spec" / "LICENSE").read_text(encoding="utf-8"))
            self.assertTrue((out / ".github" / "workflows" / "pages.yml").is_file())
            self.assertIn("path: site", (out / ".github" / "workflows" / "pages.yml").read_text(encoding="utf-8"))
            self.assertTrue((out / "brand" / "laylark-logo.lyk").is_file())
            self.assertNotIn(b"\r\n", (out / "brand" / "README.md").read_bytes())
            self.assertTrue((out / "docs" / "spec" / "README.md").is_file())
            # Self-check rejects leaked secrets, internal tickets/rulings, draft CSS, retired corpora, or forbidden dirs/.py files
            for fname, bad_text in (
                ("brand/bad.txt", "from " + "laylark" + "-dev repo\n"),
                ("brand/bad2.js", "// " + "pm" + "/tickets/layer-styles-drf-fixes.md\n"),
                ("brand/bad3.js", "// ruling 9.19\n"),
                ("brand/bad4.css", ".draft-tag { color: red; }\n"),
                ("brand/bad5.pyi", "# d98fa2b toolchain.md geom/values.py\n"),
                ("brand/bad6.json", "# the lead's ruling on P-45 I3-29 review/run.py review/ota2_top.lyk\n"),
                ("brand/bad7.txt", "derived from " + "leo_" + "ota5 or " + "raj_" + "miller\n"),
            ):
                leak_file = out / fname
                leak_file.write_text(bad_text, encoding="utf-8")
                with self.assertRaises(stage_public_release.StagingError, msg=fname):
                    stage_public_release.verify_staged_release(out, stage_public_release.DEFAULT_BASE_URL, expect_site=False)
                leak_file.unlink()
            bad_docs_dir = out / "docs" / "release"
            bad_docs_dir.mkdir(parents=True)
            with self.assertRaises(stage_public_release.StagingError):
                stage_public_release.verify_staged_release(out, stage_public_release.DEFAULT_BASE_URL, expect_site=False)
            bad_docs_dir.rmdir()
            py_file = out / "extra.py"
            py_file.write_text("x = 1\n", encoding="utf-8")
            with self.assertRaises(stage_public_release.StagingError):
                stage_public_release.verify_staged_release(out, stage_public_release.DEFAULT_BASE_URL, expect_site=False)

    def test_dual_mode_authoritative_english_spec_with_zh_reference(self):
        spec = json.loads(build.read_src("spec.json"))
        toolchain = build.Toolchain()
        toolchain.run_brand_logo()
        toolchain.run("hero.en", os.path.join(build.EXAMPLES, "hero.en.lyk"))
        with tempfile.TemporaryDirectory() as tmp:
            tpath = Path(tmp)
            en_spec_dir = tpath / "spec_src"
            zh_spec_dir = en_spec_dir / "zh"
            zh_spec_dir.mkdir(parents=True)
            shutil.copyfile(build.BUILTINS_PYI, en_spec_dir / "laylark_builtins.pyi")
            zh_source_base = Path(build.SPEC_DIR) / "zh" if (Path(build.SPEC_DIR) / "zh").is_dir() else Path(build.SPEC_DIR)

            for ch in spec["chapters"]:
                fn = ch["file"] + ".md"
                orig = (zh_source_base / fn).read_text(encoding="utf-8")
                (zh_spec_dir / fn).write_text(orig, encoding="utf-8", newline="\n")
                n_str = str(ch["n"])
                prefix_en = f"Appendix {n_str}" if n_str.isalpha() else f"Chapter {int(n_str)}."
                suffix_en = " (Normative)" if (ch.get("kind") or {}).get("en") == "Normative" else ""
                head_en = f"# {prefix_en} {ch['title_en']}{suffix_en}\n\n"
                if ch["file"] == "appendix-i-prelude":
                    m_py = re.search(r"```python\n.*?\n```", orig, re.S)
                    body_en = (
                        "## I.2 Normative Prelude Source\n\n"
                        "Prelude MD5: `7095291bba5ab78d7a3f0021c7bbeb1b` (1191 bytes UTF-8 LF).\n\n"
                        f"{m_py.group(0)}\n"
                    )
                elif ch["file"] == "20-errors":
                    body_en = (
                        "## 20.3 Master Error Table\n\n"
                        "| Code | Phase | Condition | Section | Notes |\n"
                        "| --- | --- | --- | --- | --- |\n"
                        "| `E1-1` | Load | Missing file marker | 1.1 | Normative |\n"
                    )
                else:
                    body_en = (
                        "## 1.1 Overview\n\n"
                        "Normative English specification prose with exact `GRID` semantics "
                        "and external GDS rules (see §9.1, §9.2, and §9.6).\n"
                    )
                (en_spec_dir / fn).write_text(head_en + body_en, encoding="utf-8", newline="\n")

            # 1. Offline site spec rendering + language.html spec-entry + llms.txt in en_root + zh/ mode
            site_out = tpath / "site_out"
            site = build.Site(toolchain, None, str(site_out), ["en", "zh"], publish=True, spec_dir=str(en_spec_dir))
            site.check_sources()
            site.write_spec()
            build.write_llms(str(site_out), "https://layout-lark.github.io/laylark/", toolchain, site)
            en_idx = (site_out / "spec" / "index.html").read_text(encoding="utf-8")
            zh_idx = (site_out / "spec" / "zh" / "index.html").read_text(encoding="utf-8")
            self.assertIn('lang="en"', en_idx)
            self.assertIn("Authoritative English", en_idx)
            self.assertNotIn("(Normative)", en_idx)
            self.assertIn('href="zh/index.html"', en_idx)
            self.assertEqual(build.check_leaks(en_idx, "spec/index.html (en)", "en"), [])
            self.assertIn('lang="zh-CN"', zh_idx)
            self.assertIn("中文参考译本", zh_idx)
            self.assertIn('href="../index.html"', zh_idx)
            en_ch = (site_out / "spec" / "20-errors.html").read_text(encoding="utf-8")
            zh_ch = (site_out / "spec" / "zh" / "20-errors.html").read_text(encoding="utf-8")
            self.assertIn('href="zh/20-errors.html"', en_ch)
            self.assertIn('href="../20-errors.html"', zh_ch)
            self.assertIn('id="s-20-3"', en_ch)
            self.assertIn('id="s-20-3"', zh_ch)

            en_ctx = build.Context(site, "en", {"id": "language", "file": "language.html"})
            zh_ctx = build.Context(site, "zh", {"id": "language", "file": "language.html"})
            en_spec_sec = en_ctx.m_spec_entry() + en_ctx.m_spec_index()
            zh_spec_sec = zh_ctx.m_spec_entry() + zh_ctx.m_spec_index()
            self.assertEqual(build.check_leaks(en_spec_sec, "language.html (en)", "en"), [])
            self.assertIn("Authoritative English specification.", en_spec_sec)
            self.assertIn('href="../spec/00-scope.html"', en_spec_sec)
            self.assertIn('href="../spec/zh/index.html" lang="zh-CN">简体中文</a>', en_spec_sec)
            self.assertIn('href="../spec/zh/index.html"', zh_spec_sec)
            self.assertIn('href="../spec/zh/00-scope.html"', zh_spec_sec)
            self.assertIn('href="../spec/index.html">英文权威版</a>', zh_spec_sec)

            llms_en = (site_out / "llms.txt").read_text(encoding="utf-8")
            self.assertIn("0.2 Specification (Authoritative English)", llms_en)
            self.assertIn("https://layout-lark.github.io/laylark/spec/zh/index.html", llms_en)

            # 2. Public release staging (without full Wasm rebuild) in en_root + zh/ mode
            staged = tpath / "public_en_stage"
            stats = stage_public_release.stage_public_release(
                staged, build_site=False, spec_src_dir=en_spec_dir
            )
            self.assertEqual(stats["prelude_md5"], "7095291bba5ab78d7a3f0021c7bbeb1b")
            self.assertIn("authoritative English", (staged / "README.md").read_text(encoding="utf-8"))
            self.assertIn("Authoritative baseline", (staged / "docs" / "spec" / "README.md").read_text(encoding="utf-8"))
            self.assertTrue((staged / "docs" / "spec" / "zh" / "README.md").is_file())
            self.assertEqual(len(list((staged / "docs" / "spec" / "zh").glob("*.md"))), 32)

            # 3. Regression guard for §9 references: §9.2 allowed in EN above, but §9.12 / §9 A1 rejected in EN and §9.2 rejected in ZH
            en_scope = staged / "docs" / "spec" / "00-scope.md"
            orig_en_scope = en_scope.read_text(encoding="utf-8")
            for bad_ref in ("internal note (§9.12)", "internal ruling (§9 A1)"):
                en_scope.write_text(orig_en_scope + f"\n{bad_ref}\n", encoding="utf-8", newline="\n")
                with self.assertRaisesRegex(stage_public_release.StagingError, "residual internal trace"):
                    stage_public_release.verify_staged_release(
                        staged, stage_public_release.DEFAULT_BASE_URL, expect_site=False, spec_src_dir=en_spec_dir
                    )
            en_scope.write_text(orig_en_scope, encoding="utf-8", newline="\n")

            zh_scope = staged / "docs" / "spec" / "zh" / "00-scope.md"
            orig_zh_scope = zh_scope.read_text(encoding="utf-8")
            zh_scope.write_text(orig_zh_scope + "\n内部引用（§9.2）\n", encoding="utf-8", newline="\n")
            with self.assertRaisesRegex(stage_public_release.StagingError, "residual internal trace"):
                stage_public_release.verify_staged_release(
                    staged, stage_public_release.DEFAULT_BASE_URL, expect_site=False, spec_src_dir=en_spec_dir
                )
            zh_scope.write_text(orig_zh_scope, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    unittest.main()
