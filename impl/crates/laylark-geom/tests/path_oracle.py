"""Check the path outline corpus against the frozen prototype and optional Rust records."""
import argparse
from collections import Counter
from fractions import Fraction as F
from pathlib import Path
import random
import sys
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[3] / "prototype"))
from laylark.errors import LaylarkError
from laylark.geom.exact import nz
from laylark.geom.kernel import Region
from laylark.geom.paths import PathGeom
from laylark.layout.readback import _p2_meets
from laylark.values.num import fmt


def ring(pts, render=str):
    return ";".join(f"{render(x)},{render(y)}" for x, y in pts)


def encode(r, render=str):
    return "|".join(":".join(ring(p, render) for p in (o, *holes))
                    for o, holes in r.contours()) or "-"


def number(q):
    return fmt(nz(q))


def vectors():
    box = Region.from_box
    a, b = (0, 0), (3, 3)
    lo, hi = -(2**63), 2**63 - 1
    frame = box(-7, -7, 7, 7) - box(-4, -4, 4, 4)
    windows = [box(-10, -10, 10, 10), frame, frame | box(1, 1, 2, 2),
               box(0, 2, 1, 3), box(3, 3, 4, 4), box(1, 1, 2, 2),
               box(-4, -4, 4, 4) - box(-2, -2, 3, 5), Region(),
               Region.from_polygon([(-2, 2), (1, -1), (-5, -3)])]
    paths = [
        ([a, b], -1, 1, None, None), ([a, b], None, None, None, None),
        ([a, a], 0, 1, None, None), ([a, b], 0, 1, None, None),
        ([a, a], 2, 1, None, None), ([a, b, a], 2, 1, None, None),
        ([a, b, a], 1, 0, None, None), ([a, a], 1, 0, None, None),
        ([a, (3, 4)], 1, 4, -5, None), ([a, b], 2, 4, None, -5),
        ([a, (1, 0), (1, 1)], 2, 4, -2, -2),
        ([a, (2, 0), (3, 0), (3, 2)], 2, 4, -3, 0),
        ([a, (3, 4), (6, 8)], F(3, 7), 2, None, None),
        ([a, b], F(1, 3), 0, None, None), ([b, a], 2, 2, None, None),
        ([a, (1, 1), (1, 1), b], 2, 4, -6, 2),
        ([a, b], 2, 4, -4, None), ([a, b], 2, 4, 3, -7),
        ([(lo, lo), (hi, hi)], 1, 4, lo, hi),
        ([(lo, 0), (hi, 0)], hi, 2, None, None),
        ([(hi, lo), (lo, hi)], hi, 1, None, None),
    ]
    for i, path in enumerate(paths):
        for j, window in enumerate(windows):
            yield path, [1, F(1, 1000), F(2, 7)][(i + j) % 3], window
    rng = random.Random(121502)
    def q():
        return F(rng.randint(-15, 15), rng.choice([1, 2, 3, 7]))

    for i in range(168):
        x, y = q(), q()
        w = abs(q()) or 1
        if i % 4 == 0:
            pts = [(x, y), (x, q()), (x, y), (q(), y)]
        elif i % 4 == 1:
            pts = [(x, y), (x + 3*w, y - 4*w)]
        else:
            pts = [(x, y), (q(), q())]
        t = 1 if i % 4 == 2 else rng.choice([0, 2, 4, 4])
        bg, en = (q(), q()) if t == 4 else (None, None)
        yield (pts, w, t, bg, en), abs(q()) or 1, rng.choice(windows)


def case(args, grid, window):
    path = PathGeom(*args, True)
    fields = " ".join("-" if v is None else str(v) for v in args[1:])
    query = f"{ring(path.pts)} {fields} {grid} {encode(window)}"
    bounds = path.outline_bounds(grid)
    bbox = ("!E6-2" if bounds == "uncomputable" else
            "-" if bounds is None else ",".join(map(number, bounds)))
    try:
        r = path.region()
        area = encode(r, number)
        hit = int(r.intersects(window))
    except LaylarkError as error:
        area = "!" + error.code
        hit = "!E6-2"
    corners = "-"
    if path.cls == "P6":
        hit = int(path.p6_intersects_interior(window))
        # The prototype stores V in P + V/sqrt(s). Rust exposes V/s.
        corners = number(path.s) + ":" + ";".join(
            ",".join(map(number, (x, y, F(vx) / path.s, F(vy) / path.s)))
            for (x, vx), (y, vy) in path.surd_corners())
    if path.cls == "P2":
        shape = SimpleNamespace(pts=path.pts, path_geom=lambda: path)
        hit = int(path.w > 0 and not window.is_empty() and _p2_meets(shape, window))
    return query, f"{path.cls} {bbox} {area} {hit} {corners}"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--compare", type=Path, nargs="+")
    args = parser.parse_args()
    rows = [case(*v) for v in vectors()]
    data = "".join(f"{query}\t{expected}\n" for query, expected in rows).encode("ascii")
    fixture = HERE / "data" / "path-v1.tsv"
    if args.write:
        fixture.write_bytes(data)
    for output in [fixture, *(args.compare or [])]:
        if output.read_bytes() != data:
            sys.exit(f"{output}: differs from the frozen prototype")
    print(len(rows), "cases,", len(data), "bytes,", Counter(v.split()[0] for _, v in rows))
