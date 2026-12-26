"""KLayout layer properties (.lyp) to and from laylark-layer-styles/1.

    python viewer/styles/convert/lyp.py in.lyp -o out.styles.json
    python viewer/styles/convert/lyp.py in.styles.json --to-lyp -o out.lyp [--medium dark]

Rules: docs/design/layer-styles.md 9.1; format: viewer/style-format.md.

Into the format nothing is lost: what the format has no field for (unset colours, a source
string written differently from its canonical form, elements the file left out, group
nodes' own fields, several tabs) goes under `x.klayout` and comes back on the way out.
Out of the format, files that never were .lyp lose what .lyp cannot say; each loss is
reported. Python standard library only; shares no module with the other converters.
"""
import argparse
import json
import os
import re
import sys
import xml.etree.ElementTree as ET

TOOL = "lyp.py 0.1"
FORMAT = "laylark-layer-styles/1"
HERE = os.path.dirname(os.path.abspath(__file__))
FIELDS = ["frame-color", "fill-color", "frame-brightness", "fill-brightness", "dither-pattern",
          "line-style", "valid", "visible", "transparent", "width", "marked", "xfill",
          "animation", "name", "source"]
ANIMATIONS = ["none", "scroll", "blink", "blink_inverse"]
UNPARSED = {"layer": "*", "datatype": "*", "props": "false"}      # a source not understood


def _builtin():
    with open(os.path.join(HERE, "..", "builtin.json"), encoding="utf-8") as f:
        b = json.load(f)
    pats = [p["name"] for p in b["patterns"] if p["name"] != "none"]
    lines = [l["name"] for l in b["lines"]]
    return pats, lines, {p["name"]: p["bitmap"] for p in b["patterns"]}


BUILTIN_PATTERNS, BUILTIN_LINES, BUILTIN_BITMAPS = _builtin()


# ---- source strings ----------------------------------------------------------------------
_TOKEN = re.compile(r"""
    (?P<ld>(?:\d+|\*)(?:/(?:\d+|\*))?)(?=$|[\s@#(\[{%])
  | @(?P<cv>\d+|\*)
  | \#(?P<depth>\([^)]*\)|[^\s@(\[{%]*)
  | (?P<xf>\([^)]*\))
  | (?P<props>\[[^\]]*\])
  | (?P<cells>\{[^}]*\})
  | %(?P<index>\d+)
  | '(?P<qname>[^']*)'
  | (?P<name>[^\s@#(\[{%/*'][^\s@#(\[{%/]*)
  | (?P<ws>\s+)
""", re.X)


def parse_source(text):
    """A KLayout source string as the format's `source` fields, or None when some part is
    not understood (the string is then kept as it is)."""
    src, pos = {}, 0
    text = text.strip()
    while pos < len(text):
        m = _TOKEN.match(text, pos)
        if not m or m.end() == pos:
            return None
        pos = m.end()
        g = m.lastgroup
        v = m.group(g)
        if g == "ld":
            a, _, b = v.partition("/")
            b = b or "0"
            if a != "*" and b != "*":
                src["ld"] = [int(a), int(b)]
            else:
                src["layer"] = "*" if a == "*" else int(a)
                src["datatype"] = "*" if b == "*" else int(b)
        elif g == "cv":
            if v != "1":
                src["cellview"] = "*" if v == "*" else int(v)
        elif g == "depth":
            d = _depth(v)
            if d is None:
                return None
            src.update(d)
        elif g == "cells":
            parts = v[1:-1].split()
            if not all(p[:1] in "+-" and len(p) > 1 for p in parts):
                return None
            src["cells"] = [[p[0], p[1:]] for p in parts]
        elif g == "props":
            src["props"] = v[1:-1]
        elif g == "xf":
            return None                      # display transforms: kept as written
        elif g == "index":
            return None
        elif g in ("name", "qname"):
            if v == "!CellFrame" or v == "CellFrame" and text.startswith("!"):
                src["special"] = "cell_frame"
            else:
                src["klayout_name"] = v
    if "klayout_name" in src:
        # KLayout matches GDS layers by number when the source has numbers; a name alone
        # is a name of the layout's layer table
        name = src.pop("klayout_name")
        if not any(k in src for k in ("ld", "layer", "datatype")):
            src["name"] = name
    return src


def _depth(v):
    """#a..b, #n, #*, (n) relative, <n and >n: the format's depth fields."""
    out, rel = {}, False
    if v.startswith("(") and v.endswith(")"):
        v, rel = v[1:-1], True
    if v in ("*", ""):
        return {}
    mode = ["set", "set"]
    a, sep, b = v.partition("..")
    def num(s, k):
        if s[:1] in "<>":
            mode[k] = "min" if s[0] == "<" else "max"
            s = s[1:]
        return None if s in ("*", "") else int(s) if s.isdigit() else False
    if sep:
        lo, hi = num(a, 0), num(b, 1)
    else:
        lo, hi = 0, num(a, 1)
    if lo is False or hi is False:
        return None
    out["depth"] = [lo or 0, hi]
    if rel:
        out["depth_from"] = "context"
    if mode != ["set", "set"]:
        out["depth_mode"] = mode
    return out


def source_string(src):
    """The canonical KLayout string of the format's `source` (the inverse of parse_source)."""
    parts = []
    if src.get("special") == "cell_frame":
        return "!CellFrame"
    if "name" in src:
        parts.append(src["name"] if re.fullmatch(r"[A-Za-z_][\w.$-]*", src["name"]) else "'" + src["name"] + "'")
    if "ld" in src:
        parts.append(f"{src['ld'][0]}/{src['ld'][1]}")
    elif "layer" in src or "datatype" in src:
        parts.append(f"{src.get('layer', '*')}/{src.get('datatype', '*')}")
    s = " ".join(parts)
    cv = src.get("cellview", 1)
    s += "@" + str(cv)
    if "depth" in src:
        lo, hi = src["depth"]
        mode = src.get("depth_mode", ["set", "set"])
        pre = {"set": "", "min": "<", "max": ">"}
        d = f"{pre[mode[0]]}{lo}..{pre[mode[1]]}{'*' if hi is None else hi}"
        s += "#" + (f"({d})" if src.get("depth_from") == "context" else d)
    if "props" in src:
        s += "[" + src["props"] + "]"
    if "cells" in src:
        s += "{" + " ".join(a + b for a, b in src["cells"]) + "}"
    return s


# ---- .lyp -> format ----------------------------------------------------------------------
def _text(el, tag):
    c = el.find(tag)
    return None if c is None else (c.text or "").strip()


def _read_tab(tab):
    """(custom patterns, custom lines, top-level property nodes, tab name) of one
    <layer-properties>."""
    pats = []
    for c in tab.findall("custom-dither-pattern"):
        rows = [(l.text or "").strip() for l in c.findall("pattern/line")]
        pats.append({"rows": rows, "order": _text(c, "order"), "name": _text(c, "name") or ""})
    lines = []
    for c in tab.findall("custom-line-style"):
        lines.append({"dash": _text(c, "pattern") or "", "order": _text(c, "order"),
                      "name": _text(c, "name") or ""})
    return pats, lines, tab.findall("properties"), _text(tab, "name")


def _fields(node):
    """{lyp field: text} of a <properties> node, only the fields written."""
    return {f: _text(node, f) for f in FIELDS if node.find(f) is not None}


def _merge_group(g, m):
    """A member's effective fields under group node `g` (KLayout's rules, 1.1 of the design)."""
    out = dict(m)
    for f in ("frame-color", "fill-color", "dither-pattern", "line-style"):
        if g.get(f):
            out[f] = g[f]
    for f in ("frame-brightness", "fill-brightness"):
        if g.get(f) not in (None, "", "0"):
            out[f] = str(int(m.get(f) or 0) + int(g[f]))
    for f in ("valid", "visible"):
        if g.get(f) == "false":
            out[f] = "false"
    for f in ("xfill", "transparent", "marked"):
        if g.get(f) == "true":
            out[f] = "true"
    if g.get("width") and (not m.get("width") or int(g["width"]) > int(m["width"])):
        out["width"] = g["width"]
    if (m.get("animation") or "0") == "0" and g.get("animation"):
        out["animation"] = g["animation"]
    return out


class _ToStyles:
    def __init__(self, shadowed=()):
        self.patterns, self.lines = {}, {}
        self.shadowed = set(shadowed)        # builtin names the file uses: custom ones yield
        self.entries, self.panels, self.report = [], [], []
        self.ids = {}

    def table_name(self, table, item, builtin, prefix, k):
        """The table key of a custom pattern or line: its name, unless that is empty or names
        something else already (then the name with the tab and index)."""
        name = item["name"] or f"{prefix}{k}"
        if name in self.shadowed and name in builtin:
            name += "#lyp"                   # a builtin of that name is used too (W6 otherwise)
        value = {"bitmap": item["rows"]} if prefix == "C" and "rows" in item else {"dash": item["dash"]}
        key = name
        while key in table and table[key]["value"] != value:
            key = f"{name}#{k}"
            k += 1000
        if key not in table:
            table[key] = {"value": value, "order": item["order"], "name": item["name"]}
        return key

    def entry(self, f, refs, tab, group_raw=None):
        """One format entry from the effective lyp fields `f` of a leaf."""
        e, xk = {}, {}
        raw_src = f.get("source", "")
        src = parse_source(raw_src)
        if src is None or source_string(src) != raw_src:
            xk["source"] = raw_src
        if src is None:
            src = dict(UNPARSED)                                      # selects nothing
            self.report.append(f"source not understood, kept as written: {raw_src!r}")
        e["source"] = src
        missing = [k for k in FIELDS if k not in f]
        if missing:
            xk["missing"] = missing
        fc, bc = f.get("fill-color", ""), f.get("frame-color", "")
        if fc and fc == bc:
            e["color"] = fc
        else:
            if fc:
                e["fill"] = fc
            if bc:
                e["frame"] = bc
        unset = [k for k in ("fill-color", "frame-color", "dither-pattern", "line-style", "width")
                 if k in f and f[k] == ""]
        if unset:
            xk["unset"] = unset
        for k, name in (("fill-brightness", "fill_brightness"), ("frame-brightness", "frame_brightness")):
            if f.get(k) and int(f[k]):
                e[name] = int(f[k])
        dp = f.get("dither-pattern", "")
        if dp.startswith("I") and dp != "I0":
            e["pattern"] = BUILTIN_PATTERNS[int(dp[1:])]
        elif dp.startswith("C"):
            e["pattern"] = refs["patterns"][int(dp[1:])]
        ls = f.get("line-style", "")
        if ls.startswith("I") and ls != "I0":
            e["line"] = BUILTIN_LINES[int(ls[1:])]
        elif ls.startswith("C"):
            e["line"] = refs["lines"][int(ls[1:])]
        if f.get("width") not in (None, "", "1"):
            e["width"] = int(f["width"])
        for k, name in (("xfill", "cross"), ("marked", "marked"), ("transparent", "transparent")):
            if f.get(k) == "true":
                e[name] = True
        if f.get("animation") not in (None, "", "0"):
            e["animation"] = ANIMATIONS[int(f["animation"])]
        if f.get("name"):
            e["name"] = f["name"]
        if f.get("visible") == "false":
            e["visible"] = False
        if f.get("valid") == "false":
            e["selectable"] = False
        if group_raw is not None:
            xk["own"] = group_raw
        if tab:
            xk["tab"] = tab
        base = "/".join(map(str, src["ld"])) if "ld" in src and set(src) <= {"ld", "kinds"} else None
        key = base or "lyp:" + (raw_src or "?")
        n = self.ids.get(key, 0) + 1
        self.ids[key] = n
        if n > 1 or base is None:
            e["id"] = key if n == 1 else f"{key}#{n}"
        if xk:
            e["x"] = {"klayout": xk}
        self.entries.append(e)
        return e.get("id", base)

    def nodes(self, nodes, refs, tab, group=None):
        """Panel items for a list of <properties> nodes (groups become panel groups)."""
        items = []
        for node in nodes:
            f = _fields(node)
            members = node.findall("group-members")
            if not members:
                eff = _merge_group(group, f) if group else f
                items.append(self.entry(eff, refs, tab, f if group else None))
                continue
            g = {"group": f.get("name") or source_string(parse_source(f.get("source", "")) or {}) or "group",
                 "expanded": _text(node, "expanded") != "false",
                 "x": {"klayout": {"fields": f}}}
            inner = _merge_group(group, f) if group else f
            g["items"] = self.nodes(members, refs, tab, inner)
            items.append(g)
        return items


def lyp_to_styles(text, origin=None):
    """(format document, report lines) of the .lyp XML `text`."""
    root = ET.fromstring(text)
    tabs = [root] if root.tag == "layer-properties" else root.findall("layer-properties")
    if root.tag not in ("layer-properties", "layer-properties-tabs"):
        raise ValueError(f"not a .lyp file: root element <{root.tag}>")
    used = {(e.tag, (e.text or "").strip()) for e in root.iter() if e.tag in ("dither-pattern", "line-style")}
    t = _ToStyles({BUILTIN_PATTERNS[int(v[1:])] for k, v in used if k == "dither-pattern" and v[:1] == "I"}
                  | {BUILTIN_LINES[int(v[1:])] for k, v in used if k == "line-style" and v[:1] == "I"})
    panels, xtabs = [], []
    for ti, tab in enumerate(tabs):
        pats, lines, nodes, name = _read_tab(tab)
        refs = {"patterns": [t.table_name(t.patterns, p, BUILTIN_PATTERNS, "C", k) for k, p in enumerate(pats)],
                "lines": [t.table_name(t.lines, l, BUILTIN_LINES, "L", k) for k, l in enumerate(lines)]}
        start = len(t.entries)
        items = t.nodes(nodes, refs, ti if len(tabs) > 1 else None)
        if ti > 0:                            # only the first tab is drawn (KLayout shows one)
            for e in t.entries[start:]:
                e.setdefault("x", {}).setdefault("klayout", {})["visible"] = e.get("visible", True)
                e["visible"] = False
        panels.append({"title": name or f"tab {ti + 1}", "items": items})
        xtabs.append({"name": name, "patterns": refs["patterns"], "lines": refs["lines"]})
    doc = {"format": FORMAT}
    doc["title"] = (origin or "KLayout layer properties")
    doc["origin"] = {"from": origin, "tool": TOOL} if origin else {"tool": TOOL}
    doc["base"] = "dark"
    pat_table = {}
    for k, v in t.patterns.items():
        p = dict(v["value"])
        xk = {"order": v["order"]}
        if v["name"] != k:
            xk["name"] = v["name"]
        p["x"] = {"klayout": xk}
        pat_table[k] = p
    line_table = {}
    for k, v in t.lines.items():
        p = dict(v["value"])
        xk = {"order": v["order"]}
        if v["name"] != k:
            xk["name"] = v["name"]
        if p["dash"] == "":                  # KLayout draws an empty style solid
            p["dash"], xk["dash"] = "*", ""
        p["x"] = {"klayout": xk}
        line_table[k] = p
    if pat_table:
        doc["patterns"] = pat_table
    if line_table:
        doc["lines"] = line_table
    doc["layers"] = t.entries
    simple = len(panels) == 1 and all(isinstance(i, str) for i in panels[0]["items"])
    if not simple:
        doc["panels"] = panels
    doc["x"] = {"klayout": {"tabs": xtabs, "tabbed": root.tag == "layer-properties-tabs"}}
    return doc, t.report


# ---- format -> .lyp ----------------------------------------------------------------------
def _color(v, colors):
    if v is None:
        return ""
    if isinstance(v, dict):
        v = v.get("rgb", "")
    if isinstance(v, str) and not v.startswith("#"):
        return _color(colors.get(v), colors)
    return v or ""


def _flat(spec, styles, seen=()):
    """A style package with its `style` chain resolved (viewer/style-format.md 3.4)."""
    if isinstance(spec, str):
        if spec in seen or spec not in styles:
            return {}
        return _flat(styles[spec], styles, seen + (spec,))
    if not isinstance(spec, dict):
        return {}
    out = _flat(spec["style"], styles, seen) if "style" in spec else {}
    for k, v in spec.items():
        if k not in ("style", "x", "order"):
            out[k] = {**out[k], **v} if k == "text" and isinstance(out.get(k), dict) and isinstance(v, dict) else v
    return out


ENTRY_ONLY = {"id", "source", "paint", "name", "visible", "selectable", "order", "removed", "x"}


class _ToLyp:
    def __init__(self, doc, medium):
        self.doc, self.report = doc, []
        self.colors = dict(doc.get("colors", {}))
        self.styles = {k: dict(v) for k, v in doc.get("styles", {}).items()}
        self.patterns = dict(doc.get("patterns", {}))
        self.lines = dict(doc.get("lines", {}))
        variant = doc.get("variants", {}).get(medium) if medium != doc.get("base", "dark") else None
        self.entry_over = {}
        if variant:
            self.colors.update(variant.get("colors", {}))
            for k, v in variant.get("styles", {}).items():
                self.styles[k] = {**self.styles.get(k, {}), **v}
            self.patterns.update(variant.get("patterns", {}))
            self.lines.update(variant.get("lines", {}))
            self.entry_over = variant.get("layers", {})
        elif medium != doc.get("base", "dark") and "variants" in doc:
            self.report.append(f"no {medium} variant written: the main colours are used")
        self.custom_p, self.custom_l = [], []      # table keys in C-index order

    def custom(self, kind, key, value):
        lst = self.custom_p if kind == "p" else self.custom_l
        if key not in lst:
            lst.append(key)
        return "C" + str(lst.index(key))

    def pattern_ref(self, v):
        if v is None:
            return "I0"
        if isinstance(v, str):
            if v in self.patterns:
                return self.custom("p", v, self.patterns[v])
            if v == "none":
                return "I1"
            if v in BUILTIN_PATTERNS:
                return "I" + str(BUILTIN_PATTERNS.index(v))
            self.report.append(f"pattern {v!r} not found: solid")
            return "I0"
        key = json.dumps(v, sort_keys=True)
        self.patterns.setdefault(key, v)
        return self.custom("p", key, v)

    def line_ref(self, v):
        if v is None:
            return "I0"
        if isinstance(v, str):
            if v in self.lines:
                return self.custom("l", v, self.lines[v])
            if v in BUILTIN_LINES:
                return "I" + str(BUILTIN_LINES.index(v))
            self.report.append(f"line style {v!r} not found: solid")
            return "I0"
        key = json.dumps(v, sort_keys=True)
        self.lines.setdefault(key, v)
        return self.custom("l", key, v)

    def fields(self, e, s):
        """The 15 lyp fields of entry `e` drawn with flat style `s`."""
        xk = e.get("x", {}).get("klayout", {})
        unset = set(xk.get("unset", []))
        fill = s.get("fill", s.get("color")) if "fill" in s else s.get("color")
        frame = s.get("frame", s.get("color")) if "frame" in s else s.get("color")
        dither = self.pattern_ref(s.get("pattern"))
        if "fill" in s and s["fill"] is None:
            dither, fill = "I1", s.get("color", frame)
        if "frame" in s and s["frame"] is None:
            self.report.append(f"entry {e.get('id') or e['source']}: no frame is not expressible; drawn with the fill colour")
        if s.get("opacity", 1) < 1:
            self.report.append(f"entry {e.get('id') or e['source']}: opacity {s['opacity']} has no .lyp field; dropped")
        for k in ("text", "pale", "mix"):
            if k in s:
                self.report.append(f"entry {e.get('id') or e['source']}: {k} has no .lyp field; dropped")
        src = e["source"]
        if src.get("kinds") == ["texts"]:
            self.report.append(f"entry {e.get('id')}: texts only; .lyp cannot tell texts from shapes")
        f = {
            "frame-color": "" if "frame-color" in unset else _color(frame, self.colors),
            "fill-color": "" if "fill-color" in unset else _color(fill, self.colors),
            "frame-brightness": str(s.get("frame_brightness", 0)),
            "fill-brightness": str(s.get("fill_brightness", 0)),
            "dither-pattern": "" if "dither-pattern" in unset else dither,
            "line-style": "" if "line-style" in unset else self.line_ref(s.get("line")),
            "valid": "false" if e.get("selectable") is False else "true",
            "visible": "false" if e.get("visible", True) is False else "true",
            "transparent": "true" if s.get("transparent") else "false",
            "width": "" if "width" in unset else str(s.get("width", 1)),
            "marked": "true" if s.get("marked") else "false",
            "xfill": "true" if s.get("cross") else "false",
            "animation": str(ANIMATIONS.index(s.get("animation", "none"))),
            "name": e.get("name", ""),
            "source": self.source(xk.get("source"), src),
        }
        if "visible" in xk:
            f["visible"] = "false" if xk["visible"] is False else "true"
        for k in xk.get("missing", []):
            f.pop(k, None)
        return f

    @staticmethod
    def source(raw, src):
        """The source string: as the .lyp had it while the fields still say the same."""
        if raw is not None:
            parsed = parse_source(raw)
            if parsed == src or parsed is None and src == UNPARSED:
                return raw
        return source_string(src)

    def nodes(self, items, index):
        """<properties> elements for panel `items` (entry ids and groups)."""
        out = []
        for it in items:
            if isinstance(it, str):
                if it in index:
                    out += self.entry_nodes(index[it])
                continue
            node = ET.Element("properties")
            own = it.get("x", {}).get("klayout", {}).get("fields")
            f = own if own is not None else {k: "" for k in FIELDS if k not in ("name", "source")}
            if own is None:
                f.update({"name": it.get("group", ""), "source": "*/*@*", "visible": "true" if it.get("visible", True) else "false",
                          "valid": "true", "transparent": "false", "marked": "false", "xfill": "false", "animation": "0",
                          "frame-brightness": "0", "fill-brightness": "0"})
            for k in FIELDS:
                if k in f:
                    ET.SubElement(node, k).text = f[k]
            ET.SubElement(node, "expanded").text = "true" if it.get("expanded", True) else "false"
            for m in self.nodes(it.get("items", []), index):
                m.tag = "group-members"
                node.append(m)
            out.append(node)
        return out

    def entry_nodes(self, e):
        e = {**e, **self.entry_over.get(e.get("id", ""), {})}
        packs = e["paint"] if "paint" in e else [{k: v for k, v in e.items() if k not in ENTRY_ONLY}]
        if "paint" in e:
            self.report.append(f"entry {e.get('id')}: {len(packs)} passes written as {len(packs)} entries")
        out = []
        for p in packs:
            s = _flat(p, self.styles)
            f = self.fields(e, s)
            own = e.get("x", {}).get("klayout", {}).get("own")
            node = ET.Element("properties")
            for k in FIELDS:
                if k in (own if own is not None else f):
                    ET.SubElement(node, k).text = (own if own is not None else f)[k]
            out.append(node)
        return out

    def bitmap(self, key):
        v = self.patterns[key]
        if isinstance(v, str):
            v = self.patterns.get(v) or {"bitmap": BUILTIN_BITMAPS.get(v, ["*"])}
        if "hatch" in v:
            self.report.append(f"pattern {key}: parametric hatch rasterized to 32x32")
            return hatch_rows(v["hatch"])
        rows = v["bitmap"]
        if len(rows) > 32 or len(rows[0]) > 32:
            self.report.append(f"pattern {key}: {len(rows[0])}x{len(rows)} cut to 32x32")
            rows = [r[:32] for r in rows[:32]]
        return rows

    def dash(self, key):
        v = self.lines[key]
        while isinstance(v, str):
            v = self.lines.get(v) or {"dash": "*"}
        if v["dash"] == "*" and v.get("x", {}).get("klayout", {}).get("dash") == "":
            return ""
        return v["dash"]

    def tab(self, parent, items, index, xt, name):
        self.custom_p = list(xt["patterns"]) if xt else []
        self.custom_l = list(xt["lines"]) if xt else []
        for n in self.nodes(items, index):
            parent.append(n)
        if name is not None:                 # KLayout writes the tab's name after its entries
            ET.SubElement(parent, "name").text = name
        for i, key in enumerate(self.custom_p):
            c = ET.SubElement(parent, "custom-dither-pattern")
            pe = ET.SubElement(c, "pattern")
            for r in self.bitmap(key):
                ET.SubElement(pe, "line").text = r
            xk = self.patterns[key].get("x", {}).get("klayout", {}) if isinstance(self.patterns[key], dict) else {}
            ET.SubElement(c, "order").text = xk.get("order") or str(i + 1)
            ET.SubElement(c, "name").text = xk.get("name", key if not key.startswith("{") else "")
        for i, key in enumerate(self.custom_l):
            c = ET.SubElement(parent, "custom-line-style")
            ET.SubElement(c, "pattern").text = self.dash(key)
            xk = self.lines[key].get("x", {}).get("klayout", {}) if isinstance(self.lines[key], dict) else {}
            ET.SubElement(c, "order").text = xk.get("order") or str(i + 1)
            ET.SubElement(c, "name").text = xk.get("name", key if not key.startswith("{") else "")


def hatch_rows(h):
    """A parametric hatch as a 32 x 32 bitmap (viewer/style-format.md 8.3)."""
    import math
    rows = []
    for r in range(32):
        y = 31 - r
        row = ""
        for x in range(32):
            on = False
            for a in h["angles"]:
                t = a * math.pi / 180
                d = (x + 0.5) * -math.sin(t) + (y + 0.5) * math.cos(t) - h.get("offset", 0)
                on = on or d % h["spacing"] < h.get("width", 1)
            row += "*" if on else "."
        rows.append(row)
    return rows


def styles_to_lyp(doc, medium="dark"):
    """(.lyp XML text, report lines) of format document `doc`, drawn for `medium`."""
    t = _ToLyp(doc, medium)
    entries = doc.get("layers", [])
    index = {}
    for i, e in enumerate(entries):
        src = e.get("source") or {}
        key = e.get("id") or ("/".join(map(str, src["ld"])) if "ld" in src else "name:" + src.get("name", str(i)))
        index[key] = e
    xd = doc.get("x", {}).get("klayout", {})
    xtabs = xd.get("tabs", [])
    panels = doc.get("panels") or [{"title": None, "items": list(index)}]
    listed = set()
    def collect(items):
        for it in items:
            if isinstance(it, str):
                listed.add(it)
            else:
                collect(it.get("items", []))
    for p in panels:
        collect(p["items"])
    rest = [k for k in index if k not in listed]
    if rest:
        panels = [dict(panels[0], items=panels[0]["items"] + rest)] + panels[1:]
    tabbed = xd.get("tabbed", len(panels) > 1)
    root = ET.Element("layer-properties-tabs" if tabbed else "layer-properties")
    for k, p in enumerate(panels):
        parent = ET.SubElement(root, "layer-properties") if tabbed else root
        name = xtabs[k]["name"] if k < len(xtabs) else (p.get("title") if tabbed else None)
        t.tab(parent, p["items"], index, xtabs[k] if k < len(xtabs) else None, name)
    ET.indent(root, space=" ")
    return '<?xml version="1.0" encoding="utf-8"?>\n' + ET.tostring(root, encoding="unicode") + "\n", t.report


# ---- command line ------------------------------------------------------------------------
def main(argv=None):
    ap = argparse.ArgumentParser(description="KLayout .lyp <-> laylark-layer-styles/1")
    ap.add_argument("input")
    ap.add_argument("-o", "--output", help="output file (default: standard output)")
    ap.add_argument("--to-lyp", action="store_true", help="convert a styles file to .lyp")
    ap.add_argument("--medium", default="dark", choices=["dark", "light", "print"], help="medium for --to-lyp")
    ap.add_argument("--origin", help="what to record as the origin (default: the input path)")
    a = ap.parse_args(argv)
    with open(a.input, encoding="utf-8") as f:
        text = f.read()
    if a.to_lyp:
        out, report = styles_to_lyp(json.loads(text), a.medium)
    else:
        doc, report = lyp_to_styles(text, a.origin or a.input.replace(os.sep, "/"))
        out = dump(doc)
    if a.output:
        with open(a.output, "w", encoding="utf-8", newline="\n") as f:
            f.write(out)
    else:
        sys.stdout.write(out)
    for line in report:
        print("lyp.py:", line, file=sys.stderr)
    return 0


def dump(doc):
    """JSON text with one layer entry or table item per line."""
    parts = []
    for k, v in doc.items():
        if k in ("layers",) and v:
            body = ",\n".join("    " + json.dumps(e, ensure_ascii=False) for e in v)
            parts.append(f'  "{k}": [\n{body}\n  ]')
        elif k in ("patterns", "lines", "colors", "styles") and v:
            body = ",\n".join(f"    {json.dumps(n, ensure_ascii=False)}: {json.dumps(x, ensure_ascii=False)}" for n, x in v.items())
            parts.append(f'  "{k}": {{\n{body}\n  }}')
        else:
            parts.append(f"  {json.dumps(k)}: {json.dumps(v, ensure_ascii=False)}")
    return "{\n" + ",\n".join(parts) + "\n}\n"


if __name__ == "__main__":
    sys.exit(main())
