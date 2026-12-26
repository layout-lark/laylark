use super::*;
use laylark_gds::record::RecordKind as K;
use laylark_record::{CompactElement as E, ElementData};

pub(super) fn sub(p: &P, q: &P) -> P {
    [&p[0] - &q[0], &p[1] - &q[1]]
}
pub(super) fn dot(p: &P, q: &P) -> Num {
    &(&p[0] * &q[0]) + &(&p[1] * &q[1])
}
fn turn(a: &P, b: &P, c: &P) -> Num {
    let [x, y] = sub(b, a);
    let [u, v] = sub(c, a);
    &(&x * &v) - &(&y * &u)
}
pub(super) fn segment(a: &P, b: &P, w: &Window) -> bool {
    if (0..2).any(|i| (a[i] < w.lo[i] && b[i] < w.lo[i]) || (a[i] > w.hi[i] && b[i] > w.hi[i])) {
        return false;
    }
    let mut sides = (false, false);
    for p in w.corners() {
        let t = turn(a, b, &p);
        sides.0 |= !t.is_positive();
        sides.1 |= !t.is_negative();
    }
    sides.0 && sides.1
}

/// Closed boundary, parity through keyhole bridges. No display triangles.
pub(super) fn polygon(points: impl Iterator<Item = P>, w: &Window) -> Option<Window> {
    let mut iter = points;
    let first = iter.next()?;
    let mut last = first.clone();
    let mut bounds = Window { lo: first.clone(), hi: first.clone() };
    let (mut touches, mut inside) = (false, false);
    for next in iter.chain(std::iter::once(first)) {
        bounds.include(&next);
        touches |= segment(&last, &next, w);
        if (last[1] > w.lo[1]) != (next[1] > w.lo[1])
            && turn(&last, &next, &w.lo).is_positive() == (next[1] > last[1])
        {
            inside = !inside;
        }
        last = next;
    }
    (touches || inside).then_some(bounds)
}

pub(super) fn hit(
    q: &Query<'_>,
    e: ExactElement<'_>,
    w: &Window,
    scale: &Num,
    request: &mut Pick<'_>,
) -> Result<Option<(Kind, Num)>> {
    let text = |origin| {
        let p = point(origin);
        w.overlaps(&Window { lo: p.clone(), hi: p }).then_some((Kind::Text, Num::ZERO))
    };
    let mut shape =
        |points: &[laylark_record::Point], path: Option<(i32, laylark_record::PathEnds)>, kind| {
            consume(&mut request.work, size(points.len())?)?;
            let area = if let Some((width, ends)) = path {
                stroke::test(q, points, width, ends, w, scale, request)?
            } else {
                polygon(points.iter().copied().map(point), w).map(|b| b.area())
            };
            Ok(area.map(|area| (kind, area)))
        };
    match e.data {
        ElementData::Rectangle { min, max, .. } => {
            let bounds = Window { lo: point(min), hi: point(max) };
            Ok(w.overlaps(&bounds).then(|| (Kind::El, bounds.area())))
        }
        ElementData::Polygon(points) | ElementData::Compact(E::Boundary { points, .. }) => {
            shape(points, None, Kind::El)
        }
        ElementData::Compact(E::Text { origin, .. }) => Ok(text(origin)),
        ElementData::Compact(E::Path { points, width, ends, .. }) => {
            shape(points, Some((width, ends)), Kind::El)
        }
        ElementData::Raw(_) => {
            let raw = e.raw.ok_or(Error::Protocol("missing raw columns"))?;
            let n = raw.points().len();
            let _lease = q.budget.reserve(Class::Scratch, size(n)? * 8)?;
            let mut points = crate::buffer(n)?;
            points.extend(raw.points());
            match raw.kind {
                K::Text => Ok(text(points[0])),
                K::Boundary => shape(&points, None, Kind::El),
                K::Box => shape(&points, None, Kind::Box),
                K::Path => shape(&points, Some((raw.width, raw.ends)), Kind::El),
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}
