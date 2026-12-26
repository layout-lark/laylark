"""Read the subset of GDSII and I-06 emitted by the site's Laylark programs."""
import hashlib
import json
import struct
from fractions import Fraction


def _varints(data):
    n = shift = 0
    for byte in data:
        n |= (byte & 127) << shift
        if byte < 128:
            yield n
            n = shift = 0
        else:
            shift += 7


def _origins(block):
    """Expand default provenance runs in GDS element order (position IDs are one-based)."""
    read = _varints(block).__next__
    for _ in range(read()):
        tag = read()
        if tag & 8:
            read()  # first place_seq
        rounds = read()
        if rounds > 1 and tag & 8:
            read()  # stride
        items = []
        for _ in range(read()):
            position, stack, count = read(), read(), read()
            if tag & 16:
                read()  # gap
            kind = tag & 7
            if kind == 1:
                read()  # rendered pin
            elif kind == 2:
                read(), read()  # flattened child and start
            elif kind not in (0, 4):
                raise ValueError("unsupported external provenance")
            items.extend([position or None] * count)
        for _ in range(rounds):
            yield from items


def _record(data, digest):
    magic, version, size = struct.unpack_from("<4sII", data)
    header = json.loads(data[12:12 + size])
    if (magic, version, header["gds_md5"]) != (b"LLRC", 1, digest):
        raise ValueError("I-06 record does not match GDS")
    table = (12 + size + 7) & ~7
    count, = struct.unpack_from("<I", data, table)
    blocks = []
    by_kind = {}
    for i in range(count):
        kind, flags, offset, length = struct.unpack_from("<IIQQ", data, table + 8 + 24*i)
        blocks.append(data[offset:offset + length])
        by_kind[kind] = blocks[-1]

    read = _varints(by_kind[6]).__next__
    sources = [{}]
    for _ in range(read()):
        file, line, column = read(), read(), read()
        path = header["sources"][file]["path"].split("/", 1)[-1]
        sources.append({"loc": {"file": path, "line": line, "col": column}})

    # The content index joins nodes to BGNSTR offsets and provenance block ordinals.
    index = by_kind[2]
    version, rows = struct.unpack_from("<II", index)
    if version != 1:
        raise ValueError("unsupported I-06 index")
    ptr = 8
    offsets = {}
    for _ in range(rows):
        node, start, pages = struct.unpack_from("<I32xQI", index, ptr)
        offsets[node] = start
        ptr += 48 + 16*pages
    rows, = struct.unpack_from("<I", index, ptr)
    origins = {}
    for i in range(rows):
        node, block = struct.unpack_from("<II", index, ptr + 4 + 8*i)
        if node in offsets:
            origins[offsets[node]] = list(_origins(blocks[block]))
    return sources, origins


def _real(data):
    sign = -1 if data[0] & 128 else 1
    return sign * int.from_bytes(data[1:], "big") * 16.0 ** ((data[0] & 127) - 78)


def _structures(data, origins):
    structures = {}
    layers = set()
    pos = 0
    while pos < len(data):
        length, kind, dtype = struct.unpack_from(">HBB", data, pos)
        if length < 4 or pos + length > len(data):
            raise ValueError("invalid GDS record length")
        value = data[pos+4:pos+length]
        if kind == 5:  # BGNSTR
            lines = origins[pos]
            items = []
        elif kind == 6:
            structures[value.rstrip(b"\0").decode()] = {"items": items}
        elif kind in (8, 9, 10, 11, 12):
            item = {"t": {8: "poly", 9: "path", 10: "ref", 11: "ref", 12: "text"}[kind],
                    "src": lines[len(items)], "strans": {}}
        elif kind == 13:
            layer = int.from_bytes(value, "big")
        elif kind in (14, 22):
            item["layer"] = layer, int.from_bytes(value, "big")
            layers.add(item["layer"])
        elif kind == 15:
            item["width"] = int.from_bytes(value, "big", signed=True)
        elif kind == 16:
            xy = struct.unpack(f">{len(value)//4}i", value)
            if item["t"] == "poly":
                item["rings"] = [xy[:-2]]
            elif "cols" in item:
                item["xy"] = list(zip(xy[::2], xy[1::2]))
            else:
                item["xy"] = xy
        elif kind == 17:
            items.append(item)
        elif kind in (18, 25):
            item["sname" if kind == 18 else "string"] = value.rstrip(b"\0").decode()
        elif kind == 19:
            item["cols"], item["rows"] = struct.unpack(">HH", value)
        elif kind == 26:
            bits = int.from_bytes(value, "big")
            item["strans"].update(reflect=bits & 32768, abs_mag=bits & 4, abs_angle=bits & 2)
        elif kind in (27, 28):
            item["strans"]["mag" if kind == 27 else "angle"] = _real(value)
        elif kind == 33:
            item["pathtype"] = int.from_bytes(value, "big")
        elif kind == 7 and len(lines) != len(items):
            raise ValueError("GDS and I-06 element counts differ")
        pos += length
    return structures, sorted(layers)


def read_build(folder, record):
    def artifact(name):
        return json.loads((folder / (name + ".json")).read_bytes())

    manifest, evidence = artifact("structure-manifest"), artifact("check-evidence")
    report, checks = artifact("eval-report"), artifact("check-report")
    data = (folder / "layout.gds").read_bytes()
    digest = hashlib.md5(data).hexdigest()
    if not report["completed"] or not checks["completed"] or any(
            doc["gds_md5"] != digest for doc in (manifest, evidence)):
        raise ValueError("incomplete or inconsistent Laylark delivery")
    sources, origins = _record(record.read_bytes(), digest)
    structures, layers = _structures(data, origins)
    roots = manifest["output_roots"]
    root = next(g for g in evidence["generations"] if g["gen_id"] == roots[0]["gen_id"])

    def exact(x):
        return Fraction(int(x["num"]), int(x["den"]))

    view = dict(sources=sources, structures=structures, layers=layers,
                dbu=exact(evidence["effective_dbu_um"]), entry=report["entry"]["target"],
                output_roots=[r["final_strname"]["utf8"] for r in roots])
    return dict(view=view, bbox=[float(exact(x)) for x in root["declared_bbox"] or []],
                checks=checks["tops"][0]["summary"]["state_counts"])
