//! Pack normalized rings into the shared public outline tables (spec 6.3.4–5).
use crate::meter::count;
use crate::{Box2, GeomContext, GeomResult, Point};
use std::{ops::Range, sync::Arc};

#[derive(Default)]
pub(crate) struct Group {
    pub outer: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
}

pub(crate) fn pack(
    ctx: &mut GeomContext,
    groups: impl IntoIterator<Item = Group>,
) -> GeomResult<CanonicalRegion> {
    let mut sorted = Vec::new();
    for mut g in groups {
        let bounds = Box2::around(ctx, &g.outer)?;
        ctx.sort_work(g.holes.len(), 1)?;
        g.holes.sort_unstable();
        sorted.push((bounds, g));
    }
    ctx.sort_work(sorted.len(), 1)?;
    sorted.sort_unstable_by(|(a, ga), (b, gb)| {
        a.lower_left()
            .cmp(b.lower_left())
            .then_with(|| a.upper_right().cmp(b.upper_right()))
            .then_with(|| ga.outer.cmp(&gb.outer))
            .then_with(|| ga.holes.cmp(&gb.holes))
    });
    let mut points = Vec::new();
    let mut rings = Vec::new();
    let mut blocks = Vec::new();
    for (bbox, g) in sorted {
        let start = rings.len();
        for ring in std::iter::once(g.outer).chain(g.holes) {
            ctx.vertices(count(ring.len()))?;
            let offset = points.len();
            points.extend(ring);
            rings.push(offset..points.len());
        }
        blocks.push(Block { bounds: bbox, rings: start..rings.len() });
    }
    Ok(CanonicalRegion::from_ordered(points, rings, blocks))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Block {
    pub(crate) bounds: Box2,
    pub(crate) rings: Range<usize>,
}

/// Packed point/ring tables in the order of spec 6.3.4–5. Cloning shares all three tables.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CanonicalRegion {
    points: Arc<Vec<Point>>,
    rings: Arc<Vec<Range<usize>>>,
    blocks: Arc<Vec<Block>>,
}

/// One closed interior component. Ring point lists are open (no closing sentinel).
pub struct Component<'a> {
    pub bounds: &'a Box2,
    pub outer: &'a [Point],
    points: &'a [Point],
    holes: &'a [Range<usize>],
}

impl<'a> Component<'a> {
    pub fn holes(&self) -> impl ExactSizeIterator<Item = &'a [Point]> + '_ {
        self.holes.iter().map(|r| &self.points[r.clone()])
    }
}

impl CanonicalRegion {
    pub(crate) fn check(&self, ctx: &mut GeomContext) -> GeomResult<()> {
        ctx.points(&self.points)
    }
    pub(crate) fn rings(&self) -> impl Iterator<Item = &[Point]> {
        self.rings.iter().map(|r| &self.points[r.clone()])
    }
    pub(crate) fn separate(&self, ctx: &mut GeomContext) -> GeomResult<Vec<crate::Region>> {
        ctx.vertices(count(self.points.len()))?;
        let mut out = Vec::with_capacity(self.blocks.len());
        for block in self.blocks.iter() {
            let ranges = &self.rings[block.rings.clone()];
            let start = ranges[0].start;
            let end = ranges[ranges.len() - 1].end;
            let points = self.points[start..end].to_vec();
            let local = ranges.iter().map(|r| r.start - start..r.end - start).collect();
            let one = Self::from_ordered(
                points,
                local,
                vec![Block { bounds: block.bounds.clone(), rings: 0..ranges.len() }],
            );
            out.push(crate::Region::from_canonical(one));
        }
        Ok(out)
    }
    /// Directed edges in component, outer-then-holes, then vertex order (6.6.2).
    pub fn edges(&self) -> impl Iterator<Item = (&Point, &Point)> {
        self.rings.iter().flat_map(|range| {
            let ring = &self.points[range.clone()];
            ring.iter().zip(ring.iter().cycle().skip(1))
        })
    }

    pub fn components(&self) -> impl ExactSizeIterator<Item = Component<'_>> {
        self.blocks.iter().map(|b| {
            let rings = &self.rings[b.rings.clone()];
            Component {
                bounds: &b.bounds,
                outer: &self.points[rings[0].clone()],
                points: &self.points,
                holes: &rings[1..],
            }
        })
    }

    pub(crate) fn from_ordered(
        points: Vec<Point>,
        rings: Vec<Range<usize>>,
        blocks: Vec<Block>,
    ) -> Self {
        Self { points: Arc::new(points), rings: Arc::new(rings), blocks: Arc::new(blocks) }
    }
}

/// Linear least cyclic rotation, including ties at a repeatedly visited minimum.
pub(crate) fn least_rotation(ring: &mut [Point]) {
    let n = ring.len();
    let (mut a, mut b, mut prefix) = (0, 1, 0);
    while a < n && b < n && prefix < n {
        match ring[(a + prefix) % n].cmp(&ring[(b + prefix) % n]) {
            std::cmp::Ordering::Equal => {
                prefix += 1;
                continue;
            }
            std::cmp::Ordering::Greater => {
                a += prefix + 1;
                if a == b {
                    a += 1;
                }
            }
            std::cmp::Ordering::Less => {
                b += prefix + 1;
                if b == a {
                    b += 1;
                }
            }
        }
        prefix = 0;
    }
    ring.rotate_left(a.min(b));
}
