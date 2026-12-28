//! Orthogonal union on exact coordinate ranks. Each pass emits just the changes in the
//! covered cross-section; a second, transposed pass supplies the other boundary direction.

mod cover;

use laylark_num::Num;

use crate::meter::count;
use crate::{Box2, CanonicalRegion, GeomContext, GeomResult, Point};
use crate::{buffer, contour};
use cover::{BiCoverTree, CoverTree};
pub(crate) use cover::BinaryOp;

#[derive(Default)]
pub(crate) struct OrthogonalInputs<'a> {
    pub(crate) boxes: Vec<&'a Box2>,
    pub(crate) regions: Vec<&'a CanonicalRegion>,
}

#[derive(Clone, Copy)]
struct BiEvent {
    at: usize,
    lo: usize,
    hi: usize,
    da: i64,
    db: i64,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Vertex(pub usize, pub usize);

#[derive(Clone, Copy, Debug)]
pub(crate) struct Edge(pub Vertex, pub Vertex);

#[derive(Clone, Copy)]
struct Event {
    at: usize,
    lo: usize,
    hi: usize,
    delta: i64,
}

pub(crate) fn run(ctx: &mut GeomContext, boxes: &[&Box2]) -> GeomResult<CanonicalRegion> {
    let mut integral = true;
    for b in boxes {
        ctx.point(b.lower_left())?;
        ctx.point(b.upper_right())?;
        integral &= [b.x0(), b.x1(), b.y0(), b.y1()].iter().all(|v| v.to_i64().is_some());
    }
    if integral {
        prepare(ctx, boxes, |n| n.to_i64().expect("integer coordinates"))
    } else {
        prepare(ctx, boxes, Num::clone)
    }
}

pub(crate) fn run_orthogonal(
    ctx: &mut GeomContext,
    input: &OrthogonalInputs<'_>,
) -> GeomResult<CanonicalRegion> {
    let empty = OrthogonalInputs::default();
    binary(ctx, input, &empty, BinaryOp::Union)
}

pub(crate) fn binary(
    ctx: &mut GeomContext,
    a: &OrthogonalInputs<'_>,
    b: &OrthogonalInputs<'_>,
    op: BinaryOp,
) -> GeomResult<CanonicalRegion> {
    let mut integral = true;
    for side in [a, b] {
        for bx in &side.boxes {
            ctx.point(bx.lower_left())?;
            ctx.point(bx.upper_right())?;
            integral &= [bx.x0(), bx.x1(), bx.y0(), bx.y1()].iter().all(|v| v.to_i64().is_some());
        }
        for c in &side.regions {
            c.check(ctx)?;
            if integral {
                for p in c.rings().flatten() {
                    if p.x.to_i64().is_none() || p.y.to_i64().is_none() {
                        integral = false;
                        break;
                    }
                }
            }
        }
    }
    if integral {
        prepare_binary(ctx, a, b, op, |n| n.to_i64().expect("integer coordinates"))
    } else {
        prepare_binary(ctx, a, b, op, Num::clone)
    }
}

fn prepare_binary<T: Clone + Ord + Into<Num>>(
    ctx: &mut GeomContext,
    a: &OrthogonalInputs<'_>,
    b: &OrthogonalInputs<'_>,
    op: BinaryOp,
    value: fn(&Num) -> T,
) -> GeomResult<CanonicalRegion> {
    let mut total_pts = 0usize;
    let mut total_events = 0usize;
    for side in [a, b] {
        total_pts = total_pts
            .checked_add(side.boxes.len().checked_mul(2).ok_or_else(GeomContext::capacity_error)?)
            .ok_or_else(GeomContext::capacity_error)?;
        total_events = total_events
            .checked_add(side.boxes.len().checked_mul(2).ok_or_else(GeomContext::capacity_error)?)
            .ok_or_else(GeomContext::capacity_error)?;
        for c in &side.regions {
            let n = c.rings().map(|r| r.len()).sum::<usize>();
            total_pts = total_pts.checked_add(n).ok_or_else(GeomContext::capacity_error)?;
            total_events = total_events.checked_add(n).ok_or_else(GeomContext::capacity_error)?;
        }
    }
    if total_pts == 0 {
        return Ok(CanonicalRegion::default());
    }
    ctx.scratch_items(total_pts, 32)?;
    ctx.sort_work(total_pts, 2)?;
    let mut xs = buffer::with_capacity(total_pts)?;
    let mut ys = buffer::with_capacity(total_pts)?;
    for side in [a, b] {
        for bx in &side.boxes {
            xs.extend([value(bx.x0()), value(bx.x1())]);
            ys.extend([value(bx.y0()), value(bx.y1())]);
        }
        for c in &side.regions {
            for p in c.rings().flatten() {
                xs.push(value(&p.x));
                ys.push(value(&p.y));
            }
        }
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    if xs.len() < 2 || ys.len() < 2 {
        return Ok(CanonicalRegion::default());
    }
    let idx = |axis: &[T], v: &Num| axis.binary_search(&value(v)).expect("indexed endpoint");
    ctx.scratch_items(total_events, 128)?;
    ctx.scratch_items(xs.len().max(ys.len()), 192)?;
    let mut v_events = Vec::new();
    let mut h_events = Vec::new();
    v_events.try_reserve(total_events).map_err(|_| GeomContext::capacity_error())?;
    h_events.try_reserve(total_events).map_err(|_| GeomContext::capacity_error())?;
    for (is_b, side) in [(false, a), (true, b)] {
        let make = |at, lo, hi, d| {
            if is_b {
                BiEvent { at, lo, hi, da: 0, db: d }
            } else {
                BiEvent { at, lo, hi, da: d, db: 0 }
            }
        };
        for bx in &side.boxes {
            let x0 = idx(&xs, bx.x0());
            let y0 = idx(&ys, bx.y0());
            let x1 = idx(&xs, bx.x1());
            let y1 = idx(&ys, bx.y1());
            if x0 < x1 && y0 < y1 {
                v_events.push(make(x0, y0, y1, 1));
                v_events.push(make(x1, y0, y1, -1));
                h_events.push(make(y0, x0, x1, 1));
                h_events.push(make(y1, x0, x1, -1));
            }
        }
        for c in &side.regions {
            for (p, q) in c.edges() {
                if p.x == q.x {
                    let x = idx(&xs, &p.x);
                    let yp = idx(&ys, &p.y);
                    let yq = idx(&ys, &q.y);
                    if yp > yq {
                        v_events.push(make(x, yq, yp, 1));
                    } else if yp < yq {
                        v_events.push(make(x, yp, yq, -1));
                    }
                } else {
                    debug_assert!(p.y == q.y, "orthogonal edge");
                    let y = idx(&ys, &p.y);
                    let xp = idx(&xs, &p.x);
                    let xq = idx(&xs, &q.x);
                    if xp < xq {
                        h_events.push(make(y, xp, xq, 1));
                    } else if xp > xq {
                        h_events.push(make(y, xq, xp, -1));
                    }
                }
            }
        }
    }
    let mut edges = Vec::new();
    sweep_binary(ctx, v_events, ys.len(), false, op, &mut edges)?;
    sweep_binary(ctx, h_events, xs.len(), true, op, &mut edges)?;
    if edges.is_empty() {
        return Ok(CanonicalRegion::default());
    }
    contour::assemble(ctx, &edges, ys.len(), |v| {
        Point::new(xs[v.0].clone().into(), ys[v.1].clone().into())
    })
}

fn sweep_binary(
    ctx: &mut GeomContext,
    mut events: Vec<BiEvent>,
    transverse: usize,
    transpose: bool,
    op: BinaryOp,
    edges: &mut Vec<Edge>,
) -> GeomResult<()> {
    if events.is_empty() {
        return Ok(());
    }
    ctx.rect_events(count(events.len()))?;
    ctx.sort_work(events.len(), 1)?;
    events.sort_unstable_by_key(|e| e.at);
    let mut tree = BiCoverTree::new(transverse - 1, op)?;
    let mut changes: Vec<(usize, i64, i64)> = Vec::new();
    for group in events.chunk_by(|a, b| a.at == b.at) {
        let at = group[0].at;
        changes.clear();
        changes.try_reserve(2 * group.len()).map_err(|_| GeomContext::capacity_error())?;
        for e in group {
            changes.extend([(e.lo, e.da, e.db), (e.hi, -e.da, -e.db)]);
        }
        ctx.sort_work(changes.len(), 1)?;
        changes.sort_unstable_by_key(|change| change.0);
        let mut boundary = Line { at, transpose, start: edges.len(), edges };
        let mut lo = changes[0].0;
        let mut da = 0_i64;
        let mut db = 0_i64;
        for entries in changes.chunk_by(|a, b| a.0 == b.0) {
            let hi = entries[0].0;
            if lo < hi && (da != 0 || db != 0) {
                tree.update(ctx, lo, hi, da, db, &mut boundary)?;
            }
            for item in entries {
                da += item.1;
                db += item.2;
            }
            lo = hi;
        }
    }
    Ok(())
}

fn prepare<T: Clone + Ord + Into<Num>>(
    ctx: &mut GeomContext,
    boxes: &[&Box2],
    value: fn(&Num) -> T,
) -> GeomResult<CanonicalRegion> {
    let n = boxes.len();
    let endpoints = n.checked_mul(2).ok_or_else(GeomContext::capacity_error)?;
    // Two exact coordinate dictionaries; charge the larger Num representation on both targets.
    ctx.scratch_items(endpoints, 32)?;
    ctx.scratch_items(n, 32)?;
    ctx.sort_work(endpoints, 2)?;
    let mut xs = buffer::with_capacity(endpoints)?;
    let mut ys = buffer::with_capacity(endpoints)?;
    for b in boxes {
        xs.extend([value(b.x0()), value(b.x1())]);
        ys.extend([value(b.y0()), value(b.y1())]);
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    ctx.sort_work(endpoints, 2)?;
    let mut ranked = buffer::with_capacity(n)?;
    for b in boxes {
        let index = |axis: &[T], v: &Num| axis.binary_search(&value(v)).expect("indexed endpoint");
        ranked.push([
            index(&xs, b.x0()),
            index(&ys, b.y0()),
            index(&xs, b.x1()),
            index(&ys, b.y1()),
        ]);
    }
    // Keep the same edge vector through both passes. Temporary sweep arrays have a bounded
    // per-input reservation; the edge buffer grows on demand for output-sensitive workloads.
    ctx.scratch_items(endpoints, 64)?;
    ctx.scratch_items(xs.len().max(ys.len()), 96)?;
    let mut edges = Vec::new();
    sweep(ctx, &ranked, ys.len(), false, &mut edges)?;
    sweep(ctx, &ranked, xs.len(), true, &mut edges)?;
    contour::assemble(ctx, &edges, ys.len(), |v| {
        Point::new(xs[v.0].clone().into(), ys[v.1].clone().into())
    })
}

fn sweep(
    ctx: &mut GeomContext,
    rects: &[[usize; 4]],
    transverse: usize,
    transpose: bool,
    edges: &mut Vec<Edge>,
) -> GeomResult<()> {
    ctx.rect_events(count(2 * rects.len()))?;
    let mut events = Vec::new();
    events.try_reserve_exact(2 * rects.len()).map_err(|_| GeomContext::capacity_error())?;
    for &[x0, y0, x1, y1] in rects {
        let (a, b, lo, hi) = if transpose { (y0, y1, x0, x1) } else { (x0, x1, y0, y1) };
        events.push(Event { at: a, lo, hi, delta: 1 });
        events.push(Event { at: b, lo, hi, delta: -1 });
    }
    ctx.sort_work(events.len(), 1)?;
    events.sort_unstable_by_key(|e| e.at);
    let mut tree = CoverTree::new(transverse - 1)?;
    let mut changes = Vec::new();
    for group in events.chunk_by(|a, b| a.at == b.at) {
        let at = group[0].at;
        changes.clear();
        changes.try_reserve(2 * group.len()).map_err(|_| GeomContext::capacity_error())?;
        for e in group {
            changes.extend([(e.lo, e.delta), (e.hi, -e.delta)]);
        }
        ctx.sort_work(changes.len(), 1)?;
        changes.sort_unstable_by_key(|change| change.0);
        let mut boundary = Line { at, transpose, start: edges.len(), edges };
        let mut lo = changes[0].0;
        let mut delta = 0;
        for entries in changes.chunk_by(|a, b| a.0 == b.0) {
            let hi = entries[0].0;
            if lo < hi && delta != 0 {
                tree.update(ctx, lo, hi, delta, &mut boundary)?;
            }
            delta += entries.iter().map(|item| item.1).sum::<i64>();
            lo = hi;
        }
    }
    Ok(())
}

struct Line<'a> {
    at: usize,
    transpose: bool,
    start: usize,
    edges: &'a mut Vec<Edge>,
}

impl Line<'_> {
    /// Called in increasing transverse order. Coalesce runs even across net-delta changes.
    fn emit(&mut self, ctx: &mut GeomContext, lo: usize, hi: usize, enter: bool) -> GeomResult<()> {
        let vertex = |i| if self.transpose { Vertex(i, self.at) } else { Vertex(self.at, i) };
        let (a, b) = (vertex(lo), vertex(hi));
        let forward = self.transpose == enter;
        if let Some(last) = self.edges[self.start..].last_mut() {
            if forward && last.1 == a {
                last.1 = b;
                return Ok(());
            }
            if !forward && last.0 == a {
                last.0 = b;
                return Ok(());
            }
        }
        // Charge fixed 8, 16, 32, ... logical capacities on every allocator.
        let len = self.edges.len();
        if len == 0 || (len >= 8 && len.is_power_of_two()) {
            let extra = len.max(8);
            ctx.scratch_items(extra, 32)?;
            self.edges.try_reserve_exact(extra).map_err(|_| GeomContext::capacity_error())?;
        }
        self.edges.push(if forward { Edge(a, b) } else { Edge(b, a) });
        Ok(())
    }
}
