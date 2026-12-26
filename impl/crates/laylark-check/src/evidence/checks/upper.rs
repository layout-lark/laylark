//! Regularized closed sets. An unbounded upper endpoint retains its finite exclusions.
use super::*;
use Upper::{AllExcept, Finite};
use laylark_geom::{SegmentIntersection, intersect_segments, segment_distance_cmp};

#[derive(Clone, Debug)]
pub(super) enum Upper {
    Finite(Region),
    AllExcept(Region),
}
impl Default for Upper {
    fn default() -> Self {
        Finite(Region::default())
    }
}
impl Upper {
    pub(super) fn all() -> Self {
        AllExcept(Region::default())
    }
    pub(super) fn infinite(&self) -> bool {
        matches!(self, AllExcept(_))
    }
    pub(super) fn finite(&self) -> Result<&Region> {
        match self {
            Finite(r) => Ok(r),
            AllExcept(_) => Err(Invalid("unbounded geometry requires clipping")),
        }
    }
    fn complement(self) -> Self {
        match self {
            Finite(r) => AllExcept(r),
            AllExcept(r) => Finite(r),
        }
    }
    pub(super) fn intersection(self, c: &mut GeomContext, b: Self) -> Result<Self> {
        Ok(match (self, b) {
            (Finite(a), Finite(b)) => Finite(a.intersection(c, &b)?),
            (Finite(a), AllExcept(b)) | (AllExcept(b), Finite(a)) => Finite(a.difference(c, &b)?),
            (AllExcept(a), AllExcept(b)) => AllExcept(a.union(c, &b)?),
        })
    }
    pub(super) fn difference(self, c: &mut GeomContext, b: Self) -> Result<Self> {
        self.intersection(c, b.complement())
    }
    pub(super) fn union(self, c: &mut GeomContext, b: Self) -> Result<Self> {
        Ok(self.complement().intersection(c, b.complement())?.complement())
    }
    pub(super) fn boundary(&self) -> &Region {
        match self {
            Finite(r) | AllExcept(r) => r,
        }
    }
    pub(super) fn transformed(&self, c: &mut GeomContext, xf: &Transform) -> Result<Self> {
        let r = self.boundary().transformed(c, xf)?;
        Ok(if self.infinite() { AllExcept(r) } else { Finite(r) })
    }
    pub(super) fn grow(self, c: &mut GeomContext, d: &Num) -> Result<Self> {
        Ok(match self {
            Finite(r) => Finite(r.grow(c, d, None)?),
            AllExcept(r) => AllExcept(r.shrink(c, d, None)?),
        })
    }
    pub(super) fn is_empty(&self, c: &mut GeomContext) -> Result<bool> {
        Ok(!self.infinite() && self.boundary().is_empty(c)?)
    }
    pub(super) fn closed(&self, c: &mut GeomContext, r: &Region) -> Result<bool> {
        match self {
            Finite(a) => measures::closed(c, a, r),
            AllExcept(a) => Ok(!a.contains(c, r)? || measures::boundary_meets(c, a, r)?),
        }
    }
    pub(super) fn fill_holes(self, c: &mut GeomContext) -> Result<Self> {
        Ok(match self {
            Finite(r) => Finite(r.fill_holes(c)?),
            AllExcept(_) => Self::all(),
        })
    }
    pub(super) fn intersects(&self, c: &mut GeomContext, area: &Region) -> Result<bool> {
        Ok(match self {
            Finite(r) => r.intersects(c, area)?,
            AllExcept(r) => !r.contains(c, area)?,
        })
    }
    pub(super) fn encloses(&self, c: &mut GeomContext, r: &Region, d: &Num) -> Result<bool> {
        let AllExcept(excluded) = self else { return Ok(self.finite()?.encloses(c, r, d)?) };
        if excluded.intersects(c, r)? {
            return Ok(false);
        }
        if !d.is_zero() {
            let inner = r.contours(c)?;
            for edge in excluded.contours(c)?.edges() {
                for other in inner.edges() {
                    if segment_distance_cmp(c, edge, other, d)?.is_lt() {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }
    pub(super) fn meets(&self, c: &mut GeomContext, site: &Site, inside: bool) -> Result<bool> {
        let AllExcept(r) = self else {
            if inside && let Site::Area(a) = site {
                return Ok(self.finite()?.contains(c, a)?);
            }
            return graph::meets(c, self.finite()?, site, true);
        };
        Ok(match site {
            Site::Area(a) if inside => !r.intersects(c, a)?,
            Site::Area(a) | Site::PossibleArea(a) => self.intersects(c, a)?,
            Site::Point(p) => !r.segment_coverage(c, (p, p))?.meets_interior,
            Site::PossiblePoint(b) => point_box(c, r, b)?,
            Site::Unbounded => true,
        })
    }
}

// Even a single boundary contact belongs to the closed complement. Checking
// the edges also catches a hole contained entirely inside a possible point box.
fn point_box(c: &mut GeomContext, excluded: &Region, b: &Box2) -> Result<bool> {
    let (p, q) = (b.lower_left(), b.upper_right());
    if !excluded.segment_coverage(c, (p, p))?.meets_interior {
        return Ok(true);
    }
    if p == q {
        return Ok(false);
    }
    let area = if b.is_degenerate() { None } else { Some(Region::from_box(c, b.clone())?) };
    for (a, z) in excluded.contours(c)?.edges() {
        if match &area {
            Some(r) => r.segment_coverage(c, (a, z))?.intersects,
            None => !matches!(intersect_segments(c, p, q, a, z)?, SegmentIntersection::Disjoint),
        } {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(c: &mut GeomContext, a: i32, b: i32) -> Region {
        let bounds = Box2::new(c, Point::new(a, a), Point::new(b, b)).unwrap();
        Region::from_box(c, bounds).unwrap()
    }

    #[test]
    fn boolean_operations_commute_with_finite_clipping() -> Result<()> {
        let c = &mut GeomContext::new(Default::default());
        let w = square(c, 0, 8);
        let a = square(c, 1, 5);
        let b = square(c, 3, 7);
        for (x, left) in
            [(Finite(a.clone()), a.clone()), (AllExcept(a.clone()), w.difference(c, &a)?)]
        {
            for (y, right) in
                [(Finite(b.clone()), b.clone()), (AllExcept(b.clone()), w.difference(c, &b)?)]
            {
                for (result, expected) in [
                    (x.clone().difference(c, y.clone())?, left.difference(c, &right)?),
                    (x.clone().intersection(c, y.clone())?, left.intersection(c, &right)?),
                    (x.clone().union(c, y)?, left.union(c, &right)?),
                ] {
                    let clipped = result.intersection(c, Finite(w.clone()))?;
                    assert!(clipped.finite()?.xor(c, &expected)?.is_empty(c)?);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn closed_complement_boundary_accepts_points_but_not_area_contact() -> Result<()> {
        let c = &mut GeomContext::new(Default::default());
        let u = AllExcept(square(c, 0, 4));
        assert!(!u.meets(c, &Site::Point(Point::new(1, 1)), false)?);
        assert!(u.meets(c, &Site::Point(Point::new(0, 1)), false)?);
        for (x, y, expected) in [(1, 3, false), (1, 4, true), (3, 3, false), (3, 4, true)] {
            let b = Box2::new(c, Point::new(1, 1), Point::new(x, y))?;
            assert_eq!(u.meets(c, &Site::PossiblePoint(b), false)?, expected);
        }
        let enclosed = Site::Area(square(c, 1, 4));
        let crossing = Site::Area(square(c, 2, 5));
        assert!(!u.meets(c, &enclosed, false)?);
        assert!(u.meets(c, &crossing, false)?);
        assert!(!u.meets(c, &crossing, true)?);
        let outside = square(c, 4, 6);
        assert!(u.encloses(c, &outside, &Num::ZERO)?);
        assert!(!u.encloses(c, &outside, &1.into())?);
        Ok(())
    }
}
