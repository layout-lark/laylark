use std::str::FromStr;
use std::sync::Arc;

use laylark_diag::codes;
use laylark_num::Num;

use crate::meter::count;
use crate::shapes::Points;
use crate::{GeomContext, GeomError, GeomResult, Point};

/// Spec 6.4.3. Reflect across x first, then rotate counterclockwise.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Orient {
    #[default]
    R0,
    R90,
    R180,
    R270,
    MX,
    MXR90,
    MY,
    MYR90,
}

impl FromStr for Orient {
    type Err = GeomError;
    fn from_str(name: &str) -> GeomResult<Self> {
        match name {
            "R0" => Ok(Self::R0),
            "R90" => Ok(Self::R90),
            "R180" => Ok(Self::R180),
            "R270" => Ok(Self::R270),
            "MX" => Ok(Self::MX),
            "MXR90" => Ok(Self::MXR90),
            "MY" => Ok(Self::MY),
            "MYR90" => Ok(Self::MYR90),
            _ => Err(GeomError::invalid(codes::E6_3, "unknown orthogonal orientation")),
        }
    }
}

impl Orient {
    pub fn inverse(self) -> Self {
        match self {
            Self::R90 => Self::R270,
            Self::R270 => Self::R90,
            other => other,
        }
    }

    pub fn mirrored(self) -> bool {
        matches!(self, Self::MX | Self::MXR90 | Self::MY | Self::MYR90)
    }

    pub(crate) fn degrees(self) -> i32 {
        match self {
            Self::R0 | Self::MX => 0,
            Self::R90 | Self::MXR90 => 90,
            Self::R180 | Self::MY => 180,
            Self::R270 | Self::MYR90 => 270,
        }
    }

    fn map(self, p: &Point) -> Point {
        let (x, y) = (&p.x, &p.y);
        match self {
            Self::R0 => p.clone(),
            Self::R90 => Point::new(-y, x.clone()),
            Self::R180 => Point::new(-x, -y),
            Self::R270 => Point::new(y.clone(), -x),
            Self::MX => Point::new(x.clone(), -y),
            Self::MXR90 => Point::new(y.clone(), x.clone()),
            Self::MY => Point::new(-x, y.clone()),
            Self::MYR90 => Point::new(-y, -x),
        }
    }
}

/// q = orient(p) + offset. Its inverse implements to_local (spec 6.4.4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Transform {
    pub orient: Orient,
    pub offset: Point,
}

impl Transform {
    pub fn new(orient: Orient, dx: impl Into<Num>, dy: impl Into<Num>) -> Self {
        Self { orient, offset: Point::new(dx, dy) }
    }

    pub fn apply(&self, ctx: &mut GeomContext, p: &Point) -> GeomResult<Point> {
        ctx.work(1)?;
        self.map_checked(ctx, p)
    }

    fn map_checked(&self, ctx: &mut GeomContext, p: &Point) -> GeomResult<Point> {
        ctx.point(p)?;
        ctx.point(&self.offset)?;
        let q = self.orient.map(p);
        let x = ctx.number(&q.x + &self.offset.x)?;
        let y = ctx.number(&q.y + &self.offset.y)?;
        Ok(Point::new(x, y))
    }

    pub fn inverse(&self, ctx: &mut GeomContext) -> GeomResult<Self> {
        ctx.work(1)?;
        ctx.point(&self.offset)?;
        let orient = self.orient.inverse();
        let p = orient.map(&self.offset);
        Ok(Self::new(orient, -&p.x, -&p.y))
    }

    pub(crate) fn points(&self, ctx: &mut GeomContext, pts: &Points) -> GeomResult<Points> {
        if self.orient == Orient::R0 && self.offset.x.is_zero() && self.offset.y.is_zero() {
            ctx.points(pts)?;
            return Ok(Arc::clone(pts));
        }
        ctx.work(count(pts.len()))?;
        ctx.vertices(count(pts.len()))?;
        let mut out = Vec::with_capacity(pts.len());
        for p in pts.iter() {
            out.push(self.map_checked(ctx, p)?);
        }
        Ok(Arc::new(out))
    }
}
