#!/usr/bin/env python3
"""Convert Cadence Virtuoso display resources to laylark-layer-styles/1.

Inputs: one or more display resource files (drf) in Cadence load order,
one or more technology files (ASCII), and one or more layer map files.
Only display information is converted; Cadence-only flags (valid,
contToChgLay, dragEnable) are dropped. Conversion is one way.

Virtuoso loads Cadence's share/cdssetup/dfII/default.drf before a PDK's
drf; give it as the first --drf to get the same definitions. Without it,
the stipple names blank, solid and X and the line style solid get fixed
meanings (BUILTIN). A packet that Virtuoso would reject (unknown fill
style, undefined stipple, line style or colour) is written the way
Virtuoso draws it (INVALID_PACKET).

The report (--report) holds counts only, never names or paths, so that it
can be taken away from a machine that holds confidential PDK files.

Standard library only; self-contained (shares nothing with lyp.py).
"""

import argparse
import json
import os
import re
import sys
import time

TOOL = "virtuoso.py"
VERSION = "0.1"
FORMAT = "laylark-layer-styles/1"
REPORT_FORMAT = "laylark-virtuoso-convert-report/1"

# ---------------------------------------------------------------------------
# 1. SKILL reader
# ---------------------------------------------------------------------------


class SkillSyntaxError(Exception):
    pass


class Call:
    """A call form `name( args... )`: a name written right before `(`."""

    __slots__ = ("name", "args")

    def __init__(self, name, args):
        self.name = name
        self.args = args

    def __repr__(self):
        return "Call(%r, %r)" % (self.name, self.args)


_TOKEN = re.compile(
    r"""
    (?P<ws>\s+)
  | (?P<lc>;[^\n]*)
  | (?P<bc>/\*.*?\*/)
  | (?P<str>"(?:\\.|[^"\\])*")
  | (?P<lp>\()
  | (?P<rp>\))
  | (?P<q>')
  | (?P<atom>[^\s()";']+)
    """,
    re.S | re.X,
)
_INT = re.compile(r"[+-]?\d+\Z")
_ESC = {"n": "\n", "t": "\t", "r": "\r", "\\": "\\", '"': '"'}


def _unescape(body):
    out = []
    i = 0
    while i < len(body):
        c = body[i]
        if c == "\\" and i + 1 < len(body):
            out.append(_ESC.get(body[i + 1], body[i + 1]))
            i += 2
        else:
            out.append(c)
            i += 1
    return "".join(out)


def read_skill(text):
    """Parse SKILL source text into a list of top-level items.

    A list `( ... )` becomes a Python list; `name( ... )` with no space
    before `(` becomes a Call; integers become int; strings, symbols and
    other numbers stay str (no floats). A quote `'` is dropped.
    """
    top = []
    stack = []  # (container, call_name or None, position of '(')
    cur = top
    pending = None  # atom just read, may become a call name
    pos = 0
    n = len(text)
    while pos < n:
        m = _TOKEN.match(text, pos)
        if m is None:
            line = text.count("\n", 0, pos) + 1
            raise SkillSyntaxError("unreadable text at line %d" % line)
        kind = m.lastgroup
        end = m.end()
        if kind == "lp":
            if pending is not None and pending[1] == pos:
                # `name(`: the atom right before the parenthesis is a call
                cur.pop()
                stack.append((cur, pending[0], pos))
            else:
                stack.append((cur, None, pos))
            cur = []
            pending = None
        elif kind == "rp":
            if not stack:
                line = text.count("\n", 0, pos) + 1
                raise SkillSyntaxError("unbalanced ')' at line %d" % line)
            parent, name, _ = stack.pop()
            parent.append(Call(name, cur) if name is not None else cur)
            cur = parent
            pending = None
        elif kind == "atom":
            tok = m.group(kind)
            cur.append(int(tok) if _INT.match(tok) else tok)
            pending = (tok, end) if not _INT.match(tok) else None
        elif kind == "str":
            cur.append(_unescape(m.group(kind)[1:-1]))
            pending = None
        else:  # whitespace, comments, quote
            if kind != "q":
                pending = None
        pos = end
    if stack:
        line = text.count("\n", 0, stack[-1][2]) + 1
        raise SkillSyntaxError("unclosed '(' opened at line %d" % line)
    return top


def calls(items, names):
    """Yield every Call whose name is in `names`, searching nested items."""
    todo = list(reversed(items))
    while todo:
        it = todo.pop()
        if isinstance(it, Call):
            if it.name in names:
                yield it
            else:
                todo.extend(reversed(it.args))
        elif isinstance(it, list):
            todo.extend(reversed(it))


# ---------------------------------------------------------------------------
# 2. Display resource files (drf)
# ---------------------------------------------------------------------------


DRF_FORMS = (
    "drDefineDisplay",
    "drDefineColor",
    "drDefineStipple",
    "drDefineLineStyle",
    "drDefinePacket",
    "drDefinePacketAlias",
)
FILL_STYLES = ("outline", "solid", "X", "stipple", "outlineStipple")


def new_drf():
    return {
        "devices": [],
        "colors": {},  # device -> name -> {"rgb": (r, g, b), "blink": bool}
        "stipples": {},  # device -> name -> [[0/1, ...], ...] top row first
        "lines": {},  # device -> name -> {"size": int, "bits": [0/1, ...]}
        "packets": {},  # device -> name -> {stipple, line, fill, outline, fill_style}
        "aliases": {},  # device -> (first, second) as written -> True
    }


def _name(v):
    if isinstance(v, (str, int)) and not isinstance(v, bool):
        return str(v)
    return None


def _flag(v):
    if v == "t":
        return True
    if v == "nil":
        return False
    return None


def _bits(v):
    if isinstance(v, list) and v and all(b in (0, 1) and type(b) is int for b in v):
        return list(v)
    return None


def _parse_drf_record(form, rec):
    """Return (kind, device, name, value) or None when unreadable."""
    if not isinstance(rec, list) or not rec:
        return None
    dev = _name(rec[0])
    if dev is None:
        return None
    if form == "drDefineDisplay":
        # `( name )`, or `( name n n n )` with device numbers we do not use
        if all(type(v) is int for v in rec[1:]):
            return ("device", dev, None, None)
        return None
    if form == "drDefineColor":
        if len(rec) not in (5, 6):
            return None
        name = _name(rec[1])
        rgb = rec[2:5]
        if name is None or not all(type(c) is int and 0 <= c <= 255 for c in rgb):
            return None
        blink = False
        if len(rec) == 6:
            blink = _flag(rec[5])
            if blink is None:
                return None
        return ("colors", dev, name, {"rgb": tuple(rgb), "blink": blink})
    if form == "drDefineStipple":
        if len(rec) != 3 or not isinstance(rec[2], list) or not rec[2]:
            return None
        name = _name(rec[1])
        rows = [_bits(r) for r in rec[2]]
        if name is None or any(r is None for r in rows):
            return None
        return ("stipples", dev, name, rows)
    if form == "drDefineLineStyle":
        if len(rec) != 4 or type(rec[2]) is not int:
            return None
        name = _name(rec[1])
        bits = _bits(rec[3])
        if name is None or bits is None:
            return None
        return ("lines", dev, name, {"size": rec[2], "bits": bits})
    if form == "drDefinePacket":
        if len(rec) not in (6, 7):
            return None
        names = [_name(v) for v in rec[1:6]]
        if any(v is None for v in names):
            return None
        style = None
        if len(rec) == 7:
            style = _name(rec[6])
            if style is None:
                return None
        name, stipple, line, fill, outline = names
        return ("packets", dev, name, {"stipple": stipple, "line": line,
                                       "fill": fill, "outline": outline,
                                       "fill_style": style})
    if form == "drDefinePacketAlias":
        if len(rec) != 3:
            return None
        a, b = _name(rec[1]), _name(rec[2])
        if a is None or b is None:
            return None
        return ("aliases", dev, (a, b), True)
    return None


def read_drf(items, drf, stats):
    """Merge the drDefine... forms of one parsed drf into `drf`.

    Later definitions of the same (device, name) replace earlier ones, as
    when Cadence loads several drf files in order.
    """
    s = stats.setdefault("drf", {})
    recs = s.setdefault("records", {f: {"read": 0, "unreadable": 0} for f in DRF_FORMS})
    for it in items:
        if not (isinstance(it, Call) and it.name in DRF_FORMS):
            s["other_forms"] = s.get("other_forms", 0) + 1
            continue
        for rec in it.args:
            got = _parse_drf_record(it.name, rec)
            if got is None:
                recs[it.name]["unreadable"] += 1
                continue
            recs[it.name]["read"] += 1
            kind, dev, name, value = got
            if kind == "device":
                if dev not in drf["devices"]:
                    drf["devices"].append(dev)
                continue
            table = drf[kind].setdefault(dev, {})
            if name in table:
                s["overridden"] = s.get("overridden", 0) + 1
            table[name] = value


# ---------------------------------------------------------------------------
# 3. Technology files
# ---------------------------------------------------------------------------


TECH_FORMS = ("techDisplays", "techLayerPurposePriorities", "techLayers", "techPurposes")


def new_tech():
    return {
        "displays": {},  # (layer, purpose) -> {"packet", "visible", "selectable"}
        "priorities": [],  # (layer, purpose), lowest first
        "layer_numbers": {},  # layer number -> layer name
        "purpose_numbers": {},  # purpose number -> purpose name
    }


def _parse_tech_record(form, rec):
    if not isinstance(rec, list):
        return None
    if form == "techDisplays":
        if not 5 <= len(rec) <= 8:
            return None
        names = [_name(v) for v in rec[:3]]
        flags = [_flag(v) for v in rec[3:]]
        if any(v is None for v in names) or any(f is None for f in flags):
            return None
        return ((names[0], names[1]), {"packet": names[2], "visible": flags[0],
                                       "selectable": flags[1]})
    if form == "techLayerPurposePriorities":
        if len(rec) != 2:
            return None
        names = [_name(v) for v in rec]
        return None if None in names else (names[0], names[1])
    # techLayers and techPurposes: ( name number [abbreviation ...] )
    if len(rec) < 2 or type(rec[1]) is not int or _name(rec[0]) is None:
        return None
    return (rec[1], _name(rec[0]))


def read_tech(items, tech, stats):
    """Merge techDisplays, priorities, layers and purposes into `tech`.

    Several technology files are read in the order given; a later
    techDisplays entry for the same layer-purpose pair replaces the earlier
    one, and a pair keeps the place it first had in the priorities.
    Top-level sections holding none of these are skipped and counted.
    """
    s = stats.setdefault("tech", {})
    recs = s.setdefault("records", {f: {"read": 0, "unreadable": 0} for f in TECH_FORMS})
    seen = set(tech["priorities"])
    for it in items:
        found = list(calls([it], TECH_FORMS))
        if not found:
            s["sections_skipped"] = s.get("sections_skipped", 0) + 1
            continue
        for c in found:
            for rec in c.args:
                got = _parse_tech_record(c.name, rec)
                if got is None:
                    recs[c.name]["unreadable"] += 1
                    continue
                recs[c.name]["read"] += 1
                if c.name == "techDisplays":
                    if got[0] in tech["displays"]:
                        s["displays_overridden"] = s.get("displays_overridden", 0) + 1
                    tech["displays"][got[0]] = got[1]
                elif c.name == "techLayerPurposePriorities":
                    if got in seen:
                        s["priorities_repeated"] = s.get("priorities_repeated", 0) + 1
                    else:
                        seen.add(got)
                        tech["priorities"].append(got)
                elif c.name == "techLayers":
                    tech["layer_numbers"][got[0]] = got[1]
                else:
                    tech["purpose_numbers"][got[0]] = got[1]


# ---------------------------------------------------------------------------
# 4. Layer map files
# ---------------------------------------------------------------------------


MAX_EXPAND = 4096  # largest number of (L, D) pairs one layer map line may give


def _numbers(field):
    """`7`, `1,2`, `4-9` or `1,4-6` -> list of ints, or None."""
    out = []
    for part in field.split(","):
        m = re.fullmatch(r"(\d+)(?:-(\d+))?", part)
        if m is None:
            return None
        a = int(m.group(1))
        b = int(m.group(2)) if m.group(2) else a
        if b < a:
            return None
        out.extend(range(a, b + 1))
    return out


def _lpp_names(field, numbers):
    """A layer or purpose field: name, comma list of names, or a number."""
    out = []
    for part in field.split(","):
        if not part:
            return None
        if re.fullmatch(r"\d+", part):
            name = numbers.get(int(part))
            if name is None:
                return None
            part = name
        out.append(part)
    return out


def new_layermap():
    return {}  # (layer, purpose) -> [(L, D), ...] in file order


def read_layermap(text, tech, lmap, stats):
    """Read `layer purpose gdsLayer gdsDatatype ...` lines into `lmap`.

    `#` starts a comment. Columns after the fourth are ignored. GDS
    numbers may be ranges or comma lists; layer and purpose may be given
    by number when the technology file defines that number.
    """
    s = stats.setdefault("layermap", {"lines": 0, "unreadable": 0, "pairs": 0})
    for raw in text.splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        s["lines"] += 1
        f = line.split()
        if len(f) < 4:
            s["unreadable"] += 1
            continue
        layers = _lpp_names(f[0], tech["layer_numbers"])
        purposes = _lpp_names(f[1], tech["purpose_numbers"])
        nums_l = _numbers(f[2])
        nums_d = _numbers(f[3])
        if None in (layers, purposes, nums_l, nums_d) or \
                len(nums_l) * len(nums_d) > MAX_EXPAND:
            s["unreadable"] += 1
            continue
        for lay in layers:
            for pur in purposes:
                got = lmap.setdefault((lay, pur), [])
                for gl in nums_l:
                    for gd in nums_d:
                        if (gl, gd) not in got:
                            got.append((gl, gd))
                            s["pairs"] += 1


# ---------------------------------------------------------------------------
# 5. Conversion
# ---------------------------------------------------------------------------


# Names Virtuoso uses without a definition in the PDK's drf. `blank` and
# `solid` come from Cadence's default.drf (16x16, all empty and all full);
# `X` is built into the program and draws a 16x16 diagonal cross, written
# here from the screen measurement. When default.drf is
# given as the first --drf, its definitions win over these.
_X16 = ["".join("*" if c in (r, 15 - r) else "." for c in range(16)) for r in range(16)]
BUILTIN = {
    "stipple": {"blank": "none", "solid": "solid", "X": {"bitmap": _X16}},
    "line": {"solid": {"dash": "*"}},
}
MAX_BITMAP = 64
MAX_DASH = 32
MAX_WIDTH = 16

# What each fill style draws: (fill with the stipple, outline, cross).
# Measured in Virtuoso: `outline` draws no
# stipple, `stipple` no outline, `solid` fills and outlines, `X` draws the
# outline and a cross but no stipple. Fill style names are case-sensitive.
FILL_DRAWS = {
    "outline": (False, True, False),
    "solid": ("solid", True, False),
    "X": (False, True, True),
    "stipple": (True, False, False),
    "outlineStipple": (True, True, False),
}
DEFAULT_FILL_STYLE = "outlineStipple"

# Virtuoso does not define a packet whose fill style is unknown (names are
# case-sensitive) or whose stipple, line style, fill colour or outline
# colour is undefined; it draws such a packet as this one (drGetPacket
# after drLoadDrf). A packet without a fill style is
# outlineStipple.
INVALID_PACKET = {"stipple": "blank", "line": "solid", "fill": "white",
                  "outline": "yellow", "fill_style": "outline"}
FALLBACK_RGB = {"white": "#ffffff", "yellow": "#ffff00"}


def _hex(rgb):
    return "#%02x%02x%02x" % rgb


class _Counter:
    """Counts kept while building the tables of one device."""

    def __init__(self):
        self.undefined = {k: {"builtin": set(), "other": set()}
                          for k in ("packet", "stipple", "line", "color")}
        self.references = {k: {"builtin": 0, "other": 0}
                           for k in ("packet", "stipple", "line", "color")}
        self.builtin_uses = {}
        self.issues = {}  # kind -> number of definitions
        self.notes = {}  # kind -> number of definitions

    def undefined_name(self, kind, name, builtin):
        src = "builtin" if builtin else "other"
        self.undefined[kind][src].add(name)
        self.references[kind][src] += 1
        if builtin:
            key = "%s:%s" % (kind, name)
            self.builtin_uses[key] = self.builtin_uses.get(key, 0) + 1

    def issue(self, kind):
        self.issues[kind] = self.issues.get(kind, 0) + 1

    def note(self, kind):
        self.notes[kind] = self.notes.get(kind, 0) + 1


def _tables(drf, dev, cnt):
    """Build colors, patterns, lines and styles for one device.

    Returns the four tables and, per style name, the set of issue kinds
    and whether it references a non-builtin undefined name.
    """
    colors_d = drf["colors"].get(dev, {})
    stip_d = drf["stipples"].get(dev, {})
    lines_d = drf["lines"].get(dev, {})
    pack_d = drf["packets"].get(dev, {})

    colors = {}
    for name, c in colors_d.items():
        colors[name] = {"rgb": _hex(c["rgb"]), "blink": True} if c["blink"] else _hex(c["rgb"])

    patterns, bad_pattern = {}, {}
    for name, rows in stip_d.items():
        w = len(rows[0])
        if any(len(r) != w for r in rows):
            bad_pattern[name] = "stipple_ragged"
        elif not (len(rows) <= MAX_BITMAP and w <= MAX_BITMAP):
            bad_pattern[name] = "stipple_too_large"
        else:
            patterns[name] = {"bitmap": ["".join("*" if b else "." for b in r) for r in rows]}
            continue
        cnt.issue(bad_pattern[name])

    lines, widths, bad_line = {}, {}, {}
    for name, ls in lines_d.items():
        bits, size = ls["bits"], ls["size"]
        if len(bits) > MAX_DASH:
            bad_line[name] = "dash_too_long"
            cnt.issue("dash_too_long")
        else:
            lines[name] = {"dash": "".join("*" if b else "." for b in bits)}
        if size > MAX_WIDTH:
            cnt.issue("line_too_wide")
            size = MAX_WIDTH
        elif size <= 0:
            cnt.note("line_size_zero_as_1")
            size = 1
        widths[name] = size

    def color(name):
        if name in colors:
            return name
        cnt.undefined_name("color", name, False)
        return None

    def stipple(name):
        if name in patterns:
            return name, None
        if name in bad_pattern:
            return None, bad_pattern[name]
        if name in BUILTIN["stipple"]:
            cnt.undefined_name("stipple", name, True)
            return BUILTIN["stipple"][name], None
        cnt.undefined_name("stipple", name, False)
        return None, None

    def line(name):
        if name in lines:
            return name, widths[name], None
        if name in bad_line:
            return None, widths[name], bad_line[name]
        if name in BUILTIN["line"]:
            cnt.undefined_name("line", name, True)
            return BUILTIN["line"][name], 1, None
        cnt.undefined_name("line", name, False)
        return None, None, None

    def invalid_reason(p):
        if p["fill_style"] is not None and p["fill_style"] not in FILL_DRAWS:
            return "fill_style_unknown"
        if p["stipple"] not in stip_d and p["stipple"] not in BUILTIN["stipple"]:
            return "stipple_undefined"
        if p["line"] not in lines_d and p["line"] not in BUILTIN["line"]:
            return "line_undefined"
        if p["fill"] not in colors_d or p["outline"] not in colors_d:
            return "color_undefined"
        return None

    styles, info = {}, {}
    for name, p in pack_d.items():
        issues = set()
        other_before = sum(r["other"] for r in cnt.references.values())
        fill_c, frame_c = color(p["fill"]), color(p["outline"])
        pat, pat_issue = stipple(p["stipple"])
        ln, width, ln_issue = line(p["line"])
        reason = invalid_reason(p)
        if reason is not None:
            # Virtuoso replaces the whole packet; draw what it draws
            cnt.note("packet_invalid_" + reason)
            yellow = INVALID_PACKET["outline"]
            frame = yellow if yellow in colors else FALLBACK_RGB[yellow]
            styles[name] = {"fill": None, "frame": frame, "line": BUILTIN["line"]["solid"]
                            if "solid" not in lines else "solid"}
            other_after = sum(r["other"] for r in cnt.references.values())
            info[name] = (issues, other_after > other_before)
            continue
        fs = p["fill_style"]
        if fs is None:
            cnt.note("fill_style_missing_as_" + DEFAULT_FILL_STYLE)
            fs = DEFAULT_FILL_STYLE
        draws_fill, draws_frame, draws_cross = FILL_DRAWS[fs]
        st = {}
        if draws_fill:
            if fill_c is not None:
                st["fill"] = fill_c
            if draws_fill == "solid":
                st["pattern"] = "solid"
            else:
                if isinstance(pat, dict):
                    # a built-in bitmap (X): put it in the table once, by its name
                    patterns.setdefault(p["stipple"], pat)
                    pat = p["stipple"]
                if pat is not None:
                    st["pattern"] = pat
                if pat_issue:
                    issues.add(pat_issue)
        else:
            st["fill"] = None
        if draws_frame:
            if frame_c is not None:
                st["frame"] = frame_c
            if ln is not None:
                st["line"] = ln
            if ln_issue:
                issues.add(ln_issue)
            if width is not None and width != 1:
                st["width"] = width
                dash = lines[ln]["dash"] if isinstance(ln, str) else (ln or {}).get("dash", "*")
                if "." in dash:
                    # Virtuoso does not stretch dashes with the width (drf report R3)
                    st["dash_scale"] = False
        else:
            st["frame"] = None
        if draws_cross:
            # Virtuoso draws the diagonals in the fill colour (drf report R1); `true` is the
            # frame colour
            st["cross"] = fill_c if fill_c is not None and fill_c != frame_c else True
        if st.get("fill") is not None and st.get("fill") == st.get("frame"):
            st["color"] = st.pop("fill")
            del st["frame"]
        styles[name] = st
        other_after = sum(r["other"] for r in cnt.references.values())
        info[name] = (issues, other_after > other_before)

    aliases = drf["aliases"].get(dev, {})
    for a, b in aliases:
        if (a in pack_d) == (b in pack_d):
            if a in pack_d:
                cnt.issue("alias_ambiguous")
            else:
                cnt.undefined_name("packet", a, False)
            continue
        target, alias = (a, b) if a in pack_d else (b, a)
        if alias in styles:
            cnt.issue("alias_ambiguous")
            continue
        styles[alias] = {"style": target}
        info[alias] = info[target]
    return colors, patterns, lines, styles, info


def _diff(main, other):
    """Entries of `other` that are missing from `main` or differ."""
    return {k: v for k, v in other.items() if main.get(k) != v}


def convert(drf, tech, lmap, device, print_device, stats, origin, names=None):
    """Build the styles document; fill coverage counts into `stats`.

    When `names` is a dict, the undefined names are put there too; they
    never go into `stats`.
    """
    cnt = _Counter()
    colors, patterns, lines, styles, info = _tables(drf, device, cnt)

    prio = {lpp: i + 1 for i, lpp in enumerate(tech["priorities"])}
    cov = {"lpp": 0, "lpp_mapped": 0, "entries": 0, "entries_styled": 0,
           "lpp_without_priority": 0}
    entry_issues = {}
    used_packets, used_with_other = set(), set()
    seen_ld = {}
    layers = []
    for lpp, d in tech["displays"].items():
        cov["lpp"] += 1
        lds = lmap.get(lpp)
        if not lds:
            continue
        cov["lpp_mapped"] += 1
        pk = d["packet"]
        style = pk if pk in styles else None
        if style is None:
            cnt.undefined_name("packet", pk, False)
            issues = set()
        else:
            issues, has_other = info[style]
            used_packets.add(style)
            if has_other:
                used_with_other.add(style)
        if lpp not in prio:
            cov["lpp_without_priority"] += 1
        for gl, gd in lds:
            k = seen_ld.get((gl, gd), 0) + 1
            seen_ld[(gl, gd)] = k
            e = {}
            if k > 1:
                e["id"] = "%d/%d#%d" % (gl, gd, k)
            e["source"] = {"ld": [gl, gd]}
            e["name"] = "%s.%s" % lpp
            if style is not None:
                e["style"] = style
            if not d["visible"]:
                e["visible"] = False
            if not d["selectable"]:
                e["selectable"] = False
            e["order"] = prio.get(lpp, 0)
            layers.append(e)
            cov["entries"] += 1
            if style is not None:
                cov["entries_styled"] += 1
            for kind in issues:
                entry_issues[kind] = entry_issues.get(kind, 0) + 1
    cov["used_packets"] = len(used_packets)
    cov["used_packets_with_other_undefined"] = len(used_with_other)

    doc = {"format": FORMAT, "origin": origin, "base": "dark",
           "colors": colors, "patterns": patterns, "lines": lines,
           "styles": styles, "layers": layers}
    if print_device is not None:
        pc, pp, pl, ps, _ = _tables(drf, print_device, _Counter())
        var = {"colors": _diff(colors, pc), "patterns": _diff(patterns, pp),
               "lines": _diff(lines, pl), "styles": _diff(styles, ps)}
        doc["variants"] = {"print": {k: v for k, v in var.items() if v}}

    devices = set(drf["devices"])
    for kind in ("colors", "stipples", "lines", "packets", "aliases"):
        devices.update(drf[kind])
    stats["devices_not_converted"] = len(devices - {device, print_device})
    stats["device_found"] = device in devices
    stats["coverage"] = cov
    stats["undefined"] = {
        k: {"names_builtin": len(v["builtin"]), "names_other": len(v["other"]),
            "references_builtin": cnt.references[k]["builtin"],
            "references_other": cnt.references[k]["other"]}
        for k, v in cnt.undefined.items()}
    stats["builtin_uses"] = dict(sorted(cnt.builtin_uses.items()))
    stats["inexpressible"] = {
        k: {"definitions": cnt.issues.get(k, 0), "entries": entry_issues.get(k, 0)}
        for k in sorted(set(cnt.issues) | set(entry_issues))}
    stats["assumptions"] = dict(sorted(cnt.notes.items()))
    stats["summary"] = _summary(drf, device)
    if names is not None:
        for k, v in cnt.undefined.items():
            names[k] = {src: set(vals) for src, vals in v.items() if vals}
    return doc


def _summary(drf, dev):
    """Counts of the main device's definitions, comparable with a hand count."""
    colors = drf["colors"].get(dev, {})
    stips = drf["stipples"].get(dev, {})
    lines = drf["lines"].get(dev, {})
    packs = drf["packets"].get(dev, {})
    blink = {n for n, c in colors.items() if c["blink"]}
    by_style = {}
    for p in packs.values():
        k = p["fill_style"] if p["fill_style"] is not None else "(none)"
        by_style[k] = by_style.get(k, 0) + 1

    def rng(vals):
        vals = list(vals)
        return [min(vals), max(vals)] if vals else None

    return {
        "devices": len(drf["devices"]),
        "colors": len(colors),
        "colors_blink": len(blink),
        "stipples": len(stips),
        "stipple_width": rng(len(r[0]) for r in stips.values()),
        "stipple_height": rng(len(r) for r in stips.values()),
        "stipples_not_square": sum(1 for r in stips.values() if len(r) != len(r[0])),
        "line_styles": len(lines),
        "line_size": rng(ls["size"] for ls in lines.values()),
        "dash_length": rng(len(ls["bits"]) for ls in lines.values()),
        "packets": len(packs),
        "packets_by_fill_style": dict(sorted(by_style.items())),
        "packets_fill_ne_outline": sum(1 for p in packs.values() if p["fill"] != p["outline"]),
        "packets_using_blink": sum(1 for p in packs.values()
                                   if p["fill"] in blink or p["outline"] in blink),
        "aliases": len(drf["aliases"].get(dev, {})),
    }


# ---------------------------------------------------------------------------
# 6. Command line
# ---------------------------------------------------------------------------


def _read_text(path, stats):
    with open(path, "rb") as f:
        data = f.read()
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        stats["inputs"]["files_not_utf8"] = stats["inputs"].get("files_not_utf8", 0) + 1
        return data.decode("latin-1")


def _j(v):
    return json.dumps(v, ensure_ascii=False)


def dump_styles(doc):
    """JSON text with one table entry or one layer entry per line."""
    out = ["{"]
    keys = list(doc)
    for i, k in enumerate(keys):
        v = doc[k]
        end = "," if i < len(keys) - 1 else ""
        if k in ("colors", "patterns", "lines", "styles") and v:
            out.append("  %s: {" % _j(k))
            names = list(v)
            for j, name in enumerate(names):
                sep = "," if j < len(names) - 1 else ""
                out.append("    %s: %s%s" % (_j(name), _j(v[name]), sep))
            out.append("  }" + end)
        elif k == "layers" and v:
            out.append("  %s: [" % _j(k))
            for j, e in enumerate(v):
                sep = "," if j < len(v) - 1 else ""
                out.append("    %s%s" % (_j(e), sep))
            out.append("  ]" + end)
        else:
            body = json.dumps(v, ensure_ascii=False, indent=2).replace("\n", "\n  ")
            out.append("  %s: %s%s" % (_j(k), body, end))
    out.append("}")
    return "\n".join(out) + "\n"


def main(argv=None):
    ap = argparse.ArgumentParser(
        prog=TOOL,
        description="Convert Virtuoso display resources (drf) to %s." % FORMAT)
    ap.add_argument("--drf", action="append", required=True, metavar="FILE",
                    help="display resource file; repeat in Cadence load order, "
                         "Cadence's default.drf first")
    ap.add_argument("--tech", action="append", default=[], metavar="FILE",
                    help="technology file, ASCII; repeat when libraries reference others")
    ap.add_argument("--layermap", action="append", default=[], metavar="FILE",
                    help="layer map: layer purpose gdsLayer gdsDatatype")
    ap.add_argument("--device", default="display",
                    help="display device for the main styles (default: display)")
    ap.add_argument("--print-device", metavar="DEVICE",
                    help="device to write as the print variant, e.g. psb")
    ap.add_argument("-o", "--output", required=True, metavar="FILE",
                    help="styles file to write")
    ap.add_argument("--report", metavar="FILE",
                    help="write counts (no names, no paths) as JSON")
    ap.add_argument("--verbose", action="store_true",
                    help="list undefined names on stderr; names may be confidential")
    args = ap.parse_args(argv)

    t0 = time.monotonic()
    stats = {"format": REPORT_FORMAT, "tool": "%s %s" % (TOOL, VERSION),
             "inputs": {"drf": len(args.drf), "tech": len(args.tech),
                        "layermap": len(args.layermap)}}
    drf, tech, lmap = new_drf(), new_tech(), new_layermap()
    step = None
    try:
        for i, path in enumerate(args.drf, 1):
            step = "--drf #%d" % i
            read_drf(read_skill(_read_text(path, stats)), drf, stats)
        for i, path in enumerate(args.tech, 1):
            step = "--tech #%d" % i
            read_tech(read_skill(_read_text(path, stats)), tech, stats)
        for i, path in enumerate(args.layermap, 1):
            step = "--layermap #%d" % i
            read_layermap(_read_text(path, stats), tech, lmap, stats)
    except OSError as e:
        # the message would carry the path; give only the reason
        msg = "cannot read %s: %s" % (step, e.strerror or type(e).__name__)
        return _fail(msg, stats, args.report)
    except SkillSyntaxError as e:
        return _fail("%s: %s" % (step, e), stats, args.report)
    stats.setdefault("tech", {"records": {f: {"read": 0, "unreadable": 0} for f in TECH_FORMS}})
    stats.setdefault("layermap", {"lines": 0, "unreadable": 0, "pairs": 0})

    origin = {"from": [os.path.basename(p) for p in args.drf + args.tech + args.layermap],
              "tool": "%s %s" % (TOOL, VERSION)}
    names = {} if args.verbose else None
    doc = convert(drf, tech, lmap, args.device, args.print_device, stats, origin, names)
    stats["seconds"] = round(time.monotonic() - t0, 3)

    with open(args.output, "w", encoding="utf-8", newline="\n") as f:
        f.write(dump_styles(doc))
    if args.report:
        with open(args.report, "w", encoding="utf-8", newline="\n") as f:
            json.dump(stats, f, ensure_ascii=False, indent=2)
            f.write("\n")
    if names:
        for kind, srcs in sorted(names.items()):
            for src, vals in sorted(srcs.items()):
                for v in sorted(vals):
                    print("undefined %s (%s): %s" % (kind, src, v), file=sys.stderr)
    return 0


def _fail(msg, stats, report):
    print("error: " + msg, file=sys.stderr)
    if report:
        stats["error"] = msg
        with open(report, "w", encoding="utf-8", newline="\n") as f:
            json.dump(stats, f, ensure_ascii=False, indent=2)
            f.write("\n")
    return 1


if __name__ == "__main__":
    sys.exit(main())
