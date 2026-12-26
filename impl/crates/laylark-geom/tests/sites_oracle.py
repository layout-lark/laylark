"""Differential replay for 6.6.3 and Appendix B.2, using the frozen 0.1 prototype."""
import argparse
from collections import Counter
from fractions import Fraction as F
from pathlib import Path
import random
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from path_oracle import Region, encode, number, ring
from laylark.geom.exact import cr, dot, sub
from laylark.geom.measure import grid_sites
from laylark.check.edge_marks import _closest, _at_projection, _project, _segment_contact, _visible
from laylark.check.violations import _pieces


def nums(values):
    return ",".join(map(number, values))


def witness(a, b, c, d):
    # The prototype checker only projects on nonzero edges.
    if a == b:
        pair = (a, c if c == d else _project(a, c, d))
    elif c == d:
        pair = (_project(c, a, b), c)
    else:
        pair = _closest(a, b, c, d)
    axis = sub(b, a)
    interval = strip = "-"
    if a != b:
        x, y = sorted(dot(p, axis) for p in (c, d))
        interval = nums((x, y))
        if c != d and not cr(axis, sub(d, c)):
            lo, hi = max(dot(a, axis), x), min(dot(b, axis), y)
            if lo <= hi:
                strip = nums((lo, hi)) + ":" + ring(
                    [_at_projection(e, axis, t) for t in (lo, hi)
                     for e in ((a, b), (c, d))], number)
    return f"{ring(pair, number)} {interval} {strip}"


def coverage(r, p, q):
    pieces = _pieces(p, q, r) if p != q else [(p, q, r.contains_point(p))]
    result = []
    for a, b, inside in pieces:
        mid = tuple(F(x+y) / 2 for x, y in zip(a, b))
        where = "I" if r.contains_interior(mid) else "B" if inside else "E"
        result.append(where + ring((a, b), number))
    contained = _visible((p, q), r, True)
    interior = not _visible((p, q), r, False) if p != q else r.contains_interior(p)
    hit = r.contains_point(p) or any(_segment_contact(p, q, *e) for e in r.edges())
    return f"{int(contained)}{int(interior)}{int(hit)} " + "|".join(result)


def cases():
    rng = random.Random(202612153)
    low, high = -(2**63), 2**63 - 1
    box = Region.from_box
    square = box(0, 0, 4, 3)
    frame = square - box(1, 1, 3, 2)
    corner = box(-2, -2, 0, 0) | box(0, 0, 2, 2)
    notch = box(-3, -2, 4, 4) - box(-2, -1, 3, 5)
    island = (box(-4, -4, 4, 4) - box(-3, -3, 3, 3)) | box(-1, -1, 1, 1)
    slanted = Region.from_polygon([(0, 0), (4, 0), (2, 4)])
    diamond = Region.from_polygon([(-3, 0), (0, -3), (3, 0), (0, 3)])
    regions = [Region(), square, frame, corner, notch, island, slanted, diamond]
    def point():
        return tuple(F(rng.randint(-16, 16), rng.choice([1, 2, 3, 5])) for _ in range(2))

    unit = (1, 1)
    zero = (0, 0)
    sites = [(square, unit, (F(3, 2), F(3, 2)), zero),
             (box(low, low, high, high), unit, (high, high), (low, low)),
             (box(high-1, low, high, low+1), unit, (F(1, 7), F(1, 3)), (low, high))]
    for r in regions:
        sites.extend([(r, unit, unit, zero), (r, (3, 2), (2, 1), (-1, 1))])
    for _ in range(68):
        r = rng.choice(regions) if rng.randrange(2) else Region.from_polygon([point() for _ in range(3)])
        sites.append((r, (F(1, 3), F(2, 5)), (F(7, 5), F(5, 3)), point()))
    for r, size, pitch, origin in sites:
        boxes = grid_sites(r, *size, *pitch, *origin)
        yield f"grid {encode(r)} {ring([size,pitch,origin])}", ";".join(map(nums, boxes)) or "-"

    pairs = [(zero, zero, unit, unit), (zero, zero, (-2, 1), (2, 1)),
             (unit, (0, 2), (3, 3), (3, 3)), (zero, (1, 0), (1, 3), (2, 3)),
             (zero, (4, 0), (3, 0), (1, 0)), (zero, (4, 0), (7, 3), (6, 3)),
             ((low, high), (high, low), (low, low), (high, high)),
             ((high, low), (low, low), (low, high), (high, high))]
    for _ in range(86):
        a, b, c, d = [point() for _ in range(4)]
        pairs.append((a, b, c, d))
        d = tuple(x + u - v for x, u, v in zip(c, b, a))
        pairs.append((b, a, c, d))
    for xy in pairs:
        yield "pair " + ring(xy), witness(*xy)

    for r in regions:
        probes = [(zero, zero), (unit, unit), ((-5, 1), (5, 1)),
                  ((0, -6), (0, 6)), ((-5, -5), (5, 5)),
                  ((high, low), (low, high)), ((low, 0), (high, 0))]
        probes.extend(r.edges())
        probes.extend((point(), point()) for _ in range(12))
        for a, b in probes:
            for p, q in ((a, b), (b, a)):
                yield f"cover {encode(r)} {ring([p,q])}", coverage(r, p, q)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--compare", type=Path, nargs="+")
    args = parser.parse_args()
    rows = list(cases())
    data = "".join(f"{case}\t{expected}\n" for case, expected in rows).encode("ascii")
    fixture = HERE / "data" / "sites-v1.tsv"
    if args.write:
        fixture.write_bytes(data)
    for output in [fixture, *(args.compare or [])]:
        if output.read_bytes() != data:
            sys.exit(f"{output}: differs from the frozen prototype")
    print(len(rows), "cases,", len(data), "bytes,", Counter(q.split()[0] for q, _ in rows))
