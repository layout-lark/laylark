use laylark_num::Num;

use crate::{GeomContext, GeomResult, Transform};

/// A pair of exact coordinates. Numeric lexicographic order is x first, then y (6.3.4).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub x: Num,
    pub y: Num,
}

impl Point {
    pub fn new(x: impl Into<Num>, y: impl Into<Num>) -> Self {
        Self { x: x.into(), y: y.into() }
    }
}

/// Exact closed axis-aligned box (spec 6.2.1). Either extent may be zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Box2 {
    lower: Point,
    upper: Point,
}

impl Box2 {
    pub fn new(ctx: &mut GeomContext, a: Point, b: Point) -> GeomResult<Self> {
        ctx.work(1)?;
        ctx.point(&a)?;
        ctx.point(&b)?;
        let (x0, x1) = ordered(a.x, b.x);
        let (y0, y1) = ordered(a.y, b.y);
        Ok(Self { lower: Point::new(x0, y0), upper: Point::new(x1, y1) })
    }

    pub(crate) fn around(ctx: &mut GeomContext, pts: &[Point]) -> GeomResult<Self> {
        // The shape constructors guarantee a nonempty sequence.
        ctx.points(pts)?;
        let mut lower = pts[0].clone();
        let mut upper = lower.clone();
        for p in &pts[1..] {
            if p.x < lower.x {
                lower.x = p.x.clone();
            }
            if p.y < lower.y {
                lower.y = p.y.clone();
            }
            if p.x > upper.x {
                upper.x = p.x.clone();
            }
            if p.y > upper.y {
                upper.y = p.y.clone();
            }
        }
        Ok(Self { lower, upper })
    }

    pub fn lower_left(&self) -> &Point {
        &self.lower
    }
    pub fn upper_right(&self) -> &Point {
        &self.upper
    }
    pub fn x0(&self) -> &Num {
        &self.lower.x
    }
    pub fn x1(&self) -> &Num {
        &self.upper.x
    }
    pub fn y0(&self) -> &Num {
        &self.lower.y
    }
    pub fn y1(&self) -> &Num {
        &self.upper.y
    }

    pub fn width(&self, ctx: &mut GeomContext) -> GeomResult<Num> {
        difference(ctx, self.x1(), self.x0())
    }

    pub fn height(&self, ctx: &mut GeomContext) -> GeomResult<Num> {
        difference(ctx, self.y1(), self.y0())
    }

    pub fn cx(&self, ctx: &mut GeomContext) -> GeomResult<Num> {
        midpoint(ctx, self.x0(), self.x1())
    }

    pub fn cy(&self, ctx: &mut GeomContext) -> GeomResult<Num> {
        midpoint(ctx, self.y0(), self.y1())
    }

    pub fn center(&self, ctx: &mut GeomContext) -> GeomResult<Point> {
        Ok(Point::new(self.cx(ctx)?, self.cy(ctx)?))
    }

    pub fn is_degenerate(&self) -> bool {
        self.x0() == self.x1() || self.y0() == self.y1()
    }

    pub fn transformed(&self, ctx: &mut GeomContext, transform: &Transform) -> GeomResult<Self> {
        // All eight orientations permute and sign the coordinate axes.
        let a = transform.apply(ctx, &self.lower)?;
        let b = transform.apply(ctx, &self.upper)?;
        Self::new(ctx, a, b)
    }
}

fn ordered(a: Num, b: Num) -> (Num, Num) {
    if a <= b { (a, b) } else { (b, a) }
}

fn difference(ctx: &mut GeomContext, a: &Num, b: &Num) -> GeomResult<Num> {
    ctx.work(1)?;
    ctx.bits(a.bit_size().max(b.bit_size()))?;
    ctx.number(a - b)
}

pub(crate) fn midpoint(ctx: &mut GeomContext, a: &Num, b: &Num) -> GeomResult<Num> {
    ctx.work(1)?;
    ctx.bits(a.bit_size().max(b.bit_size()))?;
    let sum = ctx.temporary(a + b)?;
    ctx.number(sum.div(&Num::from(2)).expect("nonzero divisor"))
}
