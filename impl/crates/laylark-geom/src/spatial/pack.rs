//! Bottom-up sort-tile-recursive packing. Each completed level occupies a
//! contiguous range. A node's child offsets survive the sort of its own level.
use super::{PackedLayer, slot};
use crate::meter::count;
use crate::{Box2, GeomContext, GeomResult};
use laylark_num::Num;

const FANOUT: u64 = 16;

pub(super) struct Leaf<'a> {
    pub bounds: &'a Box2,
    pub ordinal: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Extent<'a> {
    x0: &'a Num,
    y0: &'a Num,
    x1: &'a Num,
    y1: &'a Num,
}

pub(super) struct Node<'a> {
    pub bounds: Extent<'a>,
    pub first: u64,
    pub len: u64,
}

impl<'a> Extent<'a> {
    pub(super) fn of(b: &'a Box2) -> Self {
        Self { x0: b.x0(), y0: b.y0(), x1: b.x1(), y1: b.y1() }
    }

    pub(super) fn hits(self, w: &Box2) -> bool {
        self.x0 <= w.x1() && self.x1 >= w.x0() && self.y0 <= w.y1() && self.y1 >= w.y0()
    }

    fn union(self, b: Self) -> Self {
        Self {
            x0: self.x0.min(b.x0),
            y0: self.y0.min(b.y0),
            x1: self.x1.max(b.x1),
            y1: self.y1.max(b.y1),
        }
    }
}

pub(super) fn node_counts(known: u64) -> (u64, u64) {
    let leaves = known.div_ceil(FANOUT);
    let (mut level, mut total) = (leaves, leaves);
    while level > 1 {
        level = level.div_ceil(FANOUT);
        total += level;
    }
    (leaves, total)
}

// Sort in place, using the source ordinal for entries and canonical first-child
// offsets for nodes. Ties left after this key are indistinguishable duplicates.
fn tiles<'a, T>(
    ctx: &mut GeomContext,
    level: &mut [T],
    key: impl Fn(&T) -> (Extent<'a>, u64),
) -> GeomResult<()> {
    let groups = count(level.len()).div_ceil(FANOUT);
    if groups <= 1 {
        return Ok(());
    }
    let columns = (groups - 1).isqrt() + 1;
    let per_column = groups.div_ceil(columns) * FANOUT;
    ctx.sort_work(level.len(), 1)?;
    level.sort_unstable_by_key(|v| {
        let (b, id) = key(v);
        (b.x0, b.y0, b.x1, b.y1, id)
    });
    for tile in level.chunks_mut(slot(per_column)?) {
        ctx.sort_work(tile.len(), 1)?;
        tile.sort_unstable_by_key(|v| {
            let (b, id) = key(v);
            (b.y0, b.x0, b.y1, b.x1, id)
        });
    }
    Ok(())
}

impl<'a> PackedLayer<'a> {
    pub(super) fn pack(&mut self, ctx: &mut GeomContext) -> GeomResult<()> {
        tiles(ctx, &mut self.known, |entry| (Extent::of(entry.bounds), entry.ordinal))?;
        ctx.work(count(self.known.len()))?;
        let mut first = 0u64;
        for group in self.known.chunks(slot(FANOUT)?) {
            let bounds = group
                .iter()
                .map(|e| Extent::of(e.bounds))
                .reduce(Extent::union)
                .expect("nonempty leaf");
            let len = count(group.len());
            self.nodes.push(Node { bounds, first, len });
            first += len;
        }
        let mut base = 0u64;
        while count(self.nodes.len()) - base > 1 {
            let end = count(self.nodes.len());
            tiles(ctx, &mut self.nodes[slot(base)?..], |n| (n.bounds, n.first))?;
            ctx.work(end - base)?;
            let mut first = base;
            while first < end {
                let len = (end - first).min(FANOUT);
                let bounds = self.nodes[slot(first)?..slot(first + len)?]
                    .iter()
                    .map(|n| n.bounds)
                    .reduce(Extent::union)
                    .expect("nonempty parent");
                self.nodes.push(Node { bounds, first, len });
                first += len;
            }
            base = end;
        }
        Ok(())
    }
}
