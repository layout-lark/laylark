"""Regenerate or verify the v1 measurements corpus with the frozen 0.1 oracle."""
import argparse
from fractions import Fraction
from pathlib import Path
import random
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[3] / "prototype"))
from laylark.errors import LaylarkError
from laylark.geom import exact, measure
from laylark.geom.kernel import Region
from laylark.geom.paths import PathGeom
from laylark.values.num import fmt


def point(p):
    return f"{p[0]},{p[1]}"


def ring(points):
    return ";".join(map(point, points))


def show(d2, grid, mode):
    try:
        result = measure.settle(d2, grid, mode)
        return "none" if result is None else fmt(exact.nz(result))
    except LaylarkError as error:
        return "!" + error.code


def cases():
    rng = random.Random(20261215)
    lo, hi = -(2**63), 2**63 - 1

    def q():
        return exact.nz(Fraction(rng.randrange(-23, 24), rng.choice([1, 2, 3, 5, 7])))

    def points(n):
        return [(q(), q()) for _ in range(n)]

    # The prototype represents a + b*sqrt(s) as a + (b*s)/sqrt(s).
    for a, b, s in [(0, 0, 1), (1, 1, 2), (-1, -1, 2), (3, -2, Fraction(9, 4)),
                    (lo, 1, 2**126 - 1), (lo, 1, 2**126), (lo, 1, 2**126 + 1)] + [
                        (q(), q(), abs(q()) or 1) for _ in range(96)]:
        yield f"sign {a} {b} {s}", str(exact.surd_sign(a, b*s, s))

    edges = [
        [(0, 0)] * 4, [(0, 0), (0, 0), (2, 1), (2, 1)],
        [(1, 0), (1, 0), (0, 0), (2, 0)], [(0, 0), (1, 0), (3, 0), (2, 0)],
        [(0, 0), (4, 0), (2, 0), (6, 0)], [(0, 0), (4, 0), (2, 0), (2, 2)],
        [(lo, lo), (hi, hi), (hi, lo), (lo, hi)],
        [(lo, 0), (lo, hi), (hi, hi), (hi, 0)],
        [(lo, lo), (hi, hi), (lo, hi), (lo, hi)],
    ]
    comparisons = [(xy, abs(q())) for xy in edges + [points(4) for _ in range(160)]]
    # Equality and two neighbors of the irrational projection distance sqrt(1/2).
    comparisons.extend([
        ([(1, 0), (1, 0), (0, 0), (2, 0)], 0),
        ([(0, 0), (0, 0), (3, 4), (3, 4)], 5),
        ([(lo, 0), (lo, hi), (hi, hi), (hi, 0)], hi - lo),
        ([(0, 0), (1, 1), (1, 0), (1, 0)], Fraction(70710678, 10**8)),
        ([(0, 0), (1, 1), (1, 0), (1, 0)], Fraction(70710679, 10**8)),
    ])
    for xy, d in comparisons:
        square = exact.seg_dist2(*xy)
        directions = [measure._facing(xy[:2], xy[2:], inner) for inner in [True, False]]
        yield f"segment {ring(xy)} {d}", " ".join([
            fmt(exact.nz(square)), str(exact.sgn(square - d*d)), *map(str, map(int, directions))])

    walks = [
        ([(0, 0), (1, 0)], -1, 1, None, None),
        ([(0, 0)] * 2, 0, 1, None, None),
        ([(0, 0)] * 2, 1, 0, None, None),
        ([(0, 0), (1, 1)], None, None, None, None),
        ([(0, 0), (3, 4)], 2, 4, -3, -2),
        ([(0, 0), (1, 0)], 2, 4, -1, None),
        ([(0, 0), (2, 0), (2, 2)], 1, 0, None, None),
        ([(0, 0), (3, 4)], 2, 2, None, None),
        ([(0, 0), (1, 1)], 1, 0, None, None),
        ([(0, 0), (1, 1), (2, 1)], 1, 0, None, None),
        ([(0, 0), (1, 1), (1, 1), (2, 2)], 1, 0, None, None),
        ([(lo, lo), (hi, hi), (lo, lo)], 1, 0, None, None),
        ([(lo, 0), (hi, 0)], 1, 4, lo, lo + 1),
        ([(lo, lo), (hi, hi)], 1, 4, lo, -1),
        ([(0, 0), (0, 0), (3, 4), (3, 4), (6, 8)], 1, 4, -10, 0),
        ([(0, 0), (3, 4), (6, 8)], 1, 4, Fraction(-99, 10), 0),
        ([(0, 0), (1, 1), (2, 2)], 1, 4, -3, 0),
        ([(0, 0), (2, 1), (1, 1)], 1, 4, -100, -100),
        ([(0, 0), (1, 0), (0, 0)], 1, 4, -2, -2),
        ([(0, 0), (Fraction(3, 7), Fraction(4, 7))], 1, 0, None, None),
    ]
    for _ in range(96):
        xy = points(rng.randrange(2, 7))
        t = rng.choice([0, 1, 2, 4])
        bg, en = (q(), q()) if t == 4 else (None, None)
        walks.append((xy, q(), t, bg, en))
    for xy, width, t, bg, en in walks:
        args = " ".join("-" if a is None else str(a) for a in (width, t, bg, en))
        yield f"path {ring(xy)} {args}", PathGeom(xy, width, t, bg, en, True).cls

    box = Region.from_box
    left = box(0, 0, 1, 1)
    notch = box(0, 0, 5, 4) - box(1, 1, 4, 5)
    frame = box(-5, -5, 5, 5) - box(-2, -2, 2, 2)
    fixed = [
        (Region(), left), (left, Region()), (left, left), (left, box(1, 0, 2, 1)),
        (left, box(1, 1, 2, 2)), (left, box(2, 2, 3, 3)), (left, box(3, 0, 4, 1)),
        (box(0, 0, 10, 10), box(2, 2, 3, 3)), (notch, left), (frame, left),
        (frame | left, box(3, 3, 4, 4)), (left | box(3, 0, 4, 1), notch),
        (box(lo, lo, lo + 1, hi), box(hi - 1, lo, hi, hi)),
        (box(0, 0, 3, Fraction(1, 3)), box(0, 0, 1, Fraction(1, 5))),
    ]

    def encode(r):
        return "|".join(":".join(map(ring, (o, *holes))) for o, holes in r.contours()) or "-"

    pairs = fixed + [(Region.from_polygon(points(3)), Region.from_polygon(points(3)))
                     for _ in range(48)]
    queries = [(a, b, rng.choice([1, Fraction(1, 1000), Fraction(2, 7), Fraction(1, 2)]),
                abs(q())) for a, b in pairs]
    queries.extend([
        (left, box(2, 0, 3, 1), 2, 0),
        (left, box(2, 2, 3, 3), Fraction(1, 1000), 0),
        (box(-2, -2, 3, 3), left, Fraction(1, 3), 2),
        (box(-2, -2, 3, 3), left, 1, Fraction(2001, 1000)),
        (frame, box(-4, -4, 4, 4), 1, 0),
        (frame, frame, 1, 0),
    ])
    for a, b, g, d in queries:
        row = []
        for d2 in (measure.min_distance2(a, b), measure.min_width2(a), measure.min_space2(a)):
            row.append(show(d2, None, None))
            row.extend(show(d2, g, mode) for mode in ["floor", "ceil", "round"])
        row.append(str(int(measure.encloses(a, b, d))))
        yield f"region {encode(a)} {encode(b)} {g} {d}", " ".join(row)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="refresh the checked-in corpus")
    parser.add_argument("--compare", type=Path, nargs="+", help="target record_equal! files")
    args = parser.parse_args()
    rows = list(cases())
    data = "".join(f"{case}\t{expected}\n" for case, expected in rows).encode("ascii")
    fixture = HERE / "data" / "measure-v1.tsv"
    if args.write:
        fixture.write_bytes(data)
    for path in [fixture, *(args.compare or [])]:
        actual = path.read_bytes()
        if actual != data:
            sys.exit(f"{path}: differs from the frozen prototype")
    print(f"{len(rows)} cases, {len(data)} bytes, "
          f"{sum(len(expected.split()) for _, expected in rows)} results")
