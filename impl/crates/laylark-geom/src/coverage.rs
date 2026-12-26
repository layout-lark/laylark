//! Split a directed segment at every canonical boundary contact (Appendix B.2).
use crate::exact::cross_wide;
use crate::{
    CanonicalRegion, GeomContext, GeomResult, Point, Region, SegmentIntersection, buffer,
    intersect_segments,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SegmentLocation {
    Exterior,
    Boundary,
    Interior,
}

/// Location describes the relative interior. Shared endpoints can be boundary points.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SegmentPiece {
    pub start: Point,
    pub end: Point,
    pub location: SegmentLocation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SegmentCoverage {
    /// Every point lies in the closed solid.
    pub contained: bool,
    /// At least one point lies in the open solid.
    pub meets_interior: bool,
    /// Includes isolated boundary contacts.
    pub intersects: bool,
}

impl Region {
    pub fn segment_coverage(
        &self,
        ctx: &mut GeomContext,
        edge: (&Point, &Point),
    ) -> GeomResult<SegmentCoverage> {
        self.split_segment(ctx, edge, None)
    }

    /// Pieces are ordered from the supplied start to end. A point gives one point piece.
    pub fn segment_pieces(
        &self,
        ctx: &mut GeomContext,
        edge: (&Point, &Point),
    ) -> GeomResult<Vec<SegmentPiece>> {
        let mut pieces = Vec::new();
        self.split_segment(ctx, edge, Some(&mut pieces))?;
        Ok(pieces)
    }

    fn split_segment(
        &self,
        ctx: &mut GeomContext,
        (p, q): (&Point, &Point),
        mut output: Option<&mut Vec<SegmentPiece>>,
    ) -> GeomResult<SegmentCoverage> {
        ctx.work(1)?;
        ctx.point(p)?;
        ctx.point(q)?;
        let c = self.contours(ctx)?;
        ctx.with_scratch(0, |ctx| {
            let mut status =
                SegmentCoverage { contained: true, meets_interior: false, intersects: false };
            let mut emit = |ctx: &mut GeomContext,
                            a: &Point,
                            b: &Point,
                            location: SegmentLocation|
             -> GeomResult<()> {
                status.contained &= location != SegmentLocation::Exterior;
                status.meets_interior |= location == SegmentLocation::Interior;
                status.intersects |= location != SegmentLocation::Exterior;
                if let Some(pieces) = &mut output {
                    ctx.point(a)?;
                    ctx.point(b)?;
                    ctx.scratch_items(1, 136)?;
                    ctx.vertices(2)?;
                    buffer::push(
                        pieces,
                        SegmentPiece { start: a.clone(), end: b.clone(), location },
                    )?;
                }
                Ok(())
            };
            if p == q {
                let location = locate(ctx, c.edges(), p)?;
                emit(ctx, p, q, location)?;
                return Ok(status);
            }
            let (mut cuts, mut winding, contact) =
                ctx.with_temporary_numbers(|ctx| events(ctx, &c, p, q))?;
            ctx.sort_work(cuts.len(), 1)?;
            cuts.sort_unstable_by(|a, b| {
                if p < q { a.point.cmp(&b.point) } else { b.point.cmp(&a.point) }
            });
            let mut prev = p;
            let mut boundary = 0i64;
            for cut in &cuts {
                if &cut.point != prev {
                    emit(ctx, prev, &cut.point, location(winding, boundary))?;
                    prev = &cut.point;
                }
                winding -= cut.crossing;
                boundary += cut.boundary;
            }
            if prev != q {
                emit(ctx, prev, q, location(winding, boundary))?;
            }
            status.intersects |= contact;
            Ok(status)
        })
    }
}

fn location(winding: i64, boundary: i64) -> SegmentLocation {
    if boundary != 0 {
        SegmentLocation::Boundary
    } else if winding != 0 {
        SegmentLocation::Interior
    } else {
        SegmentLocation::Exterior
    }
}

struct Cut {
    point: Point,
    crossing: i64,
    boundary: i64,
}

fn push(
    ctx: &mut GeomContext,
    cuts: &mut Vec<Cut>,
    point: Point,
    crossing: i64,
    boundary: i64,
) -> GeomResult<()> {
    ctx.scratch_items(1, 80)?;
    buffer::push(cuts, Cut { point, crossing, boundary })
}

// Rotate the winding ray onto p -> q. Its starting count includes all crossings
// strictly ahead of p, even beyond q. At each cut remove all contributions at
// that point together. Track coincident boundary spans separately from winding.
fn events(
    ctx: &mut GeomContext,
    c: &CanonicalRegion,
    p: &Point,
    q: &Point,
) -> GeomResult<(Vec<Cut>, i64, bool)> {
    let mut cuts = Vec::new();
    let mut winding = 0i64;
    let mut contact = false;
    for (a, b) in c.edges() {
        let up_a = cross_wide(ctx, p, q, a)?.is_positive();
        let up_b = cross_wide(ctx, p, q, b)?.is_positive();
        let crossing = i64::from(up_b) - i64::from(up_a);
        if crossing != 0 && i64::from(cross_wide(ctx, a, b, p)?.signum()) == crossing {
            winding += crossing;
        }
        match intersect_segments(ctx, p, q, a, b)? {
            SegmentIntersection::Disjoint => continue,
            SegmentIntersection::Point(x) => {
                if &x != p && &x != q {
                    push(ctx, &mut cuts, x, crossing, 0)?;
                }
            }
            SegmentIntersection::Overlap(lo, hi) => {
                let (start, end) = if p < q { (lo, hi) } else { (hi, lo) };
                push(ctx, &mut cuts, start, 0, 1)?;
                push(ctx, &mut cuts, end, 0, -1)?;
            }
        }
        contact = true;
    }
    Ok((cuts, winding, contact))
}

pub(crate) fn locate<'a>(
    ctx: &mut GeomContext,
    edges: impl Iterator<Item = (&'a Point, &'a Point)>,
    p: &Point,
) -> GeomResult<SegmentLocation> {
    let mut winding = 0i64;
    for (a, b) in edges {
        ctx.work(1)?;
        let up = a.y <= p.y && p.y < b.y;
        let down = b.y <= p.y && p.y < a.y;
        let in_box = &p.x >= (&a.x).min(&b.x)
            && &p.x <= (&a.x).max(&b.x)
            && &p.y >= (&a.y).min(&b.y)
            && &p.y <= (&a.y).max(&b.y);
        if !(up || down || in_box) {
            continue;
        }
        let sign = cross_wide(ctx, a, b, p)?.signum();
        if in_box && sign == 0 {
            return Ok(SegmentLocation::Boundary);
        }
        if up && sign > 0 {
            winding += 1;
        }
        if down && sign < 0 {
            winding -= 1;
        }
    }
    Ok(location(winding, 0))
}
