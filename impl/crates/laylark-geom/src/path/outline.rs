use super::{PathClass, SurdRectangle, classify};
use crate::measure::segment;
use crate::{
    Box2, CanonicalRegion, GeomContext, GeomError, GeomResult, Path, PathFields, Point,
    RecordShape, Region, XyKind,
};
use laylark_diag::codes;
use laylark_num::Num;

/// A classified, borrowed view of an ordinary or record-level path. No XY normalization
/// is visible to the owner. Each operation checks its inputs against its own job's limits.
#[derive(Clone, Copy, Debug)]
pub struct PathOutline<'a> {
    pub(super) points: &'a [Point],
    pub(super) fields: &'a PathFields,
    class: PathClass,
}

impl Path {
    pub fn outline(&self, ctx: &mut GeomContext) -> GeomResult<PathOutline<'_>> {
        PathOutline::new(ctx, self.points(), self.fields())
    }

    /// Geometry-value bbox (6.5.1). Only P6 requires a grid.
    pub fn bbox(&self, ctx: &mut GeomContext, grid: Option<&Num>) -> GeomResult<Option<Box2>> {
        self.outline(ctx)?.bbox(ctx, grid)
    }
}

impl RecordShape {
    pub fn path_outline(&self, ctx: &mut GeomContext) -> GeomResult<Option<PathOutline<'_>>> {
        match self.xy_kind() {
            Some(XyKind::Path(fields)) => PathOutline::new(ctx, self.points(), fields).map(Some),
            _ => Ok(None),
        }
    }

    /// Non-PATH records use the stored positions, including spikes and TEXT origins.
    pub fn bbox(&self, ctx: &mut GeomContext, grid: Option<&Num>) -> GeomResult<Option<Box2>> {
        match self.path_outline(ctx)? {
            Some(path) => path.bbox(ctx, grid),
            None => self.xy_bounds(ctx).map(Some),
        }
    }
}

impl Region {
    pub fn from_path(ctx: &mut GeomContext, path: &Path) -> GeomResult<Self> {
        path.outline(ctx)?.to_region(ctx)
    }

    /// Explicit geometry conversion (9.1.4). A GDS BOX is a pass-through record.
    pub fn from_record(ctx: &mut GeomContext, record: &RecordShape) -> GeomResult<Self> {
        if let Some(path) = record.path_outline(ctx)? {
            path.to_region(ctx)
        } else if matches!(record.xy_kind(), Some(XyKind::Boundary)) {
            Self::from_boundaries(ctx, &[record.points()])
        } else {
            Err(GeomError::invalid(codes::E6_4, "record has no convertible area"))
        }
    }
}

impl<'a> PathOutline<'a> {
    fn new(ctx: &mut GeomContext, points: &'a [Point], fields: &'a PathFields) -> GeomResult<Self> {
        Ok(Self { points, fields, class: classify(ctx, points, fields)? })
    }

    fn check(&self, ctx: &mut GeomContext) -> GeomResult<()> {
        self.fields.check_numbers(ctx)?;
        ctx.points(self.points)
    }

    pub fn class(&self) -> PathClass {
        self.class
    }

    fn unsupported(&self) -> GeomError {
        GeomError::invalid(codes::E6_2, format!("operation unavailable for {:?} path", self.class))
    }

    pub fn to_region(&self, ctx: &mut GeomContext) -> GeomResult<Region> {
        self.check(ctx)?;
        match self.class {
            PathClass::P3 | PathClass::P4 => Ok(Region::default()),
            PathClass::P5 => {
                ctx.with_temporary_contours(|ctx| self.rational(ctx)).map(Region::from_canonical)
            }
            _ => Err(self.unsupported()),
        }
    }

    /// Expose the exact P6 rectangle when its coefficients are needed as numbers.
    pub fn p6_corners(&self, ctx: &mut GeomContext) -> GeomResult<Option<SurdRectangle>> {
        self.check(ctx)?;
        if self.class != PathClass::P6 {
            return Ok(None);
        }
        let rect = self.diagonal(ctx)?;
        ctx.bits(rect.radicand.bit_size())?;
        ctx.vertices(4)?;
        for corner in &rect.corners {
            ctx.point(&corner.coefficient)?;
        }
        Ok(Some(rect))
    }

    pub fn bbox(&self, ctx: &mut GeomContext, grid: Option<&Num>) -> GeomResult<Option<Box2>> {
        self.check(ctx)?;
        match self.class {
            PathClass::P1 | PathClass::P7 => Err(self.unsupported()),
            PathClass::P2 => {
                let b = Box2::around(ctx, self.points)?;
                let h = self.half_width(ctx)?;
                if h.is_zero() && b.lower_left() == b.upper_right() {
                    return Ok(None);
                }
                Box2::new(
                    ctx,
                    Point::new(b.x0() - &h, b.y0() - &h),
                    Point::new(b.x1() + &h, b.y1() + &h),
                )
                .map(Some)
            }
            PathClass::P3 | PathClass::P4 => Ok(None),
            PathClass::P5 => {
                let result = ctx.with_temporary_numbers(|ctx| self.rational_bounds(ctx))?;
                if let Some(b) = &result {
                    ctx.point(b.lower_left())?;
                    ctx.point(b.upper_right())?;
                }
                Ok(result)
            }
            PathClass::P6 => {
                let g =
                    grid.ok_or_else(|| GeomError::invalid(codes::E3_11, "P6 bbox needs GRID"))?;
                ctx.bits(g.bit_size())?;
                if !g.is_positive() {
                    return Err(GeomError::invalid(codes::E6_5, "outline grid must be positive"));
                }
                self.diagonal(ctx)?.bounds(ctx, g).map(Some)
            }
        }
    }

    /// Strict interior intersection with a regular region. For P2 this is the readback
    /// predicate only. Section 8.3.6 rejects P2 on any same-layer negative placement.
    pub fn intersects_interior(&self, ctx: &mut GeomContext, window: &Region) -> GeomResult<bool> {
        self.check(ctx)?;
        if matches!(self.class, PathClass::P1 | PathClass::P7) {
            return Err(self.unsupported());
        }
        if matches!(self.class, PathClass::P3 | PathClass::P4) || window.is_empty(ctx)? {
            return Ok(false);
        }
        let w = window.contours(ctx)?;
        ctx.with_temporary_numbers(|ctx| match self.class {
            PathClass::P2 => self.round_meets(ctx, &w),
            PathClass::P5 => Region::from_canonical(self.rational(ctx)?)
                .intersects(ctx, &Region::from_canonical(w)),
            PathClass::P6 => self.diagonal(ctx)?.meets(ctx, &w),
            _ => unreachable!("only defined nonempty outline classes"),
        })
    }

    fn round_meets(&self, ctx: &mut GeomContext, w: &CanonicalRegion) -> GeomResult<bool> {
        let h = self.half_width(ctx)?;
        if h.is_zero() {
            return Ok(false);
        }
        let limit = ctx.temporary(&h * &h)?;
        // The walk is connected. If its first point is outside, it must cross a
        // boundary before reaching the solid, which the distance loop also detects.
        if Region::from_canonical(w.clone()).contains_point(ctx, &self.points[0])? {
            return Ok(true);
        }
        for pair in self.points.windows(2) {
            for edge in w.edges() {
                if segment::squared(ctx, (&pair[0], &pair[1]), edge)? < limit {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
