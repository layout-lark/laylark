//! An open P6 rectangle meets the solid if a boundary edge enters its interior,
//! or, when no edge enters, its centre lies in the solid. In the latter case the
//! whole open rectangle belongs to one face. This works for holes and nonconvex
//! windows without introducing artificial cuts.
use super::{SurdCorner, SurdRectangle};
use crate::exact::cross_wide;
use crate::{CanonicalRegion, GeomContext, GeomResult, Point, quadratic_sign};
use laylark_num::Num;

fn delta(ctx: &mut GeomContext, a: &Point, b: &Point) -> GeomResult<Point> {
    Ok(Point::new(ctx.temporary(&b.x - &a.x)?, ctx.temporary(&b.y - &a.y)?))
}

impl SurdRectangle {
    pub(in crate::path) fn meets(
        &self,
        ctx: &mut GeomContext,
        window: &CanonicalRegion,
    ) -> GeomResult<bool> {
        let q = &self.corners;
        let u = delta(ctx, &q[0].base, &q[1].base)?;
        let p = Point::new(-&u.y, u.x.clone());
        // Directions of the four sides, with positive scale suppressed.
        let sides = [u.clone(), p.clone(), Point::new(-&u.x, -&u.y), Point::new(-&p.x, -&p.y)];
        let mut winding = 0i64;
        let centre = midpoint(ctx, &q[0], &q[2])?;
        for (a, b) in window.edges() {
            if self.enters(ctx, &sides, a, b)? {
                return Ok(true);
            }
            let ya = quadratic_sign(
                ctx,
                &(&centre.base.y - &a.y),
                &centre.coefficient.y,
                &self.radicand,
            )?;
            let yb = quadratic_sign(
                ctx,
                &(&centre.base.y - &b.y),
                &centre.coefficient.y,
                &self.radicand,
            )?;
            if (ya >= 0) != (yb >= 0) {
                let side = self.edge_side(ctx, a, b, &centre)?;
                if ya >= 0 && side > 0 {
                    winding += 1;
                }
                if yb >= 0 && side < 0 {
                    winding -= 1;
                }
            }
        }
        Ok(winding != 0)
    }

    // Strict segment/rectangle SAT on the two rectangle normals and the edge normal.
    fn enters(
        &self,
        ctx: &mut GeomContext,
        sides: &[Point; 4],
        a: &Point,
        b: &Point,
    ) -> GeomResult<bool> {
        let zero = Point::new(0, 0);
        for (dir, q) in sides.iter().zip(&self.corners) {
            let coeff = -&cross_wide(ctx, &zero, dir, &q.coefficient)?;
            let mut inside = |v: &Point| -> GeomResult<bool> {
                let relative = delta(ctx, &q.base, v)?;
                let base = cross_wide(ctx, &zero, dir, &relative)?;
                Ok(quadratic_sign(ctx, &base, &coeff, &self.radicand)? > 0)
            };
            if !inside(a)? && !inside(b)? {
                return Ok(false);
            }
        }
        let (mut left, mut right) = (false, false);
        for q in &self.corners {
            let sign = self.edge_side(ctx, a, b, q)?;
            left |= sign > 0;
            right |= sign < 0;
            if left && right {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn edge_side(
        &self,
        ctx: &mut GeomContext,
        a: &Point,
        b: &Point,
        q: &SurdCorner,
    ) -> GeomResult<i8> {
        let base = cross_wide(ctx, a, b, &q.base)?;
        let dir = delta(ctx, a, b)?;
        let coeff = cross_wide(ctx, &Point::new(0, 0), &dir, &q.coefficient)?;
        quadratic_sign(ctx, &base, &coeff, &self.radicand)
    }
}

fn midpoint(ctx: &mut GeomContext, a: &SurdCorner, b: &SurdCorner) -> GeomResult<SurdCorner> {
    let mut avg = |x: &Num, y: &Num| {
        let sum = ctx.temporary(x + y)?;
        ctx.temporary(sum.div(&Num::from(2)).expect("positive divisor"))
    };
    Ok(SurdCorner {
        base: Point::new(avg(&a.base.x, &b.base.x)?, avg(&a.base.y, &b.base.y)?),
        coefficient: Point::new(
            avg(&a.coefficient.x, &b.coefficient.x)?,
            avg(&a.coefficient.y, &b.coefficient.y)?,
        ),
    })
}
