//! Adjacent runs never reorder source records. Keep only the first two
//! records until the third confirms an arithmetic progression.
use super::*;
use element::{Element, point, scaled};
use laylark_geom::{GeomContext, GeomLimits, Point, Region};
use laylark_syntax::{
    BinaryOp, BuildArgument::Positional, BuildExpr, BuildStmt, FragmentBuilder as Ast,
};

pub(super) type Delta = [i64; 2];
pub(super) fn coordinate(a: &mut Ast, n: i64, d: i64, dbu: &Num) -> Result<BuildExpr> {
    let base = scaled(a, n, dbu)?;
    if d == 0 {
        return Ok(base);
    }
    let stride = scaled(a, d, dbu)?;
    let i = a.name("i")?;
    let offset = a.binary(BinaryOp::Mul, stride, i)?;
    Ok(a.binary(BinaryOp::Add, base, offset)?)
}

#[derive(Default)]
pub(super) struct Run<'a> {
    first: Option<Element<'a>>,
    second: Option<Element<'a>>,
    step: Delta,
    count: i64,
}
impl<'a> Run<'a> {
    pub(super) fn add(
        &mut self,
        next: Element<'a>,
        a: &mut Ast,
        p: &Plan<'_>,
        o: &Options<'_>,
        body: &mut Vec<BuildStmt>,
    ) -> Result {
        if o.level != Level::L2 {
            return push(body, next.place(a, p, o, [0; 2])?);
        }
        if let Some(first) = &self.first {
            if let Some(delta) = first.translation(&next)? {
                if self.count == 1 {
                    self.second = Some(next);
                    self.step = delta;
                    self.count = 2;
                    return Ok(());
                }
                if self.step[0].checked_mul(self.count) == Some(delta[0])
                    && self.step[1].checked_mul(self.count) == Some(delta[1])
                {
                    self.count = self.count.checked_add(1).ok_or(Error::Limit)?;
                    return Ok(());
                }
            }
            if self.count == 2 {
                push(body, first.place(a, p, o, [0; 2])?)?;
                self.first = self.second.take();
                self.count = 1;
                // Retain the middle element as a possible new start.
                if let Some(base) = &self.first
                    && let Some(delta) = base.translation(&next)?
                {
                    self.second = Some(next);
                    self.count = 2;
                    self.step = delta;
                    return Ok(());
                }
            }
            self.finish(a, p, o, body)?;
        }
        self.first = Some(next);
        self.count = 1;
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        a: &mut Ast,
        p: &Plan<'_>,
        o: &Options<'_>,
        body: &mut Vec<BuildStmt>,
    ) -> Result {
        let Some(first) = self.first.take() else { return Ok(()) };
        if self.count >= 3 {
            let stmt = first.place(a, p, o, self.step)?;
            let i = a.name("i")?;
            let count = a.int(&Num::from(self.count))?;
            let range = emit::call(a, "range", &[Positional(count)])?;
            push(body, a.for_loop(a.target(i)?, range, &[stmt])?)?;
        } else {
            push(body, first.place(a, p, o, [0; 2])?)?;
            if let Some(second) = &self.second {
                push(body, second.place(a, p, o, [0; 2])?)?;
            }
        }
        *self = Self::default();
        Ok(())
    }
}

// A simple rectangular perimeter has exactly four cyclic direction runs,
// all turning the same way. Reject reversals, extra laps and non-axis edges
// even when regularization would erase them.
pub(super) fn rectangle(xy: &[u8]) -> Result<Option<[Delta; 2]>> {
    let mut iter = xy.chunks_exact(8);
    let mut prev = point(iter.next().ok_or(Error::InvalidRecord)?)?;
    let (mut lo, mut hi) = (prev, prev);
    let mut directions = Vec::new();
    for raw in iter {
        let next = point(raw)?;
        let dir = match ((next[0] - prev[0]).signum(), (next[1] - prev[1]).signum()) {
            (0, 0) => continue,
            (1, 0) => 0,
            (0, 1) => 1,
            (-1, 0) => 2,
            (0, -1) => 3,
            _ => return Ok(None),
        };
        if directions.last() != Some(&dir) {
            if directions.len() == 5 {
                return Ok(None);
            }
            push(&mut directions, dir)?;
        }
        for j in 0..2 {
            lo[j] = lo[j].min(next[j]);
            hi[j] = hi[j].max(next[j]);
        }
        prev = next;
    }
    if directions.len() == 5 && directions.first() == directions.last() {
        directions.pop();
    }
    if directions.len() != 4
        || lo[0] >= hi[0]
        || lo[1] >= hi[1]
        || ![1, 3].iter().any(|turn| directions.windows(2).all(|d| (d[0] + turn) % 4 == d[1]))
    {
        return Ok(None);
    }
    let mut points = Vec::new();
    for raw in xy.chunks_exact(8) {
        let [x, y] = point(raw)?;
        push(&mut points, Point::new(x, y))?;
    }
    let mut ctx = GeomContext::new(GeomLimits::default());
    match Region::from_boundaries(&mut ctx, &[&points]) {
        Ok(region) => {
            Ok((!region.is_empty(&mut ctx).map_err(Error::Geometry)?).then_some([lo, hi]))
        }
        Err(e) if e.diagnostic().is_some_and(|d| d.code.as_str() == "E6-1") => Ok(None),
        Err(e) => Err(Error::Geometry(e)),
    }
}
