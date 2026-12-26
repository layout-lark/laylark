"""Reproduce the I-08 vectors with python -I -B tests/oracle.py. Only stdout is written."""
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[4] / "prototype"))
from tests.helpers import MARKER, run_files
from laylark.check import check_assertions
from laylark.errors import LaylarkError

BASE = MARKER + """
class T(BaseTech):
    dbu = 1
    grid = 1
M = layer(1, 0)
"""


def run(cells, entry, **files):
    module = BASE + cells + "\n@entry(tech=T, dbu=1, grid=1)\ndef main():\n"
    module += "".join("    " + line + "\n" for line in entry.splitlines())
    return run_files({"top.lyk": module, **files})[0]


def elements(data):
    """Concatenate all STRNAME through ENDSTR spans, excluding timestamps."""
    start = offset = 0
    while offset < len(data):
        length = int.from_bytes(data[offset:offset+2], "big")
        assert length
        kind = data[offset+2]
        if kind == 6:
            start = offset
        offset += length
        if kind == 7:
            yield data[start:offset].hex()


def poses():
    for orientation in "R0 R90 R180 R270 MX MXR90 MY MYR90".split():
        result = run(f"""
@cell(tech=BaseTech, name="Leaf")
def Leaf():
    place(box((0, 0), (3, 2)), layer=M)
    place(text((1, 2), "p"), layer=M)

@cell(tech=BaseTech, name="Top")
def Top():
    leaf = Leaf()
    s = place(leaf, x=7, y=5, orient="{orientation}")
    a = place(leaf, x=20, y=20, orient="{orientation}", cols=2, rows=3, col_step=(8, 1), row_step=(-1, 6))
    place(leaf, x=-5, y=2, orient="{orientation}", flatten=True)
    print(s.texts(M)[0][0], a[1, 2].pos, a.texts(M)[-1][0], a.region(M).area(), region(M).area())
""", "place(Top())")
        print(orientation, result.log[0], *elements(result.gds))


def check(case, cells, entry, **files):
    try:
        result = run(cells, entry, **files)
        check_assertions(result, top="Top")
        outcome = "ok"
    except LaylarkError as err:
        outcome = err.code
    print(case, outcome)


def merges():
    pair = "place(Top(False))\nplace(Top(True))"
    for case, stmt in [
        ("split", "place(box((0, 0), (1, 1)), layer=M)\n        place(box((1, 0), (2, 1)), layer=M)"),
        ("geometry", "place(box((0, 0), (1, 1)), layer=M)"),
        ("bbox", "place(box((0, 0), (2, 1)), layer=M)\n        set_bbox(box((0, 0), (3, 1)))"),
        ("net", 'place(box((0, 0), (2, 1)), layer=M, net="n")'),
    ]:
        check(case, f"""
@cell(tech=BaseTech, name="Top")
def Top(flag):
    if flag:
        {stmt}
    else:
        place(box((0, 0), (2, 1)), layer=M)
""", pair)

    for case, body in [
        ("source", "place(A() if flag else B())"),
        ("swap", "place(A() if flag else B())\n    place(B() if flag else A(), x=4)"),
        ("coincident", "place(A() if flag else B())\n    place(B() if flag else A())"),
    ]:
        check(case, f"""
@cell(tech=BaseTech, name="L")
def A(): pass
@cell(tech=BaseTech, name="L")
def B(): pass
@cell(tech=BaseTech, name="Top")
def Top(flag):
    {body}
""", pair)

    empty = """
@cell(tech=BaseTech, name="Top")
def Top(): pass
"""
    ip = run(empty, "place(Top())")
    check("mixed", empty, 'place(Top())\nplace(gds_file("ip.gds"))', **{"ip.gds": ip.gds})



def mounts():
    from fractions import Fraction as F
    from laylark.gds.model import Library, Structure, Path, Text, Box, Node, SRef, ARef, Strans
    from laylark.gds.stream import write

    for case, leaf, edits in [
        ("raw", b"\xff.A", ""),
        ("rename", b"Leaf", ', rename={"Leaf": "IP"}, prefix="P_"'),
    ]:
        child = Structure(leaf, [
            Path(layer=65535, datatype=40000, xy=[(0, 0), (3, 0)], width=2,
                 pathtype=4, bgnext=1, endext=2, props=((9, b"x"), (3, b"\xff"))),
            Text(layer=3, texttype=4, xy=(1, 1), string=b"\xff\x00t", width=-1,
                 presentation=0, strans=Strans(mag=1, angle=0)),
            Box(layer=3, boxtype=4, xy=[(0, 0), (0, 1), (1, 1), (1, 0), (0, 0)]),
            Node(layer=3, nodetype=4, xy=[(5, 6)]),
            Node(layer=7, nodetype=0, xy=[(1, 2)]),
        ], strclass=1)
        top = Structure(b"Root", [
            SRef(sname=leaf, xy=(5, 1), strans=Strans(angle=90)),
            ARef(sname=leaf, cols=2, rows=1, xy=((0, 0), (20, 0), (0, 0))),
        ])
        data = write(Library(libname=b"EXT", units=(F(2), F(2, 10**6)), structures=[child, top]))
        call = 'gds_file("ip.gds", layers={(65535, 40000): M, (3, 4): layer(2, 5), (7, 0): None}' + edits + ')'
        result = run("", f"place({call})", **{"ip.gds": data})
        print(case, *elements(result.gds))


def paths():
    for case, body in [
        ("P5", "place(path([(0, 0), (8, 0)], 2), layer=M)\n    place(box((1, -1), (2, 1)), layer=M.neg)\n    print(region(M).area())"),
        ("P6-miss", "place(path([(0, 0), (4, 4)], 2), layer=M)\n    print(region(M, window=box((0, 3), (1, 4))).area())"),
        ("P6-read", "place(path([(0, 0), (4, 4)], 2), layer=M)\n    print(region(M).area())"),
        ("P6-cut", "place(path([(0, 0), (4, 4)], 2), layer=M)\n    place(box((1, 1), (2, 2)), layer=M.neg)"),
    ]:
        try:
            result = run(f'\n@cell(tech=BaseTech, name="Top")\ndef Top():\n    {body}\n', "place(Top())")
            print(case, result.log[0])
        except LaylarkError as err:
            print(case, err.code)


if __name__ == "__main__":
    # Keep redirected output byte-identical to the LF fixtures on Windows too.
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    poses()
    merges()
    mounts()
    paths()
