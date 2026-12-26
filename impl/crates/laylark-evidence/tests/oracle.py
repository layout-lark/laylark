"""Reproduce the checked-in 0.2 delivery vectors from the frozen reference."""
import json
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[3] / 'prototype'))
from tests.test_round2_connectivity import design
from tests.test_ch16_keepout import program
from tests.helpers import run_files
from laylark.check import check_from_evidence
from laylark.check import structure_manifest, check_evidence, eval_report, check_assertions
from laylark.check.codec import json_bytes, json_md5
from laylark.check.evaluation import evaluate_for_check
from laylark.eval.interp import Config

result = design("""
    set_bbox(box((0,0),(2,2)))
    set_bbox(box((0,0),(3,3)))
    place(Leaf())
    place(box((0,0),(1,1)),layer=A,net="x")
    place(pin("x",layer=A,label_pos=(0,0)))
    assert_count(sel.own(A),1)
    assert_keepout(A,box((0,0),(1,1)),scope="own", name="k")
    waiver("review",target="k",max_hits=1)
""", "connectivity([A,B],connect=[connect(V,A,B,stop=M,within=W)],pin_map={M:A})", """
@cell(name="leaf",tech=BaseTech)
def Leaf():
    place(box((0,0),(2,2)),layer=A)
    assert_count(sel.self(A),1)
""")
docs = [structure_manifest(result), check_evidence(result), eval_report(result)]
docs.extend(check_assertions(result, check_level=level) for level in ("auto", 0, "full"))
with tempfile.TemporaryDirectory() as temp:
    path = Path(temp) / 'bad.lyk'
    path.write_bytes(b'from __future__ import laylark_0_1\nfail("stop")\n')
    docs.append(eval_report(evaluate_for_check(str(path), Config(display_base=temp))))

docs.extend([check_from_evidence(result.gds, None),
             check_assertions(result, max_occurrences=0)])

src = program("""
    @cell(name="macro", tech=BaseTech)
    def MACRO():
        place(box((0,0),(1,1)),layer=M)
    @cell(name="TOP", tech=BaseTech)
    def TOP():
        m = MACRO()
        place(m, x=5, cols=2, rows=2, col_step=(2,0), row_step=(0,2))
        assert_keepout(M, box((5, 0), (6, 1)), "self")
""", 'place(TOP(), subckt=netlist("sch").subckts["top"])')
src = src.replace("grid=TestImpl.grid)", 'grid=TestImpl.grid, netlists={"sch": '
                  '{"path": "a.spi", "format": "spice"}})')
ext, _ = run_files({"top.lyk": src,
                    "a.spi": '.include "b.spi"\n', "b.spi": ".subckt top p\n.ends\n"})
docs.extend([structure_manifest(ext), check_evidence(ext), eval_report(ext),
             check_assertions(ext, check_level="full")])

mixed = design("""
    place(pin("a",layer=A,label_pos=(0,0)))
    place(pin("b",layer=A,label_pos=(1,1)))
    assert_connected(sel.self_pins())
""", "connectivity([A])")
docs.extend([check_evidence(mixed), check_assertions(mixed, check_level=0)])

all_classes = design("""
    b = box((0, 0), (1, 1))
    place(b, layer=A, net="n")
    place(pin("n", layer=A, label_pos=(0, 0)))
    g = sel.self(A)
    assert_width(A, 2)
    assert_space(g, 1)
    assert_enclosure(A, B, 0)
    assert_inside_ring(sel.self_devices(), A)
    assert_symmetric(g, ("x", 1))
    assert_count(g, 1)
    assert_connected("n")
    assert_isolated()
    assert_param_match("ratio", 1/3, 1/3)
    assert_keepout(A, b, scope="own")
""", "connectivity([A,B])")
docs.extend([check_evidence(all_classes), check_assertions(all_classes, check_level="full")])

uncertain = design("""
    place(polygon([(0,0),(4,0),(4,2),(0,1)]), layer=A)
    place(path([(0,2),(2,2)], 1, pathtype=1), layer=A)
    assert_width(A, 3/2)
    place(box((2,2),(4,4)), layer=B)
    place(path([(2,3),(4,3)], 1, pathtype=1), layer=B)
    assert_space(sel.region(box((0,0),(2,2))), sel.self(B), 1)
""", "connectivity([A,B])")
docs.extend([check_evidence(uncertain), check_assertions(uncertain, check_level="full")])

quota = design("""
    place(Child())
    device("d", cls="pmos", region=box((1,1),(2,2)))
    assert_inside_ring(sel.self_devices(cls="pmos"), A, name="v")
    waiver("quota1", cls="inside_ring", region=box((-1,-1),(20,20)), max_hits=1)
""", "connectivity([A,B])", """
@cell(name="child", tech=BaseTech)
def Child():
    device("d_unknown", cls="nmos")
    assert_inside_ring(sel.self_devices(cls="nmos"), A, name="u")
""")
docs.append(check_assertions(quota, check_level="full"))

passthrough = design("""
    place(Child(), angle=45)
""", "connectivity([A,B])", """
@cell(name="child", tech=BaseTech)
def Child():
    g = sel.self(A)
    assert_count(g, 1)
    assert_width(g, 2)
    assert_space(g, 1)
    assert_space(g, sel.self(B), 1)
    assert_enclosure(g, B, 0)
    assert_inside_ring(sel.self_devices(), A)
    assert_symmetric(g, ("x", 1))
    assert_connected(sel.self_pins())
    assert_isolated(sel.self_nets())
    assert_keepout(A, box((0,0),(1,1)), scope="own")
""")
docs.append(check_assertions(passthrough, check_level="full"))

unexecuted = design("""
    if False:
        assert_count(sel.self(A), 1, name="")
""", "connectivity([A])")
docs.extend([check_evidence(unexecuted), eval_report(unexecuted), check_assertions(unexecuted)])

# The one fixture with an external netlist uses the same input in E.2-E.5.
def netlist_digest(snapshot):
    import hashlib
    h = hashlib.md5(b"spice\0\0")
    for item in snapshot["files"]:
        raw = bytes.fromhex(item["data"]["bytes_hex"])
        h.update(f'0\0{item["path"]}\0\0{len(raw)}\0'.encode() + raw)
    return h.hexdigest()


fingerprint = netlist_digest(json.loads(json_bytes(check_evidence(ext)))["netlist_snapshots"][0])
assert fingerprint == "b5c632fb800b442731569565e866cc4a"


# Keep the frozen reference's geometry, counts and expression graphs.
# Project its single workspace onto the 0.2 wire format.
def migrate(value):
    if isinstance(value, list):
        for item in value:
            migrate(item)
    if not isinstance(value, dict):
        return
    for item in list(value.values()):
        migrate(item)
    if "schema_version" in value:
        value["schema_version"] = "0.2"
    if value.get("lang_version") == "0.1":
        value["lang_version"] = "0.2"
    if "supported_lang_versions" in value:
        value["supported_lang_versions"] = ["0.2"]
    if {"file", "line", "col"} <= value.keys():
        value["root"] = "workspace"
    source = value.get("cell_source")
    if isinstance(source, list):
        value["cell_source"] = dict(root="workspace", file=source[2], cell=source[3])
    elif isinstance(source, dict) and "module" in source:
        value["cell_source"] = dict(root="workspace", file=source["module"], cell=source["cell"])
    if "effective_rename_env" in value:
        value["effective_gds_names"] = value.pop("effective_rename_env")
    if "logical_generations" in value:
        value["merge_count"] = len(value["logical_generations"])
    if "waiver_seq" in value or "waiver_id" in value and "target" in value:
        value["resolved_target"] = None
    if "workspace_sources" in value:
        value["roots"] = [dict(id="workspace", label=None, mounts={}, gds_names=[])]
        value["sources"] = value.pop("workspace_sources")
        for key in ("packages", "workspace_root", "package_search_paths", "lockfile_check"):
            value.pop(key, None)
    if "lang_version" in value and "rel_path" in value:
        value.update(root="workspace", file=value.pop("rel_path"))
    binding = value.get("top_netlist_binding")
    if binding:
        value["top_netlist_binding"] = dict(
            netlist_name=binding["netlist"], h_nl_md5=fingerprint, subckt=binding["subckt"],
            params={}, netmap=dict(binding["netmap"]), devmap=dict(binding["devmap"]))
    if "participating_dialects" in value:
        value.pop("hnl")
        value.update(h_nl_md5=fingerprint, root_file_root_index=0)
        for item in value["files"]:
            item["root_index"] = 0
    tech = value.get("bound_tech_impl")
    if isinstance(tech, dict):
        value["bound_tech_impl"] = {"root": "workspace", "file": tech["module"],
                                   "file_md5": tech["md5"], "class": tech["class"], "source": tech["source"]}
    if "workspace_items" in value:
        value["entry_root_items"] = value.pop("workspace_items")
        value["other_root_summaries"] = value.pop("package_summaries")
        for row in value["entry_root_items"]:
            row["cell_source"] = dict(root="workspace", file="top.lyk", cell="TOP")
    if isinstance(value.get("unexecuted_assertions"), list):
        for row in value["unexecuted_assertions"]:
            row.pop("package", None)
            if "generations" in value:
                row["cell_source"] = next(g["cell_source"] for g in value["generations"]
                                          if g["gen_id"] == row["gen_id"])
    if "netlist_snapshots" in value:
        value["lenient_netlist_rounding"] = None
        for snapshot in value["netlist_snapshots"]:
            for item in snapshot["files"]:
                raw = bytes.fromhex(item.pop("data")["bytes_hex"])
                path = item.pop("path")
                item.update(root_index=0, rel_path=path, encoding="utf8", content=raw.decode())
            files = snapshot["files"]
            snapshot.clear()
            snapshot.update(logical_name="sch", dialect="spice", section=None, files=files,
                            root_file_root_index=0, root_file="a.spi", h_nl_md5=fingerprint,
                            include_map=[dict(from_root_index=0, from_file="a.spi", raw_path="b.spi",
                                              resolved_root_index=0, resolved_rel_path="b.spi")])


output = HERE / "oracle.jsonl"
# Cross-document links cover the migrated bytes, including the final LF.
# Also migrate inputs for reports whose companion document is not a test row.
companions = [structure_manifest(unexecuted), check_evidence(quota), check_evidence(passthrough)]
digests = {}
vectors = []
for doc in docs + companions:
    vector = json.loads(json_bytes(doc))
    migrate(vector)
    digests[json_md5(doc)] = json_md5(vector)
    vectors.append(vector)
vectors = vectors[:len(docs)]
for doc in vectors:
    if doc["schema"] == "laylark.eval_report" and doc["completed"]:
        outputs = doc["outputs"]
        for key in ("structure_manifest_md5", "check_evidence_md5"):
            outputs[key] = digests[outputs[key]]
    for top in doc.get("tops", []):
        inputs = top["inputs_md5"]
        if inputs:
            inputs["check_evidence"] = digests[inputs["check_evidence"]]
data = b"".join(json_bytes(doc) for doc in vectors)
if "--write" in sys.argv:
    output.write_bytes(data)
elif output.read_bytes() != data:
    raise SystemExit("reference vectors changed")
print(f"{len(docs)} reference documents, {len(data)} bytes")
