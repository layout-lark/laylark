use crate::canonical::{Group, least_rotation, pack};
use crate::meter::count;
use crate::overlay::{self, Rule};
use crate::rect_sweep::{self, BinaryOp};
use crate::{
    Box2, CanonicalRegion, ContourInput, GeomContext, GeomError, GeomResult, MAX_BOUNDARY_POINTS,
    Point, Polygon, Region, SegmentLocation, Transform, coverage::locate,
    exact::signed_double_area_wide as signed_double_area,
};
use laylark_diag::codes;
use laylark_num::Num;

impl Region {
    pub fn from_polygon(ctx: &mut GeomContext, polygon: &Polygon) -> GeomResult<Self> {
        Ok(Self::from_canonical(overlay::build(ctx, [(polygon.points(), 0)], Rule::Validate)?))
    }

    pub fn from_boundaries(ctx: &mut GeomContext, boundaries: &[&[Point]]) -> GeomResult<Self> {
        let mut result = Self::default();
        for &xy in boundaries {
            if !(4..=usize::from(MAX_BOUNDARY_POINTS)).contains(&xy.len())
                || xy.first() != xy.last()
            {
                return Err(GeomError::invalid(
                    codes::E6_6,
                    "BOUNDARY needs 4..8191 closed XY points",
                ));
            }
            let one = overlay::build(ctx, [(&xy[..xy.len() - 1], 0)], Rule::Validate)?;
            result = result.union(ctx, &Self::from_canonical(one))?;
        }
        Ok(result)
    }

    pub fn from_components(
        ctx: &mut GeomContext,
        components: &[ContourInput<'_>],
    ) -> GeomResult<Self> {
        let mut result = Self::default();
        for item in components {
            ctx.work(count(item.holes.len()) + 1)?;
            let rings = std::iter::once(item.outer).chain(item.holes.iter().copied());
            if rings.clone().any(|r| r.len() < 3) {
                return Err(GeomError::invalid(
                    codes::E6_3,
                    "a contour needs at least three points",
                ));
            }
            let one = overlay::build(ctx, rings.map(|r| (r, 0)), Rule::Validate)?;
            result = result.union(ctx, &Self::from_canonical(one))?;
        }
        Ok(result)
    }

    fn binary(
        &self,
        ctx: &mut GeomContext,
        other: &Self,
        op: Rule,
        need_contact: bool,
    ) -> GeomResult<(CanonicalRegion, bool)> {
        let empty_a = self.is_empty(ctx)?;
        let empty_b = other.is_empty(ctx)?;
        if empty_a || empty_b {
            let result = if !empty_a && op.inside([1, 0]) {
                self.contours(ctx)?
            } else if !empty_b && op.inside([0, 1]) {
                other.contours(ctx)?
            } else {
                CanonicalRegion::default()
            };
            return Ok((result, false));
        }
        if self.ptr_eq(other) {
            return Ok(match op {
                Rule::Difference | Rule::Xor => (CanonicalRegion::default(), false),
                Rule::Intersection | Rule::Union | Rule::Validate => (self.contours(ctx)?, false),
            });
        }
        if !need_contact
            && let Some(sweep_op) = match op {
                Rule::Union => Some(BinaryOp::Union),
                Rule::Intersection => Some(BinaryOp::Intersection),
                Rule::Difference => Some(BinaryOp::Difference),
                Rule::Xor => Some(BinaryOp::Xor),
                Rule::Validate => None,
            }
            && let Some(result) = ctx.with_scratch(0, |ctx| {
                let Some(a_in) = self.collect_orthogonal(ctx)? else {
                    return Ok(None);
                };
                let Some(b_in) = other.collect_orthogonal(ctx)? else {
                    return Ok(None);
                };
                rect_sweep::binary(ctx, &a_in, &b_in, sweep_op).map(Some)
            })?
        {
            return Ok((result, false));
        }
        let a = self.contours(ctx)?;
        let b = other.contours(ctx)?;
        overlay::analyze(ctx, a.rings().map(|r| (r, 0)).chain(b.rings().map(|r| (r, 1))), op)
    }
    pub fn intersection(&self, ctx: &mut GeomContext, rhs: &Self) -> GeomResult<Self> {
        if self.ptr_eq(rhs) {
            ctx.work(1)?;
            return Ok(self.clone());
        }
        Ok(Self::from_canonical(self.binary(ctx, rhs, Rule::Intersection, false)?.0))
    }
    pub fn difference(&self, ctx: &mut GeomContext, rhs: &Self) -> GeomResult<Self> {
        if self.ptr_eq(rhs) {
            ctx.work(1)?;
            return Ok(Self::default());
        }
        Ok(Self::from_canonical(self.binary(ctx, rhs, Rule::Difference, false)?.0))
    }
    pub fn xor(&self, ctx: &mut GeomContext, rhs: &Self) -> GeomResult<Self> {
        if self.ptr_eq(rhs) {
            ctx.work(1)?;
            return Ok(Self::default());
        }
        Ok(Self::from_canonical(self.binary(ctx, rhs, Rule::Xor, false)?.0))
    }

    pub fn contains_point(&self, ctx: &mut GeomContext, p: &Point) -> GeomResult<bool> {
        ctx.point(p)?;
        let c = self.contours(ctx)?;
        Ok(locate(ctx, c.edges(), p)? != SegmentLocation::Exterior)
    }

    pub fn contains(&self, ctx: &mut GeomContext, rhs: &Self) -> GeomResult<bool> {
        rhs.difference(ctx, self)?.is_empty(ctx)
    }
    pub fn intersects(&self, ctx: &mut GeomContext, rhs: &Self) -> GeomResult<bool> {
        if self.ptr_eq(rhs) {
            return Ok(!self.is_empty(ctx)?);
        }
        Ok(self.binary(ctx, rhs, Rule::Intersection, false)?.0.components().len() != 0)
    }
    pub fn touches(&self, ctx: &mut GeomContext, rhs: &Self) -> GeomResult<bool> {
        if self.ptr_eq(rhs) {
            ctx.work(1)?;
            return Ok(false);
        }
        let (common, contact) = self.binary(ctx, rhs, Rule::Intersection, true)?;
        Ok(contact && common.components().len() == 0)
    }

    pub fn components(&self, ctx: &mut GeomContext) -> GeomResult<Vec<Self>> {
        self.contours(ctx)?.separate(ctx)
    }
    pub fn fill_holes(&self, ctx: &mut GeomContext) -> GeomResult<Self> {
        let c = self.contours(ctx)?;
        if c.components().all(|b| b.holes().len() == 0) {
            return Ok(self.clone());
        }
        Ok(Self::from_canonical(overlay::build(
            ctx,
            c.components().map(|b| (b.outer, 0)),
            Rule::Union,
        )?))
    }
    pub fn area(&self, ctx: &mut GeomContext) -> GeomResult<Num> {
        let c = self.contours(ctx)?;
        let mut sum = Num::ZERO;
        for r in c.rings() {
            let twice = signed_double_area(ctx, r)?;
            sum = ctx.temporary(&sum + &twice)?;
        }
        ctx.number(sum.div(&Num::from(2)).expect("nonzero divisor"))
    }
    pub fn bbox(&self, ctx: &mut GeomContext) -> GeomResult<Option<Box2>> {
        let c = self.contours(ctx)?;
        let mut blocks = c.components();
        let Some(first) = blocks.next() else {
            return Ok(None);
        };
        let mut lower = first.bounds.lower_left().clone();
        let mut upper = first.bounds.upper_right().clone();
        for b in blocks {
            ctx.work(1)?;
            lower.x = lower.x.min(b.bounds.x0().clone());
            lower.y = lower.y.min(b.bounds.y0().clone());
            upper.x = upper.x.max(b.bounds.x1().clone());
            upper.y = upper.y.max(b.bounds.y1().clone());
        }
        Ok(Some(Box2::new(ctx, lower, upper)?))
    }

    pub fn transformed(&self, ctx: &mut GeomContext, t: &Transform) -> GeomResult<Self> {
        let c = self.contours(ctx)?;
        ctx.with_scratch(0, |ctx| {
            let mut groups = Vec::new();
            for b in c.components() {
                let mut map = |ring: &[Point]| -> GeomResult<Vec<Point>> {
                    ctx.scratch_items(ring.len(), 64)?;
                    ctx.work(count(ring.len()))?;
                    let mut points =
                        ring.iter().map(|p| t.apply(ctx, p)).collect::<GeomResult<Vec<_>>>()?;
                    if t.orient.mirrored() {
                        points.reverse();
                    }
                    least_rotation(&mut points);
                    Ok(points)
                };
                groups.push(Group {
                    outer: map(b.outer)?,
                    holes: b.holes().map(map).collect::<GeomResult<_>>()?,
                });
            }
            Ok(Self::from_canonical(pack(ctx, groups)?))
        })
    }
}
