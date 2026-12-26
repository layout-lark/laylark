"""Tests of viewer/styles/convert/lyp.py: .lyp -> laylark-layer-styles/1 -> .lyp is
lossless (docs/design/layer-styles.md 9.1), and what comes out passes the viewer's checks.

    python -m pytest viewer/tests/styles/convert/test_lyp.py

The handwritten samples sit next to this file. The open PDKs' .lyp files are tested too
when a local checkout is named by LAYLARK_OPEN_PDKS (they are not in the repository).
"""
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", "..", "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "viewer", "styles", "convert"))
import lyp  # noqa: E402

SAMPLES = sorted(glob.glob(os.path.join(HERE, "lyp", "*.lyp")))
PDKS = os.environ.get("LAYLARK_OPEN_PDKS", "")
PDK_LYPS = ["sky130_klayout_pdk/tech/sky130/sky130.lyp", "open_pdks/sky130/klayout/sky130.lyp",
            "gf180mcu_fd_pr/tech/klayout/gf180mcu.lyp"]


def canon(text):
    """A .lyp as nested tuples: element names and stripped texts, whitespace ignored;
    the fields of an entry in any order (KLayout writes them in one order, files may not)."""
    def node(e):
        kids = list(e)
        if not kids:
            return (e.tag, (e.text or "").strip())
        fields = sorted(node(k) for k in kids if k.tag != "group-members")
        members = [node(k) for k in kids if k.tag == "group-members"]
        return (e.tag, tuple(fields), tuple(members))
    root = ET.fromstring(text)
    return (root.tag, tuple(node(k) for k in root))


def check(doc, level="pdk"):
    """The viewer's checks (validate.js) on `doc`, run by node."""
    if not shutil.which("node"):
        raise unittest.SkipTest("node is not installed")
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as f:
        json.dump(doc, f)
    try:
        r = subprocess.run(["node", os.path.join(ROOT, "viewer", "styles", "check.mjs"), "--level", level, f.name],
                           capture_output=True, text=True)
    finally:
        os.unlink(f.name)
    return json.loads(r.stdout.splitlines()[0])


class Base(unittest.TestCase):
    def roundtrip(self, path):
        with open(path, encoding="utf-8") as f:
            text = f.read()
        doc, _ = lyp.lyp_to_styles(text, os.path.basename(path))
        doc = json.loads(lyp.dump(doc))                       # what a file would hold
        back, _ = lyp.styles_to_lyp(doc)
        self.assertEqual(canon(back), canon(text), path)
        res = check(doc)
        self.assertTrue(res["ok"], [p for p in res["problems"] if p["error"]])
        return doc, res


class RoundTrip(Base):
    def test_samples(self):
        self.assertTrue(SAMPLES)
        for p in SAMPLES:
            with self.subTest(sample=os.path.basename(p)):
                self.roundtrip(p)

    def test_fields(self):
        doc, _ = self.roundtrip(os.path.join(HERE, "lyp", "fields.lyp"))
        e = {x.get("name"): x for x in doc["layers"]}
        self.assertEqual(e["plain"]["color"], "#ff0000")
        self.assertEqual((e["two colours"]["fill"], e["two colours"]["frame"]), ("#0000ff", "#00ff00"))
        self.assertEqual((e["brightness"]["fill_brightness"], e["brightness"]["frame_brightness"]), (-60, 40))
        b = e["builtin pattern, line, width"]
        self.assertEqual((b["pattern"], b["line"], b["width"]), ("lightly_left_hatched", "dashed", 3))
        h = e["hollow, not selectable, hidden"]
        self.assertEqual((h["pattern"], h["selectable"], h["visible"]), ("hollow", False, False))
        t = e["transparent, marked, crossed, blinking"]
        self.assertEqual((t["transparent"], t["marked"], t["cross"], t["animation"]), (True, True, True, "blink"))
        self.assertEqual(e["unset colours, pattern, line, width"]["x"]["klayout"]["unset"],
                         ["fill-color", "frame-color", "dither-pattern", "line-style", "width"])
        self.assertEqual(e["second entry of 1/0"]["id"], "1/0#2")
        self.assertIn("missing", e["fields left out"]["x"]["klayout"])

    def test_sources(self):
        doc, _ = self.roundtrip(os.path.join(HERE, "lyp", "sources.lyp"))
        src = [e["source"] for e in doc["layers"]]
        self.assertEqual(src[0], {"ld": [10, 0]})
        self.assertEqual(src[1], {"ld": [11, 0]})
        self.assertEqual(src[2], {"layer": 12, "datatype": "*"})
        self.assertEqual(src[3], {"layer": "*", "datatype": "*", "cellview": "*"})
        self.assertEqual(src[5], {"ld": [68, 20]})            # KLayout matches GDS by number
        self.assertEqual(src[6], {"name": "odd name"})
        self.assertEqual(src[8], {"ld": [13, 0], "depth": [1, 3]})
        self.assertEqual(src[9], {"ld": [14, 0], "depth": [0, 1], "depth_from": "context"})
        self.assertEqual(src[10], {"ld": [15, 0], "depth": [0, 2]})
        self.assertEqual(src[11], {"ld": [16, 0], "depth": [1, 5], "depth_mode": ["min", "max"]})
        self.assertEqual(src[12], {"ld": [17, 0], "cells": [["-", "*"], ["+", "nfet*"]]})
        self.assertEqual(src[13], {"ld": [18, 0], "props": "a==1"})
        self.assertEqual(doc["layers"][14]["x"]["klayout"]["source"], "19/0@1(r90)")
        self.assertEqual(src[16], {"ld": [20, 0], "cellview": 2})

    def test_custom_names(self):
        doc, res = self.roundtrip(os.path.join(HERE, "lyp", "custom.lyp"))
        # "grid" is a builtin the file also uses (I43): the custom one is renamed; "dashed" is
        # a builtin line the file uses too (I2)
        self.assertEqual(set(doc["patterns"]), {"slash", "grid#lyp", "C2"})
        self.assertEqual(doc["patterns"]["grid#lyp"]["x"]["klayout"]["name"], "grid")
        self.assertEqual(set(doc["lines"]), {"dash3", "dashed#lyp", "L2"})
        self.assertEqual((doc["layers"][3]["pattern"], doc["layers"][3]["line"]), ("grid", "dashed"))
        self.assertNotIn("W6", {p["code"] for p in res["problems"]})

    def test_groups(self):
        doc, _ = self.roundtrip(os.path.join(HERE, "lyp", "groups.lyp"))
        g = doc["panels"][0]["items"][0]
        self.assertEqual((g["group"], g["expanded"], g["items"]), ("metals", False, ["68/20", "69/20"]))
        m1, m2 = doc["layers"][0], doc["layers"][1]
        # the group's frame colour and width win, brightness adds up (KLayout's rules)
        self.assertEqual((m1["frame"], m1["fill"], m1["fill_brightness"], m1["width"]), ("#0080ff", "#ff0000", 30, 2))
        self.assertEqual(m2.get("selectable"), False)

    def test_tabs(self):
        doc, _ = self.roundtrip(os.path.join(HERE, "lyp", "tabs.lyp"))
        self.assertEqual([p["title"] for p in doc["panels"]], ["all", "only b"])
        self.assertEqual(list(doc["patterns"]), ["checker"])  # the same pattern in both tabs
        self.assertFalse(doc["layers"][2]["visible"])         # only the first tab is drawn

    def test_handwritten_to_lyp(self):
        doc = {"format": "laylark-layer-styles/1", "colors": {"m": "#102030"},
               "styles": {"base": {"color": "m", "width": 2}},
               "layers": [{"source": {"ld": [1, 0]}, "style": "base", "opacity": 0.5},
                          {"source": {"ld": [2, 0]}, "paint": [{"color": "#ff0000"}, {"color": "#00ff00", "cross": True}]},
                          {"source": {"ld": [3, 0], "kinds": ["texts"]}, "color": "#ffffff",
                           "pattern": {"bitmap": ["*" * 40] * 40}}]}
        text, report = lyp.styles_to_lyp(doc)
        root = ET.fromstring(text)
        props = root.findall("properties")
        self.assertEqual(len(props), 4)
        self.assertEqual((props[0].findtext("frame-color"), props[0].findtext("width")), ("#102030", "2"))
        self.assertEqual(props[2].findtext("xfill"), "true")
        self.assertEqual(len(root.find("custom-dither-pattern/pattern").findall("line")), 32)
        self.assertTrue(any("opacity" in r for r in report))
        self.assertTrue(any("2 passes" in r for r in report))
        self.assertTrue(any("32x32" in r for r in report))


@unittest.skipUnless(PDKS and os.path.isdir(PDKS), "LAYLARK_OPEN_PDKS names no local checkout")
class OpenPdks(Base):
    def test_open_pdks(self):
        for rel in PDK_LYPS:
            p = os.path.join(PDKS, rel)
            if os.path.exists(p):
                with self.subTest(lyp=rel):
                    doc, res = self.roundtrip(p)
                    self.assertGreater(len(doc["layers"]), 100)


if __name__ == "__main__":
    unittest.main()
