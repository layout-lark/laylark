//! Absolute STRANS flags and AREF pitches act on different parts of the
//! accumulated similarity. Keep rotations in degrees until a point is needed.
use super::*;
use laylark_geom::ContourInput;
use physical::{Reference, angle};

fn div(a: &Num, b: &Num) -> Result<Num> {
    a.div(b).map_err(|_| Invalid("invalid scale"))
}
fn bound(n: Num) -> Result<Num> {
    if n.bit_size() > 65536 {
        Err(Error::limit_exceeded("limit:transform-bits", u128::from(n.bit_size()), 65536))
    } else {
        Ok(n)
    }
}
#[derive(Clone)]
struct Span(Num, Num);
impl Span {
    fn exact(n: Num) -> Self {
        Self(n.clone(), n)
    }
    fn mul(&self, n: &Num) -> Self {
        if n.is_negative() {
            Self(self.1.mul(n), self.0.mul(n))
        } else {
            Self(self.0.mul(n), self.1.mul(n))
        }
    }
    fn add(&self, b: &Self) -> Result<Self> {
        Ok(Self(bound(&self.0 + &b.0)?, bound(&self.1 + &b.1)?))
    }
}
// Reduce to [0, 90]. At x <= pi/2 the first omitted term after
// 27 (45) sine terms is below 1e-50 (1e-110). Rounding the argument
// costs < 2 units of the last place. Each recurrence contracts errors
// by at least a factor of two, so 2 units per term suffice.
fn sin(c: &mut GeomContext, a: &Num, fine: bool) -> Result<Span> {
    let mut t = angle(a)?;
    let negative = t > 180.into();
    if negative {
        t = t.sub(&180.into())
    }
    if t > 90.into() {
        t = Num::from(180).sub(&t)
    }
    let out = match t.to_i64() {
        Some(0) => Span::exact(0.into()),
        Some(90) => Span::exact(1.into()),
        Some(30) => Span::exact(div(&1.into(), &2.into())?),
        _ => {
            let lit =
                |s: &str| Num::from_literal(s, 512).map_err(|_| Invalid("trigonometric constant"));
            let (eps, terms) = if fine { (lit("1e-96")?, 45) } else { (lit("1e-36")?, 27) };
            let pi = lit(
                "3.1415926535897932384626433832795028841971693993751058209749445923078164062862089986280348253421170679",
            )?;
            let round = |n: Num| n.floor_to(&eps).map_err(|_| Invalid("angle grid"));
            let x = round(div(&t.mul(&pi), &180.into())?)?;
            let mut term = x.clone();
            let mut sum = x.clone();
            let factor = x.mul(&x).neg();
            for n in 1..terms {
                c.work(1)?;
                term = round(div(&term.mul(&factor), &Num::from(2 * n * (2 * n + 1)))?)?;
                sum = sum.add(&term)
            }
            let err = eps.mul(&Num::from(2 * terms + 4));
            Span(sum.sub(&err).max(0.into()), sum.add(&err).min(1.into()))
        }
    };
    Ok(if negative { out.mul(&(-1).into()) } else { out })
}
#[derive(Clone)]
pub(crate) struct Effect {
    x: Span,
    y: Span,
    angle: Num,
    mag: Num,
    mirror: bool,
    cos: Span,
    sin: Span,
}
impl Effect {
    pub(crate) fn identity() -> Self {
        Self {
            x: Span::exact(0.into()),
            y: Span::exact(0.into()),
            angle: 0.into(),
            mag: 1.into(),
            mirror: false,
            cos: Span::exact(1.into()),
            sin: Span::exact(0.into()),
        }
    }
    pub(crate) fn exact(&self) -> bool {
        self.x.0 == self.x.1
            && self.y.0 == self.y.1
            && self.cos.0 == self.cos.1
            && self.sin.0 == self.sin.1
    }
    fn apply(&self, p: &Point) -> Result<(Span, Span)> {
        let x = p.x.mul(&self.mag);
        let mut y = p.y.mul(&self.mag);
        if self.mirror {
            y = y.neg()
        }
        // Correlation matters on the axes of diagonal rotations.
        let (u, v) = if matches!(self.angle.to_i64(), Some(45 | 225)) {
            (self.cos.mul(&x.sub(&y)), self.cos.mul(&x.add(&y)))
        } else if matches!(self.angle.to_i64(), Some(135 | 315)) {
            (self.cos.mul(&x.add(&y)), self.cos.mul(&y.sub(&x)))
        } else {
            (
                self.cos.mul(&x).add(&self.sin.mul(&y.neg()))?,
                self.sin.mul(&x).add(&self.cos.mul(&y))?,
            )
        };
        Ok((self.x.add(&u)?, self.y.add(&v)?))
    }
    pub(crate) fn child(
        &self,
        c: &mut GeomContext,
        r: &Reference,
        col: u64,
        row: u64,
    ) -> Result<Self> {
        c.work(1)?;
        let p = match (&r.points[..], r.array) {
            ([p], None) => p.clone(),
            ([p, a, b], Some((cols, rows))) => {
                let u = div(&col.into(), &cols.into())?;
                let v = div(&row.into(), &rows.into())?;
                let value =
                    |x: &Num, y: &Num, z: &Num| x.add(&y.sub(x).mul(&u)).add(&z.sub(x).mul(&v));
                Point::new(value(&p.x, &a.x, &b.x), value(&p.y, &a.y, &b.y))
            }
            _ => return Err(Invalid("reference points")),
        };
        // A child cannot recover precision lost in its parent's translation.
        // Accumulate each nonzero origin (including array pitch) at full precision.
        let (x, y) = if (p.x.is_zero() && p.y.is_zero()) || self.exact() {
            self.apply(&p)?
        } else {
            self.refined(c)?.apply(&p)?
        };
        let mag = bound(if r.flags & 4 != 0 { r.mag.clone() } else { self.mag.mul(&r.mag) })?;
        let a = if r.flags & 2 != 0 {
            r.angle.clone()
        } else if self.mirror {
            self.angle.sub(&r.angle)
        } else {
            self.angle.add(&r.angle)
        };
        let a = angle(&a)?;
        Ok(Self {
            x,
            y,
            angle: a.clone(),
            mag,
            mirror: self.mirror ^ (r.flags & 0x8000 != 0),
            cos: sin(c, &Num::from(90).sub(&a), false)?,
            sin: sin(c, &a, false)?,
        })
    }
    pub(crate) fn point(&self, p: &Point) -> Result<Point> {
        let (x, y) = self.apply(p)?;
        Ok(Point::new(x.0, y.0))
    }
    // Return intervals for floor(x / DBU) and ceil(x / DBU) in physical
    // units. A coarse enclosure crossing a grid line is not a mismatch.
    fn grid_spans(&self, c: &mut GeomContext, p: &Point, dbu: &Num) -> Result<[Span; 4]> {
        let grid = |v: Span| -> Result<(Span, Span)> {
            let floor = |x: &Num| x.floor_to(dbu).map_err(|_| Invalid("DBU"));
            let ceil = |x: &Num| x.ceil_to(dbu).map_err(|_| Invalid("DBU"));
            Ok((Span(floor(&v.0)?, floor(&v.1)?), Span(ceil(&v.0)?, ceil(&v.1)?)))
        };
        let project = |xf: &Self| -> Result<[Span; 4]> {
            let (x, y) = xf.apply(p)?;
            let (x0, x1) = grid(x)?;
            let (y0, y1) = grid(y)?;
            Ok([x0, y0, x1, y1])
        };
        let first = project(self)?;
        if first.iter().all(|v| v.0 == v.1) {
            return Ok(first);
        }
        project(&self.refined(c)?)
    }
    fn refined(&self, c: &mut GeomContext) -> Result<Self> {
        Ok(Self {
            x: self.x.clone(),
            y: self.y.clone(),
            angle: self.angle.clone(),
            mag: self.mag.clone(),
            mirror: self.mirror,
            cos: sin(c, &Num::from(90).sub(&self.angle), true)?,
            sin: sin(c, &self.angle, true)?,
        })
    }
    pub(crate) fn rounded(
        &self,
        c: &mut GeomContext,
        p: &Point,
        dbu: &Num,
        uncertain: &mut bool,
    ) -> Result<Box2> {
        let spans = self.grid_spans(c, p, dbu)?;
        *uncertain |= spans.iter().any(|s| s.0 != s.1);
        let [x, y, u, v] = spans;
        Ok(Box2::new(c, Point::new(x.0, y.0), Point::new(u.1, v.1))?)
    }
    /// True for proven coverage. If the refined interval still straddles
    /// the claim, keep it unresolved. Only proven violations reject evidence.
    pub(crate) fn covered(
        &self,
        c: &mut GeomContext,
        b: &Box2,
        dbu: &Num,
        claim: &Box2,
    ) -> Result<bool> {
        let mut proven = true;
        for p in [
            b.lower_left().clone(),
            b.upper_right().clone(),
            Point::new(b.x0().clone(), b.y1().clone()),
            Point::new(b.x1().clone(), b.y0().clone()),
        ] {
            c.work(1)?;
            let [x, y, u, v] = self.grid_spans(c, &p, dbu)?;
            if &x.1 < claim.x0() || &y.1 < claim.y0() || &u.0 > claim.x1() || &v.0 > claim.y1() {
                return Err(Invalid("content envelope does not cover child"));
            }
            proven &= &x.0 >= claim.x0()
                && &y.0 >= claim.y0()
                && &u.1 <= claim.x1()
                && &v.1 <= claim.y1();
        }
        Ok(proven)
    }
    fn ring(&self, c: &mut GeomContext, pts: &[Point]) -> Result<Vec<Point>> {
        c.work(pts.len() as u64)?;
        let mut out = vec_for(pts.len())?;
        for p in pts {
            out.push(self.point(p)?)
        }
        if self.mirror {
            out.reverse()
        }
        Ok(out)
    }
    pub(crate) fn region(
        &self,
        c: &mut GeomContext,
        r: &Region,
        dbu: &Num,
        uncertain: &mut bool,
    ) -> Result<Region> {
        if self.exact() && self.angle.is_zero() && !self.mirror && self.mag == 1.into() {
            if self.x.0.is_zero() && self.y.0.is_zero() {
                return Ok(r.clone());
            }
            return Ok(r.transformed(
                c,
                &laylark_geom::Transform::new(
                    laylark_geom::Orient::R0,
                    self.x.0.clone(),
                    self.y.0.clone(),
                ),
            )?);
        }
        let canonical = r.contours(c)?;
        let mut result = Region::default();
        let mut envelope = None;
        for k in canonical.components() {
            if !self.exact() {
                for p in k.outer {
                    let b = self.rounded(c, p, dbu, uncertain)?;
                    envelope = Some(match envelope {
                        None => b,
                        Some(a) => graph::hull(c, &a, &b)?,
                    })
                }
                continue;
            }
            let outer = self.ring(c, k.outer)?;
            let mut rings = vec_for(k.holes().len())?;
            for h in k.holes() {
                rings.push(self.ring(c, h)?)
            }
            let piece = from_rings(c, &outer, &rings)?;
            result = result.union(c, &piece)?;
        }
        if let Some(b) = envelope {
            return Ok(Region::from_box(c, b)?);
        }
        Ok(result)
    }
}
pub(crate) fn from_rings(
    c: &mut GeomContext,
    outer: &[Point],
    rings: &[Vec<Point>],
) -> Result<Region> {
    let mut holes = vec_for(rings.len())?;
    for h in rings {
        holes.push(h.as_slice())
    }
    Ok(Region::from_components(c, &[ContourInput { outer, holes: &holes }])?)
}
