"""Tests for viewer/styles/convert/virtuoso.py on hand-written samples.

Run from the repository root:
    python -m unittest discover -s viewer/tests/styles/convert/virtuoso
or directly:
    python viewer/tests/styles/convert/virtuoso/test_virtuoso.py
"""

import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", "..", "..", "..", ".."))
SRC = os.path.join(ROOT, "viewer", "styles", "convert", "virtuoso.py")

_spec = importlib.util.spec_from_file_location("virtuoso_convert", SRC)
V = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(V)


def sample(name):
    return os.path.join(HERE, name)


def run(drfs, techs=("basic.tf",), maps=("basic.layermap",), extra=()):
    """Run the command line; return (exit code, styles, report)."""
    with tempfile.TemporaryDirectory() as tmp:
        out = os.path.join(tmp, "out.styles.json")
        rep = os.path.join(tmp, "report.json")
        argv = []
        for d in drfs:
            argv += ["--drf", sample(d)]
        for t in techs:
            argv += ["--tech", sample(t)]
        for m in maps:
            argv += ["--layermap", sample(m)]
        argv += ["-o", out, "--report", rep] + list(extra)
        code = V.main(argv)
        styles = None
        if os.path.exists(out):
            with open(out, encoding="utf-8") as f:
                styles = json.load(f)
        with open(rep, encoding="utf-8") as f:
            report_text = f.read()
        return code, styles, json.loads(report_text), report_text


class SkillReader(unittest.TestCase):
    def test_calls_lists_atoms(self):
        items = V.read_skill('f( (a 1 -2 "s;x") g(3) ) ; comment\n(h)')
        self.assertEqual(len(items), 2)
        f = items[0]
        self.assertIsInstance(f, V.Call)
        self.assertEqual(f.name, "f")
        self.assertEqual(f.args[0], ["a", 1, -2, "s;x"])
        self.assertEqual(f.args[1].name, "g")
        self.assertEqual(f.args[1].args, [3])
        self.assertEqual(items[1], ["h"])

    def test_space_before_paren_is_not_a_call(self):
        items = V.read_skill("f (1 2)")
        self.assertEqual(items, ["f", [1, 2]])

    def test_comments_quotes_escapes(self):
        items = V.read_skill('/* block ( */ x( \'(1 0) "a\\"b" 1.5 )')
        self.assertEqual(items[0].args, [[1, 0], 'a"b', "1.5"])

    def test_unbalanced(self):
        with self.assertRaises(V.SkillSyntaxError):
            V.read_skill("f( (1 2)")
        with self.assertRaises(V.SkillSyntaxError):
            V.read_skill("f())")


class Basic(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.code, cls.doc, cls.rep, cls.rep_text = run(["basic.drf", "override.drf"])

    def test_exit_and_header(self):
        self.assertEqual(self.code, 0)
        self.assertEqual(self.doc["format"], "laylark-layer-styles/1")
        self.assertEqual(self.doc["base"], "dark")
        self.assertNotIn("x", self.doc)
        self.assertNotIn("for", self.doc)  # style files are not bound to a process

    def test_colors_blink_case_and_override(self):
        c = self.doc["colors"]
        self.assertEqual(c["blue"], "#0000ff")
        self.assertEqual(c["Blue"], "#000080")
        self.assertEqual(c["green"], "#00ff00")  # override.drf wins
        self.assertEqual(c["flash"], {"rgb": "#ffff00", "blink": True})
        self.assertNotIn("purple", c)

    def test_patterns_are_bitmaps(self):
        p = self.doc["patterns"]
        self.assertEqual(p["dots"], {"bitmap": ["*...", "....", "..*.", "...."]})
        self.assertEqual(p["wide"], {"bitmap": ["**....", "......"]})
        self.assertIn("x", p)
        # Virtuoso's built-in X stipple: 16x16, both diagonals
        x16 = p["X"]["bitmap"]
        self.assertEqual(len(x16), 16)
        self.assertEqual(x16[0], "*" + "." * 14 + "*")
        self.assertEqual(x16[7], "." * 7 + "**" + "." * 7)
        self.assertEqual(sum(r.count("*") for r in x16), 32)

    def test_lines(self):
        ln = self.doc["lines"]
        self.assertEqual(ln["dashed"], {"dash": "****.."})
        self.assertEqual(ln["thick"], {"dash": "***"})

    def test_fill_styles(self):
        s = self.doc["styles"]
        self.assertEqual(s["m1"], {"pattern": "dots", "line": "solid", "color": "blue"})
        self.assertEqual(s["m1pin"], {"fill": None, "frame": "red", "line": "thick", "width": 3})
        self.assertEqual(s["v1"], {"fill": None, "frame": "white", "line": "solid", "cross": True})
        self.assertEqual(s["od"], {"pattern": "solid", "line": "solid", "color": "green"})
        self.assertEqual(s["po"], {"fill": "red", "pattern": "wide", "frame": None})
        # override.drf changed the outline colour of nw
        self.assertEqual(s["nw"], {"fill": "flash", "pattern": "dots", "frame": "white",
                                   "line": "dashed"})

    def test_case_and_undefined(self):
        s = self.doc["styles"]
        self.assertEqual(s["xcase"], {"pattern": "x", "line": "solid", "color": "Blue"})
        self.assertEqual(s["xst"], {"fill": "red", "pattern": "X", "frame": None})
        # undefined stipple: Virtuoso drops the packet and draws its fallback
        self.assertEqual(s["bad"], {"fill": None, "frame": "#ffff00", "line": "solid"})
        self.assertEqual(s["metal1"], {"style": "m1"})

    def test_layers(self):
        L = self.doc["layers"]
        by_name = {}
        for e in L:
            by_name.setdefault(e["name"], []).append(e)
        self.assertEqual(len(L), 13)
        self.assertNotIn("OD.pin", by_name)  # no GDS number
        nw = by_name["NW.drawing"][0]
        self.assertEqual(nw, {"source": {"ld": [3, 0]}, "name": "NW.drawing",
                              "style": "nw", "order": 1})
        self.assertEqual(by_name["PO.drawing"][0]["selectable"], False)
        pins = by_name["M1.pin"]
        self.assertEqual([e["source"]["ld"] for e in pins], [[31, 10], [31, 11], [31, 12]])
        self.assertTrue(all(e["visible"] is False and e["order"] == 5 for e in pins))
        self.assertEqual(by_name["M1.drawing"][0]["style"], "metal1")
        xc = by_name["XC.drawing"]
        self.assertEqual([e["source"]["ld"] for e in xc], [[61, 0], [60, 0]])
        self.assertEqual(xc[1]["id"], "60/0#2")
        self.assertEqual(xc[0]["order"], 0)  # not in the priorities
        mk = by_name["MK.drawing"]
        self.assertEqual([e["source"]["ld"] for e in mk], [[70, 0], [71, 0]])
        self.assertTrue(all("style" not in e for e in mk))

    def test_report_counts(self):
        r = self.rep
        self.assertEqual(r["coverage"], {
            "lpp": 10, "lpp_mapped": 9, "entries": 13, "entries_styled": 11,
            "lpp_without_priority": 3, "used_packets": 8,
            "used_packets_with_other_undefined": 1})
        u = r["undefined"]
        self.assertEqual(u["stipple"]["names_builtin"], 3)  # blank, X, solid
        self.assertEqual(u["stipple"]["names_other"], 1)  # hatch
        self.assertEqual(u["line"]["names_other"], 1)  # dotted
        self.assertEqual(u["color"]["names_other"], 1)  # purple
        self.assertEqual(u["packet"]["names_other"], 1)  # missing
        self.assertEqual(r["builtin_uses"], {"stipple:X": 2, "stipple:blank": 1,
                                             "stipple:solid": 1})
        self.assertEqual(r["inexpressible"], {})
        self.assertEqual(r["assumptions"], {"packet_invalid_stipple_undefined": 1})
        self.assertEqual(r["devices_not_converted"], 1)  # psb
        recs = r["drf"]["records"]
        self.assertEqual(recs["drDefineColor"], {"read": 8, "unreadable": 0})
        self.assertEqual(recs["drDefinePacket"], {"read": 11, "unreadable": 0})
        self.assertEqual(r["drf"]["overridden"], 2)
        t = r["tech"]
        self.assertEqual(t["records"]["techDisplays"], {"read": 10, "unreadable": 0})
        self.assertEqual(t["sections_skipped"], 2)
        self.assertEqual(r["layermap"], {"lines": 12, "unreadable": 1, "pairs": 13})

    def test_summary(self):
        s = self.rep["summary"]
        self.assertEqual(s["devices"], 2)
        self.assertEqual(s["colors"], 6)
        self.assertEqual(s["colors_blink"], 1)
        self.assertEqual(s["stipples"], 3)
        self.assertEqual(s["stipple_width"], [4, 6])
        self.assertEqual(s["stipple_height"], [2, 4])
        self.assertEqual(s["stipples_not_square"], 1)
        self.assertEqual(s["line_size"], [1, 3])
        self.assertEqual(s["dash_length"], [3, 6])
        self.assertEqual(s["packets"], 9)
        self.assertEqual(s["packets_by_fill_style"], {"X": 1, "outline": 1,
                                                      "outlineStipple": 4, "solid": 1,
                                                      "stipple": 2})
        self.assertEqual(s["packets_fill_ne_outline"], 3)
        self.assertEqual(s["packets_using_blink"], 1)

    def test_report_has_no_names(self):
        for name in ("metal1", "m1pin", "dots", "dashed", "flash", "purple", "hatch",
                     "NW", "M1", "basic", "display", "psb"):
            self.assertNotIn('"%s"' % name, self.rep_text)
            self.assertNotIn(name + ".", self.rep_text)

    def test_deterministic(self):
        again = run(["basic.drf", "override.drf"])[1]
        self.assertEqual(again, self.doc)


class LoadOrder(unittest.TestCase):
    def test_earlier_file_loses(self):
        doc = run(["override.drf", "basic.drf"])[1]
        self.assertEqual(doc["colors"]["green"], "#00cc00")
        self.assertEqual(doc["styles"]["nw"], {"pattern": "dots", "line": "dashed",
                                               "color": "flash"})


class PrintVariant(unittest.TestCase):
    def test_psb(self):
        code, doc, rep, _ = run(["basic.drf"], extra=["--print-device", "psb"])
        self.assertEqual(code, 0)
        pv = doc["variants"]["print"]
        self.assertEqual(pv["colors"], {"red": "#800000"})
        self.assertEqual(pv["styles"]["m1"], {"pattern": "solid", "line": {"dash": "*"},
                                              "color": "red"})
        self.assertEqual(rep["devices_not_converted"], 0)


class Limits(unittest.TestCase):
    def test_inexpressible(self):
        code, doc, rep, _ = run(["limits.drf"], maps=())
        self.assertEqual(code, 0)
        self.assertEqual(rep["inexpressible"], {
            "dash_too_long": {"definitions": 1, "entries": 0},
            "line_too_wide": {"definitions": 1, "entries": 0},
            "stipple_ragged": {"definitions": 1, "entries": 0},
            "stipple_too_large": {"definitions": 1, "entries": 0},
        })
        self.assertEqual(rep["assumptions"], {"fill_style_missing_as_outlineStipple": 1,
                                              "packet_invalid_color_undefined": 1,
                                              "packet_invalid_fill_style_unknown": 1})
        self.assertEqual(rep["drf"]["records"]["drDefinePacket"], {"read": 6, "unreadable": 1})
        self.assertEqual(rep["drf"]["records"]["drDefineDisplay"], {"read": 1, "unreadable": 0})
        s = doc["styles"]
        self.assertEqual(s["p1"], {"color": "red"})  # pattern and line dropped
        self.assertEqual(s["p2"], {"fill": "red", "frame": None})
        self.assertNotIn("huge", doc["patterns"])
        # unknown fill style (case counts): Virtuoso's fallback packet
        self.assertEqual(s["p3"], {"fill": None, "frame": "#ffff00", "line": {"dash": "*"}})
        # undefined outline colour: also Virtuoso's fallback packet
        self.assertEqual(s["p7"], {"fill": None, "frame": "#ffff00", "line": {"dash": "*"}})
        # X with different fill and outline colours: the cross in the fill colour
        self.assertEqual(s["p6"], {"fill": None, "frame": "blue", "line": "fat",
                                   "width": 16, "cross": "red"})
        self.assertEqual(doc["layers"], [])
        self.assertEqual(rep["coverage"]["lpp"], 10)
        self.assertEqual(rep["coverage"]["lpp_mapped"], 0)


class Errors(unittest.TestCase):
    def test_missing_file_reports_no_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            rep = os.path.join(tmp, "r.json")
            code = V.main(["--drf", os.path.join(tmp, "secret_name.drf"),
                           "-o", os.path.join(tmp, "o.json"), "--report", rep])
            self.assertEqual(code, 1)
            with open(rep, encoding="utf-8") as f:
                text = f.read()
            self.assertNotIn("secret_name", text)
            self.assertIn("--drf #1", text)


if __name__ == "__main__":
    unittest.main()


class DrfFixes(unittest.TestCase):
    """The fields added after the drf experiment (pm/tickets/layer-styles-drf-fixes.md)."""

    def test_cross_colour_and_dash_scale(self):
        code, doc, rep, _ = run(["fixes.drf"], maps=())
        self.assertEqual(code, 0)
        s = doc["styles"]
        # X: the diagonals in the fill colour when it differs from the outline (report R1)
        self.assertEqual(s["xdiff"], {"fill": None, "frame": "red", "line": "dash2", "width": 2,
                                      "dash_scale": False, "cross": "yellow"})
        self.assertEqual(s["xsame"], {"fill": None, "frame": "red", "line": "solid", "cross": True})
        # dashes wider than 1 are not stretched (report R3); width 1 or solid: not written
        self.assertEqual(s["d2"], {"fill": None, "frame": "red", "line": "dash2", "width": 2,
                                   "dash_scale": False})
        self.assertNotIn("dash_scale", s["d1"])
        self.assertNotIn("dash_scale", s["thick"])
        self.assertEqual(s["thick"]["width"], 3)
        self.assertEqual(doc["colors"]["flash"], {"rgb": "#c800c8", "blink": True})
        self.assertNotIn("cross_color_differs", rep["inexpressible"])


# Every sample's output passes the viewer's validator (drf report section 7, first item).
SAMPLE_RUNS = [(["basic.drf", "override.drf"], ("basic.layermap",)), (["basic.drf"], ("basic.layermap",)),
               (["limits.drf"], ()), (["fixes.drf"], ())]


@unittest.skipUnless(shutil.which("node"), "node is not installed")
class Validated(unittest.TestCase):
    def test_outputs_validate(self):
        check = os.path.join(ROOT, "viewer", "styles", "check.mjs")
        for drfs, maps in SAMPLE_RUNS:
            with self.subTest(drfs=drfs):
                code, doc, _, _ = run(drfs, maps=maps)
                self.assertEqual(code, 0)
                with tempfile.TemporaryDirectory() as tmp:
                    path = os.path.join(tmp, "out.styles.json")
                    with open(path, "w", encoding="utf-8") as f:
                        json.dump(doc, f)
                    r = subprocess.run(["node", check, path], capture_output=True, text=True)
                res = json.loads(r.stdout.splitlines()[0])
                self.assertTrue(res["ok"], [p for p in res["problems"] if p.get("error")])
                self.assertEqual(r.returncode, 0, r.stderr)
