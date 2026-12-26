//! Orthogonal boundaries keep filled area on the left. At a shared vertex the clockwise
//! successor of the reversed incoming ray stays on one interior sector (spec 6.3.4).

mod holes;

use crate::meter::count;
use crate::rect_sweep::{Edge, Vertex};
use crate::{Box2, CanonicalRegion, GeomContext, GeomResult, Point};
use crate::{buffer, canonical::Block};

struct Ring {
    points: Vec<Vertex>,
    lower: Vertex,
    upper: Vertex,
    outer: bool,
}

impl Ring {
    fn new(mut points: Vec<Vertex>) -> Self {
        let first = points[0];
        let mut lower = first;
        let mut upper = first;
        let mut start = 0;
        for (i, &p) in points.iter().enumerate() {
            lower = Vertex(lower.0.min(p.0), lower.1.min(p.1));
            upper = Vertex(upper.0.max(p.0), upper.1.max(p.1));
            if p < points[start] {
                start = i;
            }
        }
        // An orthogonal ring's lexicographic minimum has neither a west nor a south arm.
        // It can be visited only once. At this corner an outer heads east and a hole north.
        points.rotate_left(start);
        let outer = points[1].0 > points[0].0;
        Self { points, lower, upper, outer }
    }

    fn edges(&self) -> impl Iterator<Item = (Vertex, Vertex)> + '_ {
        let p = &self.points;
        p.iter().copied().zip(p.iter().copied().cycle().skip(1))
    }
}

fn direction(Edge(a, b): Edge) -> u8 {
    if a.0 < b.0 {
        0
    } else if a.1 < b.1 {
        1
    } else if a.0 > b.0 {
        2
    } else {
        3
    }
}

fn trace(ctx: &mut GeomContext, edges: &[Edge]) -> GeomResult<Vec<Ring>> {
    ctx.sort_work(edges.len(), 2)?;
    let mut outgoing = buffer::with_capacity(edges.len())?;
    outgoing.extend(0..edges.len());
    let mut incoming = buffer::with_capacity(edges.len())?;
    incoming.extend_from_slice(&outgoing);
    outgoing.sort_unstable_by_key(|&i| edges[i].0);
    incoming.sort_unstable_by_key(|&i| edges[i].1);
    // The degree balances at every vertex, so these sorted arrays group the same vertices
    // at the same offsets. Pair them once; following a ring then takes one lookup per edge.
    let mut next = buffer::filled(edges.len(), 0)?;
    let mut start = 0;
    for ins in incoming.chunk_by(|&a, &b| edges[a].1 == edges[b].1) {
        let end = start + ins.len();
        let outs = &outgoing[start..end];
        if let [one] = ins {
            next[*one] = outs[0];
        } else {
            for &id in ins {
                let reverse = (direction(edges[id]) + 2) % 4;
                next[id] = *outs
                    .iter()
                    .min_by_key(|&&i| (reverse + 4 - direction(edges[i])) % 4)
                    .expect("closed union boundary");
            }
        }
        start = end;
    }
    let mut used = buffer::filled(edges.len(), false)?;
    let mut rings = Vec::new();
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }
        let mut points = Vec::new();
        let mut id = first;
        loop {
            used[id] = true;
            buffer::push(&mut points, edges[id].0)?;
            id = next[id];
            if id == first {
                break;
            }
            debug_assert!(!used[id], "each incoming edge has a distinct clockwise successor");
        }
        buffer::push(&mut rings, Ring::new(points))?;
    }
    Ok(rings)
}

pub(crate) fn assemble(
    ctx: &mut GeomContext,
    edges: &[Edge],
    y_count: usize,
    coord: impl Fn(Vertex) -> Point,
) -> GeomResult<CanonicalRegion> {
    // Includes edge indices, ring vectors with slack, ownership lists and sorting buffers.
    ctx.scratch_items(edges.len(), 144)?;
    let rings = trace(ctx, edges)?;
    let mut outers = buffer::with_capacity(rings.len())?;
    outers.extend((0..rings.len()).filter(|&i| rings[i].outer));
    let mut holes = buffer::filled(rings.len(), Vec::new())?;
    if outers.len() != rings.len() {
        holes::assign(ctx, &rings, y_count, &mut holes)?;
    }
    ctx.sort_work(rings.len(), 2)?;
    for list in &mut holes {
        list.sort_unstable_by(|&a, &b| rings[a].points.cmp(&rings[b].points));
    }
    // Distinct outer rings cannot coincide. The final spec tie-break (holes) is vacuous here.
    outers.sort_unstable_by(|&a, &b| {
        let key = |r: &Ring| (r.lower, r.upper);
        key(&rings[a]).cmp(&key(&rings[b])).then_with(|| rings[a].points.cmp(&rings[b].points))
    });

    ctx.vertices(count(edges.len()))?;
    let mut points = buffer::with_capacity(edges.len())?;
    let mut ranges = buffer::with_capacity(rings.len())?;
    let mut blocks = buffer::with_capacity(outers.len())?;
    for outer in outers {
        let start = ranges.len();
        for &i in std::iter::once(&outer).chain(&holes[outer]) {
            let offset = points.len();
            points.extend(rings[i].points.iter().copied().map(&coord));
            ranges.push(offset..points.len());
        }
        let bounds = Box2::new(ctx, coord(rings[outer].lower), coord(rings[outer].upper))?;
        blocks.push(Block { bounds, rings: start..ranges.len() });
    }
    Ok(CanonicalRegion::from_ordered(points, ranges, blocks))
}
