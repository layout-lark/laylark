//! Rational outlines (P5). Join adjacent segments with half-width extensions
//! only after merging forward runs. A reversal keeps both runs.
use super::PathOutline;
use crate::measure::rational_root;
use crate::meter::count;
use crate::{
    Box2, CanonicalRegion, GeomContext, GeomResult, PathEnd, Point, buffer, overlay, rect_sweep,
};
use laylark_num::Num;

impl PathOutline<'_> {
    pub(super) fn half_width(&self, ctx: &mut GeomContext) -> GeomResult<Num> {
        let w = self.fields.width.as_ref().unwrap_or(&Num::ZERO);
        ctx.temporary(w.div(&Num::from(2)).expect("positive divisor"))
    }

    pub(super) fn extensions<'a>(&'a self, h: &'a Num) -> (&'a Num, &'a Num) {
        match self.fields.pathtype.unwrap_or_default() {
            PathEnd::Custom => (
                self.fields.bgnext.as_ref().unwrap_or(&Num::ZERO),
                self.fields.endext.as_ref().unwrap_or(&Num::ZERO),
            ),
            PathEnd::HalfWidth => (h, h),
            _ => (&Num::ZERO, &Num::ZERO),
        }
    }

    fn diagonal_points(&self, ctx: &mut GeomContext) -> GeomResult<Option<[Point; 4]>> {
        ctx.work(count(self.points.len()))?;
        if self.points.windows(2).any(|p| p[0].x != p[1].x && p[0].y != p[1].y) {
            let rect = self.diagonal(ctx)?;
            let root =
                rational_root(ctx, &rect.radicand)?.expect("P5 diagonal has rational length");
            let mut ring = rect.corners;
            for q in &mut ring {
                let dx = ctx.temporary(&q.coefficient.x * &root)?;
                let dy = ctx.temporary(&q.coefficient.y * &root)?;
                q.base.x = ctx.temporary(&q.base.x + &dx)?;
                q.base.y = ctx.temporary(&q.base.y + &dy)?;
            }
            return Ok(Some(ring.map(|q| q.base)));
        }
        Ok(None)
    }

    // A finite union of nonempty rectangles has the same extrema as its operands.
    pub(super) fn rational_bounds(&self, ctx: &mut GeomContext) -> GeomResult<Option<Box2>> {
        if let Some(xy) = self.diagonal_points(ctx)? {
            return Box2::around(ctx, &xy).map(Some);
        }
        let mut bounds: Option<Box2> = None;
        self.visit_rectangles(ctx, |ctx, b| {
            bounds = Some(match bounds.take() {
                None => b,
                Some(old) => Box2::new(
                    ctx,
                    Point::new(old.x0().min(b.x0()).clone(), old.y0().min(b.y0()).clone()),
                    Point::new(old.x1().max(b.x1()).clone(), old.y1().max(b.y1()).clone()),
                )?,
            });
            Ok(())
        })?;
        Ok(bounds)
    }

    pub(super) fn rational(&self, ctx: &mut GeomContext) -> GeomResult<CanonicalRegion> {
        if let Some(xy) = self.diagonal_points(ctx)? {
            return overlay::build(ctx, [(&xy[..], 0)], overlay::Rule::Validate);
        }
        ctx.with_scratch(0, |ctx| {
            let mut boxes = Vec::new();
            self.visit_rectangles(ctx, |ctx, b| {
                ctx.scratch_items(1, 128)?;
                ctx.vertices(2)?;
                buffer::push(&mut boxes, b)
            })?;
            if boxes.is_empty() {
                return Ok(CanonicalRegion::default());
            }
            ctx.scratch_items(boxes.len(), 8)?;
            let mut refs = buffer::with_capacity(boxes.len())?;
            refs.extend(&boxes);
            rect_sweep::run(ctx, &refs)
        })
    }

    fn visit_rectangles(
        &self,
        ctx: &mut GeomContext,
        mut visit: impl FnMut(&mut GeomContext, Box2) -> GeomResult<()>,
    ) -> GeomResult<()> {
        ctx.work(count(self.points.len()))?;
        let h = self.half_width(ctx)?;
        let (mut begin, end) = self.extensions(&h);
        let mut start = &self.points[0];
        let mut prev = start;
        let mut dir = None;
        for next in &self.points[1..] {
            if next == prev {
                continue;
            }
            let step = (next.x.cmp(&prev.x), next.y.cmp(&prev.y));
            if dir.is_some_and(|last| last != step) {
                if let Some(b) = run_box(ctx, (start, prev), &h, begin, &h)? {
                    visit(ctx, b)?;
                }
                begin = &h;
                start = prev;
            }
            dir = Some(step);
            prev = next;
        }
        if let Some(b) = run_box(ctx, (start, prev), &h, begin, end)? {
            visit(ctx, b)?;
        }
        Ok(())
    }
}

fn run_box(
    ctx: &mut GeomContext,
    (a, b): (&Point, &Point),
    h: &Num,
    begin: &Num,
    end: &Num,
) -> GeomResult<Option<Box2>> {
    ctx.work(1)?;
    let vertical = a.x == b.x;
    let (u, v, w) = if vertical { (&a.y, &b.y, &a.x) } else { (&a.x, &b.x, &a.y) };
    let (lo, hi) = if u < v {
        (ctx.temporary(u - begin)?, ctx.temporary(v + end)?)
    } else {
        (ctx.temporary(v - end)?, ctx.temporary(u + begin)?)
    };
    if hi <= lo {
        return Ok(None);
    }
    let point = |t, z| if vertical { Point::new(z, t) } else { Point::new(t, z) };
    Box2::new(ctx, point(lo, w - h), point(hi, w + h)).map(Some)
}
