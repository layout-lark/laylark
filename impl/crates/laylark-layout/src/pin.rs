use crate::{Pose, reserve};
use laylark_diag::codes;
use laylark_geom::{Box2, GeomContext, Point, Polygon, Region, Text, Transform};
use laylark_geom::{Path, PathClass, PathOutline, RecordFields, RecordShape, XyKind};
use laylark_num::Num;

use crate::{CellBuilder, Layer, LayerKind, LayoutError, Result};

#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Shape {
    Box(Box2),
    Polygon(Polygon),
    Region(Region),
    Text(Text),
    Path(Path),
    Record(Box<RecordShape>),
}

impl Shape {
    /// Apply the geometry placement transform before grid validation (8.1.3).
    pub fn transformed(&self, ctx: &mut GeomContext, t: &Transform) -> Result<Self> {
        Ok(match self {
            Self::Record(r) => Self::Record(Box::new(r.transformed(ctx, t)?)),
            Self::Box(b) => Self::Box(b.transformed(ctx, t)?),
            Self::Polygon(p) => Self::Polygon(p.transformed(ctx, t)?),
            Self::Region(r) => Self::Region(r.transformed(ctx, t)?),
            Self::Path(p) => Self::Path(p.transformed(ctx, t)?),
            Self::Text(s) => Self::Text(s.transformed(ctx, t)?),
        })
    }

    pub(crate) fn label(&self) -> Option<(&Point, &[u8])> {
        match self {
            Self::Text(t) => Some((t.position(), t.text().as_bytes())),
            Self::Record(r) => r.text().map(|(v, _)| (&r.points()[0], v.as_bytes())),
            _ => None,
        }
    }

    pub(crate) fn pass_through(&self) -> bool {
        matches!(self, Self::Record(r) if matches!(r.xy_kind(), Some(XyKind::Box | XyKind::Node)))
    }
    pub(crate) fn outline(&self, ctx: &mut GeomContext) -> Result<Option<PathOutline<'_>>> {
        Ok(match self {
            Self::Path(p) => Some(p.outline(ctx)?),
            Self::Record(r) => r.path_outline(ctx)?,
            _ => None,
        })
    }
    pub(crate) fn path_width_zero(&self) -> bool {
        match self {
            Self::Path(p) => p.fields().width.as_ref().is_none_or(Num::is_zero),
            Self::Record(r) => {
                matches!(r.xy_kind(), Some(XyKind::Path(f)) if f.width.as_ref().is_none_or(Num::is_zero))
            }
            _ => false,
        }
    }

    /// Copy a record without its properties (§9.4.3). Keep flags, plex and field presence.
    pub(crate) fn flatten_fields(&mut self, ctx: &mut GeomContext) -> Result<RecordFields> {
        let Self::Record(r) = self else { return Ok(RecordFields::default()) };
        let f = RecordFields::new(r.fields().elflags(), r.fields().plex(), None)?;
        **r = match r.xy_kind() {
            Some(kind) => RecordShape::from_xy(ctx, kind.clone(), r.points(), f.clone())?,
            None => {
                let (v, t) = r.text().expect("TEXT record");
                RecordShape::from_text(ctx, r.points()[0].clone(), v.clone(), t.clone(), f.clone())?
            }
        };
        Ok(f)
    }

    /// None means no exact area interpretation. A valid empty region is distinct.
    pub(crate) fn area(&self, ctx: &mut GeomContext) -> Result<Option<Region>> {
        if let Some(view) = self.outline(ctx)? {
            return match view.class() {
                PathClass::P3 | PathClass::P4 | PathClass::P5 => Ok(Some(view.to_region(ctx)?)),
                _ => Ok(None),
            };
        }
        let r = match self {
            Self::Box(b) => Region::from_box(ctx, b.clone()),
            Self::Region(r) => return Ok(Some(r.clone())),
            Self::Polygon(p) => Region::from_polygon(ctx, p),
            Self::Record(r) if matches!(r.xy_kind(), Some(XyKind::Boundary)) => {
                Region::from_record(ctx, r)
            }
            _ => return Ok(None),
        };
        match r {
            Ok(r) => Ok(Some(r)),
            Err(e) if e.diagnostic().is_some_and(|d| d.code.as_str() == codes::E6_1.id()) => {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Input,
    Output,
    Inout,
    Tristate,
    Feedthru,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinUse {
    Signal,
    Power,
    Ground,
    Clock,
    Analog,
}

/// A declared access point. Construction does not register it or check the grid.
#[derive(Clone, Debug)]
pub struct Pin {
    name: String,
    layer: Layer,
    shape: Option<Shape>,
    label_pos: Option<Point>,
    direction: Option<Direction>,
    usage: Option<PinUse>,
}

impl Pin {
    /// W15 supplies resolved values after from_pin inheritance (13.4.5).
    pub fn new(
        ctx: &mut GeomContext,
        name: impl Into<String>,
        layer: Layer,
        shape: Option<Shape>,
        label_pos: Option<Point>,
        direction: Option<Direction>,
        usage: Option<PinUse>,
    ) -> Result<Self> {
        let name = name.into();
        let invalid = |reason| LayoutError::invalid(codes::E13_2, reason);
        if name.is_empty()
            || layer.kind() != LayerKind::Ordinary
            || (shape.is_none() && label_pos.is_none())
        {
            return Err(invalid("a pin needs a name, ordinary layer and shape or label position"));
        }
        if let Some(s) = &shape {
            if !matches!(s, Shape::Box(_) | Shape::Polygon(_) | Shape::Region(_)) {
                return Err(invalid("a pin requires a box, polygon or region"));
            }
            let area = s.area(ctx)?.ok_or_else(|| invalid("invalid pin shape"))?;
            if area.is_empty(ctx)? {
                return Err(invalid("empty pin shape"));
            }
            if let Some(p) = &label_pos
                && !area.contains_point(ctx, p)?
            {
                return Err(invalid("pin label outside shape"));
            }
        }
        Ok(Self { name, layer, shape, label_pos, direction, usage })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn layer(&self) -> &Layer {
        &self.layer
    }
    pub fn shape(&self) -> Option<&Shape> {
        self.shape.as_ref()
    }
    pub fn label_pos(&self) -> Option<&Point> {
        self.label_pos.as_ref()
    }
    pub fn direction(&self) -> Option<Direction> {
        self.direction
    }
    pub fn pin_use(&self) -> Option<PinUse> {
        self.usage
    }

    pub(crate) fn placed(&self, ctx: &mut GeomContext, pose: &Pose) -> Result<Self> {
        let mut p = self.clone();
        p.label_pos = self.label_pos.as_ref().map(|v| pose.point(ctx, v)).transpose()?;
        p.shape = self.shape.as_ref().map(|v| v.placed(ctx, pose)).transpose()?;
        Ok(p)
    }

    /// BaseTech.render_pin (I.3), suitable as the callback to CellBuilder::place_pin.
    pub fn render_default(&self, cell: &mut CellBuilder, ctx: &mut GeomContext) -> Result<()> {
        if let Some(shape) = &self.shape {
            cell.place(ctx, self.layer.clone(), shape.clone(), None)?;
        }
        if let Some(p) = &self.label_pos {
            let label = Text::new(ctx, p.clone(), &self.name)?;
            cell.place(ctx, self.layer.clone(), Shape::Text(label), None)?;
        }
        Ok(())
    }
}

impl Shape {
    pub(crate) fn placed(&self, ctx: &mut GeomContext, pose: &Pose) -> Result<Self> {
        if let Self::Text(t) = self {
            if t.is_plain() {
                let p = pose.point(ctx, t.position())?;
                return Ok(Self::Text(Text::new(ctx, p, t.text())?));
            }
            if pose.scale() == Num::ONE && pose.orient().is_some() {
                return self.transformed(ctx, &pose.orthogonal()?);
            }
            let p = pose.point(ctx, t.position())?;
            let scale = pose.scale();
            let height = match t.height() {
                Some(h) if scale != Num::ONE => Some(h * &scale),
                Some(h) => Some(h.clone()),
                None if scale != Num::ONE => Some(scale),
                None => None,
            };
            let reflect = t.reflect() ^ pose.reflect;
            let deg = pose.degrees();
            let angle = if !pose.reflect && deg.is_zero() {
                t.angle().cloned()
            } else {
                let base = t.angle().unwrap_or(&Num::ZERO);
                Some(if pose.reflect { &deg - base } else { &deg + base })
            };
            return Ok(Self::Text(Text::with_options(
                ctx,
                p,
                t.text(),
                height,
                angle,
                t.align(),
                reflect,
            )?));
        }
        if pose.scale() == Num::ONE && pose.orient().is_some() {
            return self.transformed(ctx, &pose.orthogonal()?);
        }
        let map = |ctx: &mut GeomContext, pts: &[Point]| {
            let mut out = Vec::new();
            reserve(&mut out, pts.len() + 1)?;
            for p in pts {
                out.push(pose.point(ctx, p)?);
            }
            Ok::<_, LayoutError>(out)
        };
        Ok(match self {
            Self::Box(b) => {
                let a = pose.point(ctx, b.lower_left())?;
                let z = pose.point(ctx, b.upper_right())?;
                Self::Box(Box2::new(ctx, a, z)?)
            }
            Self::Polygon(p) => {
                let mut points = map(ctx, p.points())?;
                points.push(points[0].clone());
                Self::Polygon(Polygon::new(ctx, &points)?)
            }
            Self::Region(r) => {
                let mut result = Region::default();
                let contours = r.contours(ctx)?;
                for component in contours.components() {
                    let region = |ctx: &mut GeomContext, points: &[Point]| {
                        let mut ring = map(ctx, points)?;
                        ring.push(ring[0].clone());
                        let p = Polygon::new(ctx, &ring)?;
                        Ok::<_, LayoutError>(Region::from_polygon(ctx, &p)?)
                    };
                    let mut r = region(ctx, component.outer)?;
                    for hole in component.holes() {
                        let h = region(ctx, hole)?;
                        r = r.difference(ctx, &h)?;
                    }
                    result = result.union(ctx, &r)?;
                }
                Self::Region(result)
            }
            Self::Path(p) => {
                let points = map(ctx, p.points())?;
                let f = p.fields();
                let scale = |n: &Option<Num>| n.as_ref().unwrap_or(&Num::ZERO) * &pose.scale();
                Self::Path(Path::new(
                    ctx,
                    &points,
                    scale(&f.width),
                    f.pathtype.unwrap_or_default(),
                    scale(&f.bgnext),
                    scale(&f.endext),
                )?)
            }
            Self::Record(_) => {
                return Err(LayoutError::invalid(codes::E13_2, "record cannot be an anchor"));
            }
            Self::Text(_) => unreachable!(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_geom::{Orient, TextAlign, Transform};

    #[test]
    fn styled_text_normalizes_zero_angle_and_scales_default_height_under_non_unit_mag() {
        let mut ctx = GeomContext::default();
        let origin = Point::new(1, 2);
        let t_zero = Text::with_options(
            &mut ctx,
            origin.clone(),
            "SIG",
            Some(Num::ONE),
            Some(Num::ZERO),
            Some(TextAlign::MiddleCenter),
            false,
        )
        .unwrap();
        assert_eq!(t_zero.angle(), None);

        let t_base = Text::with_options(
            &mut ctx,
            origin,
            "SIG",
            None,
            None,
            Some(TextAlign::MiddleCenter),
            false,
        )
        .unwrap();
        assert_eq!(
            t_base,
            t_base
                .transformed(&mut ctx, &Transform::new(Orient::MX, 0, 0))
                .unwrap()
                .transformed(&mut ctx, &Transform::new(Orient::MX, 0, 0))
                .unwrap()
        );

        let r90 = Transform::new(Orient::R90, 0, 0);
        let r270 = Transform::new(Orient::R270, 0, 0);
        let round =
            t_base.transformed(&mut ctx, &r90).unwrap().transformed(&mut ctx, &r270).unwrap();
        assert_eq!(round, t_base);
        assert_eq!(round.angle(), None);

        let pose_scaled = Pose {
            origin: Point::new(0, 0),
            mag: Some(Num::from(3)),
            angle: Some(Num::from(360)),
            reflect: false,
            abs_mag: false,
            abs_angle: false,
            angle_from_orient: false,
        };
        let Shape::Text(placed) =
            Shape::Text(t_base.clone()).placed(&mut ctx, &pose_scaled).unwrap()
        else {
            panic!("expected text");
        };
        assert_eq!(placed.height(), Some(&Num::from(3)));
        assert_eq!(placed.angle(), None);

        // Plain text keeps its existing compatibility path (no synthetic height).
        let plain = Text::new(&mut ctx, Point::new(1, 2), "PLAIN").unwrap();
        let Shape::Text(placed_plain) = Shape::Text(plain).placed(&mut ctx, &pose_scaled).unwrap()
        else {
            panic!("expected plain text");
        };
        assert!(placed_plain.is_plain());
        assert_eq!(placed_plain.height(), None);
    }
}
