//! Stream closed bounding-box candidates in x order. The active range tree sorts leaves
//! by ymin and prunes whole subtrees whose maximum active ymax lies below the query.

use super::{Atom, Segments, atoms};
use crate::{GeomContext, GeomResult, Point, SegmentIntersection, intersect_segments};
use std::collections::BTreeSet;

struct Span {
    lo: usize,
    hi: usize,
    slot: usize,
}

struct InputEdge {
    start: Point,
    end: Point,
    weight: super::Weight,
}

struct ActiveIntervals {
    base: usize,
    max: Vec<usize>,
}

impl ActiveIntervals {
    fn put(&mut self, slot: usize, high: usize) {
        let mut i = self.base + slot;
        self.max[i] = high;
        while i > 1 {
            i /= 2;
            self.max[i] = self.max[2 * i].max(self.max[2 * i + 1]);
        }
    }

    fn visit(
        &self,
        i: usize,
        lo: usize,
        hi: usize,
        end: usize,
        low: usize,
        f: &mut impl FnMut(usize) -> GeomResult<()>,
    ) -> GeomResult<()> {
        if lo >= end || self.max[i] < low {
            return Ok(());
        }
        if hi - lo == 1 {
            return f(lo);
        }
        let mid = (lo + hi) / 2;
        self.visit(2 * i, lo, mid, end, low, f)?;
        self.visit(2 * i + 1, mid, hi, end, low, f)
    }
}

pub(super) fn split(ctx: &mut GeomContext, input: Segments) -> GeomResult<Vec<Atom>> {
    let n = input.len();
    ctx.scratch_items(n, 352)?;
    ctx.sort_work(n, 8)?;
    // BTreeMap order is already increasing (xmin, start y, endpoint).
    let edges: Vec<_> =
        input.into_iter().map(|((start, end), weight)| InputEdge { start, end, weight }).collect();
    let mut ys: Vec<_> = edges.iter().flat_map(|e| [&e.start.y, &e.end.y]).collect();
    ys.sort_unstable();
    ys.dedup();
    let mut spans: Vec<_> = edges
        .iter()
        .map(|edge| {
            let y = |p: &Point| ys.binary_search(&&p.y).expect("indexed endpoint") + 1;
            let (u, v) = (y(&edge.start), y(&edge.end));
            Span { lo: u.min(v), hi: u.max(v), slot: 0 }
        })
        .collect();
    let mut slots: Vec<_> = (0..n).collect();
    slots.sort_unstable_by_key(|&i| (spans[i].lo, i));
    for (slot, &i) in slots.iter().enumerate() {
        spans[i].slot = slot;
    }
    let mut ends: Vec<_> = (0..n).collect();
    ends.sort_unstable_by(|&i, &j| edges[i].end.x.cmp(&edges[j].end.x).then(i.cmp(&j)));
    let base = n.checked_next_power_of_two().ok_or_else(GeomContext::capacity_error)?;
    let mut active = ActiveIntervals {
        base,
        max: vec![0; base.checked_mul(2).ok_or_else(GeomContext::capacity_error)?],
    };
    let mut cuts = vec![BTreeSet::new(); n];
    let mut expired = 0;
    for (i, edge) in edges.iter().enumerate() {
        let (a, b) = (&edge.start, &edge.end);
        while expired < n && edges[ends[expired]].end.x < a.x {
            active.put(spans[ends[expired]].slot, 0);
            expired += 1;
        }
        let end = slots.partition_point(|&j| spans[j].lo <= spans[i].hi);
        active.visit(1, 0, base, end, spans[i].lo, &mut |slot| {
            ctx.candidate()?;
            let j = slots[slot];
            let (c, d) = (&edges[j].start, &edges[j].end);
            let mut cut = |ctx: &mut GeomContext, p: Point| -> GeomResult<()> {
                for (id, lo, hi) in [(i, a, b), (j, c, d)] {
                    if lo < &p && &p < hi && !cuts[id].contains(&p) {
                        ctx.scratch_items(1, 176)?;
                        ctx.cut_point()?;
                        cuts[id].insert(p.clone());
                    }
                }
                Ok(())
            };
            match intersect_segments(ctx, a, b, c, d)? {
                SegmentIntersection::Disjoint => Ok(()),
                SegmentIntersection::Point(p) => cut(ctx, p),
                SegmentIntersection::Overlap(lo, hi) => {
                    cut(ctx, lo)?;
                    cut(ctx, hi)
                }
            }
        })?;
        active.put(spans[i].slot, spans[i].hi);
    }
    let mut pieces = Segments::new();
    for (edge, cuts) in edges.into_iter().zip(cuts) {
        let mut a = edge.start;
        for p in cuts.into_iter().chain(std::iter::once(edge.end)) {
            let w = pieces.entry((a, p.clone())).or_default();
            w[0] += edge.weight[0];
            w[1] += edge.weight[1];
            a = p;
        }
    }
    atoms(ctx, pieces)
}
