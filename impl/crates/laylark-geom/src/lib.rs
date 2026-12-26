//! Exact geometry in the units of the caller (spec 6.1). Coordinates need not be on a grid.
//! The primitives operate on immutable values, with a caller-owned resource meter.

#![forbid(unsafe_code)]

mod buffer;
mod canonical;
mod contour;
mod coverage;
mod error;
mod exact;
mod grid;
mod interface;
mod measure;
mod meter;
mod offset;
mod operations;
mod overlay;
mod path;
mod records;
mod rect_sweep;
mod region;
mod shapes;
mod spatial;
mod split;
mod transform;
mod wire;
mod witness;

pub use canonical::{CanonicalRegion, Component};
pub use coverage::{SegmentCoverage, SegmentLocation, SegmentPiece};
pub use error::{GeomError, GeomResult};
pub use exact::{SegmentIntersection, cross, dot, intersect_segments, signed_double_area};
pub use interface::{BOUNDARY_SPLITTER, ContourInput, GeometryRef, MAX_BOUNDARY_POINTS};
pub use measure::{
    Facing, Measure, edges_face, quadratic_sign, segment_distance_cmp, segment_distance_squared,
};
pub use meter::{GeomContext, GeomLimits, GeomUsage};
pub use path::{PathClass, PathOutline, SurdCorner, SurdRectangle};
pub use records::{Properties, RecordFields, RecordShape, RecordString, TextFields, XyKind};
pub use region::Region;
pub use shapes::{Box2, Path, PathEnd, PathFields, Point, Polygon, Text, TextAlign};
pub use spatial::{ContentEnvelope, LayerIndex, LayerItem, PackedLayer};
pub use transform::{Orient, Transform};
pub use witness::{
    ProjectionInterval, closest_points, parallel_projection, point_at_projection,
    projection_interval,
};
