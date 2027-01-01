#!/usr/bin/env python3
"""Build the Laylark site into site/dist/. Python standard library only.

    python site/build.py                 # write site/dist/ (local draft preview)
    python site/build.py --publish       # publish mode (no noindex, no draft tag, public footer)
    python site/build.py --out DIR       # write elsewhere
    python site/build.py --check         # check the sources only; run nothing, write nothing
    python site/build.py --status        # how far each language is: translated, missing, stale
    python site/build.py --incubating    # also build the languages not yet published
    python site/build.py --base-url URL  # absolute addresses in llms.txt (default: relative)

Builds require Python 3.11+, the Laylark 0.2 CLI and the matching Wasm module.

The site follows RNL's (https://github.com/rich-netlist/rnl, site/): English is the source
language. Each text to translate in site/src is a group <en>...</en>, in HTML text, attribute
values and script strings alike; its translations are in the catalogs of site/i18n/<lang>/site/,
one for each source file (index.html.json, assets/site.js.json, timeline.json.json...), keyed by
the English. The registry site/i18n/languages.json lists the languages, their fonts, the width
below which the top bar's links become a menu, and the English of the shared messages, whose
translations are in site/i18n/<lang>/site/messages.json. scripts/site_i18n.py holds the
machinery. A text without a translation shows in English, and a page less than 80% translated
is shown in English, under a notice. The build checks that
- every group ends in its English, with no translation beside it (scripts/migrate_site.py moves
  one into the catalogs), and no stray or nested language tags;
- the catalogs are well formed: placeholders and elements as in the English;
- the English pages have no Chinese characters, and no page has content marked (lang=) as in
  another language than its own or English, apart from the names of the languages.
See site/README.md.
"""
import argparse
from pathlib import Path
import struct
import subprocess
import tempfile
import html
import json
import os
import re
import shutil
import sys
import time
import tomllib
from fractions import Fraction
from urllib.parse import urlencode

SITE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(SITE)
SRC = os.path.join(SITE, "src")
EXAMPLES = os.path.join(SRC, "examples")
BRAND = os.path.join(REPO, "brand")
LOGO_LYK = os.path.join(SRC, "laylark-logo.lyk")
LOGO_STYLES = os.path.join(BRAND, "laylark-logo.styles.json")
SPEC_DIR = os.path.join(REPO, "docs", "spec")
BUILTINS_PYI = os.path.join(SPEC_DIR, "laylark_builtins.pyi")
CASES = Path(SRC) / "cases"
sys.path.insert(0, os.path.join(SITE, "scripts"))
from site_i18n import LANGUAGES as I18N, SHOWN_IN_ENGLISH_BELOW, REPO_URL  # noqa: E402
import spec_md  # noqa: E402
import artifacts  # noqa: E402
from viewer_stage import WasmError, stage_viewer  # noqa: E402

# page id, file, the shared message of its label in the top bar (None: not in the top bar; the
# timeline is reached from the end of the homepage's short timeline, as on RNL's site)
PAGES = [
    ("index", "index.html", "intro"),
    ("language", "language.html", "language"),
    ("gallery", "gallery.html", "gallery"),
    ("benchmarks", "benchmarks.html", "benchmarks"),
    ("tools", "tools.html", "tools"),
    ("agents", "agents.html", "agents"),
    ("timeline", "timeline.html", None),
]
LAYOUT = "_layout.html"
ANALYTICS_BEACON = '<meta name="laylark-analytics" content="pageview">'
# the scripts every page loads, whose texts are counted with the page's
SCRIPTS = ("assets/languages.js", "assets/site.js")
# the data files whose texts are translated in the catalog named after them
DATA = ("timeline.json", "cases.json", "spec.json")
# the homepage shows this many of the latest milestones; timeline.html has all of them
HOME_ENTRIES = 3
# the shared messages that no language translates: the notices about translation itself
NOTICE_MESSAGES = ("not_translated", "partly_translated", "help_translate", "ai_translated", "report_issue")


class BuildError(Exception):
    pass


# ---- languages: checks ------------------------------------------------------------------

CJK = re.compile("[%s]" % "".join("%s-%s" % (chr(a), chr(b)) for a, b in
                                  [(0x3000, 0x303F), (0x3400, 0x9FFF), (0xF900, 0xFAFF), (0xFF00, 0xFFEF)]))
# An element marked as written in some language, with none inside: its name, the language and its content
MARKED = re.compile(r"<(\w+)\b[^>]*?\blang=\"([^\"]*)\"[^>]*>((?:(?!\blang=\").)*?)</\1>", re.S)
LANG_ATTRIBUTE = re.compile(r"\blang=\"([^\"]*)\"")


def _line_of(text, pos):
    return text.count("\n", 0, pos) + 1


def _blank(m):
    return re.sub(r"[^\n]", " ", m.group(0))


def check_leaks(text, name, code):
    """A page in one language has no content marked as written in another, apart from the names of
    the languages, and an English page no Chinese characters: content for one language only must be
    in its blocks (scripts/site_i18n.py). From RNL's site/build.py."""
    names = {locale["html_lang"]: locale["name"] for locale in I18N.locales.values()}

    def language_name(m):
        return m.group(2) in names and re.sub(r"<[^>]*>|✓", "", m.group(3)).strip() == names[m.group(2)]
    masked = MARKED.sub(lambda m: _blank(m) if language_name(m) else m.group(0), text)
    lines = masked.split("\n")
    errors = []
    if name.split(" ")[0].endswith(".html"):
        allowed = {I18N.locales[code]["html_lang"], I18N.locales[I18N.default]["html_lang"]}
        for m in LANG_ATTRIBUTE.finditer(masked):
            if m.group(1) in names and m.group(1) not in allowed:
                n = _line_of(masked, m.start())
                errors.append("%s:%d: content marked lang=\"%s\" on a page in another language: %s"
                              % (name, n, m.group(1), lines[n - 1].strip()[:100]))
    if code == I18N.default:
        bad = sorted({_line_of(masked, m.start()) for m in CJK.finditer(masked)})
        errors += ["%s:%d: Chinese text on an English page: %s" % (name, n, lines[n - 1].strip()[:100]) for n in bad]
    return errors


def translations_beside(value, path):
    """The places in `value`, the data of a JSON source, of the dictionaries with a translation
    beside their English."""
    if isinstance(value, dict):
        if isinstance(value.get(I18N.default), str):
            return [path] if set(value) - {I18N.default} else []
        return [found for key, v in value.items() for found in translations_beside(v, f"{path}.{key}")]
    if isinstance(value, list):
        return [found for i, v in enumerate(value)
                for found in translations_beside(v, f"{path}[{v.get('id', i) if isinstance(v, dict) else i}]")]
    return []


def data_texts(value):
    """The English of every {"en": ...} in a JSON source, in order."""
    if isinstance(value, dict):
        if isinstance(value.get(I18N.default), str):
            return [value[I18N.default]]
        return [t for v in value.values() for t in data_texts(v)]
    if isinstance(value, list):
        return [t for v in value for t in data_texts(v)]
    return []


def read_src(path):
    with open(os.path.join(SRC, *path.split("/")), encoding="utf-8") as f:
        return f.read()


def text_sources():
    """{path under src: text} of the files whose texts are groups: the pages, the layout, the scripts."""
    files = {file: read_src(file) for _, file, _ in PAGES}
    files[LAYOUT] = read_src(LAYOUT)
    for path in SCRIPTS:
        files[path] = read_src(path)
    return files


def check_texts():
    """The checks of the sources that need no CLI run; raises BuildError with all it finds."""
    files = text_sources()
    errors = []
    for path, text in files.items():
        errors += I18N.errors(text, "src/" + path)
        if any(len(I18N.parts(m.group())[0]) > 1 for m in I18N.group.finditer(text)):
            errors.append(f"src/{path}: a translation written beside the English: translations go into "
                          f"i18n/<lang>/site/{path}.json; python site/scripts/migrate_site.py moves them there")
        errors += [e for code in I18N.codes for e in I18N.catalog_errors(code, path)]
    for name in DATA:
        data = json.loads(read_src(name))
        errors += [f"{where}: a translation written beside the English: translations go into "
                   f"i18n/<lang>/site/{name}.json, keyed by the English" for where in translations_beside(data, "src/" + name)]
        errors += [e for code in I18N.codes for e in I18N.catalog_errors(code, name)]
    errors += [f"i18n/languages.json: the shared messages of {code} written in the registry: translations go into "
               f"i18n/{code}/site/messages.json" for code, entry in I18N.entries.items()
               if code != I18N.default and entry.get("messages")]
    for _, file, _ in PAGES:
        if files[file].count("{{translation-notice}}") != 1:
            errors.append(f"src/{file} needs exactly one {{{{translation-notice}}}} marker, after its hero")
    if files[LAYOUT].count("</header>{{ai-translation-notice}}") != 1:
        errors.append(f"src/{LAYOUT} needs exactly one {{{{ai-translation-notice}}}} marker, right after its top bar")
    # a catalog without its source file is left over from a renamed or deleted file
    sources = set(files) | set(DATA) | {"messages"}
    for code in I18N.codes:
        for folder in I18N.catalogs:
            base = folder / code / "site"
            if base.is_dir():
                for cat in base.rglob("*.json"):
                    rel = cat.relative_to(base).as_posix()[:-5]
                    if rel not in sources:
                        errors.append(f"i18n/{code}/site/{rel}.json: a catalog of no source file")
    if errors:
        raise BuildError("\n".join(errors))
    return files


def status():
    """{language: [(source, translated, total, missing keys, stale keys)]} of every language but English."""
    files = text_sources()
    keys = {path: I18N.keys(text) for path, text in files.items()}
    for name in DATA:
        keys[name] = [" ".join(t.split()) for t in data_texts(json.loads(read_src(name)))]
    # the notices about translation are in English in every language, as on RNL's site
    keys["messages"] = [k for k in I18N.locales[I18N.default]["messages"] if k not in NOTICE_MESSAGES]
    report = {}
    for code in I18N.codes:
        if code == I18N.default:
            continue
        rows = []
        for path, wanted in keys.items():
            cat = I18N.catalog(code, path)
            have = {k for k, v in cat.items() if isinstance(v, str)}
            unique = list(dict.fromkeys(wanted))
            missing = [k for k in unique if k not in have]
            stale = [k for k in cat if k not in set(unique)]
            rows.append((path, len(unique) - len(missing), len(unique), missing, stale))
        report[code] = rows
    return report


EXPECTED_ERRORS = {
    "arghash": "E11-8", "bareannot": "E1-5", "boxshrink": "E6-8",
    "classbody": "E1-6", "entrydbu": "E5-4", "flatarray": "E8-10",
    "float": "E2-8", "geomentry": "E5-5", "notech": "E18-7",
    "numtoint": "E2-2", "offgrid": "E8-1", "sysconst": "E3-12",
}


class Toolchain:
    def __init__(self, binary=None):
        target = Path(REPO) / "impl/target/release"
        name = "laylark.exe" if os.name == "nt" else "laylark"
        cli = binary or os.getenv("LAYLARK_BIN") or (
            target / name if (target / name).is_file() else name)
        self.binary = shutil.which(str(cli))
        if not self.binary:
            raise BuildError("Laylark 0.2 CLI missing, set --laylark-bin or LAYLARK_BIN")
        self.runs = {}
        self.case_runs = {}

    def evaluate(self, args, expected=None):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "delivery"
            record = Path(tmp) / "layout.llrc"

            def invoke(command, *options, negative=False):
                proc = subprocess.run([self.binary, command, *options, "--json"],
                                      capture_output=True, text=True, encoding="utf-8")
                if proc.returncode and not negative:
                    raise BuildError(f"{command} {args}: {proc.stderr}")
                events = [json.loads(line) for line in proc.stdout.splitlines()]
                if negative:
                    errors = [e.get("diagnostic", {}).get("code") for e in events if e["type"] == "diag"]
                    if proc.returncode != 1 or errors[:1] != [expected]:
                        raise BuildError(f"{args}: expected {expected}, got {proc.stderr}")
                return proc.stderr.strip(), [e["message"] for e in events if e["type"] == "progress"]

            err, log = invoke("build", *args, "--out-dir", out, "--record", record,
                              negative=bool(expected))
            if expected:
                return dict(error=err, log=log, view=None)
            invoke("check", *args)
            invoke("assert", out / "layout.gds", out / "check-evidence.json",
                   "--check-level", "full", "--out", out / "check-report.json")
            return dict(error=None, log=log, **artifacts.read_build(out, record))

    def run(self, key, path, entry=None, expect_error=False):
        args = [path]
        if entry:
            args.extend(["--entry", entry])
        if key == "stdlib_check":
            args.extend(["--mount", f"cells={CASES / 'lib'}"])
        result = self.evaluate(args, EXPECTED_ERRORS[key.removesuffix(".err")] if expect_error else None)
        result.update(file=os.path.basename(path), source=Path(path).read_text(encoding="utf-8"))
        self.runs[key] = result
        return result

    def run_brand_logo(self):
        """Evaluate site/src/laylark-logo.lyk for official_logo (Hero) and official_small (topbar/favicon)."""
        for entry in ("official_logo", "official_small"):
            rec = self.run(f"brand:{entry}", LOGO_LYK, entry=entry)
            if not rec.get("bbox"):
                raise BuildError(f"{LOGO_LYK} ({entry}): expected explicit set_bbox canvas")

    def run_examples(self):
        """Every file in src/examples: NAME.lyk, or NAME.zh.lyk with NAME.en.lyk (the same code,
        comments in each language), or NAME.err.lyk (expected to fail). An example with
        several @entry runs once per entry, as NAME@ENTRY."""
        names = sorted(f for f in os.listdir(EXAMPLES) if f.endswith(".lyk"))
        for f in names:
            stem = f[:-4]
            path = os.path.join(EXAMPLES, f)
            with open(path, encoding="utf-8") as fh:
                text = fh.read()
            entries = re.findall(r"^@entry\([^)]*\)\s*\ndef\s+(\w+)\(", text, re.M)
            err = stem.endswith(".err")
            if len(entries) > 1:
                for e in entries:
                    self.run(f"{stem}@{e}", path, entry=e)
            else:
                self.run(stem, path, expect_error=err)
        for f in names:
            if f.endswith(".zh.lyk"):
                other = f[:-7] + ".en.lyk"
                if other not in names:
                    raise BuildError(f"examples: {f} has no {other}")
                a = _strip_comments(self.runs[f[:-4]]["source"])
                b = _strip_comments(self.runs[other[:-4]]["source"])
                if a != b:
                    raise BuildError(f"examples: {f} and {other} differ in more than comments")

    def build_viewer(self, out, wasm=None):
        out = Path(out)
        target = Path(REPO) / "impl/target/wasm32-unknown-unknown"
        binary = wasm or os.getenv("LAYLARK_WASM")
        candidates = [Path(binary)] if binary else [
            target / mode / "laylark_wasm.wasm" for mode in ("wasm", "release")]
        module = next((p for p in candidates if p.is_file()), None)
        if not module:
            raise BuildError("Laylark Wasm missing, set --wasm or LAYLARK_WASM")
        try:
            stage_viewer(Path(REPO), out, module)
        except WasmError as exc:
            raise BuildError(str(exc)) from exc
        _clean_exported_viewer_comments(out)
        files = {p.relative_to(CASES).as_posix(): p.read_text(encoding="utf-8")
                 for p in sorted(CASES.rglob("*")) if p.suffix in (".lyk", ".spi")}
        config = json.loads((CASES / "eval-config.json").read_bytes())
        scenes = {}
        for case in json.loads(read_src("cases.json")):
            entry = case["entry"]
            config["entry_name"] = entry
            files["eval-config.json"] = json.dumps(config, indent=2) + "\n"
            with tempfile.TemporaryDirectory() as tmp:
                for path, text in files.items():
                    dest = Path(tmp) / path
                    dest.parent.mkdir(exist_ok=True, parents=True)
                    dest.write_text(text, encoding="utf-8", newline="\n")
                result = self.evaluate(["--config", Path(tmp) / "eval-config.json"])
            counts = result["checks"]
            if (counts["violation"] or counts["unchecked"] or
                    (entry.endswith("_ota2") and counts["satisfied"] != 25) or
                    (entry.endswith("_inv") and counts["satisfied"] != 8)):
                raise BuildError(f"{entry}: unexpected assertion counts {result['checks']}")
            pdk = case["pdk"]
            style = next((Path(REPO) / "examples/open-pdk" / pdk).glob("*/display/*.styles.json"))
            doc = json.loads(style.read_bytes())
            scenes[case["project"], entry] = result["view"], doc
            self.case_runs[case["id"]] = dict(**result, style=doc, case=case)
            payload = dict(files=files, style=doc)
            (out / "cases" / (case["id"] + ".json")).write_text(
                json.dumps(payload, ensure_ascii=False), encoding="utf-8")
        return scenes


def _clean_exported_viewer_comments(viewer_out):
    """Strip development references from staged viewer comments in both modes."""
    for dirpath, _, filenames in os.walk(viewer_out):
        for fn in filenames:
            if not fn.endswith((".js", ".mjs")):
                continue
            fp = os.path.join(dirpath, fn)
            with open(fp, encoding="utf-8") as f:
                src = f.read()
            lines = src.splitlines(keepends=True)
            changed = False
            out_lines = []
            for ln in lines:
                stripped = ln.lstrip()
                if stripped.startswith(("//", "*", "/*")):
                    new_ln = re.sub(r",\s*pm/tickets/[^\s)]+", "", ln)
                    new_ln = re.sub(r",\s*ruling\s+9\.\d+", "", new_ln)
                    new_ln = re.sub(r"\s*\(docs/design/[^)]*\)", "", new_ln)
                    new_ln = re.sub(r"\bdocs/design/[^\s;,)]+(?:\s+[\d.]+)?", "layer-styles specification", new_ln)
                    if new_ln != ln:
                        changed = True
                        ln = new_ln
                out_lines.append(ln)
            if changed:
                with open(fp, "w", encoding="utf-8", newline="\n") as f:
                    f.write("".join(out_lines))


def _strip_comments(src):
    """The code of a file without its # comments and trailing blanks, line by line."""
    lines = []
    for line in src.split("\n"):
        code = re.sub(r"\s*#[^\"']*$", "", line)
        lines.append(code.rstrip())
    return lines


# ---- code, layouts and figures ----------------------------------------------------------

_KW = set(("and as assert break class continue def elif else for from if import in is "
           "lambda load not or pass return while").split())
_CONST = {"True", "False", "None", "ABSTRACT", "DBU", "GRID"}
_BUILTIN = set((
    "abs all any bool bytes dict enumerate fail hash int len list max min num print range repr "
    "reversed set sorted str tuple type zip "
    "floor ceil round trunc sqrt_floor sqrt_ceil fixed_num_str "
    "place box polygon path text texts region layer layer_map gds_file tech pin anchor "
    "obstruction device netlist set_bbox name_num name_layer arg_hash "
    "connectivity connect derive_layer layer_and layer_or layer_not layer_grow layer_shrink "
    "chip_bounds grid_sites sel waiver BaseTech um nm mm "
    "boundary_rec path_rec text_rec box_rec node_rec "
    "assert_keepout assert_width assert_space assert_enclosure assert_area assert_symmetric "
    "assert_inside_ring assert_isolated assert_connected assert_param_match assert_count "
    "Layer Shape Box Polygon Path Text Region RecordShape Pin Structure Placement "
    "LayerMap Connectivity DerivedLayer ConnectRule NetlistView Selection"
).split())
_TOK = re.compile("|".join([
    r"(#[^\n]*)",
    r"((?:[rRbBuUfF]{1,2})?(?:'''[\s\S]*?(?:'''|$)|\"\"\"[\s\S]*?(?:\"\"\"|$)"
    r"|'(?:\\.|[^'\\\n])*'?|\"(?:\\.|[^\"\\\n])*\"?))",
    r"(@[A-Za-z_][\w.]*)",
    r"((?:\d[\d_]*(?:\.[\d_]*)?|\.\d[\d_]*)(?:[eE][+-]?\d+)?)",
    r"([A-Za-z_]\w*)",
]))


def highlight(text):
    """Python-style highlighting: one HTML string per source line, every span closed in it."""
    lines = [[]]

    def push(t, c):
        for i, part in enumerate(t.split("\n")):
            if i:
                lines.append([])
            if part:
                e = html.escape(part, quote=False)
                lines[-1].append(f'<span class="{c}">{e}</span>' if c else e)
    last, prev = 0, ""
    for m in _TOK.finditer(text):
        if m.start() > last:
            push(text[last:m.start()], "")
        c = "c-com" if m.group(1) else "c-str" if m.group(2) else \
            "c-dec" if m.group(3) else "c-num" if m.group(4) else ""
        if m.group(5):
            w = m.group(5)
            c = ("c-kw" if w in _KW else "c-const" if w in _CONST
                 else "c-def" if prev in ("def", "class") else "c-bi" if w in _BUILTIN else "")
            prev = w
        else:
            prev = ""
        push(m.group(0), c)
        last = m.end()
    if last < len(text):
        push(text[last:], "")
    if lines and not lines[-1]:
        lines.pop()
    return ["".join(l) for l in lines]


def _num(v):
    if isinstance(v, (int, float)):
        return float(v)
    p, _, q = str(v).partition("/")
    return float(p) / float(q or 1)


def _mul(m, n):
    return (m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1],
            m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3],
            m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5])


def _ref_matrix(t, ox, oy, parent):
    """GDS STRANS: reflect about x, magnify, rotate, then translate (as the viewer does)."""
    import math
    mag, a = _num(t.get("mag", 1)), math.radians(_num(t.get("angle", 0)))
    fy = -1 if t.get("reflect") else 1
    lin = [mag * math.cos(a), mag * math.sin(a), -mag * math.sin(a) * fy, mag * math.cos(a) * fy]
    if t.get("abs_mag") or t.get("abs_angle"):
        ps = math.sqrt(abs(parent[0] * parent[3] - parent[1] * parent[2])) or 1
        pa = math.atan2(parent[1], parent[0])
        k = 1 / ps if t.get("abs_mag") else 1
        r = -pa if t.get("abs_angle") else 0
        c, s = math.cos(r) * k, math.sin(r) * k
        lin = [c * lin[0] - s * lin[1], s * lin[0] + c * lin[1],
               c * lin[2] - s * lin[3], s * lin[2] + c * lin[3]]
    return (lin[0], lin[1], lin[2], lin[3], ox, oy)


def flatten(view, source_file=None):
    """Elements of the output roots in root coordinates: [{t, layer, pts|rings, ..., lines}].
    `lines` are the lines of SOURCE_FILE that placed the element: its own place() and the
    placements of the structures that hold it."""
    srcs = view["sources"]

    def line_of(i):
        if i is None or i >= len(srcs):
            return None
        loc = srcs[i].get("loc") or {}
        return loc.get("line") if loc.get("file") == source_file else None

    draws = []

    def app(m, x, y):
        return (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])

    def walk(sname, m, chain, depth):
        s = view["structures"].get(sname)
        if not s or depth > 40:
            return
        for it in s["items"]:
            own = line_of(it.get("src"))
            if it["t"] != "ref":
                d = {"t": it["t"], "layer": tuple(it["layer"]),
                     "lines": sorted({l for l in chain + [own] if l})}
                pts = lambda flat: [app(m, _num(flat[k]), _num(flat[k + 1]))
                                    for k in range(0, len(flat), 2)]
                if it["t"] == "poly":
                    d["rings"] = [pts(r) for r in it["rings"]]
                elif it["t"] == "path":
                    d["pts"] = pts(it["xy"])
                    d["w"] = _num(it["width"]) * abs(m[0] * m[3] - m[1] * m[2]) ** 0.5
                    d["cap"] = it.get("pathtype", 0)
                else:
                    d["pts"] = pts(it["xy"])
                    d["string"] = it.get("string", "")
                draws.append(d)
                continue
            cols, rows = it.get("cols") or 1, it.get("rows") or 1
            for r in range(rows):
                for c in range(cols):
                    if it.get("cols"):
                        o, p1, p2 = [[_num(v) for v in p] for p in it["xy"]]
                        ox = o[0] + c * (p1[0] - o[0]) / cols + r * (p2[0] - o[0]) / rows
                        oy = o[1] + c * (p1[1] - o[1]) / cols + r * (p2[1] - o[1]) / rows
                    else:
                        ox, oy = _num(it["xy"][0]), _num(it["xy"][1])
                    walk(it["sname"], _mul(m, _ref_matrix(it["strans"], ox, oy, m)),
                         chain + [own], depth + 1)

    for root in view["output_roots"]:
        walk(root, (1, 0, 0, 1, 0, 0), [], 0)
    order = {tuple(ld): i for i, ld in enumerate(view["layers"])}
    for i, d in enumerate(draws):
        d["i"] = i
    draws.sort(key=lambda d: (order.get(d["layer"], 99), d["i"]))
    return draws


def _f(v):
    s = f"{v:.4f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


_SVG_SEQ = 0
# Colour and hatch slots of the layers the site's examples use, so that a layer looks the same
# in every drawing: first metal ochre, second metal teal, vias crossed crimson, rings indigo.
# Other layers take the free slots in the order of the drawing's layer list.
LAYER_SLOTS = {(31, 0): 0, (32, 0): 1, (41, 0): 2, (60, 0): 3,
               (61, 0): 0, (62, 0): 2, (63, 0): 1}


def _slots(layer_list):
    out = {}
    for ld in map(tuple, layer_list):
        if ld in LAYER_SLOTS:
            out[ld] = LAYER_SLOTS[ld]
    free = [i for i in range(8) if i not in out.values()] or list(range(8))
    for ld in map(tuple, layer_list):
        if ld not in out:
            out[ld] = free[len([k for k in out if k not in LAYER_SLOTS]) % len(free)]
    return out
# one hatch per layer slot: (angle, lines across the tile as fractions of it)
_HATCH = [(45, (0.5,)), (-45, (0.5,)), (0, ()), (0, (0.5,)), (90, (0.5,)),
          (30, (0.25, 0.75)), (-60, (0.5,)), (60, (0.2, 0.6))]


def _hatches(uid, slots, size):
    """Patterns sized to the figure, so that every drawing has the same hatch density."""
    out = ["<defs>"]
    for i in slots:
        ang, lines = _HATCH[i]
        sz, sw = _f(size), _f(size * 0.11)
        body = "".join(f'<path class="hl" d="M{_f(size * p)} 0V{sz}" stroke-width="{sw}"/>'
                       for p in lines)
        if i == 2:   # crossed: vias and cuts
            body = (f'<path class="hl" d="M0 0L{sz} {sz}M{sz} 0L0 {sz}" stroke-width="{sw}"/>')
        out.append(f'<pattern id="{uid}-h{i}" class="ly{i}" width="{sz}" height="{sz}" '
                   f'patternUnits="userSpaceOnUse" patternTransform="rotate({ang})">'
                   f'<rect class="hb" width="{sz}" height="{sz}"/>{body}</pattern>')
    out.append("</defs>")
    return "".join(out)


def _um(draws, dbu):
    """Draws from dbu into um, in place."""
    for d in draws:
        if "rings" in d:
            d["rings"] = [[(x * dbu, y * dbu) for x, y in r] for r in d["rings"]]
        else:
            d["pts"] = [(x * dbu, y * dbu) for x, y in d["pts"]]
        if "w" in d:
            d["w"] *= dbu
    return draws


def _path_quads(pts, w, cap):
    """Counter-clockwise rectangles, one per segment of a path of width W; with pathtype 2
    (and 4, drawn the same here) the two ends extend by half the width."""
    import math
    quads, n = [], len(pts)
    for i in range(n - 1):
        (x0, y0), (x1, y1) = pts[i], pts[i + 1]
        L = math.hypot(x1 - x0, y1 - y0)
        if L == 0:
            continue
        ux, uy = (x1 - x0) / L, (y1 - y0) / L
        if cap in (2, 4):
            if i == 0:
                x0, y0 = x0 - ux * w / 2, y0 - uy * w / 2
            if i == n - 2:
                x1, y1 = x1 + ux * w / 2, y1 + uy * w / 2
        nx, ny = -uy * w / 2, ux * w / 2
        quads.append([(x0 - nx, y0 - ny), (x1 - nx, y1 - ny), (x1 + nx, y1 + ny),
                      (x0 + nx, y0 + ny)])
    return quads


def layout_bounds(view):
    """(x0, y0, x1, y1) in um of what layout_svg draws for VIEW."""
    from fractions import Fraction
    draws = _um(flatten(view), float(Fraction(view["dbu"])))
    xs, ys = [], []
    for d in draws:
        pts = [p for r in d["rings"] for p in r] if "rings" in d else d["pts"]
        pad = d.get("w", 0) / 2
        for x, y in pts:
            xs += [x - pad, x + pad]
            ys += [y - pad, y + pad]
    if not xs:
        raise BuildError("layout_svg: nothing to draw")
    return min(xs), min(ys), max(xs), max(ys)


def layout_svg(view, cls="", source_file=None, label="", bounds=None):
    """Draw a viewer document (laylark-view/1) as an inline SVG, flattened, y up, in um. With
    SOURCE_FILE every shape names the lines of that file that placed it (data-l). BOUNDS,
    (x0, y0, x1, y1) in um, gives drawings that are to be compared the same frame and scale."""
    from fractions import Fraction
    draws = _um(flatten(view, source_file), float(Fraction(view["dbu"])))
    x0, y0, x1, y1 = bounds or layout_bounds(view)
    w, h = max(x1 - x0, 1e-3), max(y1 - y0, 1e-3)
    m = 0.06 * max(w, h)
    # scale bar: a round length near a sixth of the width
    bar = next((v for v in (0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 50, 100, 200, 500, 1000)
                if v >= w / 6), 1000)
    fs = 0.045 * max(w, h)
    vb = (x0 - m, -(y1 + m), w + 2 * m, h + 2 * m + 2.2 * fs)
    layers = _slots(view["layers"])
    global _SVG_SEQ
    _SVG_SEQ += 1
    uid = f"f{_SVG_SEQ}"
    out = [f'<svg class="lay {cls}" viewBox="{" ".join(_f(v) for v in vb)}" role="img" '
           f'aria-label="{html.escape(label)}" preserveAspectRatio="xMidYMid meet">',
           _hatches(uid, sorted(set(layers.values())), 0.018 * max(w, h))]
    for d in draws:
        ly = layers.get(d["layer"], 0)
        dl = f' data-l="{" ".join(map(str, d["lines"]))}"' if source_file and d["lines"] else ""
        title = f'<title>{d["layer"][0]}/{d["layer"][1]}</title>'
        if "rings" in d:
            path = " ".join("M" + " L".join(f"{_f(x)} {_f(-y)}" for x, y in r) + "Z"
                            for r in d["rings"])
            out.append(f'<path class="s ly{ly}" fill="url(#{uid}-h{ly})" d="{path}"{dl}>'
                       f'{title}</path>')
        elif d["t"] == "path" and d["cap"] != 1 and d["w"] > 0:
            # flush or extended ends: the outline of each segment, all wound the same way
            quads = _path_quads(d["pts"], d["w"], d["cap"])
            path = " ".join("M" + " L".join(f"{_f(x)} {_f(-y)}" for x, y in q) + "Z"
                            for q in quads)
            out.append(f'<path class="s q ly{ly}" fill="url(#{uid}-h{ly})" d="{path}"{dl}>'
                       f'{title}</path>')
        elif d["t"] == "path":
            path = "M" + " L".join(f"{_f(x)} {_f(-y)}" for x, y in d["pts"])
            cap = "round" if d["cap"] == 1 else "butt"
            out.append(f'<path class="s p ly{ly}" d="{path}" stroke-width="{_f(d["w"])}" '
                       f'stroke-linecap="{cap}"{dl}>{title}</path>')
        else:
            (x, y), r = d["pts"][0], fs * 0.35
            out.append(f'<g class="t ly{ly}"{dl}><path d="M{_f(x - r)} {_f(-y)}H{_f(x + r)}'
                       f'M{_f(x)} {_f(-y - r)}V{_f(-y + r)}"/><text x="{_f(x + r)}" '
                       f'y="{_f(-y - r)}" font-size="{_f(fs * 0.8)}">'
                       f'{html.escape(d["string"])}</text></g>')
    by = -(y0 - m) + 1.4 * fs
    out.append(f'<g class="scale"><path d="M{_f(x0)} {_f(by)}h{_f(bar)}"/>'
               f'<text x="{_f(x0 + bar + fs * 0.4)}" y="{_f(by + fs * 0.35)}" '
               f'font-size="{_f(fs)}">{_f(bar)} µm</text></g>')
    out.append("</svg>")
    return "".join(out)


def _parse_hex(color):
    if not isinstance(color, str) or not color.startswith("#"):
        return None
    h = color[1:]
    if len(h) == 3:
        h = "".join(c * 2 for c in h)
    if len(h) != 6:
        return None
    try:
        return int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16)
    except ValueError:
        return None


def _rgb_hex(r, g, b):
    return f"#{max(0, min(255, int(round(r)))):02x}{max(0, min(255, int(round(g)))):02x}{max(0, min(255, int(round(b)))):02x}"


def _adapt_color(hex_color, base):
    """Return (light_hex, dark_hex) keeping authentic hue while ensuring legibility on both themes."""
    rgb = _parse_hex(hex_color)
    if rgb is None:
        return "#6a6356", "#a29a8b"
    r, g, b = rgb
    y = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
    if base == "dark":
        if y < 0.20:
            t = (0.24 - y) / 0.24 * 0.48
            dark = _rgb_hex(r + (255 - r) * t, g + (255 - g) * t, b + (255 - b) * t)
        else:
            dark = _rgb_hex(r, g, b)
        if y > 0.44:
            k = 0.44 / y
            # keep very unsaturated highlights readable as cool slate instead of muddy gray
            if max(r, g, b) - min(r, g, b) < 28:
                light = _rgb_hex(r * 0.42, g * 0.44, b * 0.50)
            else:
                light = _rgb_hex(r * k, g * k, b * k)
        else:
            light = _rgb_hex(r, g, b)
        return light, dark
    light = _rgb_hex(r, g, b)
    if y < 0.38:
        t = (0.55 - y) / max(1.0 - y, 0.01)
        dark = _rgb_hex(r + (255 - r) * t * 0.7, g + (255 - g) * t * 0.7, b + (255 - b) * t * 0.7)
    else:
        dark = light
    return light, dark


def _style_map(style_doc):
    """Map (L, D) -> (order, visible, hollow, light_hex, dark_hex, name) from a laylark-layer-styles/1 doc."""
    base = style_doc.get("base", "dark")
    out = {}
    for idx, ent in enumerate(style_doc.get("layers") or []):
        src = ent.get("source") or {}
        ld = src.get("ld")
        if not (isinstance(ld, list) and len(ld) == 2):
            continue
        key = (int(ld[0]), int(ld[1]))
        if key in out:
            continue
        visible = ent.get("visible", True)
        hollow = ent.get("pattern") in ("blank", "hollow")
        col = ent.get("color") or ent.get("fill") or ent.get("frame")
        if not col:
            continue
        cl, cd = _adapt_color(col, base)
        name = ent.get("name") or f"{key[0]}/{key[1]}"
        out[key] = (idx, visible, hollow, cl, cd, name)
    return out


def _qfmt(v):
    s = f"{v:.1f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


def scene_thumb_svg(view, style_doc, label="", compact=False):
    """Quantize CLI geometry and combine paths by layer for small inline SVGs."""
    by_layer, texts = {}, []
    for d in flatten(view):
        layer = d["layer"]
        rects, polys = by_layer.setdefault(layer, ([], []))
        if d["t"] == "poly":
            for ring in d["rings"]:
                rect = _is_rect_ring(ring)
                if rect:
                    rects.append(rect)
                else:
                    polys.append(ring)
        elif d["t"] == "path":
            polys.extend(_path_quads(d["pts"], d["w"], d["cap"]))
        else:
            texts.append((layer, *d["pts"][0], d["string"]))
    xs, ys = [], []
    raw_count = 0
    for rects, polys in by_layer.values():
        raw_count += len(rects) + len(polys)
        for rx0, ry0, rx1, ry1 in rects:
            xs += [rx0, rx1]
            ys += [ry0, ry1]
        for pts in polys:
            for x, y in pts:
                xs.append(x)
                ys.append(y)
    if not xs:
        raise BuildError("scene_thumb_svg: empty scene")
    W, H, pad, bpad = (240.0, 175.0, 8.0, 20.0) if compact else (360.0, 270.0, 12.0, 24.0)
    x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
    bw, bh = max(x1 - x0, 1.0), max(y1 - y0, 1.0)
    scale = min((W - 2 * pad) / bw, (H - pad - bpad) / bh)
    ox = (W - bw * scale) / 2.0 - x0 * scale
    oy = pad + (H - pad - bpad + bh * scale) / 2.0 + y0 * scale

    smap = _style_map(style_doc) if style_doc else {}
    slots = _slots(view["layers"])

    def layer_sort_key(ld):
        return (smap[ld][0] if ld in smap else len(smap), ld)

    quant = (2.0 if raw_count > 600 else 1.0) if compact else (1.0 if raw_count > 600 else 0.5)
    min_px = 2.0 if (compact and raw_count > 600) else 0.8
    inv_q = 1.0 / quant
    out = [f'<svg class="lay thumb" viewBox="0 0 {int(W)} {int(H)}" role="img" '
           f'aria-label="{html.escape(label)}" preserveAspectRatio="xMidYMid meet">']

    for li in sorted(by_layer, key=layer_sort_key):
        ld = li
        info = smap.get(ld) if smap else None
        if info and not info[1]:
            continue
        rects, polys = by_layer[li]
        seen = set()
        cmds = []
        for rx0, ry0, rx1, ry1 in rects:
            px0 = round((rx0 * scale + ox) * inv_q) / inv_q
            px1 = round((rx1 * scale + ox) * inv_q) / inv_q
            py0 = round((oy - ry1 * scale) * inv_q) / inv_q
            py1 = round((oy - ry0 * scale) * inv_q) / inv_q
            pw = max(px1 - px0, min_px)
            ph = max(py1 - py0, min_px)
            key = (px0, py0, pw, ph)
            if key in seen:
                continue
            seen.add(key)
            cmds.append(f"M{_qfmt(px0)} {_qfmt(py0)}h{_qfmt(pw)}v{_qfmt(ph)}h{_qfmt(-pw)}z")
        for pts in polys:
            qpts = [(round((x * scale + ox) * inv_q) / inv_q,
                     round((oy - y * scale) * inv_q) / inv_q) for x, y in pts]
            cmds.append("M" + "L".join(f"{_qfmt(x)} {_qfmt(y)}" for x, y in qpts) + "z")
        if not cmds:
            continue
        d = "".join(cmds)
        if info:
            _, _, hollow, cl, cd, _ = info
            cls = "pdk pdk-line" if hollow else "pdk"
            out.append(f'<path class="{cls}" style="--cl:{cl};--cd:{cd}" d="{d}"/>')
        else:
            slot = slots.get(ld, 0)
            out.append(f'<path class="s th ly{slot}" d="{d}"/>')

    if raw_count <= 100 and texts:
        for li, tx, ty, s in texts[:20]:
            ld = li
            px, py = tx * scale + ox, oy - ty * scale
            slot = slots.get(ld, 0)
            out.append(f'<g class="t ly{slot}"><path d="M{_qfmt(px - 3)} {_qfmt(py)}h6'
                       f'M{_qfmt(px)} {_qfmt(py - 3)}v6"/><text x="{_qfmt(px + 4)}" '
                       f'y="{_qfmt(py - 2)}" font-size="9">{html.escape(s)}</text></g>')

    dbu_um = float(Fraction(view["dbu"]))
    w_um = bw * dbu_um
    bar_um = next((v for v in (0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 50, 100, 200, 500, 1000)
                   if v >= w_um / 6.0), 1000)
    bar_px = min(bar_um / dbu_um * scale, W - 90.0)
    sx = pad
    sy = H - 9.0
    out.append(f'<g class="scale"><path d="M{_qfmt(sx)} {_qfmt(sy)}h{_qfmt(bar_px)}"/>'
               f'<text x="{_qfmt(sx + bar_px + 5)}" y="{_qfmt(sy + 3.5)}" '
               f'font-size="10">{_f(bar_um)} µm</text></g>')
    out.append("</svg>")
    return "".join(out)


def pdk_demo_svg(view, style_doc, source_file, label=""):
    """Interactive inline SVG for a real open-PDK layout: authentic PDK palette + per-shape data-l."""
    draws = _um(flatten(view, source_file), float(Fraction(view["dbu"])))
    smap = _style_map(style_doc) if style_doc else {}
    slots = _slots(view["layers"])

    visible_draws = []
    xs, ys = [], []
    for d in draws:
        info = smap.get(d["layer"])
        if info and not info[1]:
            continue
        visible_draws.append(d)
        pts = [p for r in d["rings"] for p in r] if "rings" in d else d["pts"]
        pad = d.get("w", 0) / 2
        for x, y in pts:
            xs += [x - pad, x + pad]
            ys += [y - pad, y + pad]
    if not xs:
        raise BuildError("pdk_demo_svg: nothing visible to draw")

    visible_draws.sort(key=lambda d: (smap[d["layer"]][0] if d["layer"] in smap else len(smap), d["i"]))
    x0, y0, x1, y1 = min(xs), min(ys), max(xs), max(ys)
    w, h = max(x1 - x0, 1e-3), max(y1 - y0, 1e-3)
    m = 0.08 * max(w, h)
    bar = next((v for v in (0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 50, 100) if v >= w / 5.5), 10)
    fs = 0.036 * max(w, h)
    vb = (x0 - m, -(y1 + m), w + 2 * m, h + 2 * m + 2.3 * fs)
    out = [f'<svg class="lay live pdk-live" viewBox="{" ".join(_f(v) for v in vb)}" role="img" '
           f'aria-label="{html.escape(label)}" preserveAspectRatio="xMidYMid meet">']

    for d in visible_draws:
        ld = d["layer"]
        info = smap.get(ld)
        dl = f' data-l="{" ".join(map(str, d["lines"]))}"' if source_file and d["lines"] else ""
        if info:
            _, _, hollow, cl, cd, lname = info
            st = f' style="--cl:{cl};--cd:{cd}"'
            scls = "s pdk pdk-line" if hollow else "s pdk"
            t_tag = f"{lname} ({ld[0]}/{ld[1]})" if lname != f"{ld[0]}/{ld[1]}" else lname
        else:
            ly = slots.get(ld, 0)
            st = ""
            scls = f"s th ly{ly}"
            t_tag = f"{ld[0]}/{ld[1]}"
        title = f"<title>{html.escape(t_tag)}</title>"
        if "rings" in d:
            path_d = " ".join("M" + " L".join(f"{_f(x)} {_f(-y)}" for x, y in r) + "Z" for r in d["rings"])
            out.append(f'<path class="{scls}"{st} d="{path_d}"{dl}>{title}</path>')
        elif d["t"] == "path" and d["w"] > 0:
            quads = _path_quads(d["pts"], d["w"], d["cap"])
            path_d = " ".join("M" + " L".join(f"{_f(x)} {_f(-y)}" for x, y in q) + "Z" for q in quads)
            out.append(f'<path class="{scls}"{st} d="{path_d}"{dl}>{title}</path>')
        elif d["t"] == "text":
            (x, y), r = d["pts"][0], fs * 0.34
            anchor = "end" if x <= x0 + 0.15 * w else ("start" if x >= x1 - 0.15 * w else "middle")
            dx = -r * 1.3 if anchor == "end" else (r * 1.3 if anchor == "start" else 0.0)
            dy = -r * 1.1 if anchor == "middle" else fs * 0.28
            out.append(f'<g class="t pdk-t"{st}{dl}><path d="M{_f(x - r)} {_f(-y)}H{_f(x + r)}'
                       f'M{_f(x)} {_f(-y - r)}V{_f(-y + r)}"/><text x="{_f(x + dx)}" '
                       f'y="{_f(-y + dy)}" text-anchor="{anchor}" font-size="{_f(fs * 0.88)}">'
                       f'{html.escape(d["string"])}</text>{title}</g>')

    by = -(y0 - m) + 1.45 * fs
    out.append(f'<g class="scale"><path d="M{_f(x0)} {_f(by)}h{_f(bar)}"/>'
               f'<text x="{_f(x0 + bar + fs * 0.38)}" y="{_f(by + fs * 0.34)}" '
               f'font-size="{_f(fs * 0.92)}">{_f(bar)} µm</text></g>')
    out.append("</svg>")
    return "".join(out), (w, h)


# ---- placeholders -----------------------------------------------------------------------

_MARK = re.compile(r"\{\{([a-z-]+)(?::([^}]*))?\}\}")


def expand(text, ctx, where):
    """Replace {{name}} and {{name:arg}} markers by what ctx makes of them. What a marker is
    replaced by is not scanned again."""
    def one(m):
        fn = getattr(ctx, "m_" + m.group(1).replace("-", "_"), None)
        if fn is None:
            raise BuildError(f"{where}: unknown marker {m.group(0)}")
        return fn(m.group(2)) if m.group(2) is not None else fn()
    return _MARK.sub(one, text)


def _lines_arg(arg):
    """'NAME' or 'NAME:A-B' -> (NAME, A, B) with A, B 1-based and inclusive (None: all)."""
    name, _, rng = arg.partition(":")
    if not rng:
        return name, None, None
    a, _, b = rng.partition("-")
    return name, int(a), int(b or a)


PA_SITE_URL = "https://plain-analog.github.io/"
PA_BADGES_URL = "https://plain-analog.github.io/badges/v1/"


def pa_badge(kind, code):
    """PlainAnalog Included ecosystem badge with dual light/dark <img> for manual + OS theme sync."""
    is_zh = isinstance(code, str) and (code == "zh" or code.startswith("zh-"))
    href = PA_SITE_URL + ("zh/" if is_zh else "")
    if kind == "topbar":
        slug = "included-zh" if is_zh else "included"
        w, h = (146, 24) if is_zh else (170, 24)
        alt = "PlainAnalog 收录" if is_zh else "PlainAnalog Included"
        cls = "pa-badge pa-badge-topbar"
        extra = ""
    elif kind in ("card", "footer"):
        slug = "card-included-zh" if is_zh else "card-included"
        w, h = (227, 40) if is_zh else (236, 40)
        alt = "PlainAnalog 已收录" if is_zh else "Included in PlainAnalog Design Flow"
        cls = f"pa-badge pa-badge-{kind}"
        extra = ' loading="lazy"' if kind == "footer" else ""
    else:
        raise BuildError(f"pa_badge: unknown kind {kind!r}")
    alt_q = html.escape(alt, quote=True)
    return (
        f'<a class="{cls}" href="{href}" rel="noopener">'
        f'<img class="pa-badge-light" src="{PA_BADGES_URL}{slug}-light.svg" '
        f'width="{w}" height="{h}" alt="{alt_q}" decoding="async"{extra}>'
        f'<img class="pa-badge-dark" src="{PA_BADGES_URL}{slug}-dark.svg" '
        f'width="{w}" height="{h}" alt="{alt_q}" decoding="async"{extra}>'
        f'</a>'
    )


class Context:
    """What the markers of one page in one language are replaced by. The markers are expanded
    after the page is localized: what they make is in the page's language already, from the
    registry's shared messages and the catalogs of the data files. A page shown in English
    (`english`, less translated than SHOWN_IN_ENGLISH_BELOW) gets them in English too."""

    def __init__(self, site, code, page, english=False):
        self.site, self.code, self.page = site, code, page
        self.text_code = I18N.default if english else code

    def msg(self, key, **values):
        return I18N.message(self.text_code, key, **values)

    def pick(self, values, path):
        """One {"en": ...} of a data file, in this page's language: its catalog's translation,
        else the English."""
        found = I18N.with_catalog(values, path)
        return found.get(self.text_code, found[I18N.default])

    # -- the frame
    def m_html_lang(self):
        return I18N.locales[self.code]["html_lang"]

    def m_locale_code(self):
        return self.code

    def m_page(self):
        return self.page["id"]

    def m_mark(self, size="24"):
        return self.site.brand_mark(size)

    def m_robots_meta(self):
        return "" if self.site.publish else '<meta name="robots" content="noindex">'

    def m_analytics_beacon(self):
        return ANALYTICS_BEACON + "\n" if self.site.publish else ""

    def m_draft_badge(self):
        if self.site.publish:
            return ""
        title = html.escape(self.msg("draft_badge_title"), quote=True)
        label = html.escape(self.msg("draft_badge"))
        return f'\n    <span class="brand-sub draft-tag" title="{title}">{label}</span>'

    def m_pa_badge_topbar(self):
        return pa_badge("topbar", self.text_code)

    def m_pa_badge_card(self):
        return pa_badge("card", self.text_code)

    def m_pa_badge_footer(self):
        return pa_badge("footer", self.text_code)

    def m_footer_note(self):
        return self.msg("footer_publish" if self.site.publish else "footer_draft")

    def m_nav_pages(self):
        return html.escape(self.msg("pages"))

    def m_nav(self):
        items = []
        for pid, file, key in PAGES:
            if key is None:
                continue
            href = "./" if file == "index.html" else file
            cur = ' class="is-on" aria-current="page"' if pid == self.page["id"] else ""
            items.append(f'<a{cur} href="{href}">{html.escape(self.msg(key))}</a>')
        items.append(f'<a href="{REPO_URL}">GitHub</a>')
        return "\n      ".join(items)

    def m_toc_button(self):
        if 'id="toc"' not in self.page["body"]:
            return ""
        label = html.escape(self.msg("on_this_page"), quote=True)
        return (f'\n    <button class="icon-btn toc-btn" id="toc-btn" type="button" aria-label="{label}" '
                f'aria-expanded="false" aria-controls="toc"><svg class="ico"><use href="#i-list"/></svg></button>')

    def m_language_menu(self):
        file = self.page["file"]
        return I18N.menu(self.code, lambda target: f"../{target}/" + ("" if file == "index.html" else file))

    def m_alternates(self):
        file = "" if self.page["file"] == "index.html" else self.page["file"]
        out = [f'<link rel="alternate" hreflang="{I18N.locales[c]["html_lang"]}" href="../{c}/{file}">'
               for c in I18N.published]
        out.append(f'<link rel="alternate" hreflang="x-default" href="../{I18N.default}/{file}">')
        return "\n".join(out)

    def m_translation_notice(self):
        return I18N.notice(self.code, *self.page["coverage"])

    def m_ai_translation_notice(self):
        return I18N.ai_notice(self.code, self.page["file"])

    def m_title(self):
        return self.page["title"]

    def m_description(self):
        return self.page["description"]

    def m_content(self):
        return self.page["body"]

    def m_llms(self):
        return "../llms.txt"

    def m_viewer_lang(self):
        return "zh" if self.text_code == "zh" else "en"

    def m_viewer_version(self):
        return self.site.viewer_version

    def m_viewer_tag(self):
        return f"viewer-v{self.site.viewer_version}"

    def m_core_version(self):
        return self.site.core_version

    def m_core_tag(self):
        return f"core-v{self.site.core_version}"

    # -- code and layouts
    def _example(self, name):
        """The run of example NAME in this language: NAME.<lang>, else NAME.en, else NAME."""
        runs = self.site.toolchain.runs
        for key in (f"{name}.{self.text_code}", f"{name}.{I18N.default}", name):
            if key in runs:
                return runs[key]
        several = sorted(k for k in runs if k.startswith(name + "@"))
        if several and "@" not in name:      # the source of an example with several entries
            return runs[several[0]]
        raise BuildError(f"no example {name!r} in site/src/examples")

    def _code(self, text, a=None, b=None, caption="", hot=None):
        lines = highlight(text)
        a, b = a or 1, b or len(lines)
        if not (1 <= a <= b <= len(lines)):
            raise BuildError(f"line range {a}-{b} outside {caption} ({len(lines)} lines)")
        rows = []
        for n in range(a, b + 1):
            attr = ""
            if hot is not None and n in hot:
                attr = f' data-l="{n}" tabindex="0"'
            rows.append(f'<span class="ln"{attr}><span class="no">{n}</span>'
                        f'<span class="tx">{lines[n - 1] or " "}</span></span>')
        cap = f'<figcaption>{caption}</figcaption>' if caption else ""
        return f'<figure class="code">{cap}<pre><code>{"".join(rows)}</code></pre></figure>'

    def m_code(self, arg):
        name, a, b = _lines_arg(arg)
        run = self._example(name)
        rng = f" · {html.escape(self.msg('lines', a=a, b=b))}" if a else ""
        return self._code(run["source"], a, b, f"<code>{run['file']}</code>{rng}")

    def m_src(self, arg):
        path, a, b = _lines_arg(arg)
        full = os.path.join(REPO, *path.split("/"))
        with open(full, encoding="utf-8") as f:
            text = f.read()
        rng = f" · {html.escape(self.msg('lines', a=a, b=b))}" if a else ""
        return self._code(text, a, b, f"<code>{html.escape(path)}</code>{rng}")

    def m_output(self, name):
        run = self._example(name)
        if not run["log"]:
            raise BuildError(f"example {name}: printed nothing")
        body = html.escape("\n".join(run["log"]))
        return (f'<div class="out"><div class="out-h">{html.escape(self.msg("output_head"))}'
                f'</div><pre>{body}</pre></div>')

    def m_error(self, name):
        run = self._example(name)
        body = html.escape(run["error"])
        return (f'<div class="out err"><div class="out-h">'
                f'{html.escape(self.msg("error_head"))}</div><pre>{body}</pre></div>')

    def m_layout(self, arg):
        """{{layout:NAME}}, or {{layout:A B}}: drawings side by side in one frame and scale."""
        names = arg.split()
        runs = [self._example(n) for n in names]
        bounds = None
        if len(runs) > 1:
            bs = [layout_bounds(r["view"]) for r in runs]
            bounds = (min(b[0] for b in bs), min(b[1] for b in bs),
                      max(b[2] for b in bs), max(b[3] for b in bs))
        figs = []
        for name, run in zip(names, runs):
            v = run["view"]
            svg = layout_svg(v, label=self.msg("layout_label", name=name), bounds=bounds)
            roots = self.msg("list_sep").join(v["output_roots"])
            dbu = _f(float(Fraction(v["dbu"])))
            entry = self.msg("layout_entry", entry=v["entry"]) if len(runs) > 1 else ""
            cap = self.msg("layout_caption", entry=entry, roots=roots, dbu=dbu)
            figs.append(f'<figure class="figure">{svg}<figcaption>{cap}</figcaption></figure>')
        if len(figs) == 1:
            return figs[0]
        return '<div class="pair even">' + "".join(figs) + "</div>"

    def m_demo(self, name):
        run = self._example(name)
        svg = layout_svg(run["view"], cls="live", source_file=run["file"], label=self.msg("demo_label"))
        hot = {l for d in flatten(run["view"], run["file"]) for l in d["lines"]}
        shown = re.sub(r"\.(%s)\.lyk$" % "|".join(map(re.escape, I18N.codes)), ".lyk", run["file"])
        code = self._code(run["source"], caption=f"<code>{shown}</code>", hot=hot)
        v = run["view"]
        cap = self.msg("demo_caption", structures=len(v["structures"]), root=v["output_roots"][0])
        return (f'<div class="demo" data-demo><div class="demo-code">{code}</div>'
                f'<div class="demo-lay"><div class="lay-frame">{svg}</div>'
                f'<p class="hint">{html.escape(self.msg("demo_hint"))}</p><p class="cap">{cap}</p></div></div>')

    def m_pdk_demo(self):
        """Interactive cross-PDK homepage demo (lib/inv_stage.lyk on SKY130 and GF180MCU)."""
        src_path = CASES / "lib" / "inv_stage.lyk"
        source = src_path.read_text(encoding="utf-8")
        runs = self.site.toolchain.case_runs
        for cid in ("inv-sky", "inv-gf"):
            if cid not in runs:
                raise BuildError(f"pdk-demo requires case {cid!r} in cases.json")
        specs = [
            ("sky130", "SKY130", "130 nm", "5", "@entry(tech=Sky130, ...)", "inv-sky", runs["inv-sky"]),
            ("gf180mcu", "GF180MCU", "180 nm", "5", "@entry(tech=Gf180, ...)", "inv-gf", runs["inv-gf"]),
        ]
        hot = {l for *_, r in specs for d in flatten(r["view"], "inv_stage.lyk") for l in d["lines"]}
        code = self._code(source, caption="", hot=hot)

        btns, panes = [], []
        first_checks = ""
        first_cap = ""
        first_href = ""
        first_entry = ""
        for idx, (key, pdk_label, node, grid_nm, entry_tag, cid, run) in enumerate(specs):
            view = run["view"]
            svg, (w_um, h_um) = pdk_demo_svg(
                view, run["style"], "inv_stage.lyk",
                label=self.msg("pdk_demo_label", pdk=pdk_label),
            )
            passed = run["checks"]["satisfied"]
            total = sum(run["checks"].values())
            checks_txt = self.msg("pdk_checks", passed=passed, total=total)
            cells = view["structures"]
            elem_cnt = sum(len(cell["items"]) for cell in cells.values())
            cap_txt = self.msg(
                "pdk_demo_cap",
                pdk=pdk_label,
                node=node,
                grid=grid_nm,
                w=f"{w_um:.1f}",
                h=f"{h_um:.1f}",
                structures=len(cells),
                elements=elem_cnt,
                passed=passed,
                total=total,
            )
            href = f"../viewer/index.html?{urlencode({'case': cid, 'lang': self.m_viewer_lang()})}"
            pressed = "true" if idx == 0 else "false"
            hidden = "" if idx == 0 else " hidden"
            if idx == 0:
                first_checks, first_cap, first_href, first_entry = checks_txt, cap_txt, href, entry_tag
            btns.append(
                f'<button type="button" data-pdk-btn="{key}" aria-pressed="{pressed}">'
                f'{html.escape(f"{pdk_label} ({node})")}</button>'
            )
            panes.append(
                f'<div class="pdk-pane" data-pdk-pane="{key}"'
                f' data-open-href="{html.escape(href, quote=True)}"'
                f' data-entry="{html.escape(entry_tag, quote=True)}"'
                f' data-checks="{html.escape(checks_txt, quote=True)}"'
                f' data-cap="{html.escape(cap_txt, quote=True)}"{hidden}>{svg}</div>'
            )

        return (
            '<div class="demo pdk-demo" data-demo>'
            '<div class="demo-code panel">'
            '<div class="ph">'
            '<span class="ph-title"><code>lib/inv_stage.lyk</code></span>'
            f'<code class="ph-entry" data-pdk-entry>{html.escape(first_entry)}</code>'
            f'<span class="ph-right"><span class="chip chip-ok" data-pdk-checks>{html.escape(first_checks)}</span></span>'
            '</div>'
            f'{code}'
            '</div>'
            '<div class="demo-lay panel">'
            '<div class="ph">'
            f'<span class="seg" role="group" aria-label="{html.escape(self.msg("pdk_switch"), quote=True)}">'
            f'{"".join(btns)}</span>'
            '<span class="ph-right">'
            f'<a class="btn btn-primary btn-sm demo-open" data-pdk-open href="{html.escape(first_href, quote=True)}" '
            f'target="_blank" rel="noopener">{html.escape(self.msg("pdk_open"))}</a>'
            '</span>'
            '</div>'
            f'<div class="lay-stage">{"".join(panes)}</div>'
            '<div class="demo-foot">'
            f'<p class="hint">{html.escape(self.msg("demo_hint"))}</p>'
            f'<p class="cap" data-pdk-cap aria-live="polite">{html.escape(first_cap)}</p>'
            '</div>'
            '</div>'
            '</div>'
        )

    def m_fig(self, name):
        """Bare CLI-rendered layout SVG for inline comparison cards."""
        run = self._example(name)
        return layout_svg(run["view"], label=self.msg("layout_label", name=name))

    def m_scene(self, arg):
        """{{scene:PROJECT:ENTRY}}: compact exported-viewer thumbnail SVG with real PDK styles."""
        pid, sep, entry = arg.partition(":")
        if not sep or not pid or not entry:
            raise BuildError(f"scene marker expects PROJECT:ENTRY, got {arg!r}")
        if (pid, entry) not in self.site.cases_index:
            raise BuildError(f"scene marker: unknown project/entry {arg!r}")
        return scene_thumb_svg(*self.site.cases_index[pid, entry], label=f"{pid} ({entry})", compact=True)

    # -- data-driven parts
    def m_cases(self, group=None):
        return self.site.render_cases(self, group)

    def m_timeline(self, which):
        return self.site.render_timeline(self, which)

    def m_spec_entry(self):
        return self.site.render_spec_entry(self)

    def m_spec_index(self):
        return self.site.render_spec_index(self)


# ---- official brand logo (evaluated from site/src/laylark-logo.lyk) ------------------------

_LOGO_LAYER_ORDER = ((31, 0), (32, 0), (41, 0))
_LOGO_LAYER_CLASS = {(31, 0): "mk-m1", (32, 0): "mk-m2", (41, 0): "mk-via"}


def load_brand_palette():
    """Read Warm Blueprint light & dark layer styles from brand/laylark-logo.styles.json."""
    with open(LOGO_STYLES, encoding="utf-8") as f:
        doc = json.load(f)
    dark_ov = (doc.get("variants") or {}).get("dark", {}).get("layers") or {}
    out = {"light": {}, "dark": {}}
    for ent in doc["layers"]:
        ld = tuple(int(x) for x in ent["source"]["ld"])
        base = {
            "fill": ent.get("fill", "#888"),
            "frame": ent.get("frame", ent.get("fill", "#888")),
            "opacity": float(ent.get("opacity", 1.0)),
            "width": float(ent.get("width", 1.0)),
            "cross": bool(ent.get("cross", False)),
        }
        dk = dict(base)
        ov = dark_ov.get(f"{ld[0]}/{ld[1]}") or {}
        for k in ("fill", "frame", "opacity", "width", "cross"):
            if k in ov:
                dk[k] = ov[k]
        out["light"][ld] = base
        out["dark"][ld] = dk
    return out


def _is_rect_ring(ring):
    if len(ring) != 4:
        return None
    xs = sorted({round(p[0], 6) for p in ring})
    ys = sorted({round(p[1], 6) for p in ring})
    if len(xs) == 2 and len(ys) == 2:
        return xs[0], ys[0], xs[1], ys[1]
    return None


def _logo_paths_html(run, palette):
    """Build exact SVG inner paths and viewBox from an evaluated site/src/laylark-logo.lyk run."""
    view = run["view"]
    dbu = float(Fraction(view["dbu"]))
    draws = _um([d for d in flatten(view) if d["t"] == "poly"], dbu)
    bbox = run.get("bbox")
    if not bbox:
        pts = [p for d in draws for r in d["rings"] for p in r]
        bbox = (min(p[0] for p in pts), min(p[1] for p in pts),
                max(p[0] for p in pts), max(p[1] for p in pts))
    x0, y0, x1, y1 = bbox
    side = max(x1 - x0, y1 - y0)
    sw_unit = side / 56.0
    rank = {ld: i for i, ld in enumerate(_LOGO_LAYER_ORDER)}
    ordered = sorted(enumerate(draws), key=lambda p: (rank.get(p[1]["layer"], 99), p[0]))
    st_light = palette["light"]
    parts = []
    for _, d in ordered:
        ld = d["layer"]
        st = st_light[ld]
        cls = _LOGO_LAYER_CLASS[ld]
        path_d = " ".join("M" + " L".join(f"{_f(x)} {_f(-y)}" for x, y in r) + "Z" for r in d["rings"])
        sw = st["width"] * sw_unit
        if ld == (41, 0) and len(d["rings"]) == 1:
            rect = _is_rect_ring(d["rings"][0])
            if rect:
                sw = min(sw * 0.75, min(rect[2] - rect[0], rect[3] - rect[1]) * 0.16)
        parts.append(f'<path class="{cls}" d="{path_d}" fill-rule="evenodd" '
                     f'stroke-width="{_f(sw)}" stroke-linejoin="miter"/>')
        if st["cross"] and len(d["rings"]) == 1:
            rect = _is_rect_ring(d["rings"][0])
            if rect:
                rx0, ry0, rx1, ry1 = rect
                ins = sw * 0.75
                parts.append(
                    f'<path class="mk-via-x" d="M{_f(rx0 + ins)} {_f(-(ry0 + ins))} '
                    f'L{_f(rx1 - ins)} {_f(-(ry1 - ins))} '
                    f'M{_f(rx0 + ins)} {_f(-(ry1 - ins))} '
                    f'L{_f(rx1 - ins)} {_f(-(ry0 + ins))}" '
                    f'fill="none" stroke-width="{_f(sw)}" stroke-linecap="square"/>'
                )
    vb = f"{_f(x0)} {_f(-y1)} {_f(x1 - x0)} {_f(y1 - y0)}"
    return "".join(parts), vb


def brand_css(palette):
    """Warm Blueprint light & dark CSS custom properties derived from brand/laylark-logo.styles.json."""
    def vars_for(th):
        m1, m2, via = palette[th][(31, 0)], palette[th][(32, 0)], palette[th][(41, 0)]
        return (f"  --mk-m1-fill: {m1['fill']}; --mk-m1-frame: {m1['frame']}; --mk-m1-op: {_f(m1['opacity'])};\n"
                f"  --mk-m2-fill: {m2['fill']}; --mk-m2-frame: {m2['frame']}; --mk-m2-op: {_f(m2['opacity'])};\n"
                f"  --mk-via-fill: {via['fill']}; --mk-via-frame: {via['frame']};")
    return (f":root {{\n{vars_for('light')}\n}}\n"
            f"@media (prefers-color-scheme: dark) {{\n"
            f"  :root:not([data-theme=\"light\"]) {{\n{vars_for('dark')}\n  }}\n"
            f"}}\n"
            f":root[data-theme=\"dark\"] {{\n{vars_for('dark')}\n}}")


def brand_mark_svg(run, palette, size="24"):
    """Inline SVG mark for HTML pages (hero uses official_logo; topbar/footer use official_small)."""
    inner, vb = _logo_paths_html(run, palette)
    dims = "" if size == "hero" else f' width="{size}" height="{size}"'
    return (f'<svg class="mark"{dims} viewBox="{vb}" preserveAspectRatio="xMidYMid meet" '
            f'aria-hidden="true" focusable="false">{inner}</svg>')


def brand_favicon_svg(run, palette):
    """Standalone theme-aware favicon.svg evaluated from site/src/laylark-logo.lyk (official_small)."""
    inner, vb = _logo_paths_html(run, palette)
    lt, dk = palette["light"], palette["dark"]
    style = (
        f"<style>"
        f".mk-m1{{fill:{lt[(31,0)]['fill']};fill-opacity:{_f(lt[(31,0)]['opacity'])};stroke:{lt[(31,0)]['frame']}}}"
        f".mk-m2{{fill:{lt[(32,0)]['fill']};fill-opacity:{_f(lt[(32,0)]['opacity'])};stroke:{lt[(32,0)]['frame']}}}"
        f".mk-via{{fill:{lt[(41,0)]['fill']};stroke:{lt[(41,0)]['frame']}}}"
        f".mk-via-x{{stroke:{lt[(41,0)]['frame']}}}"
        f"@media (prefers-color-scheme:dark){{"
        f".mk-m1{{fill:{dk[(31,0)]['fill']};stroke:{dk[(31,0)]['frame']}}}"
        f".mk-m2{{fill:{dk[(32,0)]['fill']};stroke:{dk[(32,0)]['frame']}}}"
        f".mk-via{{fill:{dk[(41,0)]['fill']};stroke:{dk[(41,0)]['frame']}}}"
        f".mk-via-x{{stroke:{dk[(41,0)]['frame']}}}"
        f"}}</style>"
    )
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vb}" '
            f'preserveAspectRatio="xMidYMid meet">{style}{inner}</svg>\n')


def brand_ico(run, palette):
    """32-bit DIB fallback for browser requests from plain-text pages like llms.txt."""
    n = 48  # mask rows are padded to a multiple of 32 bits
    x0, y0, x1, y1 = run["bbox"]
    view = run["view"]
    shapes = _um(flatten(view), float(view["dbu"]))
    pixels = bytearray(n * n * 4)
    for shape in sorted(shapes, key=lambda d: _LOGO_LAYER_ORDER.index(d["layer"])):
        style = palette["light"][shape["layer"]]
        rgb = bytes.fromhex(style["fill"].lstrip("#"))
        for row in range(n):  # ICO rows run from the bottom up, like layout coordinates
            y = y0 + (row + 0.5) * (y1 - y0) / n
            crossings = sorted(ax + (y - ay) * (bx - ax) / (by - ay)
                               for ring in shape["rings"]
                               for (ax, ay), (bx, by) in zip(ring, ring[1:] + ring[:1])
                               if (ay > y) != (by > y))
            for left, right in zip(crossings[::2], crossings[1::2]):
                for col in range(n):
                    if left <= x0 + (col + 0.5) * (x1 - x0) / n < right:
                        pos = 4 * (row * n + col)
                        pixels[pos:pos + 4] = rgb[::-1] + b"\xff"
    mask = bytes(n * ((n + 31) // 32) * 4)
    dib = struct.pack("<IiiHH6I", 40, n, n * 2, 1, 32, 0, len(pixels), 0, 0, 0, 0)
    image = dib + pixels + mask
    return struct.pack("<HHH4BHHII", 0, 1, 1, n, n, 0, 0, 1, 32, len(image), 22) + image


def _read_page(name):
    """A page source: a leading comment with `title:` and `description:` lines, then HTML."""
    text = read_src(name)
    m = re.match(r"<!--\n(.*?)\n-->\n", text, re.S)
    if not m:
        raise BuildError(f"{name}: no leading header comment")
    head = dict(l.split(": ", 1) for l in m.group(1).split("\n") if l.strip())
    for k in ("title", "description"):
        if k not in head:
            raise BuildError(f"{name}: header has no {k}")
    return head, text[m.end():]


_SEMVER = re.compile(r"\d+\.\d+\.\d+")


def _cargo_version(rel_path):
    """Read package or workspace version X.Y.Z from a Cargo.toml inside REPO."""
    data = tomllib.loads((Path(REPO) / rel_path).read_text(encoding="utf-8"))
    ver = (data.get("package") or {}).get("version") or (data.get("workspace") or {}).get("package", {}).get("version")
    if not isinstance(ver, str) or not _SEMVER.fullmatch(ver):
        raise BuildError(f"{rel_path}: expected semver X.Y.Z version, got {ver!r}")
    return ver


def newest_release_version(prefix, fallback_cargo):
    """Newest stable `<prefix>X.Y.Z` git tag in REPO, falling back to the crate Cargo.toml version."""
    pat = re.compile(rf"{re.escape(prefix)}(\d+)\.(\d+)\.(\d+)")
    try:
        listed = subprocess.run(
            ["git", "tag", "--list", f"{prefix}*"],
            cwd=REPO,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
    except (OSError, subprocess.CalledProcessError):
        listed = ""
    versions = [tuple(int(n) for n in m.groups()) for m in map(pat.fullmatch, listed.split()) if m]
    if versions:
        return "%d.%d.%d" % max(versions)
    return _cargo_version(fallback_cargo)


class Site:
    def __init__(self, toolchain, cases_index, out, codes, publish=False, spec_dir=None,
                 viewer_version=None, core_version=None):
        self.toolchain = toolchain
        self.cases_index = cases_index      # (project, entry) -> (view, styles)
        self.out = out
        self.codes = codes                  # the languages to build
        self.publish = publish
        self.spec_dir = os.path.abspath(spec_dir) if spec_dir else SPEC_DIR
        cand_pyi = os.path.join(self.spec_dir, "laylark_builtins.pyi")
        self.builtins_pyi = cand_pyi if os.path.isfile(cand_pyi) else BUILTINS_PYI
        self.viewer_version = viewer_version or newest_release_version("viewer-v", "viewer/desktop/Cargo.toml")
        self.core_version = core_version or newest_release_version("core-v", "impl/Cargo.toml")
        if not _SEMVER.fullmatch(self.viewer_version):
            raise BuildError(f"invalid viewer version {self.viewer_version!r} (expected X.Y.Z)")
        if not _SEMVER.fullmatch(self.core_version):
            raise BuildError(f"invalid core version {self.core_version!r} (expected X.Y.Z)")
        self.files = check_texts()
        self.cases = json.loads(read_src("cases.json"))
        self.timeline = json.loads(read_src("timeline.json"))
        self.spec = json.loads(read_src("spec.json"))
        self.brand_palette = load_brand_palette()
        self._brand_cache = {}
        self._spec_cache = None

    def brand_mark(self, size="24"):
        if size in self._brand_cache:
            return self._brand_cache[size]
        if self.toolchain is None:
            raise BuildError("brand_mark requires CLI evaluation")
        key = "brand:official_logo" if size == "hero" else "brand:official_small"
        if key not in self.toolchain.runs:
            raise BuildError(f"missing evaluated brand logo entry {key!r}")
        svg = brand_mark_svg(self.toolchain.runs[key], self.brand_palette, size=size)
        self._brand_cache[size] = svg
        return svg

    def brand_favicon(self):
        if "favicon" not in self._brand_cache:
            if self.toolchain is None or "brand:official_small" not in self.toolchain.runs:
                raise BuildError("brand_favicon requires CLI evaluation")
            self._brand_cache["favicon"] = brand_favicon_svg(
                self.toolchain.runs["brand:official_small"], self.brand_palette
            )
        return self._brand_cache["favicon"]

    # -- checks that need no CLI run
    def check_sources(self):
        for req in (LOGO_LYK, LOGO_STYLES, self.builtins_pyi):
            if not os.path.isfile(req):
                raise BuildError(f"required source missing: {req}")
        with open(LOGO_LYK, encoding="utf-8") as f:
            logo_src = f.read()
        if "from __future__ import laylark_0_2" not in logo_src:
            raise BuildError(f"{LOGO_LYK}: missing 'from __future__ import laylark_0_2'")
        for folder in (Path(EXAMPLES), CASES):
            for path in folder.rglob("*.lyk"):
                if not path.read_text(encoding="utf-8").startswith("from __future__ import laylark_0_2\n"):
                    raise BuildError(f"{path}: missing Laylark 0.2 file marker")
        cids = [c["id"] for c in self.cases]
        if any(not re.fullmatch(r"[a-z0-9-]+", cid) for cid in cids):
            raise BuildError("invalid gallery workspace id")
        if len(set(cids)) != len(cids):
            raise BuildError("cases.json: two cases with one id")
        for c in self.cases:
            if c.get("pdk") not in ("sky130", "gf180mcu"):
                raise BuildError(f"unsupported gallery PDK for {c['id']}")
            if c.get("group") not in ("open-pdk", "scenario"):
                raise BuildError(f"cases.json: {c.get('id')}: group must be 'open-pdk' or 'scenario'")
            if not c.get("project") or not c.get("entry"):
                raise BuildError(f"cases.json: {c.get('id')}: project and entry are required")
        files = sorted(f[:-3] for f in os.listdir(self.spec_dir)
                       if re.match(r"(\d\d-|appendix-)", f) and f.endswith(".md"))
        listed = [e["file"] for e in self.spec["chapters"]]
        if sorted(listed) != files:
            raise BuildError(f"spec.json does not list the chapters of docs/spec: missing "
                             f"{sorted(set(files) - set(listed))}, extra "
                             f"{sorted(set(listed) - set(files))}")
        self._spec_bundle()
        ids = [e["id"] for e in self.timeline["milestones"] + self.timeline["next"]]
        if len(set(ids)) != len(ids):
            raise BuildError("timeline.json: two entries with one id")
        for e in self.timeline["milestones"]:
            if not re.fullmatch(r"\d{4}-\d\d", e.get("date", "")):
                raise BuildError(f"timeline.json: {e['id']}: the date is a month, YYYY-MM")

    # -- data-driven parts
    def render_cases(self, ctx, group=None):
        items = [c for c in self.cases if group is None or c.get("group") == group]
        if not items:
            raise BuildError(f"cases: no cards for group {group!r}")
        cards = []
        for c in items:
            entry = c["entry"]
            view, style_doc = self.cases_index[c["project"], entry]
            title = ctx.pick(c["title"], "cases.json")
            svg = scene_thumb_svg(view, style_doc,
                                  label=html.unescape(re.sub(r"<[^>]*>", "", title)))
            tags = "".join(f'<li>{ctx.pick(t, "cases.json")}</li>' for t in c["shows"])
            cells = view["structures"]
            meta = ctx.msg("case_meta", main=f"main.lyk · {entry}", structures=len(cells),
                           elements=sum(len(cell["items"]) for cell in cells.values()))
            href = html.escape("../viewer/index.html?" + urlencode({"case": c["id"], "lang": ctx.m_viewer_lang()}))
            cards.append(
                f'<article class="case panel" id="{c["id"]}"><a class="thumb-frame" href="{href}">{svg}</a>'
                f'<div class="case-body"><h3>{title}</h3>'
                f'<p class="case-meta">{meta}</p>'
                f'<p>{ctx.pick(c["summary"], "cases.json")}</p>'
                f'<ul class="chips">{tags}</ul>'
                f'<p class="case-actions"><a class="btn btn-sm" '
                f'data-open-project="{html.escape(c["project"])}" '
                f'data-open-entry="{html.escape(entry)}" '
                f'href="{href}">'
                f'{html.escape(ctx.msg("case_open"))}</a></p></div></article>')
        return '<div class="cases">' + "".join(cards) + "</div>"

    def render_timeline(self, ctx, which):
        """The rows of an <ol class="tl">, as on RNL's site: for the homepage (`short`), the latest
        HOME_ENTRIES milestones, oldest first, a link to the whole timeline and what comes next;
        for timeline.html (`full`), what comes next, then every milestone, the latest first."""
        done = self.timeline["milestones"]
        if not done:
            raise BuildError("timeline.json has no milestones")

        def row(e, cls=""):
            when = f'<time>{e["date"]}</time>' if e.get("date") else ""
            return (f'        <li{cls}>{when}<b>{ctx.pick(e["title"], "timeline.json")}</b>'
                    f'<p>{ctx.pick(e["description"], "timeline.json")}</p></li>')
        rows = [row(e, ' class="now"' if e is done[-1] else "") for e in done]
        nxt = [f'        <li class="tl-sep">{html.escape(ctx.msg("timeline_next"))}</li>']
        nxt += [row(e, ' class="next"') for e in self.timeline["next"]]
        if which == "full":
            return "\n".join(nxt + list(reversed(rows)))
        if which != "short":
            raise BuildError(f"timeline: unknown form {which!r}")
        shown = rows[-HOME_ENTRIES:]
        if len(shown) < len(rows):
            shown.append(f'        <li class="tl-more"><a href="timeline.html">'
                         f'{html.escape(ctx.msg("timeline_all"))}</a></li>')
        return "\n".join(shown + nxt)

    def _spec_bundle(self):
        """Inspect self.spec_dir and return (mode, has_zh_sub, chapters).
        - mode == 'zh_root': docs/spec/*.md has Chinese headings ('# 第 X 章' / '# 附录 Y').
        - mode == 'en_root': docs/spec/*.md has authoritative English headings ('# Chapter X' / '# Appendix Y'),
          with optional docs/spec/zh/*.md Chinese reference translation (has_zh_sub=True)."""
        if self._spec_cache is not None:
            return self._spec_cache
        zh_cat = I18N.catalog("zh", "spec.json")
        zh_dir = os.path.join(self.spec_dir, "zh")
        has_zh_dir = os.path.isdir(zh_dir)
        langs = set()
        out = []
        for e in self.spec["chapters"]:
            path = os.path.join(self.spec_dir, e["file"] + ".md")
            with open(path, encoding="utf-8") as f:
                first = f.readline().strip()
            parsed = spec_md.parse_spec_heading(first)
            if not parsed:
                raise BuildError(f"{path}: unexpected first heading {first!r}")
            lang, prefix, title = parsed
            langs.add(lang)
            kind_en = (e.get("kind") or {}).get("en", "")
            kind_zh = zh_cat.get(kind_en, kind_en) if kind_en else ""
            n_str = str(e["n"])
            default_en_prefix = f"Appendix {n_str}" if n_str.isalpha() else f"Chapter {int(n_str)}"
            default_zh_prefix = f"附录 {n_str}" if n_str.isalpha() else f"第 {int(n_str)} 章"
            if lang == "zh":
                prefix_zh = prefix
                prefix_en = default_en_prefix
                title_zh = title
                title_en = e["title_en"]
                zh_path = None
            else:
                prefix_en = prefix
                title_en = title if title != "(deleted)" else e["title_en"]
                if has_zh_dir:
                    zh_path = os.path.join(zh_dir, e["file"] + ".md")
                    if not os.path.isfile(zh_path):
                        raise BuildError(f"missing Chinese reference chapter: {zh_path}")
                    with open(zh_path, encoding="utf-8") as zf:
                        zh_first = zf.readline().strip()
                    zh_parsed = spec_md.parse_spec_heading(zh_first)
                    if not zh_parsed or zh_parsed[0] != "zh":
                        raise BuildError(f"{zh_path}: expected Chinese heading, got {zh_first!r}")
                    prefix_zh = zh_parsed[1]
                    title_zh = zh_parsed[2]
                else:
                    zh_path = None
                    prefix_zh = default_zh_prefix
                    title_zh = title_en
            out.append({
                "file": e["file"],
                "n": e["n"],
                "prefix": prefix_zh if lang == "zh" else prefix_en,
                "prefix_zh": prefix_zh,
                "prefix_en": prefix_en,
                "title_zh": title_zh,
                "title_en": title_en,
                "kind_en": kind_en,
                "kind_zh": kind_zh,
                "path": path,
                "zh_path": zh_path,
            })
        if len(langs) != 1:
            raise BuildError(f"{self.spec_dir}: mixed heading languages across root chapters: {sorted(langs)}")
        root_lang = next(iter(langs))
        if root_lang == "zh" and has_zh_dir:
            raise BuildError(f"{self.spec_dir}: unexpected zh/ directory while root chapters are Chinese")
        mode = "en_root" if root_lang == "en" else "zh_root"
        self._spec_cache = (mode, mode == "en_root" and has_zh_dir, out)
        return self._spec_cache

    def _spec_chapters_meta(self):
        return self._spec_bundle()[2]

    def render_spec_entry(self, ctx):
        mode, has_zh_sub, _ = self._spec_bundle()
        is_zh = ctx.text_code == "zh"
        if mode == "zh_root":
            if is_zh:
                note = (
                    '<div class="note"><p><strong>中文工作文本。</strong>'
                    '附录 B 定义十一类断言，附录 E 介绍 JSON 交付文件。</p></div>'
                )
                links = (
                    '<a class="btn btn-primary btn-sm" href="../spec/index.html">'
                    '在线阅读 0.2 完整规范 <svg class="ico"><use href="#i-arrow"/></svg></a>'
                    '<a class="btn btn-sm" href="../spec/20-errors.html">130 项错误总表</a>'
                    '<a class="btn btn-sm" href="../spec/builtins.html">查看 <code>laylark_builtins.pyi</code></a>'
                    '<a class="btn btn-sm" href="../spec/laylark_builtins.pyi" download>下载 <code>.pyi</code></a>'
                )
            else:
                note = (
                    '<div class="note"><p><strong>Chinese working text.</strong> '
                    'Appendix B defines the eleven assertion classes. Appendix E describes the JSON artifacts.</p></div>'
                )
                links = (
                    '<a class="btn btn-primary btn-sm" href="../spec/index.html">'
                    'Read 0.2 spec online (Chinese) <svg class="ico"><use href="#i-arrow"/></svg></a>'
                    '<a class="btn btn-sm" href="../spec/20-errors.html">130 error codes</a>'
                    '<a class="btn btn-sm" href="../spec/builtins.html">View <code>laylark_builtins.pyi</code></a>'
                    '<a class="btn btn-sm" href="../spec/laylark_builtins.pyi" download>Download <code>.pyi</code></a>'
                )
        elif is_zh and has_zh_sub:
            note = (
                '<div class="note"><p><strong>英文权威版与中文参考译本。</strong>'
                '英文规范为 Laylark 0.2 唯一权威基准（第 0 章 0.1.5）；下方目录指向中文参考译本（<code>spec/zh/</code>），'
                '亦可直接查阅 <a href="../spec/index.html">英文权威版</a>。'
                '附录 B 定义十一类断言，附录 E 介绍 JSON 交付文件。</p></div>'
            )
            links = (
                '<a class="btn btn-primary btn-sm" href="../spec/zh/index.html">'
                '在线阅读 0.2 规范（中文参考版） <svg class="ico"><use href="#i-arrow"/></svg></a>'
                '<a class="btn btn-sm" href="../spec/index.html">英文权威版</a>'
                '<a class="btn btn-sm" href="../spec/zh/20-errors.html">130 项错误总表</a>'
                '<a class="btn btn-sm" href="../spec/zh/builtins.html">查看 <code>laylark_builtins.pyi</code></a>'
                '<a class="btn btn-sm" href="../spec/zh/laylark_builtins.pyi" download>下载 <code>.pyi</code></a>'
            )
        elif is_zh:
            note = (
                '<div class="note"><p><strong>英文权威规范。</strong>'
                '英文文本为 Laylark 0.2 权威基准（第 0 章 0.1.5）；附录 B 定义十一类断言，附录 E 介绍 JSON 交付文件。</p></div>'
            )
            links = (
                '<a class="btn btn-primary btn-sm" href="../spec/index.html">'
                '在线阅读 0.2 英文权威规范 <svg class="ico"><use href="#i-arrow"/></svg></a>'
                '<a class="btn btn-sm" href="../spec/20-errors.html">130 项错误总表</a>'
                '<a class="btn btn-sm" href="../spec/builtins.html">查看 <code>laylark_builtins.pyi</code></a>'
                '<a class="btn btn-sm" href="../spec/laylark_builtins.pyi" download>下载 <code>.pyi</code></a>'
            )
        else:
            zh_btn = '<a class="btn btn-sm" href="../spec/zh/index.html" lang="zh-CN">简体中文</a>' if has_zh_sub else ""
            note = (
                '<div class="note"><p><strong>Authoritative English specification.</strong> '
                'Chapters 0–21 and Appendices A–I form the normative baseline for Laylark 0.2 (Chapter 0 §0.1.5). '
                'Appendix B defines the eleven assertion classes; Appendix E describes the JSON artifacts.</p></div>'
            )
            links = (
                '<a class="btn btn-primary btn-sm" href="../spec/index.html">'
                'Read 0.2 spec online <svg class="ico"><use href="#i-arrow"/></svg></a>'
                '<a class="btn btn-sm" href="../spec/20-errors.html">130 error codes</a>'
                '<a class="btn btn-sm" href="../spec/builtins.html">View <code>laylark_builtins.pyi</code></a>'
                '<a class="btn btn-sm" href="../spec/laylark_builtins.pyi" download>Download <code>.pyi</code></a>'
                f'{zh_btn}'
            )
        return f'{note}\n  <div class="cta spec-links">{links}</div>'

    def render_spec_index(self, ctx):
        mode, has_zh_sub, chapters = self._spec_bundle()
        spec_prefix = "../spec/zh" if (mode == "en_root" and has_zh_sub and ctx.text_code == "zh") else "../spec"
        rows = []
        for ch in chapters:
            title = ch["title_zh"] if ctx.text_code == "zh" else ch["title_en"]
            kind = ctx.pick({"en": ch["kind_en"]}, "spec.json") if ch["kind_en"] else ""
            href = f'{spec_prefix}/{ch["file"]}.html'
            rows.append(
                f'<tr><td class="num">{ch["n"]}</td>'
                f'<td><a href="{href}">{html.escape(title)}</a></td>'
                f'<td class="kind">{kind}</td></tr>'
            )
        head = "".join(f"<th>{html.escape(ctx.msg(k))}</th>" for k in ("spec_no", "spec_title", "spec_kind"))
        return (f'<div class="table-wrap"><table class="spec"><thead><tr>{head}</tr></thead>'
                f'<tbody>{"".join(rows)}</tbody></table></div>')

    # -- pages
    def coverage(self, file, code):
        """(translated, all) of the groups a page shows in one language: its own, the layout's and
        the scripts'."""
        counts = [I18N.coverage(I18N.only(self.files[path], code), code, path)
                  for path in (file, LAYOUT, *SCRIPTS)]
        return sum(c[0] for c in counts), sum(c[1] for c in counts)

    def render_page(self, pid, file, code):
        head, body = _read_page(file)
        where = f"{code}/{file}"
        cov = self.coverage(file, code)
        english = cov[0] < SHOWN_IN_ENGLISH_BELOW * cov[1]
        loc = lambda text, path: I18N.localize(I18N.only(text, code), code, path, english=english)
        page = {"id": pid, "file": file, "coverage": cov}
        page["title"] = loc(head["title"], file)
        page["description"] = loc(head["description"], file)
        ctx = Context(self, code, page, english)
        page["body"] = expand(loc(body, file), ctx, where)
        text = expand(loc(self.files[LAYOUT], LAYOUT), ctx, where)
        errors = check_leaks(text, f"{file} ({code})", code)
        if errors:
            raise BuildError("\n".join(errors))
        return text

    def assets(self, code):
        """{path: text or bytes} of one language's assets/: its scripts localized, the language's
        rules in site.css, plus the generated brand favicon.svg."""
        out = {}
        folder = os.path.join(SRC, "assets")
        for name in sorted(os.listdir(folder)):
            path = "assets/" + name
            if name.endswith(".js"):
                text = I18N.localize(I18N.only(read_src(path), code), code, path)
                errors = check_leaks(text, f"{path} ({code})", code)
                if errors:
                    raise BuildError("\n".join(errors))
                out[path] = text
            elif name.endswith(".css"):
                css = read_src(path).replace("{{brand-css}}", brand_css(self.brand_palette))
                if self.publish and name == "site.css":
                    css = re.sub(r"\n\.draft-tag\s*\{[^}]*\}", "", css)
                out[path] = css.replace("{{locale-css}}", I18N.css(code))
            else:
                with open(os.path.join(folder, name), "rb") as f:
                    out[path] = f.read()
        out["assets/favicon.svg"] = self.brand_favicon()
        return out

    def _spec_shell(self, *, title, description, active_file, chapters, body_html, page_toc=(),
                    lang="zh", site_rel="..", alt_href=None):
        """Shared static HTML shell for dist/spec/ (EN authoritative or ZH working) and dist/spec/zh/."""
        is_en = lang == "en"
        asset_lang = ("en" if is_en and "en" in self.codes
                      else ("zh" if "zh" in self.codes else self.codes[0]))
        assets = f"{site_rel}/{asset_lang}/assets"
        robots = "" if self.publish else '\n<meta name="robots" content="noindex">'
        if self.publish:
            draft_chip = ""
        elif is_en:
            draft_chip = '\n    <span class="brand-sub draft-tag" title="Local draft, not published">Draft</span>'
        else:
            draft_chip = '\n    <span class="brand-sub draft-tag" title="本地草稿，未公开">草稿</span>'
        footer_note = I18N.message("en" if is_en else "zh",
                                   "footer_publish" if self.publish else "footer_draft")
        beacon = ANALYTICS_BEACON + "\n" if self.publish else ""
        mark24 = self.brand_mark("24")
        mark22 = self.brand_mark("22")

        cls_idx = ' class="here"' if active_file == "index" else ""
        cls_pyi = ' class="here"' if active_file == "builtins" else ""
        nav_items = [
            f'<li><a{cls_idx} href="index.html">{"Overview · 0.2" if is_en else "总目录 · 0.2"}</a></li>'
        ]
        for ch in chapters:
            cls = ' class="here"' if ch["file"] == active_file else ""
            ch_title = ch["title_en"] if is_en else ch["title_zh"]
            nav_items.append(
                f'<li><a{cls} href="{ch["file"]}.html">'
                f'<span class="sp-n">{html.escape(ch["n"])}</span>'
                f'<span>{html.escape(ch_title)}</span></a></li>'
            )
        nav_items.append(
            f'<li class="sp-sep"><a{cls_pyi} href="builtins.html"><span class="sp-n">.pyi</span>'
            f'<span>{"Built-in Type Stub" if is_en else "内置类型桩"}</span></a></li>'
        )
        sidebar = (
            f'<nav id="toc" class="spec-nav" aria-label="{"Specification chapters" if is_en else "规范章节目录"}">\n'
            f'  <p class="toc-title">{"Laylark 0.2 Spec" if is_en else "Laylark 0.2 规范"}</p>\n'
            '  <ul>\n    ' + "\n    ".join(nav_items) + "\n  </ul>\n</nav>"
        )

        if page_toc:
            toc_links = "\n    ".join(
                f'<li class="lv{lvl}"><a href="#{hid}">{html.escape(txt)}</a></li>'
                for lvl, hid, txt in page_toc
            )
            inline_label = (f"On this page ({len(page_toc)} sections)"
                            if is_en else f"本页小节目录（{len(page_toc)} 节）")
            rail_label = "On this page" if is_en else "本页小节"
            rail_aria = "Section table of contents" if is_en else "本页小节目录"
            inline_toc = (
                f'<details class="spec-toc-inline"><summary>{inline_label}</summary>'
                f'<ul>{toc_links}</ul></details>\n'
            )
            rail_toc = (
                f'<aside class="spec-toc-rail" aria-label="{rail_aria}">\n'
                f'  <p class="toc-title">{rail_label}</p>\n'
                f'  <ul>\n    {toc_links}\n  </ul>\n</aside>'
            )
            layout_cls = "layout spec-layout has-rail"
        else:
            inline_toc = ""
            rail_toc = ""
            layout_cls = "layout spec-layout"

        on_idx = ' class="is-on" aria-current="page"' if active_file == "index" else ""
        on_err = ' class="is-on" aria-current="page"' if active_file == "20-errors" else ""
        on_pyi = ' class="is-on" aria-current="page"' if active_file == "builtins" else ""
        if alt_href:
            alt_btn = (
                f'\n    <a class="lang-link" href="{html.escape(alt_href, quote=True)}" lang="zh-CN">简体中文</a>'
                if is_en else
                f'\n    <a class="lang-link" href="{html.escape(alt_href, quote=True)}" lang="en">English</a>'
            )
        else:
            alt_btn = ""

        if is_en:
            html_lang, locale = "en", "en"
            skip_txt = "Skip to content"
            brand_sub = "0.2 Spec"
            menu_aria = "Page navigation"
            top_nav = (
                f'      <a{on_idx} href="index.html">Contents</a>\n'
                f'      <a{on_err} href="20-errors.html">Error Table</a>\n'
                f'      <a{on_pyi} href="builtins.html">Type Stub</a>\n'
                f'      <a href="{site_rel}/en/language.html">English site</a>\n'
                f'      <a href="{site_rel}/zh/language.html" lang="zh-CN">简体中文</a>\n'
                f'      <a href="{REPO_URL}">GitHub</a>'
            )
            toc_aria = "Specification chapters"
            theme_aria = "Switch color theme"
            foot_head = "Specification &amp; resources"
            alt_foot = f' · <a href="{html.escape(alt_href, quote=True)}" lang="zh-CN">简体中文</a>' if alt_href else ""
            foot_links = (
                f'        <li><a href="index.html">Laylark 0.2 Specification</a>{alt_foot}</li>\n'
                '        <li><a href="20-errors.html">130 basic error codes</a></li>\n'
                '        <li><a href="builtins.html">Read-only <code>laylark_builtins.pyi</code></a></li>\n'
                f'        <li><a href="{site_rel}/en/">English site</a> · <a href="{site_rel}/zh/" lang="zh-CN">简体中文</a></li>\n'
                f'        <li><a href="{site_rel}/llms.txt">llms.txt</a></li>\n'
                '        <li>Code &amp; site MIT · specification CC-BY-4.0</li>'
            )
        else:
            html_lang, locale = "zh-CN", "zh"
            skip_txt = "跳到正文"
            brand_sub = "0.2 规范"
            menu_aria = "页面导航"
            top_nav = (
                f'      <a{on_idx} href="index.html">规范目录</a>\n'
                f'      <a{on_err} href="20-errors.html">错误总表</a>\n'
                f'      <a{on_pyi} href="builtins.html">类型桩</a>\n'
                f'      <a href="{site_rel}/zh/language.html">中文官网</a>\n'
                f'      <a href="{site_rel}/en/language.html">English site</a>\n'
                f'      <a href="{REPO_URL}">GitHub</a>'
            )
            toc_aria = "规范章节目录"
            theme_aria = "切换配色主题"
            foot_head = "返回与资源"
            alt_foot = f' · <a href="{html.escape(alt_href, quote=True)}" lang="en">英文权威版</a>' if alt_href else ""
            foot_links = (
                f'        <li><a href="index.html">Laylark 0.2 规范总目录</a>{alt_foot}</li>\n'
                '        <li><a href="20-errors.html">130 项基本错误总表</a></li>\n'
                '        <li><a href="builtins.html">laylark_builtins.pyi 只读类型桩</a></li>\n'
                f'        <li><a href="{site_rel}/zh/">中文官网</a> · <a href="{site_rel}/en/">English site</a></li>\n'
                f'        <li><a href="{site_rel}/llms.txt">llms.txt</a></li>\n'
                '        <li>代码与站点 MIT · 语言规范 CC-BY-4.0</li>'
            )

        return f'''<!doctype html>
<html lang="{html_lang}" data-locale="{locale}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>{html.escape(title)}</title>
<meta name="description" content="{html.escape(description, quote=True)}">{robots}
<link rel="icon" type="image/svg+xml" href="{assets}/favicon.svg">
<link rel="stylesheet" href="{assets}/site.css">
<script>
  (function () {{
    try {{
      var t = localStorage.getItem('laylark-site-theme');
      if (t === 'dark' || t === 'light') document.documentElement.setAttribute('data-theme', t);
    }} catch (e) {{}}
  }})();
</script>
</head>
<body class="spec-page" data-page="spec">

<svg class="sprite" aria-hidden="true" focusable="false">
  <symbol id="i-menu" viewBox="0 0 24 24"><path d="M4 7h16M4 12h16M4 17h16"/></symbol>
  <symbol id="i-list" viewBox="0 0 24 24"><path d="M9 6h11M9 12h11M9 18h11"/><circle cx="4.5" cy="6" r="1"/><circle cx="4.5" cy="12" r="1"/><circle cx="4.5" cy="18" r="1"/></symbol>
  <symbol id="i-sun" viewBox="0 0 24 24"><circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4"/></symbol>
  <symbol id="i-moon" viewBox="0 0 24 24"><path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z"/></symbol>
  <symbol id="i-arrow" viewBox="0 0 24 24"><path d="M4 12h15M13 6l6 6-6 6"/></symbol>
</svg>

<a class="skip" href="#main">{skip_txt}</a>

<header class="topbar">
  <div class="topbar-in">
    <a class="brand" href="index.html"><span class="brand-logo">{mark24}</span><span class="brand-mark">Lay<span>lark</span></span></a>
    <span class="brand-sub">{brand_sub}</span>{draft_chip}
    <button class="icon-btn menu-btn" id="menu-btn" type="button" aria-label="{menu_aria}" aria-expanded="false" aria-controls="primary-nav"><svg class="ico"><use href="#i-menu"/></svg></button>
    <nav class="pages" id="primary-nav" aria-label="{menu_aria}">
{top_nav}
    </nav>
    <button class="icon-btn toc-btn" id="toc-btn" type="button" aria-label="{toc_aria}" aria-expanded="false" aria-controls="toc"><svg class="ico"><use href="#i-list"/></svg></button>{alt_btn}
    <button class="icon-btn" id="theme-btn" type="button" aria-label="{theme_aria}"><svg class="ico"><use href="#i-moon"/></svg></button>
  </div>
  <div class="progress" aria-hidden="true"><span id="progress-bar"></span></div>
</header>

<div class="{layout_cls}">
{sidebar}
<main id="main" class="page-content spec-main">
  <article class="spec-article">
    {inline_toc}{body_html}
  </article>
</main>
{rail_toc}
</div>

<footer class="foot">
  <div class="wrap foot-grid">
    <div>
      <span class="brand-mark foot-mark">{mark22}Lay<span>lark</span></span>
      <p>{footer_note}</p>
    </div>
    <div>
      <h4>{foot_head}</h4>
      <ul>
{foot_links}
      </ul>
    </div>
  </div>
</footer>

<script src="{assets}/site.js"></script>
{beacon}</body>
</html>
'''

    def _write_spec_edition(self, *, out_dir, chapters, lang, edition, site_rel, alt_prefix, pyi_src, pyi_lines, pyi_raw_lines, pyi_toc, pyi_row_html):
        """Write one complete 31-chapter + builtins + index spec edition into out_dir.
        edition is 'zh_working' (current zh_root), 'en_auth' (authoritative English), or 'zh_ref' (Chinese reference)."""
        os.makedirs(out_dir, exist_ok=True)
        is_en = lang == "en"
        is_zh_ref = edition == "zh_ref"
        ch_files = {c["file"] for c in chapters}
        md_dir = os.path.join(self.spec_dir, "zh") if is_zh_ref else self.spec_dir
        repo_rel_dir = "docs/spec/zh" if is_zh_ref else "docs/spec"

        with open(os.path.join(md_dir, "appendix-i-prelude.md"), encoding="utf-8") as f:
            app_i_text = f.read()
        m_md5 = re.search(r"`([0-9a-f]{32})`", app_i_text)
        if not m_md5 or m_md5.group(1) != "7095291bba5ab78d7a3f0021c7bbeb1b":
            raise BuildError(f"unexpected 0.2 prelude identity in {repo_rel_dir}/appendix-i-prelude.md")
        prelude_md5 = m_md5.group(1)

        def alt_for(stem):
            return f"{alt_prefix}/{stem}.html" if alt_prefix else None

        # 1. Render all 31 chapters
        for idx, ch in enumerate(chapters):
            src_path = ch["zh_path"] if is_zh_ref else ch["path"]
            with open(src_path, encoding="utf-8") as f:
                raw_md = f.read()
            clean_md = spec_md.clean_public_spec_markdown(raw_md, ch["file"] + ".md")
            rendered, toc, title_plain = spec_md.render_markdown(
                clean_md,
                highlight_fn=highlight,
                chapter_files=ch_files,
                add_error_ids=(ch["file"] == "20-errors"),
            )
            prev_ch = chapters[idx - 1] if idx > 0 else None
            next_ch = chapters[idx + 1] if idx + 1 < len(chapters) else None
            alt_url = alt_for(ch["file"])
            if is_en:
                prev_link = (
                    f'<a class="sp-prev" href="{prev_ch["file"]}.html">'
                    f'<span class="sp-dir">← Previous</span>'
                    f'<b>{html.escape(prev_ch["prefix_en"])} · {html.escape(prev_ch["title_en"])}</b></a>'
                    if prev_ch else '<span class="sp-empty"></span>'
                )
                next_link = (
                    f'<a class="sp-next" href="{next_ch["file"]}.html">'
                    f'<span class="sp-dir">Next →</span>'
                    f'<b>{html.escape(next_ch["prefix_en"])} · {html.escape(next_ch["title_en"])}</b></a>'
                    if next_ch else
                    '<a class="sp-next" href="builtins.html"><span class="sp-dir">Reference →</span>'
                    '<b>Read-only laylark_builtins.pyi</b></a>'
                )
                kind_chip = f'<span class="chip">{html.escape(ch["kind_en"])}</span>' if ch["kind_en"] else ""
                auth_chip = '<span class="chip chip-ok">Authoritative English</span>'
                alt_link = (
                    f' · <a href="{html.escape(alt_url, quote=True)}" lang="zh-CN">简体中文</a>'
                    if alt_url else ""
                )
                header_html = (
                    '<header class="spec-head">'
                    f'<p class="spec-crumb"><a href="index.html">Laylark 0.2 Spec</a>'
                    f' / <span>{html.escape(ch["prefix_en"])}</span>{kind_chip}{auth_chip}</p>'
                    f'<h1>{html.escape(title_plain or ch["title_en"])}</h1>'
                    f'<p class="spec-en-sub"><code>{repo_rel_dir}/{ch["file"]}.md</code>{alt_link}</p>'
                    '</header>'
                )
                pager_html = f'<nav class="spec-pager" aria-label="Chapter navigation">{prev_link}{next_link}</nav>'
                page_title = f'{ch["prefix_en"]} {ch["title_en"]} · Laylark 0.2 Specification'
                page_desc = f'Laylark 0.2 Specification {ch["prefix_en"]}: {ch["title_en"]}.'
                ref_banner = ""
            else:
                prev_link = (
                    f'<a class="sp-prev" href="{prev_ch["file"]}.html">'
                    f'<span class="sp-dir">← 上一章</span>'
                    f'<b>{html.escape(prev_ch["prefix_zh"])} · {html.escape(prev_ch["title_zh"])}</b></a>'
                    if prev_ch else '<span class="sp-empty"></span>'
                )
                next_link = (
                    f'<a class="sp-next" href="{next_ch["file"]}.html">'
                    f'<span class="sp-dir">下一章 →</span>'
                    f'<b>{html.escape(next_ch["prefix_zh"])} · {html.escape(next_ch["title_zh"])}</b></a>'
                    if next_ch else
                    '<a class="sp-next" href="builtins.html"><span class="sp-dir">配套参考 →</span>'
                    '<b>laylark_builtins.pyi 只读类型桩</b></a>'
                )
                kind_chip = f'<span class="chip">{html.escape(ch["kind_zh"])}</span>' if ch["kind_zh"] else ""
                ed_chip = '<span class="chip chip-warn">中文参考译本</span>' if is_zh_ref else ""
                alt_link = (
                    f' · <a href="{html.escape(alt_url, quote=True)}" lang="en">查看英文权威版 →</a>'
                    if alt_url else ""
                )
                header_html = (
                    '<header class="spec-head">'
                    f'<p class="spec-crumb"><a href="index.html">Laylark 0.2 规范</a>'
                    f' / <span>{html.escape(ch["prefix_zh"])}</span>{kind_chip}{ed_chip}</p>'
                    f'<h1>{html.escape(title_plain or ch["title_zh"])}</h1>'
                    f'<p class="spec-en-sub">{html.escape(ch["title_en"])} · <code>{repo_rel_dir}/{ch["file"]}.md</code>{alt_link}</p>'
                    '</header>'
                )
                ref_banner = (
                    '<div class="note"><p><strong>中文参考译本提示：</strong>本章为中文参考译本；规范性语义以 '
                    f'<a href="{html.escape(alt_url, quote=True)}">英文权威版（{html.escape(ch["prefix_en"])}）</a> 为准（第 0 章 0.1.5）。</p></div>\n'
                    if is_zh_ref and alt_url else ""
                )
                pager_html = f'<nav class="spec-pager" aria-label="章节导航">{prev_link}{next_link}</nav>'
                page_title = f'{ch["prefix_zh"]} {ch["title_zh"]} · Laylark 0.2 规范'
                page_desc = f'Laylark 0.2 规范 {ch["prefix_zh"]}：{ch["title_zh"]}（{ch["title_en"]}）。'

            page_html = self._spec_shell(
                title=page_title,
                description=page_desc,
                active_file=ch["file"],
                chapters=chapters,
                body_html=header_html + "\n" + ref_banner + rendered + "\n" + pager_html,
                page_toc=toc,
                lang=lang,
                site_rel=site_rel,
                alt_href=alt_url,
            )
            if is_en:
                leaks = check_leaks(page_html, f"spec/{ch['file']}.html (en)", "en")
                if leaks:
                    raise BuildError("\n".join(leaks))
            with open(os.path.join(out_dir, ch["file"] + ".html"), "w", encoding="utf-8", newline="\n") as f:
                f.write(page_html)

        # 2. Write cleaned public laylark_builtins.pyi and builtins.html
        with open(os.path.join(out_dir, "laylark_builtins.pyi"), "w", encoding="utf-8", newline="\n") as f:
            f.write(pyi_src)
        alt_builtins = alt_for("builtins")
        if is_en:
            builtins_body = (
                '<header class="spec-head">'
                '<p class="spec-crumb"><a href="index.html">Laylark 0.2 Spec</a> / <span>Built-in Type Stub</span>'
                '<span class="chip">Read-only · Non-runtime</span></p>'
                '<h1><code>laylark_builtins.pyi</code> Read-Only Built-In Declaration Stub</h1>'
                '<p class="spec-en-sub">For human reference, LSP completion, and AI agent prompting; never loaded at runtime (Chapter 2 §2.7.2, Appendix I).</p>'
                '<div class="cta spec-cta">'
                '<a class="btn btn-primary btn-sm" href="laylark_builtins.pyi" download>Download raw <code>laylark_builtins.pyi</code></a>'
                '<a class="btn btn-sm" href="appendix-a-builtins.html">Appendix A: Built-ins</a>'
                '<a class="btn btn-sm" href="appendix-i-prelude.html">Appendix I: Prelude</a>'
                '</div></header>'
                f'<figure class="code spec-pyi"><figcaption><code>docs/spec/laylark_builtins.pyi</code> · {len(pyi_raw_lines)} lines</figcaption>'
                f'<pre><code>{"".join(pyi_row_html)}</code></pre></figure>'
            )
            b_title = "laylark_builtins.pyi · Laylark 0.2 Specification"
            b_desc = "Official read-only built-in type declaration stub laylark_builtins.pyi for Laylark 0.2."
        else:
            builtins_body = (
                '<header class="spec-head">'
                '<p class="spec-crumb"><a href="index.html">Laylark 0.2 规范</a> / <span>配套类型桩</span>'
                '<span class="chip">只读 · 非运行时</span></p>'
                '<h1><code>laylark_builtins.pyi</code> 只读内置类型声明桩</h1>'
                '<p class="spec-en-sub">供人工查阅、LSP 补全与 AI Agent 提示使用，不参与任何解释器运行时加载（第 2 章 2.7.2、附录 I）。</p>'
                '<div class="cta spec-cta">'
                '<a class="btn btn-primary btn-sm" href="laylark_builtins.pyi" download>下载原始 <code>laylark_builtins.pyi</code></a>'
                '<a class="btn btn-sm" href="appendix-a-builtins.html">附录 A：内置清单</a>'
                '<a class="btn btn-sm" href="appendix-i-prelude.html">附录 I：前导库</a>'
                '</div></header>'
                f'<figure class="code spec-pyi"><figcaption><code>docs/spec/laylark_builtins.pyi</code> · {len(pyi_raw_lines)} 行</figcaption>'
                f'<pre><code>{"".join(pyi_row_html)}</code></pre></figure>'
            )
            b_title = "laylark_builtins.pyi · Laylark 0.2 规范"
            b_desc = "Laylark 0.2 官方只读内置类型声明桩 laylark_builtins.pyi。"
        builtins_html = self._spec_shell(
            title=b_title,
            description=b_desc,
            active_file="builtins",
            chapters=chapters,
            body_html=builtins_body,
            page_toc=pyi_toc,
            lang=lang,
            site_rel=site_rel,
            alt_href=alt_builtins,
        )
        if is_en:
            leaks = check_leaks(builtins_html, "spec/builtins.html (en)", "en")
            if leaks:
                raise BuildError("\n".join(leaks))
        with open(os.path.join(out_dir, "builtins.html"), "w", encoding="utf-8", newline="\n") as f:
            f.write(builtins_html)

        # 3. Build index.html
        alt_index = alt_for("index")
        if is_en:
            rows = []
            for ch in chapters:
                rows.append(
                    f'<tr><td class="num">{html.escape(ch["n"])}</td>'
                    f'<td><a href="{ch["file"]}.html"><b>{html.escape(ch["title_en"])}</b></a></td>'
                    f'<td class="kind">{html.escape(ch["kind_en"])}</td></tr>'
                )
            zh_cta = (
                f'<a class="btn btn-sm" href="{html.escape(alt_index, quote=True)}" lang="zh-CN">简体中文</a>'
                if alt_index else ""
            )
            idx_body = (
                '<header class="spec-head">'
                '<p class="spec-crumb"><span>LAYLARK · SPECIFICATION</span>'
                '<span class="chip chip-ok">0.2</span>'
                '<span class="chip chip-ok">Authoritative English</span></p>'
                '<h1>Laylark 0.2 Language Specification</h1>'
                '<p class="lead">Complete online specification for Laylark 0.2 (Chapters 0–21 and Appendices A–I, with Appendix D deleted and Appendix B normative) and the official read-only built-in declaration stub. '
                'This English text is the authoritative normative baseline for Laylark 0.2 (Chapter 0 §0.1.5).</p>'
                '<div class="cta spec-cta">'
                '<a class="btn btn-primary btn-sm" href="00-scope.html">Start reading at Chapter 0 <svg class="ico"><use href="#i-arrow"/></svg></a>'
                '<a class="btn btn-sm" href="20-errors.html#s-20-3">130 basic error codes</a>'
                '<a class="btn btn-sm" href="builtins.html">View <code>laylark_builtins.pyi</code></a>'
                '<a class="btn btn-sm" href="laylark_builtins.pyi" download>Download <code>.pyi</code></a>'
                f'{zh_cta}</div></header>'
                '<dl class="spec-facts">'
                '<div><dt>Language version &amp; marker</dt><dd><code>from __future__ import laylark_0_2</code></dd></div>'
                f'<div><dt>Prelude MD5 (Appendix I)</dt><dd><a href="appendix-i-prelude.html"><code>{prelude_md5}</code></a> · 1191 B</dd></div>'
                '<div><dt>Basic error codes (Chapter 20)</dt><dd><a href="20-errors.html#s-20-3">130 total</a> (110 active · 20 retired)</dd></div>'
                f'<div><dt>Read-only type stub</dt><dd><a href="builtins.html"><code>laylark_builtins.pyi</code></a> ({len(pyi_raw_lines)} lines, <a href="laylark_builtins.pyi" download>download</a>)</dd></div>'
                '</dl>'
                '<div class="note"><p><strong>Authoritative specification reader.</strong> Rendered statically from the 31 normative chapters in <code>docs/spec/</code> and <code>laylark_builtins.pyi</code>. '
                f'For guided tours and runnable examples, return to the <a href="{site_rel}/en/language.html">Language page</a>.</p></div>'
                '<h2>Chapters and Appendices (31 documents)</h2>'
                '<div class="table-wrap spec-table"><table class="spec">'
                '<thead><tr><th>No.</th><th>Title</th><th>Status</th></tr></thead>'
                f'<tbody>{"".join(rows)}</tbody></table></div>'
            )
            idx_title = "Laylark 0.2 Language Specification"
            idx_desc = "Authoritative English Laylark 0.2 Language Specification: Chapters 0–21, Appendices A–I, 130 basic error codes, and read-only laylark_builtins.pyi."
        else:
            rows = []
            for ch in chapters:
                rows.append(
                    f'<tr><td class="num">{html.escape(ch["n"])}</td>'
                    f'<td><a href="{ch["file"]}.html"><b>{html.escape(ch["title_zh"])}</b></a>'
                    f'<span class="sp-en">{html.escape(ch["title_en"])}</span></td>'
                    f'<td class="kind">{html.escape(ch["kind_zh"])}</td></tr>'
                )
            ed_badge = (
                '<span class="chip chip-warn">中文参考译本</span>'
                if is_zh_ref else '<span class="chip">中文工作文本</span>'
            )
            en_cta = (
                f'<a class="btn btn-sm" href="{html.escape(alt_index, quote=True)}" lang="en">English (Authoritative) →</a>'
                if is_zh_ref and alt_index else ""
            )
            lead_tail = (
                f'本目录为中文参考译本；规范性语义以 <a href="{html.escape(alt_index, quote=True)}">英文权威版</a> 为唯一基准（第 0 章 0.1.5）。'
                if is_zh_ref and alt_index else
                '开发阶段以中文为工作文本，正式发布后以英文文本为规范基准（第 0 章 0.1.5）。'
            )
            note_body = (
                '<div class="note"><p><strong>中文参考译本说明：</strong>本目录由 <code>docs/spec/zh/</code> 静态渲染生成，供中文读者对照查阅；当译文与英文表述存在细微差异时，一律以 '
                f'<a href="{html.escape(alt_index, quote=True)}">英文权威规范</a> 为准。查看语言主题导览与可运行示例请返回 '
                f'<a href="{site_rel}/zh/language.html">中文语言页</a> 或 <a href="{site_rel}/en/language.html">English Language page</a>。</p></div>'
                if is_zh_ref and alt_index else
                f'<div class="note"><p><strong>只读规范站说明：</strong>本目录由构建脚本直接从仓库 <code>docs/spec/</code> 31 份正式章节与 '
                f'<code>laylark_builtins.pyi</code> 静态渲染生成，不含内部历史讨论与评审记录。'
                f'查看语言主题导览与可运行示例请返回 <a href="{site_rel}/zh/language.html">中文语言页</a> 或 <a href="{site_rel}/en/language.html">English Language page</a>。</p></div>'
            )
            idx_body = (
                '<header class="spec-head">'
                '<p class="spec-crumb"><span>LAYLARK · SPECIFICATION</span>'
                f'<span class="chip chip-ok">0.2</span>{ed_badge}</p>'
                f'<h1>{"Laylark 0.2 语言规范（中文参考译本）" if is_zh_ref else "Laylark 0.2 语言规范"}</h1>'
                f'<p class="lead">Laylark 0.2 完整在线规范（第 0–21 章、附录 A–I，其中附录 D 已删、附录 B 为规范性附录）及官方只读内置类型桩。{lead_tail}</p>'
                '<div class="cta spec-cta">'
                '<a class="btn btn-primary btn-sm" href="00-scope.html">从第 0 章开始阅读 <svg class="ico"><use href="#i-arrow"/></svg></a>'
                '<a class="btn btn-sm" href="20-errors.html#s-20-3">130 项基本错误总表</a>'
                '<a class="btn btn-sm" href="builtins.html">查看 <code>laylark_builtins.pyi</code></a>'
                '<a class="btn btn-sm" href="laylark_builtins.pyi" download>下载 <code>.pyi</code></a>'
                f'{en_cta}</div></header>'
                '<dl class="spec-facts">'
                '<div><dt>语言版本与文件标记</dt><dd><code>from __future__ import laylark_0_2</code></dd></div>'
                f'<div><dt>前导库 MD5（附录 I）</dt><dd><a href="appendix-i-prelude.html"><code>{prelude_md5}</code></a> · 1191 B</dd></div>'
                '<div><dt>基本错误编号（第 20 章）</dt><dd><a href="20-errors.html#s-20-3">共 130 条</a>（110 有效 · 20 作废保留）</dd></div>'
                f'<div><dt>只读类型声明桩</dt><dd><a href="builtins.html"><code>laylark_builtins.pyi</code></a>（{len(pyi_raw_lines)} 行，<a href="laylark_builtins.pyi" download>直接下载</a>）</dd></div>'
                '</dl>'
                f'{note_body}'
                '<h2>章节与附录总目录（31 篇）</h2>'
                '<div class="table-wrap spec-table"><table class="spec">'
                '<thead><tr><th>章</th><th>标题 / English title</th><th>性质</th></tr></thead>'
                f'<tbody>{"".join(rows)}</tbody></table></div>'
            )
            idx_title = "Laylark 0.2 语言规范（中文参考译本）" if is_zh_ref else "Laylark 0.2 语言规范"
            idx_desc = "Laylark 0.2 在线语言规范：第 0–21 章、附录 A–I、130 项基本错误总表与只读内置类型桩 laylark_builtins.pyi。"

        index_html = self._spec_shell(
            title=idx_title,
            description=idx_desc,
            active_file="index",
            chapters=chapters,
            body_html=idx_body,
            page_toc=(),
            lang=lang,
            site_rel=site_rel,
            alt_href=alt_index,
        )
        if is_en:
            leaks = check_leaks(index_html, "spec/index.html (en)", "en")
            if leaks:
                raise BuildError("\n".join(leaks))
        with open(os.path.join(out_dir, "index.html"), "w", encoding="utf-8", newline="\n") as f:
            f.write(index_html)

    def write_spec(self):
        """Render the 31 official Laylark 0.2 chapters + laylark_builtins.pyi into dist/spec/
        (and dist/spec/zh/ when docs/spec/*.md is authoritative English with a docs/spec/zh/ mirror)."""
        spec_out = os.path.join(self.out, "spec")
        mode, has_zh_sub, chapters = self._spec_bundle()

        with open(self.builtins_pyi, encoding="utf-8") as f:
            raw_pyi = f.read()
        pyi_src = spec_md.clean_public_builtins_pyi(raw_pyi)
        pyi_lines = highlight(pyi_src)
        pyi_raw_lines = pyi_src.replace("\r\n", "\n").split("\n")
        pyi_toc = []
        pyi_row_html = []
        for idx, (raw_l, hl_l) in enumerate(zip(pyi_raw_lines, pyi_lines), 1):
            anchor = ""
            m_sec = re.match(r"^#\s+(\d)\.\s+(.+)$", raw_l)
            m_sub = re.match(r"^#\s+---\s+(\d+\.\d+)\s+([^-]+?)\s*-*\s*$", raw_l)
            if m_sec and idx > 1 and pyi_raw_lines[idx - 2].startswith("# ==="):
                aid = f"pyi-{m_sec.group(1)}"
                label = m_sec.group(2).strip().replace("`", "")
                pyi_toc.append((2, aid, f"{m_sec.group(1)}. {label}"))
                anchor = f' id="{aid}"'
            elif m_sub:
                aid = "pyi-" + m_sub.group(1).replace(".", "-")
                label = m_sub.group(2).strip().replace("`", "")
                pyi_toc.append((3, aid, f"{m_sub.group(1)} {label}"))
                anchor = f' id="{aid}"'
            pyi_row_html.append(
                f'<span class="ln"{anchor}><span class="no">{idx}</span>'
                f'<span class="tx">{hl_l or " "}</span></span>'
            )

        common = dict(
            chapters=chapters,
            pyi_src=pyi_src,
            pyi_lines=pyi_lines,
            pyi_raw_lines=pyi_raw_lines,
            pyi_toc=pyi_toc,
            pyi_row_html=pyi_row_html,
        )
        if mode == "zh_root":
            self._write_spec_edition(
                out_dir=spec_out,
                lang="zh",
                edition="zh_working",
                site_rel="..",
                alt_prefix=None,
                **common,
            )
        else:
            self._write_spec_edition(
                out_dir=spec_out,
                lang="en",
                edition="en_auth",
                site_rel="..",
                alt_prefix="zh" if has_zh_sub else None,
                **common,
            )
            if has_zh_sub:
                self._write_spec_edition(
                    out_dir=os.path.join(spec_out, "zh"),
                    lang="zh",
                    edition="zh_ref",
                    site_rel="../..",
                    alt_prefix="..",
                    **common,
                )

    def write(self):
        for code in self.codes:
            base = os.path.join(self.out, code)
            os.makedirs(os.path.join(base, "assets"), exist_ok=True)
            for pid, file, _ in PAGES:
                text = self.render_page(pid, file, code)
                with open(os.path.join(base, file), "w", encoding="utf-8", newline="\n") as f:
                    f.write(text)
            for path, data in self.assets(code).items():
                target = os.path.join(base, *path.split("/"))
                if isinstance(data, bytes):
                    with open(target, "wb") as f:
                        f.write(data)
                else:
                    with open(target, "w", encoding="utf-8", newline="\n") as f:
                        f.write(data)
        self.write_spec()
        small = self.toolchain.runs["brand:official_small"]
        (Path(self.out) / "favicon.ico").write_bytes(brand_ico(small, self.brand_palette))
        with open(os.path.join(self.out, "index.html"), "w", encoding="utf-8", newline="\n") as f:
            f.write(home(publish=self.publish))


def home(publish=False):
    """The root page: it leads to the language chosen last, else the first of the browser's
    languages that the site offers, else English; without scripts, to English. Among the
    published languages only, as an incubating one is not offered. From RNL's site/build.py."""
    codes = I18N.published
    choices = sorted([(match, code) for code in codes for match in I18N.locales[code]["matches"]],
                     key=lambda item: len(item[0]), reverse=True)
    alternates = "\n".join(f'<link rel="alternate" hreflang="{I18N.locales[code]["html_lang"]}" href="{code}/">'
                           for code in codes)
    links = " · ".join(f'<a href="{code}/" hreflang="{I18N.locales[code]["html_lang"]}" '
                       f'lang="{I18N.locales[code]["html_lang"]}">{html.escape(I18N.locales[code]["name"])}</a>'
                       for code in codes)
    robots = "" if publish else '\n<meta name="robots" content="noindex">'
    return f'''<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>Laylark</title>{robots}
<link rel="icon" type="image/svg+xml" href="{I18N.default}/assets/favicon.svg">
{alternates}
<link rel="alternate" hreflang="x-default" href="{I18N.default}/">
<script>
var codes = {json.dumps(codes)}, choices = {json.dumps(choices)}, selected;
try {{ selected = localStorage.getItem('laylark-site-language'); }} catch (error) {{}}
if (codes.indexOf(selected) === -1) {{
  var preferences = navigator.languages || [navigator.language || ''];
  selected = {json.dumps(I18N.default)};
  outer: for (var i = 0; i < preferences.length; i++) {{
    var language = preferences[i].toLowerCase();
    for (var j = 0; j < choices.length; j++) {{
      var match = choices[j][0];
      if (language === match || language.indexOf(match + '-') === 0) {{ selected = choices[j][1]; break outer; }}
    }}
  }}
}}
var to = selected + '/';
if (location.protocol === 'file:') to += 'index.html';
location.replace(to + location.search + location.hash);
</script>
<noscript><meta http-equiv="refresh" content="0; url={I18N.default}/"></noscript></head>
<body><p>{links}</p></body></html>
'''


def write_llms(out, base, toolchain, site=None):
    """llms.txt from src/llms.txt, with {{site}} as BASE (a URL ending in /, or empty),
    {{spec-llms}} reflecting the active spec tree mode, and {{example:NAME}} as that example's
    source, indented as a code block. English only."""
    spec_site = site or Site(toolchain, None, out, ["en"], publish=True)
    mode, has_zh_sub, _ = spec_site._spec_bundle()
    if mode == "en_root":
        spec_lines = (
            f"- [0.2 Specification (Authoritative English)]({base}spec/index.html): "
            "all 31 official chapters, 130 error codes, and prelude MD5"
        )
        if has_zh_sub:
            spec_lines += (
                f"\n- [0.2 Specification (Chinese reference translation)]({base}spec/zh/index.html): "
                "Chinese reference mirror of the 31 chapters"
            )
    else:
        spec_lines = (
            f"- [0.2 Specification (Chinese working text)]({base}spec/index.html): "
            "all 31 official chapters, 130 error codes, and prelude MD5"
        )
    text = read_src("llms.txt")
    text = text.replace("{{spec-llms}}", spec_lines)
    text = text.replace("{{site}}", base)

    def example(m):
        if m.group(1) not in toolchain.runs:
            raise BuildError(f"llms.txt: no example {m.group(1)!r}")
        src = toolchain.runs[m.group(1)]["source"].rstrip("\n")
        return "\n".join(("    " + l) if l else "" for l in src.split("\n"))
    text = re.sub(r"\{\{example:([\w.@-]+)\}\}", example, text)
    if "{{" in text:
        raise BuildError("llms.txt: a marker other than {{site}} is left")
    if CJK.search(text):
        raise BuildError("llms.txt: it is in English only")
    with open(os.path.join(out, "llms.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def print_status(report, verbose=False):
    for code, rows in report.items():
        done = sum(r[1] for r in rows)
        total = sum(r[2] for r in rows)
        stale = sum(len(r[4]) for r in rows)
        print(f"{code} ({I18N.english_name(code)}): {done}/{total} texts translated"
              + f", {total - done} missing, {stale} stale")
        for path, d, t, missing, old in rows:
            print(f"  {path:24} {d:4}/{t:<4}" + (f"  {len(old)} stale" if old else ""))
            if verbose:
                for k in missing:
                    print(f"      missing: {k[:100]}")
                for k in old:
                    print(f"      stale:   {k[:100]}")


def main(argv):
    ap = argparse.ArgumentParser(prog="build.py", description=__doc__.split("\n\n")[0])
    ap.add_argument("--out", default=os.path.join(SITE, "dist"))
    ap.add_argument("--check", action="store_true",
                    help="check the sources only: run nothing, write nothing")
    ap.add_argument("--status", action="store_true",
                    help="how far each language is, with the missing and stale texts; write nothing")
    ap.add_argument("--incubating", action="store_true",
                    help="also build the languages not yet published, for a preview or a test")
    ap.add_argument("--publish", action="store_true",
                    help="publish mode: omit noindex and draft badge, switch footer to public wording")
    ap.add_argument("--base-url", default="",
                    help="absolute address of the site root for llms.txt, ending in /")
    ap.add_argument("--laylark-bin", help="Laylark CLI (default LAYLARK_BIN or local release/PATH)")
    ap.add_argument("--wasm", help="Wasm module (default LAYLARK_WASM or local wasm/release)")
    ap.add_argument("--spec-dir", help="Override docs/spec directory (for testing dual-mode spec trees)")
    ap.add_argument("--viewer-version", help="Desktop viewer release version X.Y.Z (default newest viewer-v* tag or Cargo.toml)")
    ap.add_argument("--core-version", help="Core CLI release version X.Y.Z (default newest core-v* tag or Cargo.toml)")
    a = ap.parse_args(argv)
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(errors="backslashreplace")
    t0 = time.time()
    codes = [c for c in I18N.codes if c in I18N.published or a.incubating or a.check]
    try:
        if a.status:
            check_texts()
            print_status(status(), verbose=True)
            return 0
        site = Site(
            None, None, os.path.abspath(a.out), codes,
            publish=a.publish, spec_dir=a.spec_dir,
            viewer_version=a.viewer_version, core_version=a.core_version,
        )
        site.check_sources()
        if a.check:
            for _, file, _ in PAGES:
                for code in codes:
                    text = I18N.localize(I18N.only(site.files[file], code), code, file)
                    errors = check_leaks(text, f"{file} ({code})", code)
                    if errors:
                        raise BuildError("\n".join(errors))
            groups = sum(len(I18N.keys(t)) for t in site.files.values())
            print(f"ok: {groups} text groups in {len(site.files)} source files, languages {', '.join(codes)}")
            print_status(status())
            return 0
        out = site.out
        if os.path.isdir(out):
            shutil.rmtree(out)
        os.makedirs(out)
        toolchain = Toolchain(a.laylark_bin)
        toolchain.run_examples()
        toolchain.run_brand_logo()
        cases = toolchain.build_viewer(os.path.join(out, "viewer"), a.wasm)
        site.toolchain = toolchain
        site.cases_index = cases
        site.write()
        write_llms(out, a.base_url, toolchain, site)
    except BuildError as e:
        print(f"build.py: {e}", file=sys.stderr)
        return 1
    print(f"site: {out} ({time.time() - t0:.1f} s), languages {', '.join(codes)}")
    print_status(status())
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
