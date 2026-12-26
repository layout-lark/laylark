"""Generate the pre-waiver projection from the read-only 0.1 reference."""
import copy
import hashlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "prototype"))
from tests.helpers import IMPL, run_files
from tests.test_ch16_keepout import design
from laylark.check import check_evidence, check_from_evidence
from laylark.check.codec import json_bytes
sys.path.insert(0, str(HERE))
import v02


def expected(top):
    if not top["completed"]:
        error = top["diagnostics"][0]
        loc = error["loc"]
        return f"{error['code']}@{loc['file']}:{loc['line']}:{loc['col']}"
    instances = []
    for row in top["instances"]:
        count = row["selected_exact"]
        if "selected_interval" in row:
            count = "-".join(map(str, row["selected_interval"]))
        n = row["confirmed_violation_count"]
        state = "V" if n else "U" if row["unchecked_scope"] else "S"
        # A quota conflict is introduced by the later waiver pass. Preserve
        # all actual assertion-level reasons even if a quota also competes.
        remainder = row["unchecked_scope"]
        if n and remainder and remainder["reason"] != "finite waiver quota has unresolved competitors":
            state += "?"
        if row.get("dangling_declarations"):
            state += f"+{row['dangling_declarations']}"
        def unit(v):
            bbox = " ".join(x["text"] for x in v["bbox"]) if v["bbox"] else "-"
            return bbox + "@" + v["area"]["text"]
        path = "".join(f"/{a['place_seq']}[{a['element'][0]},{a['element'][1]}]" +
                       (f"~{a['flatten_copy']}" if "flatten_copy" in a else "")
                       for a in row["path"])
        loc = row["loc"]
        key = f"{row['gen_id']}{path}:{loc['line']}.{loc['col']}.{row['exec_seq']}"
        marks = ";".join(sorted(map(unit, row["violations"])))
        instances.append(f"{key}:{row['cls']}:{state}:{count}:{n}:{marks}")
    return str(top["summary"]["skipped_subcell_assertions"]) + "/" + ",".join(sorted(instances))


def cases():
    for name, check in [
        ("unbounded-net", "assert_connected(sel.pins_in(W-N))"),
        ("excluded-window", "assert_connected(sel.pins_in(N-W))"),
        ("nested-window", "assert_connected(sel.pins_in(W-(N-W)))"),
        ("intersection-window", "assert_connected(sel.pins_in(N&W))"),
        ("union-window", "assert_connected(sel.pins_in(N|W))"),
        ("exact-window", "assert_count(W-(N-W),2)"),
        ("excluded-enclosure", "assert_enclosure(N-W,W,0)"),
        ("excluded-count", "assert_count(N-W,1)"),
        ("outside-count", "assert_count(sel.pins_in(W-N),3)"),
        ("possible-count", "assert_count(sel.pins_in(W-N),1)"),
    ]:
        yield name, design(f"""
            @cell(name="top",tech=BaseTech)
            def TOP():
                place(box((0,0),(1,1)),layer=M,net="x")
                place(path_rec([(0,0),(1,1)],width=-1),layer=M)
                place(pin("a",layer=M,label_pos=(3,3)))
                place(pin("b",layer=M,label_pos=(4,4)))
                W = sel.region(box((2,2),(5,5)))
                N = sel.net("x")
                {check}
        """,impl=IMPL+"    connectivity = connectivity([layer(20,0)])\n")
    yield "dangling-pin", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(pin("a",layer=M,label_pos=(3,3)))
            assert_connected(sel.self_pins())
    """,impl=IMPL+"    connectivity = connectivity([layer(20,0)])\n")
    for cols in (2, 4):
        yield f"empty-array-{cols}", design(f"""
            @cell(name="leaf",tech=BaseTech)
            def LEAF():
                pass
            @cell(name="top",tech=BaseTech)
            def TOP():
                place(LEAF(),cols={cols},rows=2,col_step=(2,0),row_step=(0,2))
                assert_count(sel.self_devices(),0)
                assert_count(sel.self_devices(),0)
                assert_count(sel.devices_in(sel.region(box((0,0),(10,10)))),0)
        """)
    yield "reflection-quota", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
            assert_symmetric(M,("x",0),name="uncertain")
            assert_symmetric(sel.region(box((-5,0),(-4,2))),("x",0),name="pair")
            waiver("left",cls="symmetric",region=box((-20,-2),(0,4)),max_hits=1)
            waiver("right",cls="symmetric",region=box((3,-2),(6,4)))
    """)
    yield "boundary-quota", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
            assert_width(layer=M,d=1,name="halo")
            assert_width(layer=M,d=1,window=box((6,0),(8,2)),name="line")
            assert_space(layer=M,d=1,window=box((6,-3),(8,-1)),name="point")
            waiver("grown",target="halo",region=box((8,0),(8.5,1)))
            waiver("segment",target="line",region=box((7,0),(8,1)))
            waiver("inside",target="point",region=box((7,-2),(9,0)))
            waiver("edge",target="point",region=box((7,-2),(8,0)))
    """)
    yield "enclosure-quota", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(box((0,0),(9,2)),layer=M)
            place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
            assert_enclosure(M,sel.region(box((1,0.5),(10,1.5))),0,name="cover")
            waiver("opposite end",target="cover",region=box((1,0),(2,2)))
    """)
    yield "opaque-pair", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(path([(10,0),(14,0)],width=1,pathtype=1),layer=M)
            place(path([(0,0),(4,0)],width=1,pathtype=1),layer=M)
            assert_keepout(M,box((2,-1),(3,1)),"own")
    """)
    yield "waiver-layer-tie", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(box((0,0),(2,2)),layer=layer(22,0),net="A")
            place(box((0,0),(2,2)),layer=M,net="A")
            assert_connected("A",name="pair")
            waiver("first by layer",target="pair",max_hits=1)
    """,impl=IMPL+"    connectivity = connectivity([layer(20,0),layer(22,0)])\n")
    yield "waiver-element", design("""
        @cell(name="leaf",tech=BaseTech)
        def LEAF():
            place(box((0,0),(1,1)),layer=M)
            assert_keepout(M,box((0,0),(1,1)),"own",name="inner")
            assert_param_match("w",2,1,name="width")
        @cell(name="top",tech=BaseTech)
        def TOP():
            p=place(LEAF(),cols=2,rows=2,col_step=(3,0),row_step=(0,3))
            waiver("single",target="LEAF:inner",path=p[1,0])
            waiver("filter",cls="param_match",params={"param_name":"w"},path=p,max_hits=2)
            waiver("outdated",target="LEAF:missing")
    """)
    yield "waiver-contact", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(region(box((0,0),(4,4)))-region(box((1,1),(3,3))),layer=M)
            assert_keepout(M,box((0,0),(4,4)),"own",name="frame")
            waiver("shared edge",target="frame",region=box((4,1),(5,3)))
            waiver("vertex only",target="frame",region=box((4,4),(6,6)))
            waiver("hole",target="frame",region=box((1.5,1.5),(2,2)))
            assert_space(sel.region(box((0,0),(1,1))),sel.region(box((1,1),(2,2))),1,name="dot")
            assert_space(sel.region(box((0,0),(1,1))),sel.region(box((1,0),(2,1))),1,name="line")
            waiver("on boundary",target="dot",region=box((1,0),(2,2)))
            waiver("interior",target="dot",region=box((0,0),(2,2)))
            waiver("segment",target="line",region=box((1,0),(2,2)))
    """)
    yield "opaque-cut", design("""
        @cell(name="leaf",tech=BaseTech)
        def LEAF():
            place(box((0,0),(1,1)),layer=M)
        @cell(name="mid",tech=BaseTech,check_flatten=True)
        def MID():
            place(box((0,0),(1,1)),layer=M)
            place(LEAF(),x=10)
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(MID(),angle=45)
            assert_keepout(M,box((3,3),(4,4)),"global")
    """)
    yield "device-bounds", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            device("dev",cls="mock")
            place(box((0,0),(2,2)),layer=M)
            assert_count(sel.devices_in(sel.region(box((0,0),(2,2)))),1)
            assert_inside_ring(sel.self_devices(),sel.region(box((0,0),(1,2))))
    """)
    yield "device-terminal", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            device("dev",cls="mock",terminals={"s":"x"})
            place(path_rec([(0,0),(1,1)],width=-1),layer=M)
            place(box((0,0),(2,2)),layer=M,net="x")
            place(box((3,3),(4,4)),layer=M,net="other")
            assert_inside_ring(sel.self_devices(),sel.region(box((0,0),(1,2))))
    """)
    yield "device-cancel", design("""
        @cell(name="leaf",tech=BaseTech)
        def LEAF():
            device("dev",cls="mock",region=box((0,0),(2,2)))
        @cell(name="mid",tech=BaseTech)
        def MID():
            place(LEAF(),angle=315)
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(MID(),angle=45)
            assert_count(sel.devices_in(sel.region(box((0,0),(2,2)))),1)
            assert_inside_ring(sel.self_devices(),sel.region(box((0,0),(1,2))))
    """)
    yield "dict-order", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            v = {"a": [1, {"y": True, "x": 3}], "b": 2}
            assert_param_match("data", v, v)
    """)
    for n in (1, 4):
        yield f"device-work-{n}", design(f"""
            @cell(name="leaf",tech=BaseTech)
            def LEAF():
                for i in range({n}):
                    device(str(i),cls="mock")
            @cell(name="top",tech=BaseTech)
            def TOP():
                place(LEAF(),cols=2,rows=2,col_step=(2,0),row_step=(0,2))
                assert_count(sel.devices_in(sel.region(box((0,0),(4,4)))),1)
        """)
    yield "copies", design("""
        @cell(name="leaf",tech=BaseTech)
        def LEAF():
            assert_count(sel.own(M),0)
        @cell(name="wrap",tech=BaseTech)
        def WRAP():
            place(LEAF())
            place(LEAF(),x=1)
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(WRAP(),flatten=True)
    """)
    yield "mixed-child", design("""
        @cell(name="leaf",tech=BaseTech)
        def LEAF():
            place(pin("a",layer=M,label_pos=(0,0)))
            place(pin("b",layer=M,label_pos=(1,0)))
            assert_connected(sel.self_pins())
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(LEAF(),cols=2,rows=1,col_step=(2,0),row_step=(0,2))
    """, impl=IMPL+"    connectivity = connectivity([layer(20,0)])\n")
    yield "rotated", design("""
        O=layer(21,0)
        R=layer(22,0)
        @cell(name="leaf",tech=BaseTech,check_flatten=True)
        def LEAF():
            place(box((0,0),(6,1)),layer=M)
            device("d",cls="nmos",region=box((0,0),(1,1)))
            assert_width(sel.self(M),2,expect=1)
            assert_space(sel.self(M),sel.region(box((0,2),(6,3))),2,expect=2)
            assert_enclosure(O,M,1,expect=1)
            assert_symmetric(M,("x",3),expect=1)
            assert_inside_ring(sel.self_devices(),R,expect=1)
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(box((18,19),(21,27)),layer=O)
            place(region(box((15,15),(25,30)))-region(box((16,16),(24,29))),layer=R)
            place(LEAF(),x=20,y=20,orient="R90")
            assert_count(sel.own(M),0)
            assert_count(sel.self(M),1)
    """)
    yield "edge-window", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(box((0,0),(12,12)),layer=M)
            assert_width(layer=M,d=2,window=box((4,4),(5,5)))
            assert_space(sel.region(box((0,0),(1,1))),sel.region(box((1,1),(2,2))),1)
            assert_space(sel.region(box((0,0),(1,1))),sel.region(box((1,0),(2,1))),1)
            assert_space(sel.region(box((0,0),(2,2))),sel.region(box((1,1),(3,3))),1)
    """)
    yield "pass-through", design("""
        @cell(name="leaf",tech=BaseTech)
        def LEAF():
            assert_count(sel.self(M),0)
            assert_keepout(M,box((0,0),(2,2)),"self")
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(LEAF(),mag=2)
    """)
    yield "no-rules", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(box((0,0),(2,2)),layer=M,net="a")
            assert_connected("a")
            assert_isolated("a")
    """)
    folder = ROOT / "conformance/checker"
    for path in sorted(folder.glob("*.lyk")):
        if path.stem.startswith("r") and not path.stem.startswith("r01") or path.stem == "q21-waiver-net":
            continue
        files = {"top.lyk": v02.v01_source(path.read_bytes())}
        for dep in ("pair.spi", "support/other.lyk"):
            if dep.encode() in files["top.lyk"]:
                raw_dep = (folder / dep).read_bytes()
                files[dep] = v02.v01_source(raw_dep) if dep.endswith(".lyk") else raw_dep
        result = run_files(files)[0]
        yield path.stem, result
        if path.stem == "h04-devmap":
            files["top.lyk"] = files["top.lyk"].replace(
                b'"dev", "w", name=', b'"dev", "absent", expect=1, name=')
            yield "missing-key", run_files(files)[0]


def frozen():
    for case, result in cases():
        doc = check_evidence(result)
        if case == "dict-order":
            entries = doc["generations"][0]["assertions"][0]["params"]["expected"]["entries"]
            entries[0][1]["list"][1]["entries"].reverse()
            entries.reverse()
        yield case, result, doc


def generate():
    if "--schema" in sys.argv:
        from jsonschema import Draft202012Validator
        schema = json.loads((HERE.parents[1] / "laylark-evidence/schemas/appendix-e.json").read_bytes())
        schema["$ref"] = "#/$defs/check_report"
        validator = Draft202012Validator(schema)
    for case, result, doc in frozen():
        outcomes = {}
        for level in ("full", 0, 1, "auto"):
            report = check_from_evidence(result.gds, doc, check_level=level)
            if "--schema" in sys.argv:
                validator.validate(v02.report(report, doc))
            for top in report["tops"]:
                key = top["check_top"]["logical_root_id"]
                outcomes.setdefault(key, []).append(expected(top))
        for key, counts in outcomes.items():
            yield "\t".join([case, key, result.gds.hex(), json_bytes(v02.evidence(doc)).decode().strip(), *counts]) + "\n"


def scope_cases():
    """Additional quota probes, separate from the frozen 608 reports."""
    for x in (6, 1):
        yield f"window-{x}", design(f"""
            @cell(name="top",tech=BaseTech)
            def TOP():
                place(path([(0,1),(2,1)],width=2,pathtype=1),layer=M)
                place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
                assert_width(layer=M,d=1,window=box(({x},0),(8,2)),name="window")
                assert_width(sel.region(box((7.75,0),(8.25,2))),1,name="known")
                waiver("shared",cls="width",region=box((7.5,0),(8.5,2)),max_hits=1)
        """)
    for layer in (21, 20):
        yield f"child-{layer}", design(f"""
            @cell(name="leaf",tech=BaseTech)
            def LEAF():
                place(box((3,0),(6,3)),layer=layer({layer},0))
            @cell(name="top",tech=BaseTech)
            def TOP():
                place(LEAF())
                place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
                assert_symmetric(M,("x",0),name="uncertain")
                assert_symmetric(sel.region(box((-5,0),(-4,2))),("x",0),name="pair")
                waiver("left",cls="symmetric",region=box((-20,-2),(0,4)))
                waiver("right",cls="symmetric",region=box((3,-2),(6,4)),max_hits=1)
        """)
    yield "ring", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            device("dev",cls="mock",region=box((10,0),(12,2)))
            place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
            assert_inside_ring(sel.self_devices(),M)
    """)
    yield from composite_cases()
    yield from followup_cases()


def composite_cases():
    # The primary layer remains uncertain at x=10. Only the second leaf
    # refers to the child, whose envelope lies at x=3 unless noted.
    for name, expression in [
        ("union", "sel.self(M) | leaf"),
        ("difference", "sel.self(M) - leaf"),
        ("intersection", "(sel.self(M) | leaf) & sel.region(w)"),
        ("own", "sel.self(M) | sel.own(layer(21,0))"),
        ("inside", "sel.self(M) | leaf"),
        ("unknown", "sel.self(M) | leaf"),
    ]:
        child = ("path_rec([(3,0),(6,3)],width=-1)" if name == "unknown"
                 else "box((10,0),(12,2))" if name == "inside"
                 else "box((3,0),(6,3))")
        yield f"composite-{name}", design(f"""
            @cell(name="leaf",tech=BaseTech)
            def LEAF():
                place({child},layer=layer(21,0))
            @cell(name="top",tech=BaseTech)
            def TOP():
                place(LEAF())
                device("dev",cls="test",region=box((10,0),(12,2)))
                device("known",cls="pair",region=box((4,0),(5,2)))
                place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
                w=box((10,0),(12,2))
                leaf=sel.self(layer(21,0),window=w)
                target={expression}
                assert_inside_ring(sel.self_devices(cls="test"),target)
                assert_inside_ring(sel.self_devices(cls="pair"),sel.region(w))
                waiver("shared",cls="inside_ring",region=box((3,0),(6,3)),max_hits=1)
                assert_symmetric(target,("x",0))
                assert_symmetric(sel.region(box((-5,0),(-4,2))),("x",0))
                waiver("left",cls="symmetric",region=box((-20,-2),(0,4)))
                waiver("right",cls="symmetric",region=box((3,-2),(6,4)),max_hits=1)
        """)


def followup_cases():
    for name, selector in [
        ("class", 'sel.self_devices(cls="child")'),
        ("all", "sel.self_devices()"),
        ("spatial", "sel.devices_in(sel.region(box((2,0),(5,3))))"),
        ("intersection", 'sel.self_devices() & sel.self_devices(cls="child")'),
        ("combined", 'sel.self_devices() - sel.self_devices(cls="other")'),
        ("outside", "sel.devices_in(sel.region(box((2,0),(5,3))))"),
        ("unknown", "sel.devices_in(sel.region(box((2,0),(5,3))))"),
        ("disjoint", 'sel.self_devices(cls="child") & sel.self_devices(cls="other")'),
    ]:
        x = 100 if name == "outside" else 3
        site = "" if name == "unknown" else f",region=box(({x},0),({x+1},2))"
        devices = f'device("dev",cls="child"{site})'
        if name == "disjoint":
            devices += '\n                device("second",cls="other",region=box((3,0),(4,2)))'
        yield f"project-{name}", design(f"""
            @cell(name="leaf",tech=BaseTech)
            def LEAF():
                {devices}
            @cell(name="top",tech=BaseTech)
            def TOP():
                place(LEAF())
                assert_symmetric(sel.region_of({selector}),("x",0),name="child")
                assert_symmetric(sel.region(box((5,0),(6,2))),("x",0),name="known")
                waiver("left",cls="symmetric",region=box((-8,-1),(0,3)))
                waiver("right",cls="symmetric",region=box((2,-1),(8,3)),max_hits=1)
        """)
    for name, x in [("net-window", 10), ("net-overlap", 3)]:
        yield name, design(f"""
            @cell(name="top",tech=BaseTech)
            def TOP():
                w=box(({x},0),({x+2},2))
                device("unknown",cls="test",region=w)
                device("known",cls="pair",region=box((5,0),(5.5,2)))
                assert_inside_ring(sel.self_devices(cls="test"),sel.net("n",window=w))
                assert_inside_ring(sel.self_devices(cls="pair"),sel.region(box((8,0),(9,2))))
                waiver("shared",cls="inside_ring",region=box((3,0),(6,3)),max_hits=1)
        """)
    yield "ring-selection", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            device("dev",cls="test",region=box((0,0),(12,2)))
            place(path([(0,1),(2,1)],width=2,pathtype=1),layer=layer(21,0))
            place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
            assert_inside_ring(sel.devices_in(sel.self(layer(21,0))),M)
    """)
    w = "box((10,0),(12,2))"
    for variant, right in [
        ("", f"sel.self(M,window={w})"),
        ("own-", f"sel.own(M,window={w})"),
        ("box-", f"sel.region({w})"),
        ("union-", f"sel.own(M,window={w}) | sel.self(M,window={w})"),
        ("intersection-", f"sel.own(M) & sel.region({w})"),
        ("difference-", f"sel.self(M,window={w}) - sel.region(box((0,0),(1,1)))"),
        ("right-diff-", f"sel.region({w}) - sel.own(M)"),
        ("nested-", f"(sel.own(M) | sel.self(M)) & sel.region({w})"),
        ("empty-", f"sel.own(M,window={w}-{w})"),
        ("empty-diff-", f"sel.self(M,window={w}) - sel.region({w})"),
        ("net-diff-", f'sel.own(M,window={w}) - sel.net("x")'),
        ("net-intersection-", f'sel.own(M,window={w}) & sel.net("x")'),
        ("holes-", f"sel.fill_holes(sel.own(M,window={w}))"),
        ("projection-", f"sel.region_of(sel.devices_in(sel.self(M,window={w})))"),
        ("overlap-", f"sel.self(M,window={w})"),
    ]:
        for name, layer in [("same", "M"), ("different", "layer(21,0)")]:
            overlap = variant == "overlap-"
            if overlap and name == "same":
                continue
            x = 10 if overlap else 40
            yield f"ring-window-{variant}{name}", design(f"""
                @cell(name="top",tech=BaseTech)
                def TOP():
                    device("dev",cls="test",region=box((0,0),(12,2)))
                    place(path([(0,1),(2,1)],width=2,pathtype=1),layer={layer})
                    place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
                    place(path([({x},1),({x+2},1)],width=2,pathtype=1),layer={layer})
                    left=sel.self({layer},window=box((0,0),(2,2)))
                    right={right}
                    assert_inside_ring(sel.devices_in(left),right)
            """)
    for tag, devices, ring in [
        ("leaf-overlap", "sel.self_devices()", "left | right"),
        ("exact-selection", "sel.self_devices() | sel.devices_in(left)", "right"),
    ]:
        yield f"ring-window-{tag}", design(f"""
            @cell(name="top",tech=BaseTech)
            def TOP():
                device("dev",cls="test",region=box((0,0),(12,2)))
                place(path([(0,1),(2,1)],width=2,pathtype=1),layer=M)
                place(path([(10,1),(12,1)],width=2,pathtype=1),layer=layer(21,0))
                place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
                left=sel.own(M,window=box((0,0),(2,2)))
                right=sel.self(layer(21,0),window=box((10,0),(12,2)))
                assert_inside_ring({devices},{ring})
        """)
    yield "ring-window-network-bridge", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            device("dev",cls="test",region=box((0,0),(12,2)))
            place(path([(0,1),(2,1)],width=2,pathtype=1),layer=layer(21,0))
            place(path([(4,1),(6,1)],width=2,pathtype=1),layer=M)
            place(path([(4,1),(6,1)],width=2,pathtype=1),layer=layer(21,0))
            place(box((2,0),(4,2)),layer=M,net="x")
            place(box((6,0),(12,2)),layer=M)
            left=sel.self(layer(21,0),window=box((0,0),(2,2)))
            right=sel.net("x",window=box((10,0),(12,2)))
            assert_inside_ring(sel.devices_in(left),right)
    """,impl=IMPL+"    connectivity = connectivity([layer(20,0),layer(21,0)])\n")
    yield "ring-window-projected-overlap", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            device("dev",cls="test",region=box((0,0),(12,2)))
            place(path([(0,1),(2,1)],width=2,pathtype=1),layer=layer(21,0))
            place(path([(10,1),(12,1)],width=2,pathtype=1),layer=M)
            place(path([(0,1),(2,1)],width=2,pathtype=1),layer=M)
            left=sel.self(layer(21,0),window=box((0,0),(2,2)))
            projected=sel.region_of(sel.devices_in(sel.self(M,window=box((10,0),(12,2)))))
            assert_inside_ring(sel.devices_in(left),projected & sel.region(box((0,0),(2,2))))
    """)
    yield "coincident-paths", design("""
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(path([(0,1),(2,1)],width=2,pathtype=1),layer=M)
            place(path([(0,1),(2,1)],width=2,pathtype=1),layer=M)
            assert_symmetric(sel.own(M),("x",0))
    """)
    yield "own-shadow", design("""
        @cell(name="leaf",tech=BaseTech)
        def LEAF():
            place(box((-1,0),(3,2)),layer=M)
        @cell(name="top",tech=BaseTech)
        def TOP():
            place(LEAF())
            place(path([(0,1),(2,1)],width=2,pathtype=1),layer=M)
            assert_symmetric(sel.own(M),("x",0))
    """)


def scope_rows():
    narrow = {}
    for name, result in scope_cases():
        doc = check_evidence(result)
        key = doc["logical_roots"][0]["logical_root_id"]
        hashes = []
        for level in ("full", 0, 1, "auto"):
            report = check_from_evidence(result.gds, doc, check_level=level, root_id=key)
            top = report["tops"][0]
            if name in ("project-outside", "project-disjoint") and level == 0:
                # Issue 6. The reference screens the entire child before
                # filtering. Depth 1 proves this candidate set is empty.
                assert top["instances"][1]["status"] == "unchecked"
                assert top["waivers"][1]["suppressed_count"] == 0
                report = check_from_evidence(result.gds, doc, check_level=1, root_id=key)
                top = report["tops"][0]
                assert top["instances"][0]["selected_exact"] == 0
                assert top["instances"][1]["status"] == "waived"
                report["check_level"] = top["summary"]["check_level"] = level
            if name == "window-6":
                assert top["instances"][1]["status"] == "unchecked"
                narrow[level] = top
            if name == "window-1":
                # Issue 5. Keep the new left area and both of its sources.
                # The independent right contact and quota outcome must be
                # identical to those for the narrow control at this level.
                scope = top["instances"][0]["unchecked_scope"]
                assert scope["region"] and "marks" not in scope
                assert top["instances"][1]["status"] == "waived"
                assert top["waivers"][0]["suppressed_count"] == 1
                control = copy.deepcopy(narrow[level])
                scope["marks"] = control["instances"][0]["unchecked_scope"]["marks"]
                control["instances"][1]["unchecked_scope"]["sources"] = scope["sources"]
                top["instances"][1] = control["instances"][1]
                for field in ("summary", "by_statement", "waivers", "unused_waivers"):
                    top[field] = control[field]
            hashes.append(hashlib.md5(json_bytes(v02.report(report, doc))).hexdigest())
        yield "\t".join([name, key, result.gds.hex(), json_bytes(v02.evidence(doc)).decode().strip(), *hashes]) + "\n"


if __name__ == "__main__":
    extra = "--scope" in sys.argv
    rows = list(scope_rows() if extra else generate())
    data = "".join(rows).encode()
    path = HERE / ("scope.txt" if extra else "assertions.txt")
    if "--write" in sys.argv:
        path.write_bytes(data)
    assert data == path.read_bytes()
    print(len(rows), "roots,", len(rows)*4, "level results,", len(data), "bytes")
