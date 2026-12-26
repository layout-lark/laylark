"""Replay with python -I -B tests/oracle.py. --write refreshes only the local fixture."""
from fractions import Fraction
from hashlib import md5
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "prototype"))
from tests.helpers import IMPL, entry_src, run_files
from tests.test_round2_connectivity import design
from laylark.check import check_evidence
from laylark.check.codec import json_bytes
sys.path.insert(0, str(HERE))
import v02
from laylark.check.geometry import Layout, occurrences
from laylark.check.graph_pair import GraphPair
from laylark.check.offline import reconstruct


def independent(links):
    """KLayout is optional. Use only crossings with positive overlap and gap."""
    import klayout.db as db

    l2n = db.LayoutToNetlist("TOP", 0.001)
    regions = [db.Region() for _ in range(3)]
    probes = []
    for i in range(2):
        h = 8 * i
        regions[0].insert(db.Box(0, h, 12, h+4))
        regions[1].insert(db.Box(h, 0, h+4, 12))
        probes.extend([(0, db.Point(6, h+2), f"H{i}"), (1, db.Point(h+2, 6), f"V{i}")])
    for i in range(4):
        if links & (1 << i):
            x, y = 8*(i % 2), 8*(i // 2)
            regions[2].insert(db.Box(x+1, y+1, x+3, y+3))
    for i, r in enumerate(regions):
        l2n.register(r, f"L{i}")
        l2n.connect(r)
    for r in regions[:2]:
        l2n.connect(r, regions[2])
    l2n.extract_netlist()
    groups = {}
    for layer, point, label in probes:
        key = l2n.probe_net(regions[layer], point).cluster_id
        groups.setdefault(key, []).append(label)
    return sorted(sorted(g) for g in groups.values())


def crossings(links):
    body = []
    for i in range(2):
        h = 8 * i
        body.extend([f'place(box((0,{h}),(12,{h+4})),layer=A,net="H{i}")',
                     f'place(box(({h},0),({h+4},12)),layer=B,net="V{i}")'])
    for i in range(4):
        if links & (1 << i):
            x, y = 8*(i % 2), 8*(i // 2)
            body.append(f'place(box(({x+1},{y+1}),({x+3},{y+3})),layer=V)')
    return design("\n".join(body), "connectivity([A,B],connect=[connect(V,A,B)])")


def nested(power, pin=False, rules=True):
    leaf = ('pin("p",layer=A,label_pos=(-2,0))' if pin else
            'box((-2,-1),(-1.5,0)),layer=A')
    top = f"""
A=layer(1,0)
@cell(name="leaf",tech=BaseTech)
def LEAF():
    place({leaf})
@cell(name="mid",tech=BaseTech)
def MID():
    place(LEAF(),x=1)
@cell(name="top",tech=BaseTech)
def TOP():
    place(box((-2,-1),(-1.001,1)),layer=A,net="left")
    place(MID(),angle=1 / 2**{power})
"""
    impl = IMPL.replace("5 * nm", "1 * nm")
    if rules:
        impl += "    connectivity = connectivity([A])\n"
    return run_files({"top.lyk": entry_src("place(TOP())", top, impl)})[0]


def cases():
    yield "absent-rules", nested(70, pin=True, rules=False)
    for power in (70, 100, 200):
        yield f"nested-area-{power}", nested(power)
        yield f"nested-pin-{power}", nested(power, pin=True)
    for links in range(16):
        yield f"matrix-{links}", crossings(links)
    for path in sorted((ROOT / "conformance/checker").glob("*.lyk")):
        # q21 is an E16-4 registration failure. r* targets static rule errors.
        if path.stem == "q21-waiver-net" or path.stem.startswith("r"):
            continue
        if "connectivity(" in path.read_text(encoding="utf-8"):
            yield path.stem, run_files({"top.lyk": path.read_bytes()})[0]
    box_record = "box_rec([(1,0),(4,0),(4,2),(1,2),(1,0)])"
    islands = """
        place(box((0,0),(2,2)),layer=A,net="x")
        place(box((3,0),(5,2)),layer=A,net="y")
    """
    yield "box-bridge", design(islands + f"    place({box_record},layer=A)", "connectivity([A])")
    yield "box-stop", design(f"""
        place(box((0,0),(5,2)),layer=A,net="x")
        place({box_record},layer=M)
    """, "connectivity([A],stop={A:M})")
    yield "special-records", design(f"""
        place({box_record},layer=S)
        place(node_rec([(1,1)]),layer=S)
    """, "connectivity([S])", "S=layer(-2,0)")
    yield "empty-round", design("""
        place(path([(0,0),(2,2)],0,pathtype=1),layer=A)
        place(path_rec([(1,1),(3,3)],pathtype=1),layer=B)
        place(path([(0,0),(2,2)],0,pathtype=1),layer=S)
    """, "connectivity([A,B,S])", "S=layer(-2,0)")
    yield "missing-type", design("place(path_rec([(0,0),(2,2)],width=1,plex=2),layer=A)",
                                 "connectivity([A])")
    yield "custom-end", design("place(path_rec([(0,0),(2,2)],width=1,pathtype=4),layer=A)",
                                "connectivity([A])")
    yield "optional-via", crossings(1)
    yield "unknown-chip", design(islands + """
        place(path_rec([(0,0),(2,2)],width=-1),layer=W)
        place(box((1,0),(4,2)),layer=V)
    """, "connectivity([A,D],derive=[D],connect=[connect(V,D,A)])",
        'D=derive_layer("D",chip_bounds())')
    yield "tiny-angle", design("place(CHILD(),angle=1 / 2**70)", "connectivity([A])", """
@cell(name="child",tech=BaseTech)
def CHILD():
    place(box((0,0),(1,1)),layer=A)
""")
    yield "area-pin", design("""
        place(box((0,0),(2,2)),layer=A)
        place(pin("p",layer=M,shape=box((1,1),(4,4)),label_pos=(4,4)))
    """, "connectivity([A],pin_map={M:A})")
    yield "corner", design("""
        place(box((-2,-2),(0,0)),layer=A)
        place(box((0,0),(2,2)),layer=A)
        place(pin("p",layer=M,label_pos=(0,0)))
    """, "connectivity([A,M],pin_map={M:A})")
    yield "two-targets", design("""
        place(box((0,0),(9,3)),layer=A)
        place(box((0,0),(9,3)),layer=B)
        place(box((2,0),(3,3)),layer=W)
        place(box((6,0),(7,3)),layer=M)
        place(pin("p",layer=V,label_pos=(1,1)))
    """, "connectivity([A,B],stop={A:[M,W]},pin_map={V:[A,B]})")
    yield "clipped", design("""
        place(box((0,0),(9,3)),layer=V)
        place(box((1,0),(8,3)),layer=W)
        place(box((4,0),(5,3)),layer=M)
        place(box((1,1),(4,2)),layer=A,net="x")
        place(box((5,1),(8,2)),layer=B,net="y")
    """, "connectivity([A,B],connect=[connect(V,A,B,within=W,stop=M)])")


def snapshot(pair, graph, links):
    rows = []
    for i, group in enumerate(graph.groups):
        bounds = [graph.blocks[b][1].bounds() for b in group]
        x, y, u, v = zip(*bounds)
        box = ",".join(str(Fraction(n)) for n in (min(x), min(y), max(u), max(v)))
        labels = sorted({d.net for d in pair.catalog if i in links[d.id]})
        conductors = sorted(graph.blocks[b][0] for b in group)
        rows.append(box + ":" + ",".join(map(str, conductors)) + ":" + ",".join(labels))
    return ";".join(rows)


def generate():
    for key, result in cases():
        doc = check_evidence(result)
        if key == "optional-via":
            rules = doc["connectivity_rules"]
            for field in ("stop", "within"):
                assert rules["connect"][0].pop(field) is None
            doc["connectivity_md5"] = md5(json_bytes(rules)).hexdigest()
        bundle = reconstruct(result.gds, doc)
        for root in doc["logical_roots"]:
            if root["final_strname"].get("utf8") == "_root":
                continue
            top = bundle.structures[root["gen_id"]]
            walked = list(occurrences(top, 100000))
            pair = GraphPair(top, bundle.connectivity, walked, Layout(top, walked))
            if key.startswith("matrix-") and "--klayout" in sys.argv:
                groups = sorted(sorted(d.net for d in pair.catalog if i in pair.attachments[d.id])
                                for i in range(len(pair.known.groups)))
                assert groups == independent(int(key[7:])), (key, groups)
            yield "\t".join([key, root["logical_root_id"], result.gds.hex(),
                             json_bytes(v02.evidence(doc)).decode().rstrip("\n"),
                             snapshot(pair, pair.known, pair.attachments),
                             snapshot(pair, pair.optimistic, pair.possible), "."]) + "\n"


if __name__ == "__main__":
    lines = list(generate())
    data = "".join(lines).encode()
    path = HERE / "oracle.txt"
    if "--write" in sys.argv:
        path.write_bytes(data)
    if "--klayout" in sys.argv:
        print("16 KLayout partitions matched")
    assert path.read_bytes() == data
    print(f"{len(lines)} roots, {2*len(lines)} endpoint graphs, {len(data)} bytes identical")
