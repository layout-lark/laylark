//! Section 6.2.5. Classification reads the original XY and fields without normalizing them.
mod diagonal;
mod outline;
mod rational;

use crate::exact::{cross_wide, dot_wide};
use crate::measure::rational_root;
use crate::{GeomContext, GeomResult, Path, PathEnd, PathFields, Point, RecordShape, XyKind};
pub use diagonal::{SurdCorner, SurdRectangle};
use laylark_num::Num;
pub use outline::PathOutline;

/// The first applicable class, in specification order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathClass {
    /// Negative absolute record width.
    P1,
    /// Nonnegative round-ended path.
    P2,
    /// Zero width or no nonzero segment.
    P3,
    /// Single segment exhausted by negative extensions.
    P4,
    /// Manhattan walk or a single segment of rational length.
    P5,
    /// One diagonal of irrational length.
    P6,
    /// Multiple segments including a diagonal.
    P7,
}

impl Path {
    pub fn classify(&self, ctx: &mut GeomContext) -> GeomResult<PathClass> {
        classify(ctx, self.points(), self.fields())
    }
}

impl RecordShape {
    /// Only PATH records have a class. Missing numeric fields have their GDS defaults.
    pub fn path_class(&self, ctx: &mut GeomContext) -> GeomResult<Option<PathClass>> {
        match self.xy_kind() {
            Some(XyKind::Path(fields)) => classify(ctx, self.points(), fields).map(Some),
            _ => Ok(None),
        }
    }
}

fn classify(ctx: &mut GeomContext, points: &[Point], fields: &PathFields) -> GeomResult<PathClass> {
    fields.check_numbers(ctx)?;
    ctx.points(points)?;
    let width = fields.width.as_ref().unwrap_or(&Num::ZERO);
    if width.is_negative() {
        return Ok(PathClass::P1);
    }
    let end = fields.pathtype.unwrap_or_default();
    if end == PathEnd::Round {
        return Ok(PathClass::P2);
    }
    if width.is_zero() {
        return Ok(PathClass::P3);
    }

    // Only the first run can be exhausted or require a rational-length test.
    // After its first turn it suffices to check the remaining segments for diagonals.
    let start = &points[0];
    let mut previous = start;
    let mut single = true;
    let mut manhattan = true;
    for p in &points[1..] {
        if previous == p {
            continue;
        }
        manhattan &= previous.x == p.x || previous.y == p.y;
        if single && previous != start {
            single = cross_wide(ctx, start, previous, p)?.is_zero()
                && dot_wide(ctx, previous, start, p)?.is_negative();
        }
        previous = p;
    }
    if !single {
        return Ok(if manhattan { PathClass::P5 } else { PathClass::P7 });
    }
    if start == previous {
        return Ok(PathClass::P3);
    }
    let squared = dot_wide(ctx, start, previous, previous)?;
    if end == PathEnd::Custom {
        let begin = fields.bgnext.as_ref().unwrap_or(&Num::ZERO);
        let end = fields.endext.as_ref().unwrap_or(&Num::ZERO);
        let sum = ctx.temporary(begin + end)?;
        if sum.is_negative() && ctx.temporary(&sum * &sum)? >= squared {
            return Ok(PathClass::P4);
        }
    }
    if manhattan || rational_root(ctx, &squared)?.is_some() {
        Ok(PathClass::P5)
    } else {
        Ok(PathClass::P6)
    }
}
