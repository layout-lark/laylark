"""Regenerate with python -I -B tests/oracle.py from the crate, using the frozen prototype."""
from pathlib import Path
from types import SimpleNamespace
import re
import sys
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "prototype"))
from laylark.netlist.build import Builder
from laylark.netlist.open import open_netlist
from laylark.netlist.source import Files, NetlistConfig, md5
from laylark.errors import AdapterDiagnostic, LaylarkError
from laylark.netlist.views import LogicalNetlist, member_view
from laylark.values.num import ratio_text

CASES = [
    "examples/open-pdk/review/ota.spi",
    "conformance/checker/pair.spi",
    "conformance/flatten/support/lyk_pair.spi",
    "conformance/review-r2/support/pair.spi",
    "conformance/review-r1/support/values.spi",
    "conformance/review-r1/support/values.scs",
    "impl/crates/laylark-netlist/tests/hierarchy.cdl",
]


def h_nl(dialect, section, files):
    """Section 14.2.1 with root index zero for single-root examples."""
    import hashlib
    h = hashlib.md5(f"{dialect}\0{section or ''}\0".encode())
    for path, selected, data in files:
        h.update(f"0\0{path}\0{selected or ''}\0{len(data)}\0".encode())
        h.update(data)
    return h.hexdigest()


def params(view):
    table = view.attrs()["params"]()
    def value(k):
        try:
            return ratio_text(table.lyk_getitem(k))
        except LaylarkError as error:
            return error.code
    return ",".join(f"{k}={value(k)}" for k in table.lyk_iter())


def walk(logical, view, path):
    for item in view.ctx.sub.items.values():
        for index, nets in item.elements:
            child = member_view(logical, view.ctx, item, index)
            name = path + "/" + item.name + ("" if index is None else f"<{index}>")
            kind = item.device_kind or "subckt"
            yield "|".join([name, kind, item.master or "", ",".join(nets),
                            str(child.attrs()["count"]()), params(child)])
            if kind == "subckt":
                yield from walk(logical, child, name)


def rows():
    for path in CASES:
        for dialect in {".spi": ["spice", "cdl"], ".scs": ["spectre"],
                        ".cdl": ["cdl"]}[Path(path).suffix]:
            cfg = NetlistConfig("test", path, dialect)
            report = SimpleNamespace(reads={}, failures=[], resolutions={}, canonical_paths={})
            files = Files(str(ROOT), cfg, {}, str, report)
            nl = Builder(files, "test", dialect, None).read_main(path, None)
            logical = LogicalNetlist("test", cfg, nl, None)
            root = logical.root()
            yield "|".join(["file", dialect, path, ",".join(sorted(nl.globals)), params(root)])
            for name, sub in nl.subckts.items():
                view = root.attrs()["subckts"]().lyk_getitem(name)
                yield "|".join(["sub", name, ",".join(sub.ports), params(view)])
                yield from walk(logical, view, name)


    yield from documents()
    # review-r1/m11-omitted. Exercise MultiView rather than forcing a dialect.
    path = "conformance/review-r1/support/values.spi"
    root, info = open_netlist(NetlistConfig("test", path), str(ROOT), {}, str)
    sub = root.lyk_getattr("subckts", None).lyk_getitem("test")
    devices = sub.lyk_getattr("devices", None)
    bank = devices.lyk_getitem("mbank")
    views = [root, sub, devices.lyk_getitem("m1"), devices.lyk_getitem("m2"), bank.lyk_getitem(0)]
    yield "|".join(["omitted", path, ",".join(info.compared),
                    ",".join(map(str, bank.lyk_getattr("indices", None)))])
    for view in views:
        table = view.lyk_getattr("params", None)
        count = "" if view is root else str(view.lyk_getattr("count", None))
        values = ",".join(f"{k}={ratio_text(table.lyk_getitem(k))}" for k in table.lyk_iter())
        yield "|".join(["values", count, values])

    yield from entries()
    yield from expressions()


def entries():
    """Replay every shipped conformance entry's actual netlist configuration."""
    for entry in sorted((ROOT / "conformance").glob("*/*.lyk")):
        source = entry.read_text(encoding="utf-8")
        if "netlists=" not in source:
            continue
        match = re.search(r'netlists=\{"sch": \{"path": "([^"]+)"(?:, "format": "([^"]+)")?', source)
        assert match, entry
        path, dialect = match.groups()
        cfg = NetlistConfig("sch", path, dialect)
        root, info = open_netlist(cfg, str(entry.parent), {}, str)
        subs = root.lyk_getattr("subckts", None)
        yield "|".join(["entry", entry.relative_to(ROOT).as_posix(), path,
                        dialect or "", ",".join(info.compared), ",".join(subs.lyk_iter())])


def expressions():
    """Exact values and demand-time errors, including H.5.3 exclusions."""
    cases = [
        "-2^2", "(-2)^2", "2**3^2", "2**-3", "0^0", "1+2*3-4/2", "1/3+1/6",
        "3>2", "2>=2", "2<3", "3<=3", "2==3", "1!=2", "!0", "!!-1",
        "0 && (1/0)", "1 || (1/0)", "1 && 2", "0 || -3", "0 || 1 && 0",
        "1 ? 2 : 1/0", "0 ? 1/0 : 3", "0 ? 4 : 1 ? 5 : 6",
        "1 ? 0 ? 4 : 5 : 6", "1 ? 3 : x", "0 && x", "1 || agauss(1,2,3)",
        "sqrt(9/4)", "sqrt(0)", "pwr(4,1/2)", "pow(2,3)", "pwr(8,2/3)",
        "(8/27)^(-2/3)", "exp(0)", "log10(1000)", "LOG10(1000)", "log10(.001)",
        "ln(1)", "log(1)", "abs(-2)", "min(3,1,2)", "max(3,1)", "int(-2.5)",
        "floor(-2.5)", "ceil(2.1)", "sgn(-4)", "sin(0)", "cos(0)", "tan(0)",
        "atan(0)", "max(2,min(4,6),1?8:0)", "sqrt(2)", "sqrt(2)*sqrt(2)", "exp(1)",
        "sqrt(-1)", "ln(0)", "pow(2,1/2)", "pwr(-8,1/3)", "1/0", "0^-1",
        "(-8)^(1/3)", "0^(1/2)", "agauss(0,1,3)", "gauss(1)", "unif(2)",
        "aunif(1)", "foo(1)", "gone", "x", "min()", "floor(1,2)", "log10(2)",
        "sin(1)", "cos(1)", "tan(1)", "atan(1)", "SQRT(4)", "2^3^2 == 512 ? 8 : 0",
    ]
    assert len(cases) == len(set(cases))
    with TemporaryDirectory() as directory:
        for dialect in ("spice", "cdl", "spectre"):
            for expr in cases:
                text = "parameters x=" + expr if dialect == "spectre" else ".param x='" + expr + "'"
                (Path(directory) / "expr").write_bytes(text.encode())
                root, _ = open_netlist(NetlistConfig("test", "expr", dialect), directory, {}, str)
                try:
                    value = ratio_text(root.lyk_getattr("params", None).lyk_getitem("x"))
                except LaylarkError as error:
                    value = error.code
                yield "\t".join(["expr", dialect, text, value])


def documents():
    g = "docs/spec/appendix-g-spice-cdl.md"
    h = "docs/spec/appendix-h-spectre.md"
    cdl = "docs/cases/06-cdl-input.md"
    scs = "docs/cases/07-spectre-input.md"
    for dialect, doc, offset, names in [
        ("spice", g, 0, ["units_demo.spi"]),
        ("spice", g, 1, ["continuation.spi"]),
        ("spice", g, 2, ["scope.spi"]),
        ("spectre", h, 0, ["sampler.scs", "corners.scs"]),
        ("spectre", h, 0, ["ff.scs", "corners.scs"]),
        ("spectre", h, 2, ["switch.scs", "legacy.spi"]),
        ("spice", g, 2, ["resolved.spi"]),
        ("cdl", cdl, 0, ["mirror.cdl"]),
        ("cdl", cdl, 0, ["resolved.cdl"]),
        ("cdl", cdl, 1, ["units.cdl"]),
        ("cdl", cdl, 6, ["exact.cdl"]),
        ("cdl", cdl, 7, ["suffix.cdl"]),
        ("cdl", cdl, 8, ["notes.cdl"]),
        ("cdl", cdl, 9, ["other.cdl"]),
        ("spectre", scs, 0, ["sampler.scs", "corners.scs"]),
        ("spectre", scs, 0, ["ff.scs", "corners.scs"]),
        ("spectre", scs, 7, ["switch.scs", "legacy.spi", "corners.scs"]),
    ]:
        text = (ROOT / doc).read_text(encoding="utf-8")
        if doc in (g, h):
            text = text.split("## " + ("G" if doc == g else "H") + ".12 ", 1)[1]
        fences = text.split(chr(96) * 3)[1::2]
        blocks = [f.split("\n", 1)[1] for f in fences if f.startswith(("spice\n", "spectre\n"))]
        with TemporaryDirectory() as directory:
            for i, name in enumerate(names):
                block = blocks[1 if name == "corners.scs" else offset + i]
                if name == "ff.scs":
                    block = block.replace("section=TT", "section=FF")
                if name.startswith("resolved."):
                    block = block.replace("trim=1u", "trim_top=1u")
                (Path(directory) / name).write_bytes(block.encode())
            cfg = NetlistConfig("test", names[0], dialect)
            report = SimpleNamespace(reads={}, failures=[], resolutions={}, canonical_paths={})
            files = Files(directory, cfg, {}, str, report)
            nl = Builder(files, "test", dialect, None).read_main(names[0], None)
            logical = LogicalNetlist("test", cfg, nl, None)
            root = logical.root()
            yield "|".join(["doc", dialect, doc, str(offset), ",".join(names),
                            h_nl(dialect, None, nl.files), params(root)])
            for path, section, data in nl.files:
                yield "|".join(["source", path, section or "", md5(data)])
            if "mirror" in nl.subckts and not names[0].startswith("resolved."):
                mirror = root.attrs()["subckts"]().lyk_getitem("mirror")
                x = mirror.attrs()["instances"]().lyk_getitem("XREF")
                try:
                    x.attrs()["params"]().lyk_getitem("w")
                except AdapterDiagnostic as error:
                    yield "mirror/XREF/w|" + error.ident
                else:
                    raise AssertionError("expected variant divergence")
                continue
            for name, sub in nl.subckts.items():
                view = root.attrs()["subckts"]().lyk_getitem(name)
                yield "|".join(["sub", name, ",".join(sub.ports), params(view)])
                yield from walk(logical, view, name)


if __name__ == "__main__":
    (HERE / "oracle.txt").write_bytes(("\n".join(rows()) + "\n").encode())
