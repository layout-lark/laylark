//! laylark-proto-keyhole/1 (6.7). All indices refer to the current open walk.
mod visible;

use crate::{
    Component, GeomContext, GeomError, GeomResult, Point, Region, exact::dot_wide as dot,
    exact::signed_double_area_wide as signed_double_area,
};
use crate::{buffer, meter::count};
use laylark_num::Num;
use visible::{blocked, in_wedge, winding_mid};

pub(crate) fn visit<E: From<GeomError>>(
    region: &Region,
    ctx: &mut GeomContext,
    limit: usize,
    mut emit: impl FnMut(&[Point]) -> Result<(), E>,
) -> Result<(), E> {
    let contours = region.contours(ctx)?;
    for component in contours.components() {
        // The inner Result preserves the consumer's error while releasing this scratch scope.
        ctx.with_scratch(0, |ctx| {
            if component.holes().len() == 0 && component.outer.len() < limit {
                let len = component.outer.len() + 1;
                ctx.scratch_items(len, 32)?;
                ctx.vertices(count(len))?;
                ctx.work(count(len))?;
                let mut xy = buffer::with_capacity(len)?;
                xy.extend_from_slice(component.outer);
                xy.push(xy[0].clone());
                return Ok(emit(&xy));
            }
            let n = component.holes().try_fold(component.outer.len(), |n, hole| {
                n.checked_add(hole.len())
                    .and_then(|s| s.checked_add(2))
                    .ok_or_else(GeomContext::capacity_error)
            })?;
            // All bridge excursions have a known length. If the walk already fits,
            // its single closure is known too. Admit these slots before finding a bridge.
            let fits = n < limit;
            ctx.vertices(count(n) + u64::from(fits))?;
            // The frontier of diagonal subwalks adds two slots per cut (at most n-3).
            // Account also for the source during copying, hole references and stack headers.
            ctx.scratch_items(n, 384)?;
            let mut polygon = bridge(ctx, component, n)?;
            if fits {
                ctx.work(1)?;
                polygon.push(polygon[0].clone());
                return Ok(emit(&polygon));
            }
            Ok(cut(ctx, polygon, limit, &mut emit))
        })??;
    }
    Ok(())
}

fn bridge(
    ctx: &mut GeomContext,
    component: Component<'_>,
    capacity: usize,
) -> GeomResult<Vec<Point>> {
    if component.holes().len() == 0 {
        let mut poly = buffer::with_capacity(
            capacity.checked_add(1).ok_or_else(GeomContext::capacity_error)?,
        )?;
        poly.extend_from_slice(component.outer);
        return Ok(poly);
    }
    if let Some(poly) = bridge_int(ctx, &component, capacity)? {
        return Ok(poly);
    }
    bridge_exact(ctx, component, capacity)
}

fn bridge_exact(
    ctx: &mut GeomContext,
    component: Component<'_>,
    capacity: usize,
) -> GeomResult<Vec<Point>> {
    let mut poly =
        buffer::with_capacity(capacity.checked_add(1).ok_or_else(GeomContext::capacity_error)?)?;
    poly.extend_from_slice(component.outer);
    let mut rest = buffer::with_capacity(component.holes().len())?;
    rest.extend(component.holes());
    while !rest.is_empty() {
        let mut choice = None;
        for (hi, &hole) in rest.iter().enumerate() {
            if let Some((ih, iv)) = best_bridge(ctx, hole, &poly, &rest)? {
                choice = Some((hi, ih, iv));
                break;
            }
        }
        let (hi, ih, iv) = choice.ok_or(GeomError::SplitterInvariant("no visible hole bridge"))?;
        ctx.work(count(rest.len() - hi))?;
        let hole = rest.remove(hi);
        ctx.work(count(poly.len() - iv) + count(hole.len()))?;
        // Append the excursion and rotate it into place immediately after the chosen visit.
        let old = poly.len();
        poly.extend_from_slice(&hole[ih..]);
        poly.extend_from_slice(&hole[..=ih]);
        poly.push(poly[iv].clone());
        poly[iv + 1..].rotate_left(old - iv - 1);
    }
    Ok(poly)
}

fn best_bridge(
    ctx: &mut GeomContext,
    hole: &[Point],
    poly: &[Point],
    rest: &[&[Point]],
) -> GeomResult<Option<(usize, usize)>> {
    // Visit in tie-break order; the first equally short admissible pair wins.
    let mut best: Option<(Num, usize, usize)> = None;
    for (ih, h) in hole.iter().enumerate() {
        for (iv, v) in poly.iter().enumerate() {
            ctx.work(1)?;
            if h == v {
                continue;
            }
            let d = dot(ctx, h, v, v)?;
            if best.as_ref().is_some_and(|(old, _, _)| *old <= d)
                || !in_wedge(ctx, poly, iv, h)?
                || !in_wedge(ctx, hole, ih, v)?
            {
                continue;
            }
            let rings = std::iter::once(poly).chain(rest.iter().copied());
            if blocked(ctx, h, v, rings)? {
                continue;
            }
            if winding_mid(ctx, h, v, poly)? == 0 {
                continue;
            }
            let mut in_hole = false;
            for ring in rest {
                if winding_mid(ctx, h, v, ring)? != 0 {
                    in_hole = true;
                    break;
                }
            }
            if !in_hole {
                best = Some((d, ih, iv));
            }
        }
    }
    Ok(best.map(|(_, ih, iv)| (ih, iv)))
}

const BRIDGE_INT_LIMIT: u128 = 1_u128 << 58;

#[inline]
fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

#[inline]
fn scale_coord(n: &Num, scale: u128) -> Option<i64> {
    let (num, den) = n.small_parts()?;
    let factor = scale / u128::from(den);
    let val = i128::from(num).checked_mul(i128::try_from(factor).ok()?)?;
    if val.unsigned_abs() <= BRIDGE_INT_LIMIT { i64::try_from(val).ok() } else { None }
}

#[inline]
fn cross_i128(a: [i64; 2], b: [i64; 2], c: [i64; 2]) -> i128 {
    (i128::from(b[0]) - i128::from(a[0])) * (i128::from(c[1]) - i128::from(a[1]))
        - (i128::from(b[1]) - i128::from(a[1])) * (i128::from(c[0]) - i128::from(a[0]))
}

#[inline]
fn dist2_u128(a: [i64; 2], b: [i64; 2]) -> u128 {
    let dx = (i128::from(b[0]) - i128::from(a[0])).unsigned_abs();
    let dy = (i128::from(b[1]) - i128::from(a[1])).unsigned_abs();
    dx * dx + dy * dy
}

#[inline]
fn in_wedge_i64(prev: [i64; 2], a: [i64; 2], next: [i64; 2], b: [i64; 2]) -> bool {
    let convex = cross_i128(a, next, prev) > 0;
    let after_next = cross_i128(a, next, b) > 0;
    let before_prev = cross_i128(a, b, prev) > 0;
    if convex { after_next && before_prev } else { after_next || before_prev }
}

/// Exact zero-division blocking predicate matching `visible::blocked` on integer coordinates
/// within `-(1<<58)..=(1<<58)`.
#[inline]
fn edge_blocks_i64(h: [i64; 2], v: [i64; 2], a: [i64; 2], b: [i64; 2]) -> bool {
    if a[0].max(b[0]) < h[0].min(v[0])
        || a[0].min(b[0]) > h[0].max(v[0])
        || a[1].max(b[1]) < h[1].min(v[1])
        || a[1].min(b[1]) > h[1].max(v[1])
    {
        return false;
    }
    let o1 = cross_i128(h, v, a).signum();
    let o2 = cross_i128(h, v, b).signum();
    if o1 == 0 && o2 == 0 {
        // Collinear and bbox-overlapping: blocked iff overlap is more than one shared endpoint.
        let (h0, h1, a0, a1) = if h[0] != v[0] {
            (h[0].min(v[0]), h[0].max(v[0]), a[0].min(b[0]), a[0].max(b[0]))
        } else {
            (h[1].min(v[1]), h[1].max(v[1]), a[1].min(b[1]), a[1].max(b[1]))
        };
        let lo = h0.max(a0);
        let hi = h1.min(a1);
        if lo < hi {
            return true;
        }
        // Meet at a single point: allowed only if it is an endpoint of both segments.
        return !(h == a || h == b || v == a || v == b);
    }
    if (o1 > 0 && o2 > 0) || (o1 < 0 && o2 < 0) {
        return false;
    }
    let o3 = cross_i128(a, b, h).signum();
    let o4 = cross_i128(a, b, v).signum();
    if (o3 > 0 && o4 > 0) || (o3 < 0 && o4 < 0) {
        return false;
    }
    // Non-collinear intersecting at a unique point: allowed iff shared endpoint.
    !(h == a || h == b || v == a || v == b)
}

#[inline]
fn winding_mid_edges(mx2: i128, my2: i128, edges: &[([i64; 2], [i64; 2])]) -> i64 {
    let mut w = 0_i64;
    for &(a, b) in edges {
        let ay2 = i128::from(a[1]) * 2;
        let by2 = i128::from(b[1]) * 2;
        if ay2 <= my2 && my2 < by2 {
            let c = (i128::from(b[0]) - i128::from(a[0])) * (my2 - ay2)
                - (i128::from(b[1]) - i128::from(a[1])) * (mx2 - i128::from(a[0]) * 2);
            if c > 0 {
                w += 1;
            }
        } else if by2 <= my2 && my2 < ay2 {
            let c = (i128::from(b[0]) - i128::from(a[0])) * (my2 - ay2)
                - (i128::from(b[1]) - i128::from(a[1])) * (mx2 - i128::from(a[0]) * 2);
            if c < 0 {
                w -= 1;
            }
        }
    }
    w
}

#[inline]
fn winding_mid_indexed(
    mx2: i128,
    my2: i128,
    edges: &[([i64; 2], [i64; 2])],
    indices: &[u32],
) -> i64 {
    let mut w = 0_i64;
    for &eid in indices {
        let (a, b) = edges[eid as usize];
        let ay2 = i128::from(a[1]) * 2;
        let by2 = i128::from(b[1]) * 2;
        if ay2 <= my2 && my2 < by2 {
            let c = (i128::from(b[0]) - i128::from(a[0])) * (my2 - ay2)
                - (i128::from(b[1]) - i128::from(a[1])) * (mx2 - i128::from(a[0]) * 2);
            if c > 0 {
                w += 1;
            }
        } else if by2 <= my2 && my2 < ay2 {
            let c = (i128::from(b[0]) - i128::from(a[0])) * (my2 - ay2)
                - (i128::from(b[1]) - i128::from(a[1])) * (mx2 - i128::from(a[0]) * 2);
            if c < 0 {
                w -= 1;
            }
        }
    }
    w
}

struct WalkNode {
    pt: [i64; 2],
    orig: Point,
    prev: usize,
    next: usize,
    walk_pos: usize,
}

struct ScaledHole<'a> {
    orig: &'a [Point],
    pts: Vec<[i64; 2]>,
    edges: Vec<([i64; 2], [i64; 2])>,
    bbox: [i64; 4],
}

struct EdgeIndex {
    min_y: i128,
    band_h: u128,
    edges: Vec<([i64; 2], [i64; 2])>,
    buckets: Vec<Vec<u32>>,
    seen: Vec<u32>,
    stamp: u32,
}

impl EdgeIndex {
    fn new(min_y: i64, max_y: i64, bands: usize) -> GeomResult<Self> {
        let span_y = (i128::from(max_y) - i128::from(min_y)).unsigned_abs();
        let band_h = span_y / (bands as u128) + 1;
        let mut buckets = Vec::new();
        buckets.try_reserve_exact(bands).map_err(|_| GeomContext::capacity_error())?;
        buckets.resize_with(bands, Vec::new);
        Ok(Self {
            min_y: i128::from(min_y),
            band_h,
            edges: Vec::new(),
            buckets,
            seen: Vec::new(),
            stamp: 0,
        })
    }

    #[inline]
    fn band(&self, y: i64) -> usize {
        ((i128::from(y) - self.min_y).unsigned_abs() / self.band_h) as usize
    }

    fn insert_raw(&mut self, a: [i64; 2], b: [i64; 2]) -> GeomResult<()> {
        let id = u32::try_from(self.edges.len()).map_err(|_| GeomContext::capacity_error())?;
        buffer::push(&mut self.edges, (a, b))?;
        buffer::push(&mut self.seen, 0)?;
        let b0 = self.band(a[1].min(b[1]));
        let b1 = self.band(a[1].max(b[1]));
        for bucket in &mut self.buckets[b0..=b1] {
            buffer::push(bucket, id)?;
        }
        Ok(())
    }

    fn insert(&mut self, ctx: &mut GeomContext, a: [i64; 2], b: [i64; 2]) -> GeomResult<()> {
        let b0 = self.band(a[1].min(b[1]));
        let b1 = self.band(a[1].max(b[1]));
        ctx.scratch_items(b1 - b0 + 1, 4)?;
        self.insert_raw(a, b)
    }

    fn blocked(&mut self, ctx: &mut GeomContext, h: [i64; 2], v: [i64; 2]) -> GeomResult<bool> {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen.fill(0);
            self.stamp = 1;
        }
        let stamp = self.stamp;
        let b0 = self.band(h[1].min(v[1]));
        let b1 = self.band(h[1].max(v[1]));
        let mut tested = 0_u64;
        for bucket in &self.buckets[b0..=b1] {
            for &eid in bucket {
                let idx = eid as usize;
                if self.seen[idx] == stamp {
                    continue;
                }
                self.seen[idx] = stamp;
                tested += 1;
                let (a, b) = self.edges[idx];
                if edge_blocks_i64(h, v, a, b) {
                    ctx.work(tested)?;
                    return Ok(true);
                }
            }
        }
        ctx.work(tested.max(1))?;
        Ok(false)
    }
}

struct WindingIndex {
    min_y: i128,
    max_y: i128,
    band_h: u128,
    outer_edges: Vec<([i64; 2], [i64; 2])>,
    outer_bands: Vec<Vec<u32>>,
    hole_bands: Vec<Vec<usize>>,
}

impl WindingIndex {
    fn new(
        ctx: &mut GeomContext,
        min_y: i64,
        max_y: i64,
        bands: usize,
        outer: &[[i64; 2]],
        holes: &[ScaledHole<'_>],
    ) -> GeomResult<Self> {
        let span_y = (i128::from(max_y) - i128::from(min_y)).unsigned_abs();
        let band_h = span_y / (bands as u128) + 1;
        let band = |y: i64| ((i128::from(y) - i128::from(min_y)).unsigned_abs() / band_h) as usize;
        let mut outer_edge_count = 0_usize;
        let mut outer_entries = 0_usize;
        for i in 0..outer.len() {
            let a = outer[i];
            let b = outer[(i + 1) % outer.len()];
            if a[1] == b[1] {
                continue;
            }
            outer_edge_count += 1;
            let b0 = band(a[1].min(b[1]));
            let b1 = band(a[1].max(b[1]));
            outer_entries = outer_entries
                .checked_add(b1 - b0 + 1)
                .ok_or_else(GeomContext::capacity_error)?;
        }
        let mut hole_entries = 0_usize;
        for hole in holes {
            let b0 = band(hole.bbox[1]);
            let b1 = band(hole.bbox[3]);
            hole_entries = hole_entries
                .checked_add(b1 - b0 + 1)
                .ok_or_else(GeomContext::capacity_error)?;
        }
        ctx.scratch_items(outer_entries, 4)?;
        ctx.scratch_items(hole_entries, 8)?;
        let mut outer_edges = buffer::with_capacity(outer_edge_count)?;
        let mut outer_bands = Vec::new();
        outer_bands.try_reserve_exact(bands).map_err(|_| GeomContext::capacity_error())?;
        outer_bands.resize_with(bands, Vec::new);
        for i in 0..outer.len() {
            let a = outer[i];
            let b = outer[(i + 1) % outer.len()];
            if a[1] == b[1] {
                continue;
            }
            let id = u32::try_from(outer_edges.len()).map_err(|_| GeomContext::capacity_error())?;
            outer_edges.push((a, b));
            let b0 = band(a[1].min(b[1]));
            let b1 = band(a[1].max(b[1]));
            for bucket in &mut outer_bands[b0..=b1] {
                buffer::push(bucket, id)?;
            }
        }
        let mut hole_bands = Vec::new();
        hole_bands.try_reserve_exact(bands).map_err(|_| GeomContext::capacity_error())?;
        hole_bands.resize_with(bands, Vec::new);
        for (hi, hole) in holes.iter().enumerate() {
            let b0 = band(hole.bbox[1]);
            let b1 = band(hole.bbox[3]);
            for bucket in &mut hole_bands[b0..=b1] {
                buffer::push(bucket, hi)?;
            }
        }
        Ok(Self {
            min_y: i128::from(min_y),
            max_y: i128::from(max_y),
            band_h,
            outer_edges,
            outer_bands,
            hole_bands,
        })
    }

    fn is_interior_mid(&self, h: [i64; 2], v: [i64; 2], holes: &[ScaledHole<'_>]) -> bool {
        let mx2 = i128::from(h[0]) + i128::from(v[0]);
        let my2 = i128::from(h[1]) + i128::from(v[1]);
        let my_floor = my2.div_euclid(2);
        if my_floor < self.min_y || my_floor > self.max_y {
            return false;
        }
        let b = ((my_floor - self.min_y).unsigned_abs() / self.band_h) as usize;
        if winding_mid_indexed(mx2, my2, &self.outer_edges, &self.outer_bands[b]) == 0 {
            return false;
        }
        for &hi in &self.hole_bands[b] {
            let hole = &holes[hi];
            if i128::from(hole.bbox[0]) * 2 <= mx2
                && mx2 <= i128::from(hole.bbox[2]) * 2
                && i128::from(hole.bbox[1]) * 2 <= my2
                && my2 < i128::from(hole.bbox[3]) * 2
                && winding_mid_edges(mx2, my2, &hole.edges) != 0
            {
                return false;
            }
        }
        true
    }
}

struct VertexGrid {
    min_x: i128,
    max_x: i128,
    min_y: i128,
    max_y: i128,
    cell_w: u128,
    cell_h: u128,
    g: usize,
    cells: Vec<Vec<usize>>,
}

impl VertexGrid {
    fn new(min_x: i64, max_x: i64, min_y: i64, max_y: i64, g: usize) -> GeomResult<Self> {
        let span_x = (i128::from(max_x) - i128::from(min_x)).unsigned_abs();
        let span_y = (i128::from(max_y) - i128::from(min_y)).unsigned_abs();
        let cell_w = span_x / (g as u128) + 1;
        let cell_h = span_y / (g as u128) + 1;
        let mut cells = Vec::new();
        cells.try_reserve_exact(g * g).map_err(|_| GeomContext::capacity_error())?;
        cells.resize_with(g * g, Vec::new);
        Ok(Self {
            min_x: i128::from(min_x),
            max_x: i128::from(max_x),
            min_y: i128::from(min_y),
            max_y: i128::from(max_y),
            cell_w,
            cell_h,
            g,
            cells,
        })
    }

    #[inline]
    fn cell_of(&self, p: [i64; 2]) -> (usize, usize) {
        let cx = ((i128::from(p[0]) - self.min_x).unsigned_abs() / self.cell_w) as usize;
        let cy = ((i128::from(p[1]) - self.min_y).unsigned_abs() / self.cell_h) as usize;
        (cx, cy)
    }

    fn insert(&mut self, p: [i64; 2], node_id: usize) -> GeomResult<()> {
        let (cx, cy) = self.cell_of(p);
        buffer::push(&mut self.cells[cy * self.g + cx], node_id)
    }

    #[inline]
    fn cell_min_d2(&self, h: [i64; 2], cx: usize, cy: usize) -> u128 {
        let hx = i128::from(h[0]);
        let hy = i128::from(h[1]);
        let cw = self.cell_w.cast_signed();
        let x_lo = self.min_x + (cx as i128) * cw;
        let x_hi = (x_lo + cw - 1).min(self.max_x);
        let dx = if hx < x_lo {
            (x_lo - hx).unsigned_abs()
        } else if hx > x_hi {
            (hx - x_hi).unsigned_abs()
        } else {
            0
        };
        let ch = self.cell_h.cast_signed();
        let y_lo = self.min_y + (cy as i128) * ch;
        let y_hi = (y_lo + ch - 1).min(self.max_y);
        let dy = if hy < y_lo {
            (y_lo - hy).unsigned_abs()
        } else if hy > y_hi {
            (hy - y_hi).unsigned_abs()
        } else {
            0
        };
        dx * dx + dy * dy
    }
}

struct BridgeState {
    nodes: Vec<WalkNode>,
    walk_pos_dirty: bool,
    vgrid: VertexGrid,
    edges: EdgeIndex,
    winding: WindingIndex,
}

impl BridgeState {
    fn ensure_walk_pos(&mut self) {
        if !self.walk_pos_dirty {
            return;
        }
        let mut cur = 0;
        let mut pos = 0;
        loop {
            self.nodes[cur].walk_pos = pos;
            pos += 1;
            cur = self.nodes[cur].next;
            if cur == 0 {
                break;
            }
        }
        self.walk_pos_dirty = false;
    }

    fn best_bridge_for(
        &mut self,
        ctx: &mut GeomContext,
        hole: &ScaledHole<'_>,
        all_holes: &[ScaledHole<'_>],
    ) -> GeomResult<Option<(usize, usize)>> {
        let h_len = hole.pts.len();
        let g = self.vgrid.g;
        let min_cell = self.vgrid.cell_w.min(self.vgrid.cell_h);
        // (dist2, ih, walk_node_id)
        let mut best: Option<(u128, usize, usize)> = None;
        for (ih, &h) in hole.pts.iter().enumerate() {
            let h_prev = hole.pts[if ih == 0 { h_len - 1 } else { ih - 1 }];
            let h_next = hole.pts[(ih + 1) % h_len];
            let (hcx, hcy) = self.vgrid.cell_of(h);
            for r in 0..g {
                if r >= 2
                    && let Some((bd, bih, _)) = best
                {
                    let step = ((r - 1) as u128) * min_cell;
                    let ring_min = step * step;
                    if ring_min > bd || (ring_min == bd && ih > bih) {
                        break;
                    }
                }
                let mut visit_cell = |cx: usize, cy: usize| -> GeomResult<()> {
                    if let Some((bd, bih, _)) = best {
                        let cmin = self.vgrid.cell_min_d2(h, cx, cy);
                        if cmin > bd || (cmin == bd && ih > bih) {
                            return Ok(());
                        }
                    }
                    let cell_idx = cy * g + cx;
                    let count_in_cell = self.vgrid.cells[cell_idx].len();
                    for k in 0..count_in_cell {
                        let node_id = self.vgrid.cells[cell_idx][k];
                        let v = self.nodes[node_id].pt;
                        ctx.work(1)?;
                        if h == v {
                            continue;
                        }
                        let d = dist2_u128(h, v);
                        if let Some((bd, bih, bnode)) = best {
                            if d > bd {
                                continue;
                            }
                            if d == bd {
                                if ih > bih {
                                    continue;
                                }
                                // Same (d, ih): resolve tie strictly by open-walk visit position.
                                self.ensure_walk_pos();
                                if self.nodes[node_id].walk_pos >= self.nodes[bnode].walk_pos {
                                    continue;
                                }
                            }
                        }
                        let v_prev = self.nodes[self.nodes[node_id].prev].pt;
                        let v_next = self.nodes[self.nodes[node_id].next].pt;
                        if !in_wedge_i64(v_prev, v, v_next, h)
                            || !in_wedge_i64(h_prev, h, h_next, v)
                        {
                            continue;
                        }
                        if self.edges.blocked(ctx, h, v)? {
                            continue;
                        }
                        if !self.winding.is_interior_mid(h, v, all_holes) {
                            continue;
                        }
                        best = Some((d, ih, node_id));
                    }
                    Ok(())
                };
                if r == 0 {
                    visit_cell(hcx, hcy)?;
                    continue;
                }
                let x_lo = hcx.saturating_sub(r);
                let x_hi = (hcx + r).min(g - 1);
                if hcy >= r {
                    let cy = hcy - r;
                    for cx in x_lo..=x_hi {
                        visit_cell(cx, cy)?;
                    }
                }
                if hcy + r < g {
                    let cy = hcy + r;
                    for cx in x_lo..=x_hi {
                        visit_cell(cx, cy)?;
                    }
                }
                let y_lo = if hcy >= r { hcy - r + 1 } else { 0 };
                let y_hi = if hcy + r < g { hcy + r - 1 } else { g - 1 };
                if y_lo <= y_hi {
                    if hcx >= r {
                        let cx = hcx - r;
                        for cy in y_lo..=y_hi {
                            visit_cell(cx, cy)?;
                        }
                    }
                    if hcx + r < g {
                        let cx = hcx + r;
                        for cy in y_lo..=y_hi {
                            visit_cell(cx, cy)?;
                        }
                    }
                }
            }
        }
        Ok(best.map(|(_, ih, node_id)| (ih, node_id)))
    }
}

fn bridge_int(
    ctx: &mut GeomContext,
    component: &Component<'_>,
    capacity: usize,
) -> GeomResult<Option<Vec<Point>>> {
    // Pass 1: find exact common denominator scale so all vertices fit in i64 within 2^58.
    let mut scale = 1_u128;
    for ring in std::iter::once(component.outer).chain(component.holes()) {
        for p in ring {
            let (Some((_, dx)), Some((_, dy))) = (p.x.small_parts(), p.y.small_parts()) else {
                return Ok(None);
            };
            for d in [u128::from(dx), u128::from(dy)] {
                if d != 1 {
                    let g = gcd_u128(scale, d);
                    let Some(next) = (scale / g).checked_mul(d) else {
                        return Ok(None);
                    };
                    if next > BRIDGE_INT_LIMIT {
                        return Ok(None);
                    }
                    scale = next;
                }
            }
        }
    }
    let mut min_x = i64::MAX;
    let mut max_x = i64::MIN;
    let mut min_y = i64::MAX;
    let mut max_y = i64::MIN;
    let mut outer_pts = buffer::with_capacity(component.outer.len())?;
    for p in component.outer {
        let (Some(x), Some(y)) = (scale_coord(&p.x, scale), scale_coord(&p.y, scale)) else {
            return Ok(None);
        };
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        outer_pts.push([x, y]);
    }
    let mut holes_data = buffer::with_capacity(component.holes().len())?;
    for hole in component.holes() {
        let mut pts = buffer::with_capacity(hole.len())?;
        let mut hx0 = i64::MAX;
        let mut hy0 = i64::MAX;
        let mut hx1 = i64::MIN;
        let mut hy1 = i64::MIN;
        for p in hole {
            let (Some(x), Some(y)) = (scale_coord(&p.x, scale), scale_coord(&p.y, scale)) else {
                return Ok(None);
            };
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            hx0 = hx0.min(x);
            hy0 = hy0.min(y);
            hx1 = hx1.max(x);
            hy1 = hy1.max(y);
            pts.push([x, y]);
        }
        let mut edges = Vec::new();
        edges.try_reserve_exact(pts.len()).map_err(|_| GeomContext::capacity_error())?;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            if a[1] != b[1] {
                edges.push((a, b));
            }
        }
        holes_data.push(ScaledHole { orig: hole, pts, edges, bbox: [hx0, hy0, hx1, hy1] });
    }
    let g = capacity.isqrt().clamp(4, 64);
    let bands = capacity.isqrt().clamp(8, 256);
    let mut nodes = buffer::with_capacity(capacity)?;
    let mut vgrid = VertexGrid::new(min_x, max_x, min_y, max_y, g)?;
    let outer_len = outer_pts.len();
    for (i, &pt) in outer_pts.iter().enumerate() {
        nodes.push(WalkNode {
            pt,
            orig: component.outer[i].clone(),
            prev: if i == 0 { outer_len - 1 } else { i - 1 },
            next: (i + 1) % outer_len,
            walk_pos: i,
        });
        vgrid.insert(pt, i)?;
    }
    let mut edges = EdgeIndex::new(min_y, max_y, bands)?;
    let mut edge_entries = 0_usize;
    for i in 0..outer_len {
        let a = outer_pts[i];
        let b = outer_pts[(i + 1) % outer_len];
        let b0 = edges.band(a[1].min(b[1]));
        let b1 = edges.band(a[1].max(b[1]));
        edge_entries = edge_entries
            .checked_add(b1 - b0 + 1)
            .ok_or_else(GeomContext::capacity_error)?;
    }
    for hole in &holes_data {
        let len = hole.pts.len();
        for i in 0..len {
            let a = hole.pts[i];
            let b = hole.pts[(i + 1) % len];
            let b0 = edges.band(a[1].min(b[1]));
            let b1 = edges.band(a[1].max(b[1]));
            edge_entries = edge_entries
                .checked_add(b1 - b0 + 1)
                .ok_or_else(GeomContext::capacity_error)?;
        }
    }
    ctx.scratch_items(edge_entries, 4)?;
    for i in 0..outer_len {
        edges.insert_raw(outer_pts[i], outer_pts[(i + 1) % outer_len])?;
    }
    for hole in &holes_data {
        let len = hole.pts.len();
        for i in 0..len {
            edges.insert_raw(hole.pts[i], hole.pts[(i + 1) % len])?;
        }
    }
    let winding = WindingIndex::new(ctx, min_y, max_y, bands, &outer_pts, &holes_data)?;
    let mut state = BridgeState { nodes, walk_pos_dirty: false, vgrid, edges, winding };
    let mut rest = buffer::with_capacity(holes_data.len())?;
    rest.extend(0..holes_data.len());
    while !rest.is_empty() {
        let mut choice = None;
        for (pos, &hi) in rest.iter().enumerate() {
            if let Some((ih, iv_node)) = state.best_bridge_for(ctx, &holes_data[hi], &holes_data)? {
                choice = Some((pos, hi, ih, iv_node));
                break;
            }
        }
        let (pos, hi, ih, iv_node) =
            choice.ok_or(GeomError::SplitterInvariant("no visible hole bridge"))?;
        ctx.work(count(rest.len() - pos))?;
        rest.remove(pos);
        let hole = &holes_data[hi];
        let h_len = hole.pts.len();
        ctx.work(count(h_len) + 2)?;
        let first = state.nodes.len();
        let old_next = state.nodes[iv_node].next;
        let iv_pt = state.nodes[iv_node].pt;
        let iv_orig = state.nodes[iv_node].orig.clone();
        let add_len = h_len + 2;
        for k in 0..add_len {
            let (pt, orig) = if k < h_len - ih {
                (hole.pts[ih + k], hole.orig[ih + k].clone())
            } else if k < h_len + 1 {
                let idx = k - (h_len - ih);
                (hole.pts[idx], hole.orig[idx].clone())
            } else {
                (iv_pt, iv_orig.clone())
            };
            let prev = if k == 0 { iv_node } else { first + k - 1 };
            let next = if k + 1 == add_len { old_next } else { first + k + 1 };
            state.nodes.push(WalkNode { pt, orig, prev, next, walk_pos: 0 });
            state.vgrid.insert(pt, first + k)?;
        }
        state.nodes[iv_node].next = first;
        state.nodes[old_next].prev = first + add_len - 1;
        state.edges.insert(ctx, iv_pt, hole.pts[ih])?;
        state.walk_pos_dirty = true;
    }
    let mut poly =
        buffer::with_capacity(capacity.checked_add(1).ok_or_else(GeomContext::capacity_error)?)?;
    let mut cur = 0;
    loop {
        poly.push(state.nodes[cur].orig.clone());
        cur = state.nodes[cur].next;
        if cur == 0 {
            break;
        }
    }
    Ok(Some(poly))
}

fn cut<E: From<GeomError>>(
    ctx: &mut GeomContext,
    poly: Vec<Point>,
    limit: usize,
    emit: &mut impl FnMut(&[Point]) -> Result<(), E>,
) -> Result<(), E> {
    let mut stack = vec![poly];
    while let Some(mut walk) = stack.pop() {
        if walk.len() < limit {
            ctx.vertices(1)?;
            ctx.work(1)?;
            walk.push(walk[0].clone());
            emit(&walk)?;
            continue;
        }
        let (i, j) = diagonal(ctx, &walk)?;
        let right_len = walk.len() - (j - i) + 1;
        ctx.vertices(count(right_len))?;
        ctx.work(count(walk.len()))?;
        let mut right = buffer::with_capacity(right_len + 1)?;
        right.extend_from_slice(&walk[j..]);
        right.extend_from_slice(&walk[..=i]);
        walk.truncate(j + 1);
        walk.drain(..i);
        // Put the new, right-hand buffer on the frontier and reuse the parent for the left.
        stack.try_reserve(2).map_err(|_| GeomContext::capacity_error())?;
        stack.push(right);
        stack.push(walk);
    }
    Ok(())
}

fn diagonal(ctx: &mut GeomContext, p: &[Point]) -> GeomResult<(usize, usize)> {
    let n = p.len();
    let total = signed_double_area(ctx, p)?;
    let half = n / 2;
    for delta in 0..=half {
        let offsets = [Some(half - delta), (delta != 0).then_some(half + delta)];
        for off in offsets.into_iter().flatten().filter(|k| (2..n - 1).contains(k)) {
            for i in 0..n - off {
                ctx.work(1)?;
                let j = i + off;
                let (a, b) = (&p[i], &p[j]);
                if a == b
                    || !in_wedge(ctx, p, i, b)?
                    || !in_wedge(ctx, p, j, a)?
                    || blocked(ctx, a, b, std::iter::once(p))?
                {
                    continue;
                }
                // Blocking ruled out every open-segment boundary hit, including its midpoint.
                if winding_mid(ctx, a, b, p)? == 0 {
                    continue;
                }
                let left = signed_double_area(ctx, &p[i..=j])?;
                if left.is_positive() && left < total {
                    return Ok((i, j));
                }
            }
        }
    }
    Err(GeomError::SplitterInvariant("no internal diagonal"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Box2;

    #[test]
    fn comb_at_twenty_closed_points() -> GeomResult<()> {
        let ctx = &mut GeomContext::default();
        let mut boxes = Vec::new();
        for x in 0..12 {
            boxes.push(Box2::new(ctx, Point::new(2 * x, 0), Point::new(2 * x + 1, 5))?);
        }
        boxes.push(Box2::new(ctx, Point::new(0, 0), Point::new(23, 1))?);
        let region = Region::union_all(ctx, &boxes)?;
        let mut walks = Vec::new();
        visit(&region, ctx, 20, |xy| -> GeomResult<()> {
            assert!(xy.len() <= 20 && xy.first() == xy.last());
            walks.push(xy.to_vec());
            Ok(())
        })?;
        assert!(walks.len() > 1);
        let views: Vec<_> = walks.iter().map(Vec::as_slice).collect();
        let rebuilt = Region::from_boundaries(ctx, &views)?;
        assert!(rebuilt.xor(ctx, &region)?.is_empty(ctx)?);
        let mut line = String::from("comb");
        for walk in walks {
            line.push_str(" |");
            for p in walk {
                use std::fmt::Write;
                write!(line, " {},{}", p.x, p.y).unwrap();
            }
        }
        line.push('\n');
        laylark_testkit::record_equal!("split/comb", line.as_bytes()).unwrap();
        Ok(())
    }

    #[test]
    fn bridge_int_matches_exact_bit_for_bit_on_grids_ties_and_rationals() -> GeomResult<()> {
        let ctx = &mut GeomContext::default();
        // 1) 4x4 symmetric hole grid with exact distance ties and rational nm-like coords.
        let scale = Num::ratio(1, 1000).unwrap();
        let pt = |x: i64, y: i64| Point::new(&scale * &Num::from(x), &scale * &Num::from(y));
        let plate_box = Box2::new(ctx, pt(0, 0), pt(45, 45))?;
        let plate = Region::from_box(ctx, plate_box)?;
        let mut holes = Vec::new();
        for ix in 0..4 {
            for iy in 0..4 {
                let x0 = 5 + ix * 10;
                let y0 = 5 + iy * 10;
                holes.push(Box2::new(ctx, pt(x0, y0), pt(x0 + 5, y0 + 5))?);
            }
        }
        let hole_union = Region::union_all(ctx, &holes)?;
        let region = plate.difference(ctx, &hole_union)?;
        let contours = region.contours(ctx)?;
        assert_eq!(contours.components().len(), 1);
        let comp = contours.components().next().unwrap();
        assert_eq!(comp.holes().len(), 16);
        let cap = comp.outer.len() + comp.holes().map(|h| h.len() + 2).sum::<usize>();
        let fast = bridge_int(ctx, &comp, cap)?.expect("fits integer bridge");
        let slow = bridge_exact(ctx, comp, cap)?;
        assert_eq!(fast, slow, "integer spatial bridge must match exact walk vertex-for-vertex");
        Ok(())
    }

    #[test]
    fn rect_sweep_binary_matches_overlay_on_all_ops() -> GeomResult<()> {
        use crate::overlay::{self, Rule};
        use crate::rect_sweep::{self, BinaryOp};
        let ctx = &mut GeomContext::default();
        // Construct two regions with overlapping boxes, holes, and shared pinch vertices.
        let mut a_boxes = Vec::new();
        let mut b_boxes = Vec::new();
        for i in 0..5 {
            a_boxes.push(Box2::new(ctx, Point::new(i * 2, 0), Point::new(i * 2 + 3, 10))?);
            b_boxes.push(Box2::new(ctx, Point::new(1, i * 2), Point::new(11, i * 2 + 2))?);
        }
        // Add pinch-touching diagonal corners and an enclosed hole.
        a_boxes.push(Box2::new(ctx, Point::new(10, 10), Point::new(14, 14))?);
        b_boxes.push(Box2::new(ctx, Point::new(2, 2), Point::new(6, 6))?);
        let ra = Region::union_all(ctx, &a_boxes)?;
        let rb = Region::union_all(ctx, &b_boxes)?;
        // Also test when one operand is already a CanonicalRegion with holes!
        let hole_box = Box2::new(ctx, Point::new(3, 3), Point::new(5, 5))?;
        let hole_reg = Region::from_box(ctx, hole_box)?;
        let ra_holed = ra.difference(ctx, &hole_reg)?;

        for (lhs, rhs) in [(&ra, &rb), (&ra_holed, &rb), (&rb, &ra_holed)] {
            let ca = lhs.contours(ctx)?;
            let cb = rhs.contours(ctx)?;
            let a_in = lhs.collect_orthogonal(ctx)?.expect("orthogonal");
            let b_in = rhs.collect_orthogonal(ctx)?.expect("orthogonal");
            for (rule, bop) in [
                (Rule::Union, BinaryOp::Union),
                (Rule::Intersection, BinaryOp::Intersection),
                (Rule::Difference, BinaryOp::Difference),
                (Rule::Xor, BinaryOp::Xor),
            ] {
                let expected = overlay::analyze(
                    ctx,
                    ca.rings().map(|r| (r, 0)).chain(cb.rings().map(|r| (r, 1))),
                    rule,
                )?
                .0;
                let actual = rect_sweep::binary(ctx, &a_in, &b_in, bop)?;
                assert_eq!(actual, expected, "rect_sweep::binary mismatch for {bop:?}");
            }
        }
        Ok(())
    }
}
