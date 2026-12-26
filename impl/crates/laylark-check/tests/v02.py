"""Project the frozen single-workspace oracle onto E.3/E.4 0.2 for Rust tests."""
from copy import deepcopy
from hashlib import md5

from laylark.check.codec import json_bytes


def v01_source(data: bytes) -> bytes:
    """Adapt a migrated 0.2 single-workspace conformance source for the read-only 0.1 oracle."""
    return (
        data.replace(b"from __future__ import laylark_0_2\n", b"from __future__ import laylark_0_1\n", 1)
        .replace(b'load("./', b'load("')
    )


def source(old):
    return dict(root="workspace", file=old[2], cell=old[3])


def objects(value):
    if isinstance(value, dict):
        yield value
        for item in value.values():
            yield from objects(item)
    elif isinstance(value, (tuple, list)):
        for item in value:
            yield from objects(item)


def evidence(doc):
    out = deepcopy(doc)
    out.update(schema_version="0.2", lenient_netlist_rounding=None)
    inputs = out["source_inputs"]
    assert not inputs.pop("packages")
    inputs["roots"] = [dict(id="workspace", label=None, gds_names=[], mounts={})]
    inputs["sources"] = inputs.pop("workspace_sources")
    for item in inputs["sources"]:
        item.update(root="workspace", file=item.pop("rel_path"), lang_version="0.2")
    tech = out["bound_tech_impl"]
    out["bound_tech_impl"] = dict(root="workspace", file=tech["module"], file_md5=tech["md5"],
                                  source=tech["source"], **{"class": tech["class"]})
    for obj in objects(out):
        if {"file", "line", "col"} <= obj.keys():
            obj["root"] = "workspace"
        if obj.get("cell_source"):
            obj["cell_source"] = source(obj["cell_source"])
        if "waiver_seq" in obj:
            obj["resolved_target"] = None
        for row in obj.get("unexecuted_assertions", []):
            row.pop("package", None)
    cells = {g["gen_id"]: g["cell_source"] for g in out["generations"]}
    for row in out["unexecuted_assertions"]:
        row["cell_source"] = cells[row["gen_id"]]
    # Both frozen schematic cases use the same one-file SPICE netlist.
    if out["netlist_snapshots"]:
        snap, = out["netlist_snapshots"]
        file, = snap["files"]
        raw = bytes.fromhex(file["data"]["bytes_hex"])
        digest = md5(b"spice\0\0" + b"0\0pair.spi\0\0" + str(len(raw)).encode() + b"\0" + raw)
        h = digest.hexdigest()
        snap.clear()
        snap.update(logical_name="sch", dialect="spice", section=None, h_nl_md5=h,
                    root_file_root_index=0, root_file="pair.spi", include_map=[],
                    files=[dict(root_index=0, rel_path="pair.spi", md5=file["md5"],
                                encoding="utf8", content=raw.decode())])
        net, = inputs["netlists"]
        net.pop("hnl")
        net.update(root_file_root_index=0, h_nl_md5=h)
        net["files"][0]["root_index"] = 0
        for root in out["logical_roots"]:
            b = root["top_netlist_binding"]
            if b:
                root["top_netlist_binding"] = dict(netlist_name="sch", h_nl_md5=h, params={},
                                                   subckt=b["subckt"], netmap={}, devmap={})
        for obj in objects(out):
            if "hnl" in obj:
                obj["hnl"] = h
    return out


def identity(kind, parts):
    return kind + ":" + md5(json_bytes(parts)).hexdigest()


def aborted_statements(inputs, top):
    """The frozen checker omitted the ledger on E16-2. Derive it from E.3."""
    root = next(r for r in inputs["logical_roots"]
                if r["logical_root_id"] == top["check_top"]["logical_root_id"])
    generations = {g["gen_id"]: g for g in inputs["generations"]}
    sites, visited = {}, set()

    def site(row, source):
        loc = row["loc"]
        key = (loc["root"], loc["file"], loc["line"], loc["col"],
               source["root"], source["file"], source["cell"])
        return sites.setdefault(key, dict(
            cls=row["cls"], name=row["name"], loc=loc, names=[],
            exec_count=0, instance_count=0, skipped_count=0, unvisited_count=0,
            state_counts=dict.fromkeys(("satisfied", "violation", "waived", "unchecked"), 0),
            unexecuted=True))

    pending = [(root["gen_id"], 1)]
    while pending:
        gen, copies = pending.pop()
        g = generations[gen]
        skip = gen != root["gen_id"] and top["summary"]["check_level"] != "full"
        for a in g["assertions"]:
            s = site(a, g["cell_source"])
            s["unexecuted"] = False
            s["skipped_count" if skip else "unvisited_count"] += copies
            if gen not in visited:
                s["exec_count"] += 1
                if a["name"]:
                    s["names"] = sorted(set(s["names"] + [a["name"]]))
                    s["name"] = a["name"] if len(s["names"]) == 1 else None
        visited.add(gen)
        for p in g["placements"]:
            array = p.get("aref") or {}
            n = array.get("cols", 1) * array.get("rows", 1)
            pending.append((p["target_gen_id"], copies * n))
    for row in inputs["unexecuted_assertions"]:
        if row["gen_id"] in visited:
            site(row, row["cell_source"])
    assert sum(s["unvisited_count"] for s in sites.values()) == top["summary"]["expected_instances"]
    assert sum(s["skipped_count"] for s in sites.values()) == top["summary"]["skipped_subcell_assertions"]
    return [sites[k] for k in sorted(sites)]


def report(old, doc):
    """Retain the reference verdicts, geometry and quotas. Re-key the identity graph."""
    out = deepcopy(old)
    out["schema_version"] = "0.2"
    inputs = evidence(doc)
    aliases = {}
    for top in out["tops"]:
        if any(d["code"] == "E16-2" for d in top["diagnostics"]):
            top["by_statement"] = aborted_statements(inputs, top)
        header = top["inputs_md5"]
        header["check_evidence"] = md5(json_bytes(inputs)).hexdigest()
        if inputs["netlist_snapshots"]:
            header["netlists"] = inputs["source_inputs"]["netlists"]
        for item in top["instances"] + top["waivers"]:
            path = []
            for step in item["path"]:
                loc = step["loc"]
                segment = [loc["file"], loc["line"], loc["col"], step["place_seq"], *step["element"]]
                if "flatten_copy" in step:
                    segment.append(step["flatten_copy"])
                path.append(segment)
            loc = item["loc"]
            if "waiver_id" in item:
                item["resolved_target"] = None
                item["cell_source"] = source(item["cell_source"])
                item["conflicting_sources"] = list(map(source, item["conflicting_sources"]))
                kind, key = "waiver", "waiver_id"
                gen, seq = next((g["gen_id"], w["waiver_seq"]) for g in doc["generations"]
                                for w in g["waivers"] if item[key] == identity(kind, [
                                    g["gen_id"], loc, w["waiver_seq"], path]))
            else:
                kind, key = "assertion", "instance_id"
                gen, seq = item["gen_id"], item["exec_seq"]
            aliases[item[key]] = identity(kind, [gen, dict(loc, root="workspace"), seq,
                                                 [["workspace", *p] for p in path]])
        for item in top["instances"]:
            for unit in item["violations"]:
                order = unit["sort_key"]
                for step in order[2][0]:
                    step.insert(0, "workspace")
                order[2][1].insert(0, "workspace")
                if unit["reason"] == "dangling declaration: no effective conductor block":
                    for key in [unit["unit_key"], order[3]]:
                        key[2].insert(0, "workspace")
                        for step in key[4]:
                            step.insert(0, "workspace")
                aliases[unit["unit_id"]] = identity("unit", [aliases[item["instance_id"]], order])
        for d in top["diagnostics"]:
            d["message"] = d["message"].replace("{'file':", "{'root': 'workspace', 'file':")
    # Round-trip first so shared subobjects receive the substitution once.
    import json
    out = json.loads(json_bytes(out))
    for obj in objects(out):
        if {"file", "line", "col"} <= obj.keys():
            obj["root"] = "workspace"
        for field in ("waiver_id", "unit_id", "instance_id"):
            if field in obj:
                obj[field] = aliases[obj[field]]
        for field in ("waived_by", "unused_waivers"):
            if field in obj:
                obj[field] = sorted(aliases[v] for v in obj[field])
    return out
