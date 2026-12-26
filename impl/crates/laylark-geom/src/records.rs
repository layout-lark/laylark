//! Layer-free record-level geometry (6.2.7). XY and optional fields retain their source order
//! and presence. GDS record encoding belongs to the GDS crate.

mod fields;
pub(crate) use fields::real8_exact;
pub use fields::{Properties, RecordFields, RecordString, TextFields};

use laylark_diag::codes;

use crate::shapes::{Points, copy_points};
use crate::{Box2, GeomContext, GeomError, GeomResult, PathEnd, PathFields, Point, Transform};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XyKind {
    Boundary,
    Box,
    Node,
    Path(PathFields),
}

impl XyKind {
    fn check(&self, ctx: &mut GeomContext, pts: &[Point]) -> GeomResult<()> {
        let n = pts.len();
        let closed = || pts.first() == pts.last();
        let valid = match self {
            Self::Boundary => (4..=8191).contains(&n) && closed(),
            Self::Box => n == 5 && closed() && rectangular(pts),
            Self::Node => (1..=50).contains(&n),
            Self::Path(fields) => {
                fields.check_numbers(ctx)?;
                (2..=8191).contains(&n)
                    && (fields.pathtype == Some(PathEnd::Custom)
                        || (fields.bgnext.is_none() && fields.endext.is_none()))
            }
        };
        if valid {
            Ok(())
        } else {
            Err(GeomError::invalid(codes::E6_6, "invalid record XY or path extensions (6.2.7)"))
        }
    }
}

/// Four nonzero edges alternate between the two axes, in either winding.
fn rectangular(pts: &[Point]) -> bool {
    let first_horizontal = pts[0].y == pts[1].y;
    pts.windows(2).enumerate().all(|(i, edge)| {
        let a = &edge[0];
        let b = &edge[1];
        if first_horizontal == (i % 2 == 0) {
            a.y == b.y && a.x != b.x
        } else {
            a.x == b.x && a.y != b.y
        }
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Geometry {
    Xy(XyKind, Points),
    Text { position: Point, content: RecordString, fields: TextFields },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordShape {
    geometry: Geometry,
    common: RecordFields,
}

impl RecordShape {
    pub fn from_xy(
        ctx: &mut GeomContext,
        kind: XyKind,
        pts: &[Point],
        common: RecordFields,
    ) -> GeomResult<Self> {
        kind.check(ctx, pts)?;
        Ok(Self { geometry: Geometry::Xy(kind, copy_points(ctx, pts)?), common })
    }

    pub fn from_text(
        ctx: &mut GeomContext,
        position: Point,
        content: RecordString,
        fields: TextFields,
        common: RecordFields,
    ) -> GeomResult<Self> {
        ctx.work(1)?;
        ctx.point(&position)?;
        fields.check(ctx)?;
        Ok(Self { geometry: Geometry::Text { position, content, fields }, common })
    }

    pub fn fields(&self) -> &RecordFields {
        &self.common
    }

    pub fn points(&self) -> &[Point] {
        match &self.geometry {
            Geometry::Xy(_, pts) => pts,
            Geometry::Text { position, .. } => std::slice::from_ref(position),
        }
    }

    pub fn xy_kind(&self) -> Option<&XyKind> {
        if let Geometry::Xy(kind, _) = &self.geometry { Some(kind) } else { None }
    }

    pub fn text(&self) -> Option<(&RecordString, &TextFields)> {
        if let Geometry::Text { content, fields, .. } = &self.geometry {
            Some((content, fields))
        } else {
            None
        }
    }

    /// The raw XY bounds, including repeats and spikes. For PATH this bounds the centre line.
    pub fn xy_bounds(&self, ctx: &mut GeomContext) -> GeomResult<Box2> {
        Box2::around(ctx, self.points())
    }

    pub fn transformed(&self, ctx: &mut GeomContext, transform: &Transform) -> GeomResult<Self> {
        let geometry = match &self.geometry {
            Geometry::Xy(kind, pts) => Geometry::Xy(kind.clone(), transform.points(ctx, pts)?),
            Geometry::Text { position, content, fields } => Geometry::Text {
                position: transform.apply(ctx, position)?,
                content: content.clone(),
                fields: fields.oriented(ctx, transform.orient)?,
            },
        };
        Ok(Self { geometry, common: self.common.clone() })
    }
}
