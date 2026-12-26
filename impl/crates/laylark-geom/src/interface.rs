//! Consumer entry points for I-04 v0.

use laylark_num::Num;

use crate::{
    Box2, GeomContext, GeomError, GeomResult, Path, Point, Polygon, RecordShape, Region, Text,
    Transform,
};

/// The exact algorithm identifier emitted in evaluation reports (spec 6.7.2, 17.2).
pub const BOUNDARY_SPLITTER: &str = "laylark-proto-keyhole/1";
/// Number of XY points in a GDS BOUNDARY, including the closing point (10.3.2).
pub const MAX_BOUNDARY_POINTS: u16 = 8191;

/// Input to the winding check of 6.3.7. All rings are open point sequences.
#[derive(Clone, Copy, Debug)]
pub struct ContourInput<'a> {
    pub outer: &'a [Point],
    pub holes: &'a [&'a [Point]],
}

impl Region {
    /// Bulk union of region values. The box-only bulk constructor is Region::union_all.
    pub fn union_regions(ctx: &mut GeomContext, regions: &[Self]) -> GeomResult<Self> {
        regions.iter().try_fold(Self::default(), |out, r| out.union(ctx, r))
    }

    /// Visit one closed XY record at a time. Propagate the first kernel or consumer error.
    pub fn visit_boundaries<E: From<GeomError>>(
        &self,
        ctx: &mut GeomContext,
        emit: impl FnMut(&[Point]) -> Result<(), E>,
    ) -> Result<(), E> {
        crate::split::visit(self, ctx, usize::from(MAX_BOUNDARY_POINTS), emit)
    }
}

/// Borrowed input for the versioned canonical JSON envelope. Points uses the exact order
/// supplied by the caller (which includes a closing point for BOUNDARY XY).
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub enum GeometryRef<'a> {
    Number(&'a Num),
    Point(&'a Point),
    Points(&'a [Point]),
    Box(&'a Box2),
    Polygon(&'a Polygon),
    Path(&'a Path),
    Text(&'a Text),
    Record(&'a RecordShape),
    Region(&'a Region),
    Transform(&'a Transform),
}

impl GeometryRef<'_> {
    pub fn to_json(self, ctx: &mut GeomContext) -> GeomResult<String> {
        crate::wire::encode(ctx, self)
    }
}
