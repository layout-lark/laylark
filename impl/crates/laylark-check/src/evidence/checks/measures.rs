//! Appendix B.2. A window trims real edges without introducing new ones.
use super::*;
use laylark_geom::{
    Facing, SegmentIntersection, SegmentLocation, cross, edges_face, intersect_segments,
    parallel_projection, point_at_projection, projection_interval, segment_distance_cmp,
};
type Pair = (Point, Point);
type Edge<'a> = (&'a Point, &'a Point);
struct Side {
    points: Pair,
    ring: usize,
    index: usize,
    size: usize,
}
impl Side {
    fn edge(&self) -> Edge<'_> {
        (&self.points.0, &self.points.1)
    }
    fn adjacent(&self, b: &Side) -> bool {
        let d = self.index.abs_diff(b.index);
        self.ring == b.ring && (d <= 1 || d == self.size - 1)
    }
}
fn edges(c: &mut GeomContext, r: &Region, w: Option<&Region>) -> Result<Vec<Side>> {
    let mut out = Vec::new();
    let mut ring = 0usize;
    for part in r.contours(c)?.components() {
        for pts in std::iter::once(part.outer).chain(part.holes()) {
            let size = pts.len();
            for (index, a) in pts.iter().enumerate() {
                c.work(1)?;
                let b = &pts[(index + 1) % size];
                if let Some(w) = w {
                    for p in w.segment_pieces(c, (a, b))? {
                        if p.location != SegmentLocation::Exterior {
                            push(&mut out, Side { points: (p.start, p.end), ring, index, size })?
                        }
                    }
                } else {
                    push(&mut out, Side { points: (a.clone(), b.clone()), ring, index, size })?
                }
            }
            ring = ring.checked_add(1).ok_or(Error::limit("limit:rings"))?;
        }
    }
    Ok(out)
}
fn strip(c: &mut GeomContext, a: Edge<'_>, b: Edge<'_>, lo: &Num, hi: &Num) -> Result<Region> {
    let mut at = |e, t| point_at_projection(c, e, a, t)?.ok_or(Invalid("strip projection"));
    let pts = [at(a, lo)?, at(a, hi)?, at(b, hi)?, at(b, lo)?];
    from_rings(c, &pts, &[])
}
#[derive(Default)]
struct Marks {
    areas: Vec<Region>,
    segments: Vec<Pair>,
}
impl Marks {
    fn compare(
        &mut self,
        c: &mut GeomContext,
        a: Edge<'_>,
        b: Edge<'_>,
        solid: &Region,
        side: Facing,
        d: &Num,
    ) -> Result<()> {
        if !edges_face(c, a, b, side)? || !segment_distance_cmp(c, a, b, d)?.is_lt() {
            return Ok(());
        }
        if let Some(span) = parallel_projection(c, a, b)?
            && span.lo < span.hi
        {
            let slab = strip(c, a, b, &span.lo, &span.hi)?;
            let blocked = match side {
                Facing::Inner => slab.difference(c, solid)?,
                Facing::Outer => slab.intersection(c, solid)?,
            };
            let mut cuts = Vec::new();
            for part in blocked.contours(c)?.components() {
                if let Some(t) = projection_interval(c, a, part.outer)? {
                    push(&mut cuts, (t.lo, t.hi))?
                }
            }
            cuts.sort_unstable();
            let mut cursor = span.lo;
            for (x, y) in cuts {
                if cursor < x {
                    push(&mut self.areas, strip(c, a, b, &cursor, &x)?)?
                }
                cursor = cursor.max(y);
            }
            if cursor < span.hi {
                push(&mut self.areas, strip(c, a, b, &cursor, &span.hi)?)?
            }
        } else if let Some(pair) = visible_connector(c, solid, a, b, side, d)? {
            push(&mut self.segments, pair)?
        }
        Ok(())
    }
    fn finish(self, c: &mut GeomContext, w: Option<&Region>) -> Result<Vec<Mark>> {
        let mut area = Region::default();
        for part in self.areas {
            if let Some(w) = w
                && !closed(c, w, &part)?
            {
                continue;
            }
            area = area.union(c, &part)?;
        }
        let mut marks = Vec::new();
        for part in area.components(c)? {
            push(&mut marks, Mark::Area(part))?
        }
        Self::residual(c, self.segments, w, &area, marks)
    }

    // Remove all contacts represented by a positive-area component, including
    // partial overlaps, before coalescing the remaining lines and points.
    fn residual(
        c: &mut GeomContext,
        segments: Vec<Pair>,
        w: Option<&Region>,
        area: &Region,
        mut marks: Vec<Mark>,
    ) -> Result<Vec<Mark>> {
        let mut points = Vec::new();
        let mut lines: Vec<Pair> = Vec::new();
        for (a, b) in segments {
            c.work(1)?;
            if let Some(w) = w
                && !w.segment_coverage(c, (&a, &b))?.intersects
            {
                continue;
            }
            if a == b {
                push(&mut points, a)?;
                continue;
            }
            for p in area.segment_pieces(c, (&a, &b))? {
                c.work(1)?;
                if p.location != SegmentLocation::Exterior {
                    continue;
                }
                let (mut a, mut b) = (p.start, p.end);
                if a > b {
                    std::mem::swap(&mut a, &mut b)
                }
                let mut i = 0;
                while i < lines.len() {
                    c.work(1)?;
                    let (u, v) = &lines[i];
                    if *u <= b
                        && a <= *v
                        && cross(c, &a, &b, u)?.is_zero()
                        && cross(c, &a, &b, v)?.is_zero()
                    {
                        let (u, v) = lines.swap_remove(i);
                        a = a.min(u);
                        b = b.max(v);
                    } else {
                        i += 1
                    }
                }
                push(&mut lines, (a, b))?;
            }
        }
        delivery::sort_work(c, lines.len())?;
        delivery::sort_work(c, points.len())?;
        lines.sort_unstable();
        points.sort_unstable();
        points.dedup();
        for (a, b) in &lines {
            c.work(1)?;
            push(&mut marks, Mark::Segment(a.clone(), b.clone()))?
        }
        'point: for p in points {
            if area.contains_point(c, &p)? {
                continue;
            }
            for (a, b) in &lines {
                c.work(1)?;
                if a <= &p && &p <= b && cross(c, a, b, &p)?.is_zero() {
                    continue 'point;
                }
            }
            push(&mut marks, Mark::Point(p))?
        }
        Ok(marks)
    }
}
fn boundaries(
    c: &mut GeomContext,
    a: &Region,
    b: &Region,
    mut out: Option<&mut Marks>,
) -> Result<bool> {
    let other = b.contours(c)?;
    for (p, q) in a.contours(c)?.edges() {
        for (u, v) in other.edges() {
            c.work(1)?;
            let edge = match intersect_segments(c, p, q, u, v)? {
                SegmentIntersection::Disjoint => continue,
                SegmentIntersection::Point(p) => (p.clone(), p),
                SegmentIntersection::Overlap(a, b) => (a, b),
            };
            let Some(m) = out.as_mut() else { return Ok(true) };
            push(&mut m.segments, edge)?;
        }
    }
    Ok(false)
}
pub(super) fn boundary_meets(c: &mut GeomContext, a: &Region, b: &Region) -> Result<bool> {
    boundaries(c, a, b, None)
}
pub(super) fn contacts(
    c: &mut GeomContext,
    a: &Region,
    b: &Region,
    covered: &Region,
) -> Result<Vec<Mark>> {
    let mut marks = Marks::default();
    boundaries(c, a, b, Some(&mut marks))?;
    Marks::residual(c, marks.segments, None, covered, Vec::new())
}
pub(super) fn affected(c: &mut GeomContext, m: &Mark, zone: &upper::Upper) -> Result<bool> {
    let upper::Upper::AllExcept(excluded) = zone else { return meets(c, m, zone.finite()?) };
    Ok(match m {
        Mark::Area(a) => zone.closed(c, a)?,
        Mark::Point(p) => !excluded.segment_coverage(c, (p, p))?.meets_interior,
        Mark::Segment(a, b) => {
            if !excluded.segment_coverage(c, (a, b))?.contained {
                return Ok(true);
            }
            for (p, q) in excluded.contours(c)?.edges() {
                if !matches!(intersect_segments(c, a, b, p, q)?, SegmentIntersection::Disjoint) {
                    return Ok(true);
                }
            }
            false
        }
        _ => false,
    })
}
pub(super) fn closed(c: &mut GeomContext, a: &Region, b: &Region) -> Result<bool> {
    Ok(a.intersects(c, b)? || a.touches(c, b)?)
}
pub(super) fn meets(c: &mut GeomContext, m: &Mark, r: &Region) -> Result<bool> {
    Ok(match m {
        Mark::Area(a) => closed(c, a, r)?,
        Mark::Segment(a, b) => r.segment_coverage(c, (a, b))?.intersects,
        Mark::Point(p) => r.contains_point(c, p)?,
        _ => false,
    })
}
pub(super) fn measure(
    c: &mut GeomContext,
    a: &Region,
    b: Option<&Region>,
    d: &Num,
    width: bool,
    w: Option<&Region>,
) -> Result<Vec<Mark>> {
    let window = w.map(|w| w.grow(c, d, None)).transpose()?;
    let ea = edges(c, a, window.as_ref())?;
    let eb = b.map(|r| edges(c, r, window.as_ref())).transpose()?;
    let mut solid = if let Some(b) = b { a.union(c, b)? } else { a.clone() };
    if let Some(w) = &window {
        solid = solid.intersection(c, w)?
    }
    let mut marks = Marks::default();
    if let Some(b) = b {
        push(&mut marks.areas, a.intersection(c, b)?)?
    }
    let side = if width { Facing::Inner } else { Facing::Outer };
    for (i, x) in ea.iter().enumerate() {
        for y in eb.as_deref().unwrap_or(&ea[i + 1..]) {
            c.work(1)?;
            if b.is_none() && x.adjacent(y) {
                continue;
            }
            let (a, b) = (x.edge(), y.edge());
            if eb.is_some() {
                match intersect_segments(c, a.0, a.1, b.0, b.1)? {
                    SegmentIntersection::Point(p) => push(&mut marks.segments, (p.clone(), p))?,
                    SegmentIntersection::Overlap(p, q) => push(&mut marks.segments, (p, q))?,
                    SegmentIntersection::Disjoint => {}
                }
            }
            marks.compare(c, a, b, &solid, side, d)?
        }
    }
    marks.finish(c, w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_strip_excludes_the_full_shadow_of_each_blocker() {
        let c = &mut GeomContext::new(Limits::default().geometry);
        let b = Box2::new(c, Point::new(3, 1), Point::new(5, 2)).unwrap();
        let blocker = Region::from_box(c, b).unwrap();
        let a = (&Point::new(8, 0), &Point::new(0, 0));
        let b = (&Point::new(0, 3), &Point::new(8, 3));
        let mut marks = Marks::default();
        marks.compare(c, a, b, &blocker, Facing::Outer, &3.into()).unwrap();
        assert!(marks.areas.is_empty());
        marks.compare(c, a, b, &blocker, Facing::Outer, &4.into()).unwrap();
        let parts = marks.finish(c, None).unwrap();
        assert_eq!(parts.len(), 2);
        for mark in parts {
            let Mark::Area(area) = mark else { panic!() };
            assert_eq!(area.area(c).unwrap(), 9.into());
            assert!(!area.intersects(c, &blocker).unwrap());
        }
    }
    #[test]
    fn normalization_removes_covered_witnesses_and_joins_collinear_pieces() {
        let c = &mut GeomContext::new(Limits::default().geometry);
        let b = Box2::new(c, Point::new(0, 0), Point::new(2, 2)).unwrap();
        let mut m = Marks::default();
        m.areas.push(Region::from_box(c, b).unwrap());
        for (x, y) in [(1, 3), (3, 4), (2, 2), (3, 3), (5, 5)] {
            m.segments.push((Point::new(x, 1), Point::new(y, 1)))
        }
        let parts = m.finish(c, None).unwrap();
        assert!(
            matches!(parts.as_slice(),[Mark::Area(_),Mark::Segment(a,b),Mark::Point(p)] if *a==Point::new(2,1)&&*b==Point::new(4,1)&&*p==Point::new(5,1))
        )
    }
}
