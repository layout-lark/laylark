"""Run with python -I -B tests/differential.py. No Python dependency in Rust or CI.

Capture the real frozen tests' run_files calls, with their original assertions.
Run the language subset through a frozen module and the domain suites through
real entry or single-cell generation. Compare prints, numeric conversion warnings,
first errors and generated GDS. Check accepted discrepancies on both sides.
"""
from collections import Counter
from contextlib import ExitStack
from pathlib import Path
from fractions import Fraction
from unittest.mock import patch
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import unittest

if not (sys.flags.isolated and sys.dont_write_bytecode):
    raise SystemExit("Use python -I -B tests/differential.py")

HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "prototype"))
from tests import helpers, test_ch02_values as ch2, test_ch03_eval as ch3, test_ch04_modules as ch4
from tests import test_ch05_cells as ch5, test_ch06_geometry as ch6, test_ch07_layers as ch7
from tests import test_ch08_placement as ch8, test_ch18_tech as ch18
from tests import test_ch11_names as ch11, test_ch09_flatten as ch9, test_ch12_gds_file as ch12, test_ch13_pins as ch13
from tests import test_ch14_netlist as ch14, nlhelpers, test_ch13_electrical as electrical
from tests import test_review_tech as dual
from tests import test_ch16_declarations as decl, test_ch16_selection as selections
from tests import test_ch16_statement_trace as statements, test_ch16_keepout as keepout
from laylark.errors import LaylarkError, ResourceAbort, AdapterDiagnostic

ORACLE = helpers.run_files
HEADER = helpers.MARKER
CASES = []
EXCLUDED = Counter()


def outcome(result):
    prints = "".join(" " + text.encode().hex() for text in result.log)
    warnings = "".join(" !" + str(v) for _, phase, v, _ in result.runtime_warnings
                       if phase != "bbox_redefined")
    return "ok" + prints + warnings


def driver(function):
    # The last initializer observes completed contracts, initializers and
    # frozen module graphs. Entry-phase writes need the actual PR3 wrapper.
    return (HEADER + f'load("top.lyk", "{function}")\n'
            'class OracleHarness:\n    def OracleHarness(self):\n'
            f'        {function}()\n')


def add(group, label, files, paths, expected, entry="top.lyk", deferred=False):
    files = dict(files)
    if not deferred and not entry.startswith("!"):
        top = files[entry]
        if helpers.IMPL in top and top.endswith("    place(_ROOT())\n"):
            prefix, rest = top.split(helpers.IMPL, 1)
            body = rest.split("def main():\n", 1)[1].removesuffix("    place(_ROOT())\n")
            files[entry] = prefix + helpers.IMPL + "\ndef main():\n" + body
            files["driver.lyk"] = driver("main")
            entry = "driver.lyk"
        # Scope the corpus by source features, independently of Rust's result.
        if any(re.search(r"(?m)^\s*@(?!abstract\b)|\b(?:layer|layer_map|box|place|tech|pin|polygon|region|gds_file|path|text|name_layer|set_bbox)\s*\(", src)
               for name, src in files.items() if name.endswith('.lyk') and isinstance(src, str)):
            EXCLUDED[group, 'domain source in module-only harness'] += 1
            return
    # Compare only the common language. Root assembly has dedicated 0.2
    # tests because the frozen interpreter has no mount table.
    if paths:
        return
    request = [entry]
    for name, src in files.items():
        data = ch4.as_bytes(src)
        if name.endswith(".lyk"):
            data = data.replace(b"import laylark_0_1", b"import laylark_0_2", 1)
        request.append(name + ":" + data.hex())
    CASES.append((group, label, "\t".join(request), expected, deferred))


def capture(group, current, files, *args, **kw):
    def save(expected):
        unsupported = sorted(set(kw) - {"paths", "limits", "entry", "args", "kwargs", "cell", "tech", "gds_paths"})
        reasons = []
        if args:
            reasons.append("positional harness arguments")
        if unsupported:
            reasons.append("unsupported options " + ", ".join(unsupported))
        if "top.lyk" not in files:
            reasons.append("missing top.lyk")
        if reasons:
            EXCLUDED[group, " / ".join(reasons)] += 1
            return
        if (current[0].endswith("Reachability.test_units")
                and 'units=b"' + "\\x00" * 16 + '"' in files["top.lyk"]):
            assert expected == "E10-7"
            add("spec", "zero-units", files, [], "E5-4", "!top.lyk")
            return
        # §5.2.2(3) rejects a caller's placement before the callee can register a waiver.
        if current[0].endswith("WaiverRegistration.test_foreign_placement_handle_is_rejected"):
            assert expected == "E16-4"
            add("spec", "foreign-placement", files, [], "E5-1", "!top.lyk")
            return
        entry = kw.get("entry", "")
        if "cell" in kw:
            pos = ",".join(map(str, kw.get("args", ())))
            named = ",".join(k + "=" + str(v) for k, v in kw.get("kwargs", ()))
            entry = ":".join(["#cell", kw["cell"], kw["tech"], pos, named])
        if kw.get("gds_paths"):
            entry = "#gds:" + ",".join(kw["gds_paths"])
        # 0.2 changed these four frozen observations. Verify the old outcome
        # and the exact new diagnostic independently.
        label = current[0]
        if (label.endswith("SingleCellEntry.test_binding_and_tech_errors")
                and kw.get("tech") in ("BaseTech", "len")):
            # §5.7 requires an actual local module definition.
            assert expected == {"BaseTech": "E18-11", "len": "E18-7"}[kw["tech"]]
            add("spec", label, files, [], "E4-2", "!top.lyk|" + entry)
        elif label.endswith("NetlistBuiltin.test_helper_function_in_entry_is_fine"):
            assert expected.startswith("ok ")
            add("spec", label, files, [], "E14-4", "!top.lyk|" + entry)
        elif label.endswith("WaiverRegistration.test_qualified_target_forms_and_zero_hits"):
            # §16.2.4 retired the double-colon spelling.
            assert expected.startswith("ok ")
            add("spec", label, files, [], "E16-4", "!top.lyk|" + entry)
        else:
            add(group, label, files, kw.get("paths", ()), expected, "!top.lyk|" + entry)
    try:
        result = ORACLE(files, *args, **kw)
    except (LaylarkError, AdapterDiagnostic) as exc:
        save(exc.ident if isinstance(exc, AdapterDiagnostic) else exc.code)
        raise
    except ResourceAbort:
        save("abort")
        raise
    save(outcome(result[0]) + " gds=" + result[0].gds.hex())
    return result


def collect():
    suites = [(ch2, None),
              (ch3, [ch3.NameResolutionTest, ch3.StatementTest, ch3.IterationTest, ch3.OrderAndBindingTest, ch3.ClassTest]),
              (ch5, None), (ch6, [ch6.TestLanguage]), (ch7, None), (ch8, None),
              (ch9, [ch9.Copying, ch9.Readback, ch9.References, ch9.Grid, ch9.Errors]),
              (ch11, [ch11.Reachability]),
              (ch12, [ch12.GdsFile, ch12.Merge]), (ch13, None),
              (electrical, [electrical.Electrical, electrical.RootBinding]),
              (ch14, [ch14.Views, ch14.NetlistBuiltin, ch14.DialectComparison]),
              (ch18, None), (dual, None), (decl, None), (selections, [selections.SelectionValues]),
              (statements, None), (keepout, None)]
    loader = unittest.defaultTestLoader
    current = [""]
    for mod, classes in suites:
        group = mod.__name__.split(".")[-1]
        tests = (loader.loadTestsFromModule(mod) if classes is None else
                 [loader.loadTestsFromTestCase(cls) for cls in classes])
        with ExitStack() as ctx:
            def observe(files, *args, **kw):
                return capture(group, current, files, *args, **kw)
            for owner in [helpers, mod, nlhelpers] + ([ch8] if mod is ch7 else []):
                if hasattr(owner, "run_files"):
                    ctx.enter_context(patch.object(owner, "run_files", observe))
            if mod is selections:
                # SelectionValues calls Interp.run directly, bypassing run_files.
                def run_entry(self, body, top="", enabled=True):
                    files = {"top.lyk": selections.entry_src(body, top)}
                    return observe(files)[0].log
                ctx.enter_context(patch.object(selections.SelectionValues, "run_entry", run_entry))
            for suite in tests:
                for test in suite:
                    current[0] = test.id()
                    result = test.run()
                    if not result.wasSuccessful():
                        raise AssertionError((test.id(), result.errors, result.failures))


def conformance():
    for folder, pattern in [("review-r1", "[acdntv][0-9]*.lyk"), ("review-r2", "[at][0-9]*.lyk"), ("review-r3", "[cn][0-9]*.lyk")]:
        directory = ROOT / "conformance" / folder
        cases = list(directory.glob(pattern))
        if folder == "review-r1":
            cases.extend(directory / f for f in ["s04-no-subclass.lyk", "s12-shape-base.lyk"])
        for file in sorted(cases):
            top = file.read_text(encoding="utf8")
            if folder == "review-r3" and file.name.startswith("c") and "class T(BaseTech)" not in top:
                continue
            single = "# cell: TOP " in top
            future = single or (folder == "review-r2" and file.name.startswith(("a13-", "a17-")))
            future |= folder == "review-r3" and "class T(BaseTech)" in top
            unwrapped = folder == "review-r1" and file.name.startswith(("v25-", "v26-", "v28-", "v29-"))
            if not (future or unwrapped) and (top.count("@cell(") != 1 or '@cell(name="top", tech=BaseTech)' not in top
                               or re.search(r"(?m)\buse\(|\bwhile True|\b(?:DBU|GRID)\b", top)):
                continue
            files = {"top.lyk": top, "testlib.lyk": (directory / "testlib.lyk").read_text(encoding="utf8")}
            try:
                options = dict(cell="TOP", tech="Process", args=[1, Fraction(1), Fraction(1)],
                               kwargs=[("w", Fraction(1)), ("nf", 1)]) if single else {}
                result = ORACLE(files, **options)[0]
                expected = outcome(result) + " gds=" + result.gds.hex()
            except LaylarkError as exc:
                expected = exc.code
            except ResourceAbort:
                expected = "abort"
            add(folder, file.name, files, [], expected, "!top.lyk|#single" if single else "!top.lyk")


    file = ROOT / "conformance/third_party/starlark-go/cases/dict-04.lyk"
    files = {"top.lyk": file.read_text(encoding="utf8")}
    try:
        ORACLE(files)
    except LaylarkError as exc:
        files["top.lyk"] = files["top.lyk"].split("@cell(", 1)[0]
        add("starlark-go", file.name, files, [], exc.code)
    else:
        raise AssertionError("dict-04 must reject the unhashable key")


def attributes():
    # Use direct constructor calls so the prototype visits their type arguments.
    prefix = HEADER + "d = {'T': Box}\ns = 'abc'\n"
    for body in [
        "'a'.upper += 1/0", "n = 1\nn.missing += 1",
        "x: d.T = 1", "x: s.upper = 1", "x: s.upper.bad = 1", "x: d.get.bad = 1",
        "x: len.bad = 1", "x: um.bad = 1", "x: DBU.bad = 1", "x: GRID.bad = 1", "x: Unknown.T = 1",
        "x = list[d.T]()", "x = list[s.upper]()", "x = list[s.upper.bad]()",
        "x: sel.all = 1", "x = list[sel.all]()",
    ]:
        files = {"top.lyk": prefix + body + "\n"}
        try:
            ORACLE(files)
        except LaylarkError as exc:
            add("attributes", body, files, [], exc.code, entry="!top.lyk")
        else:
            raise AssertionError(body)


def type_value():
    # §2.3.4 explicitly gives this value a representation. The prototype
    # recognizes the subscript only in a direct constructor call.
    files = {"top.lyk": helpers.entry_src("c = list[int]\nprint(str(c), repr(c))")}
    try:
        ORACLE(files)
    except LaylarkError as exc:
        if exc.code != "E2-2":
            raise
    else:
        raise AssertionError("prototype now accepts standalone type values")
    add("spec", "type-value", files, [], "ok " + b"<type list[int]> <type list[int]>".hex())


def inherited_module_cell():
    files = {"top.lyk": helpers.entry_src("pass", """
        @cell(name="plain", tech=BaseTech)
        def C(n): pass
        class Base(BaseTech):
            dbu=nm
            grid=nm
            draw=C
        class Child(Base):
            @cell(name="method")
            def draw(self): pass
    """)}
    ORACLE(files)
    add("spec", "inherited module cell", files, [], "E3-13", "!top.lyk")


def probes():
    g, nl = ch12, nlhelpers
    yield "plex",g.program('place(La())\nplace(Lb())',cells='@cell(tech=T,name="same")\ndef La(): place(node_rec([(0,0)]),layer=M1)\n@cell(tech=T,name="same")\ndef Lb(): place(node_rec([(0,0)],plex=0),layer=M1)\n')
    yield "rename",g.program('pass',entry='gds_file("hier.gds", layers={(1,0): M1, (2,3): M1}, rename={"TOPX":"Q","LEAF":"Q"})\n    fail("after mount")')
    for name,fmt,stmt,expr in [
        ("cdl","cdl",".lib FF\n*.MEGA\n.endl\n.lib TT\n.param x=1M\n.endl","n.params['x']"),
        ("switch","spectre","simulator lang=spice\n.subckt s a\nM1 a a a a nch m=2 mult=3\n.ends","n.subckts['s'].devices['M1'].count"),
        ("log","spice",".param x=log10(1e401)","n.params['x']"),
        ("passive","spice",".subckt s a b\nR1 a b 2*1k\n.ends","n.subckts['s'].devices['r1'].params['r']"),
        ("required","spectre","subckt U (a)\nparameters m\nends U\nsubckt T (a)\nX0 (a) U\nends T","n.subckts['T'].instances['X0'].count")]:
        yield name,{"top.lyk":nl.entry('n=netlist("sch")\nprint('+expr+')',nl.decl(fmt=fmt,section='TT' if name=="cdl" else None)), "n.spi":stmt+"\n"}


def review_regressions():
    boundary = "boundary_rec([(0,0),(2,0),(2,1),(0,0)])"
    for expr in [
        "box((0,0),(0,1)).grow(0)", "box((0,0),(0,1)).shrink(1)",
        "region() | " + boundary, boundary + ".area()", "region(" + boundary + ").area()",
        "node_rec([(0,0)]).area()", "region().min_distance(b=region())",
        "region().edges().append(1)", "region().contours().append(1)",
        "grid_sites(region(),1,1).append(1)",
    ]:
        files = {"top.lyk": helpers.entry_src("print(" + expr + ")")}
        try:
            result, _ = ORACLE(files)
            expected = outcome(result) + " gds=" + result.gds.hex()
        except LaylarkError as exc:
            expected = exc.code
        add("generation-review", expr, files, [], expected, "!top.lyk")


def differences():
    def printed(text):
        return "ok " + text.encode().hex()

    # Expected frozen observation, expected spec observation. No wildcard failures.
    expectations = {
        "plex": ("ok", "E11-1"),
        "rename": ("E11-1", "E2-9"),
        "cdl": (printed("1000000"), printed("0.001")),
        "switch": (printed("2"), printed("6")),
        "log": ("E14-6", printed("401")),
        "passive": ("E14-5", printed("2000")),
        "required": ("E14-6@2", "E14-6@5"),
    }
    for name, files in probes():
        if name == "rename":
            files["hier.gds"] = ch12.HIER
        before, after = expectations[name]
        try:
            observed = outcome(ORACLE(files)[0])
        except LaylarkError as exc:
            observed = exc.code + (f"@{exc.loc.line}" if name == "required" else "")
        assert observed == before, (name, observed)
        add("spec", name, files, [], after, "!top.lyk|#loc" if name == "required" else "!top.lyk|#print")

    # §9.4.5 keeps the source sequence and adds a copy ordinal. The Rust
    # bridge asserts the exact pairs while still comparing the serialized bytes.
    files = ch9.program(ch9.cell("D", "d", "place(box((0,0),(1,1)),layer=M1)\n"
                                "place(box((3,0),(4,1)),layer=M1)") +
                        ch9.top("place(D(),flatten=True)\nplace(box((6,0),(7,1)),layer=M1)"))
    result, ip = ORACLE(files)
    assert [x[0] for x in ch9.gen(ip, "top").content.entries] == [0, 1, 2]
    add("spec", "flatten", files, [], outcome(result) + " gds=" + result.gds.hex(), "!top.lyk|#flatten")


def gds_records(value, rust):
    # §10.2.4 excludes exactly two timestamp payloads. Independently
    # verify each writer's convention before comparing all other bytes.
    if " gds=" not in value:
        return value
    prefix, raw = value.split(" gds=", 1)
    data = bytearray.fromhex(raw)
    offset = 0
    stamp = bytes.fromhex("006400010001000000000000" * 2) if rust else bytes(24)
    while offset < len(data):
        size = int.from_bytes(data[offset:offset + 2], "big")
        assert 4 <= size <= len(data) - offset and not size % 2
        if data[offset + 2] in (1, 5):
            assert size == 28 and data[offset + 4:offset + size] == stamp
            data[offset + 4:offset + size] = bytes(24)
        offset += size
    return prefix + " gds=" + data.hex()


def compare():
    source = HERE / ".oracle-input"
    with tempfile.TemporaryDirectory() as output:
        with source.open("x", encoding="utf8", newline="\n") as f:
            for _, _, request, _, _ in CASES:
                f.write(request + "\n")
        try:
            subprocess.run(["cargo", "test", "--locked", "-p", "laylark-eval",
                            "--test", "differential", "--", "--ignored"], cwd=HERE,
                           env=dict(os.environ, LAYLARK_EQ_DIR=output), check=True)
        finally:
            source.unlink()
        results = (Path(output) / "laylark-eval/oracle").read_text().splitlines()
    stats = Counter()
    for (group, label, request, expected, future), got in zip(CASES, results, strict=True):
        expected = gds_records(expected, False)
        got = gds_records(got, True)
        if got.startswith("NI "):
            status = "deferred"
        elif group == "spec" and got == expected:
            status = "known-prototype-difference"
        elif not future and got == expected:
            status = "success" if got.startswith("ok") else "abort" if got == "abort" else "error"
        else:
            status = "unexplained"
            print(label, expected[:100], got[:100], repr(bytes.fromhex(request.split("\t")[1].split(":")[1]))[:300])
        stats[group, status] += 1
    captured = sum(n for (group, _), n in EXCLUDED.items() if group.startswith("test_"))
    print("excluded observations", EXCLUDED.total(),
          "captured test calls", captured, "other corpus cases", EXCLUDED.total() - captured)
    for (group, reason), count in sorted(EXCLUDED.items()):
        print("excluded", group, count, reason)
    counts = Counter()
    for (_, status), count in stats.items():
        counts[status] += count
    print("total", len(CASES), "matched", counts["success"] + counts["error"] + counts["abort"],
          "NI", counts["deferred"], "known", counts["known-prototype-difference"],
          "unexplained", counts["unexplained"])
    for key, n in sorted(stats.items()):
        print(*key, n)
    probes = sum(n for (group, _), n in stats.items() if group == "test_ch16_selection")
    if (len(CASES) < 1553 or probes != 20 or stats["spec", "known-prototype-difference"] != 16
            or counts["deferred"] != 0 or EXCLUDED.total() != 0 or any(s == "unexplained" for _, s in stats)):
        raise SystemExit(1)


if __name__ == "__main__":
    collect()
    conformance()
    attributes()
    type_value()
    inherited_module_cell()
    differences()
    review_regressions()
    compare()
