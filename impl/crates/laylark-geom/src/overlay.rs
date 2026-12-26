//! Exact planar overlay. Lexicographic (x,y) events are the sweep x + εy for a symbolic
//! positive infinitesimal. Determinants and circular order are preserved by that shear.

mod active;
mod cuts;
mod faces;
mod rings;

use crate::meter::count;
use crate::{CanonicalRegion, GeomContext, GeomResult, Point};
use laylark_num::Num;
use std::collections::BTreeMap;

type Weight = [i64; 2];
type Segments = BTreeMap<(Point, Point), Weight>;

#[derive(Clone, Copy)]
pub(crate) enum Rule {
    Validate,
    Union,
    Intersection,
    Difference,
    Xor,
}

impl Rule {
    pub(crate) fn inside(self, [a, b]: Weight) -> bool {
        match self {
            Self::Validate | Self::Union => a != 0 || b != 0,
            Self::Intersection => a != 0 && b != 0,
            Self::Difference => a != 0 && b == 0,
            Self::Xor => (a != 0) != (b != 0),
        }
    }
}

pub(crate) fn build<'a>(
    ctx: &mut GeomContext,
    rings: impl IntoIterator<Item = (&'a [Point], usize)>,
    rule: Rule,
) -> GeomResult<CanonicalRegion> {
    analyze(ctx, rings, rule).map(|(out, _)| out)
}

/// Alongside an intersection, report whether the two input boundaries share any point.
pub(crate) fn analyze<'a>(
    ctx: &mut GeomContext,
    rings: impl IntoIterator<Item = (&'a [Point], usize)>,
    rule: Rule,
) -> GeomResult<(CanonicalRegion, bool)> {
    ctx.with_scratch(0, |ctx| {
        let mut input = Segments::new();
        for (ring, operand) in rings {
            ctx.points(ring)?;
            ctx.scratch_items(ring.len(), 192)?;
            for (p, q) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                let (a, b, sign) = match p.cmp(q) {
                    std::cmp::Ordering::Less => (p, q, 1),
                    std::cmp::Ordering::Greater => (q, p, -1),
                    std::cmp::Ordering::Equal => continue,
                };
                input.entry((a.clone(), b.clone())).or_default()[operand] += sign;
            }
        }
        input.retain(|_, w| *w != [0, 0]);
        if input.is_empty() {
            return Ok((CanonicalRegion::default(), false));
        }
        let atoms = cuts::split(ctx, input)?;
        faces::classify(ctx, atoms, rule)
    })
}

// Increasing counterclockwise from just above the downward ray. A forward atom has x
// increasing (sector 0), or is vertical and points up (sector 1).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Angle(u8, Num);

impl Angle {
    fn forward(ctx: &mut GeomContext, a: &Point, b: &Point) -> GeomResult<Self> {
        if a.x == b.x {
            return Ok(Self(1, Num::ZERO));
        }
        if a.y == b.y {
            return Ok(Self(0, Num::ZERO));
        }
        let dx = ctx.temporary(&b.x - &a.x)?;
        let dy = ctx.temporary(&b.y - &a.y)?;
        Ok(Self(0, ctx.temporary(dy.div(&dx).expect("nonvertical atom"))?))
    }
    fn reverse(&self) -> Self {
        Self((self.0 + 2) % 4, self.1.clone())
    }
}

struct Atom {
    a: Point,
    b: Point,
    delta: Weight,
    angle: Angle,
}

// Room for all bounded arrays of the sweep, the active tree, face and ring links.
fn atoms(ctx: &mut GeomContext, segments: Segments) -> GeomResult<Vec<Atom>> {
    ctx.scratch_items(segments.len(), 640)?;
    ctx.work(count(segments.len()))?;
    segments
        .into_iter()
        .filter(|(_, w)| *w != [0, 0])
        .map(|((a, b), delta)| {
            let angle = Angle::forward(ctx, &a, &b)?;
            Ok(Atom { a, b, delta, angle })
        })
        .collect()
}
