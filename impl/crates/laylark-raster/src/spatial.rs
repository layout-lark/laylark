//! In-page 2D spatial rectangle index shared by V2 Direct and Cached RGBA engines.
//!
//! Built lazily on demand from verified W16 pages (no `.llcache` format change) for large
//! simple layers (`Rectangle` + optional compact `Text`, `rect_count >= SPATIAL_MIN_RECTS`).
//! Uses pure integer arithmetic (`i64`/`i128`) for exact D4 invariance and wasm32 parity.

use crate::{
    Error, Layer, Raster, Result, Shape,
    engine::{Page, SizeFilter},
    project,
};
use laylark_record::{Bounds, Hash, PageSummary, Segment};
use laylark_view::session::{Ratio, Viewport};

/// Minimum number of rectangles on a single simple layer within a page to build a 2D index.
pub const SPATIAL_MIN_RECTS: u32 = 256;

#[derive(Clone, Copy, Debug)]
struct Bucket {
    start: u32,
    end: u32,
    bounds: Bounds,
    max_span_dbu: u64,
}

impl Bucket {
    const EMPTY: Self = Self {
        start: 0,
        end: 0,
        bounds: Bounds { min: [i64::MAX, i64::MAX], max: [i64::MIN, i64::MIN] },
        max_span_dbu: 0,
    };

    #[inline]
    fn is_empty(self) -> bool {
        self.start == self.end
    }
}

struct SpatialLayer {
    layer: Layer,
    bounds: Bounds,
    max_span_dbu: u64,
    nx: u32,
    ny: u32,
    cell_x: u64,
    cell_y: u64,
    buckets: Box<[Bucket]>,
    rects: Box<[[i32; 4]]>,
    overflow_bounds: Option<Bounds>,
    overflow_max_span_dbu: u64,
    overflow: Box<[[i32; 4]]>,
    texts: Box<[[i32; 2]]>,
}

/// Compact per-page 2D spatial index covering all eligible simple layers on one W16 page.
pub struct SpatialPage {
    segment_hash: Hash,
    page_hash: Hash,
    /// Sorted by `SpatialLayer::layer`.
    layers: Box<[SpatialLayer]>,
    bytes: u64,
}

impl SpatialPage {
    /// Conservative upper-bound memory estimate for building a `SpatialPage`, or `None` if
    /// no layer on this page meets the spatial indexing criteria.
    pub fn estimate_bytes(summary: &PageSummary) -> Option<u64> {
        let mut total = 0u64;
        let mut any = false;
        for &(_, stats) in summary.layers() {
            if stats.is_simple() && stats.rect_count >= SPATIAL_MIN_RECTS {
                any = true;
                let rects = u64::from(stats.rect_count);
                let texts = u64::from(stats.text_count);
                // `build_layer` clamps `nx * ny <= 512`; reserve the strict upper bound and
                // shrink down to `allocated_bytes()` once built so accounting never underestimates.
                total = total
                    .saturating_add(rects * std::mem::size_of::<[i32; 4]>() as u64)
                    .saturating_add(texts * std::mem::size_of::<[i32; 2]>() as u64)
                    .saturating_add(512 * std::mem::size_of::<Bucket>() as u64)
                    .saturating_add(std::mem::size_of::<SpatialLayer>() as u64 + 128);
            }
        }
        any.then(|| total.saturating_add(std::mem::size_of::<Self>() as u64))
    }

    /// Lazily build a `SpatialPage` from already-verified immutable W16 page bytes.
    /// Returns `Ok(None)` when no layer on the page qualifies.
    pub fn build(
        segment: &Segment,
        page_idx: usize,
        bytes: &[u8],
        summary: &PageSummary,
    ) -> Result<Option<Self>> {
        let entry = segment.directory().get(page_idx).ok_or(Error::Stale)?;
        if !summary.matches(segment.hash(), entry.hash) {
            return Err(Error::Stale);
        }
        let eligible: Vec<(Layer, u32, u32)> = summary
            .layers()
            .iter()
            .filter_map(|&(layer, stats)| {
                (stats.is_simple() && stats.rect_count >= SPATIAL_MIN_RECTS).then_some((
                    layer,
                    stats.rect_count,
                    stats.text_count,
                ))
            })
            .collect();
        if eligible.is_empty() {
            return Ok(None);
        }

        let verified = segment.open_page_verified(page_idx, bytes)?;
        let mut raw_rects: Vec<Vec<[i32; 4]>> =
            eligible.iter().map(|&(_, r, _)| Vec::with_capacity(r as usize)).collect();
        let mut raw_texts: Vec<Vec<[i32; 2]>> =
            eligible.iter().map(|&(_, _, t)| Vec::with_capacity(t as usize)).collect();

        for row in verified.elements() {
            let row = row?;
            let Some(layer) = row.layer else { continue };
            let Ok(slot) = eligible.binary_search_by_key(&layer, |&(l, _, _)| l) else {
                continue;
            };
            match row.data {
                laylark_record::VerifiedElementData::Rectangle { min, max, .. } => {
                    raw_rects[slot].push([min[0], min[1], max[0], max[1]]);
                }
                laylark_record::VerifiedElementData::Text { origin, .. } => {
                    raw_texts[slot].push(origin);
                }
                _ => return Err(Error::Protocol("non-simple element on spatial layer")),
            }
        }

        let mut layers = Vec::with_capacity(eligible.len());
        let mut total_bytes = std::mem::size_of::<Self>() as u64;
        for ((layer, _, _), (rects, texts)) in
            eligible.into_iter().zip(raw_rects.into_iter().zip(raw_texts))
        {
            if rects.is_empty() {
                continue;
            }
            let built = build_layer(layer, &rects, texts);
            total_bytes = total_bytes.saturating_add(built.allocated_bytes());
            layers.push(built);
        }
        if layers.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            segment_hash: segment.hash(),
            page_hash: entry.hash,
            layers: layers.into_boxed_slice(),
            bytes: total_bytes,
        }))
    }

    pub fn matches(&self, segment_hash: Hash, page_hash: Hash) -> bool {
        self.segment_hash == segment_hash && self.page_hash == page_hash
    }

    pub fn allocated_bytes(&self) -> u64 {
        self.bytes
    }

    pub fn has_layer(&self, layer: Layer) -> bool {
        self.layers.binary_search_by_key(&layer, |l| l.layer).is_ok()
    }

    /// O(1) pre-check before allocating a per-stripe `Raster`: returns `Ok(false)` when the
    /// entire indexed layer on this page is disjoint from `area` or skipped/deferred in full
    /// (updating `filter.deferred` as required), avoiding unnecessary raster allocations.
    pub fn layer_may_draw(
        &self,
        view: Viewport,
        p: Page,
        layer: Layer,
        area: Bounds,
        pad: i64,
        ef: crate::ElementFilter,
        filter: &mut SizeFilter,
    ) -> Result<bool> {
        let Ok(idx) = self.layers.binary_search_by_key(&layer, |l| l.layer) else {
            return Ok(false);
        };
        let sl = &self.layers[idx];
        let draw_shapes = ef.allows(false, false);
        let draw_texts = ef.allows(true, false) && !sl.texts.is_empty();
        if !draw_shapes && !draw_texts {
            return Ok(false);
        }
        let mut shapes_may_draw = false;
        if draw_shapes {
            let (la, lb) = project_bounds(view, p, sl.bounds)?;
            if overlaps_padded(la, lb, area, pad) {
                let layer_max_px = max_projected_span(sl.max_span_dbu, view.grid.dbu_per_pixel);
                if filter.skip > 0 && layer_max_px <= u64::from(filter.skip) {
                    // All rectangles on this layer are below the skip threshold.
                } else if let Some((limit, false)) = filter.split
                    && layer_max_px <= u64::from(limit)
                {
                    filter.deferred = true;
                } else {
                    shapes_may_draw = true;
                }
            }
        }
        let texts_may_draw = draw_texts && filter.accepts(0);
        Ok(shapes_may_draw || texts_may_draw)
    }

    /// Paint one indexed simple layer into `r` using the exact same projection,
    /// `SizeFilter`, `subpixel_limit`, and `ElementFilter` semantics as `simple()`.
    pub fn paint_layer(
        &self,
        r: &mut Raster<'_>,
        view: Viewport,
        p: Page,
        layer: Layer,
        filter: &mut SizeFilter,
    ) -> Result<()> {
        let Ok(idx) = self.layers.binary_search_by_key(&layer, |l| l.layer) else {
            return Ok(());
        };
        let sl = &self.layers[idx];
        let ef = r.element_filter();
        let draw_shapes = ef.allows(false, false);
        let draw_texts = ef.allows(true, false) && !sl.texts.is_empty();
        if !draw_shapes && !draw_texts {
            return Ok(());
        }

        let s = r.spec();
        let area = Bounds {
            min: s.origin.map(i64::from),
            max: [
                i64::try_from(s.hi(0)).map_err(|_| Error::Reduce)?,
                i64::try_from(s.hi(1)).map_err(|_| Error::Reduce)?,
            ],
        };
        let pad = i64::from(view.grid.style_pixel()?.max(view.grid.cross_width)) + 2;
        let subpixel_limit = r.subpixel_limit();
        let scale = view.grid.dbu_per_pixel;

        if draw_shapes {
            let (la, lb) = project_bounds(view, p, sl.bounds)?;
            if overlaps_padded(la, lb, area, pad) {
                if subpixel_limit > 0 && la == lb {
                    if filter.accepts(0) {
                        r.paint_micro(la, la)?;
                    }
                } else {
                    let layer_max_px = max_projected_span(sl.max_span_dbu, scale);
                    if filter.skip > 0 && layer_max_px <= u64::from(filter.skip) {
                        // Every rectangle on this layer is below the skip threshold.
                    } else if let Some((limit, false)) = filter.split
                        && layer_max_px <= u64::from(limit)
                    {
                        // Coarse pass: no rectangle on this layer exceeds `limit`; defer to detail pass.
                        filter.deferred = true;
                    } else {
                        paint_spatial_rects(
                            sl,
                            r,
                            view,
                            p,
                            area,
                            pad,
                            subpixel_limit,
                            scale,
                            filter,
                        )?;
                    }
                }
            }
        }

        if draw_texts {
            // Text origins have span 0: if filtered out (skip > 0 or coarse pass), skip all in O(1).
            if filter.accepts(0) {
                let local_box = local_query_bounds(view, p, area, pad);
                for &origin in &sl.texts {
                    if let Some(q) = local_box {
                        let ox = i64::from(origin[0]);
                        let oy = i64::from(origin[1]);
                        if ox < q.min[0] || ox > q.max[0] || oy < q.min[1] || oy > q.max[1] {
                            continue;
                        }
                    }
                    let pt = project_local(view, p, origin)?;
                    r.paint(Shape::Text(pt))?;
                }
            }
        }
        Ok(())
    }
}

impl SpatialLayer {
    fn allocated_bytes(&self) -> u64 {
        (std::mem::size_of::<Self>()
            + self.buckets.len() * std::mem::size_of::<Bucket>()
            + self.rects.len() * std::mem::size_of::<[i32; 4]>()
            + self.overflow.len() * std::mem::size_of::<[i32; 4]>()
            + self.texts.len() * std::mem::size_of::<[i32; 2]>()) as u64
    }
}

fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << ((64 - n.leading_zeros()).div_ceil(2));
    loop {
        let next = (x + n / x) / 2;
        if next >= x {
            return x;
        }
        x = next;
    }
}

fn build_layer(layer: Layer, raw_rects: &[[i32; 4]], texts: Vec<[i32; 2]>) -> SpatialLayer {
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    let mut layer_max_span = 0u64;
    for &[x0, y0, x1, y1] in raw_rects {
        let (x0, y0, x1, y1) = (i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1));
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
        let span = x0.abs_diff(x1).max(y0.abs_diff(y1));
        layer_max_span = layer_max_span.max(span);
    }
    let bounds = Bounds { min: [min_x, min_y], max: [max_x, max_y] };
    let dx = min_x.abs_diff(max_x);
    let dy = min_y.abs_diff(max_y);
    let target = (raw_rects.len() as u64 / 48).clamp(16, 512);
    let side = isqrt_u64(target).clamp(4, 24);
    let (nx, ny) = if dx == 0 && dy == 0 {
        (1u32, 1u32)
    } else if dx == 0 {
        (1u32, target.min(32) as u32)
    } else if dy == 0 {
        (target.min(32) as u32, 1u32)
    } else if dx >= dy.saturating_mul(4) {
        ((side * 2).min(32) as u32, (side / 2).max(2) as u32)
    } else if dy >= dx.saturating_mul(4) {
        ((side / 2).max(2) as u32, (side * 2).min(32) as u32)
    } else {
        (side as u32, side as u32)
    };
    let cell_x = dx.saturating_add(1).div_ceil(u64::from(nx)).max(1);
    let cell_y = dy.saturating_add(1).div_ceil(u64::from(ny)).max(1);
    let bucket_count = (nx as usize) * (ny as usize);

    let mut counts = vec![0u32; bucket_count];
    let mut overflow_count = 0usize;
    let bucket_col =
        |x: i32| -> u32 { (min_x.abs_diff(i64::from(x)) / cell_x).min(u64::from(nx - 1)) as u32 };
    let bucket_row =
        |y: i32| -> u32 { (min_y.abs_diff(i64::from(y)) / cell_y).min(u64::from(ny - 1)) as u32 };

    for &[x0, y0, x1, y1] in raw_rects {
        let bx0 = bucket_col(x0);
        let bx1 = bucket_col(x1);
        let by0 = bucket_row(y0);
        let by1 = bucket_row(y1);
        if bx1 - bx0 <= 1 && by1 - by0 <= 1 {
            counts[(by0 * nx + bx0) as usize] += 1;
        } else {
            overflow_count += 1;
        }
    }

    let mut buckets = vec![Bucket::EMPTY; bucket_count];
    let mut cursor = 0u32;
    for (bucket, &count) in buckets.iter_mut().zip(&counts) {
        bucket.start = cursor;
        bucket.end = cursor;
        cursor += count;
    }

    let mut rects = vec![[0i32; 4]; cursor as usize];
    let mut overflow = Vec::with_capacity(overflow_count);
    let mut overflow_bounds: Option<Bounds> = None;
    let mut overflow_max_span_dbu = 0u64;

    for &rect @ [x0, y0, x1, y1] in raw_rects {
        let (ix0, iy0, ix1, iy1) = (i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1));
        let span = ix0.abs_diff(ix1).max(iy0.abs_diff(iy1));
        let bx0 = bucket_col(x0);
        let bx1 = bucket_col(x1);
        let by0 = bucket_row(y0);
        let by1 = bucket_row(y1);
        if bx1 - bx0 <= 1 && by1 - by0 <= 1 {
            let b = &mut buckets[(by0 * nx + bx0) as usize];
            rects[b.end as usize] = rect;
            b.end += 1;
            b.bounds.min[0] = b.bounds.min[0].min(ix0);
            b.bounds.min[1] = b.bounds.min[1].min(iy0);
            b.bounds.max[0] = b.bounds.max[0].max(ix1);
            b.bounds.max[1] = b.bounds.max[1].max(iy1);
            b.max_span_dbu = b.max_span_dbu.max(span);
        } else {
            overflow.push(rect);
            overflow_max_span_dbu = overflow_max_span_dbu.max(span);
            overflow_bounds = Some(match overflow_bounds {
                Some(b) => Bounds {
                    min: [b.min[0].min(ix0), b.min[1].min(iy0)],
                    max: [b.max[0].max(ix1), b.max[1].max(iy1)],
                },
                None => Bounds { min: [ix0, iy0], max: [ix1, iy1] },
            });
        }
    }

    SpatialLayer {
        layer,
        bounds,
        max_span_dbu: layer_max_span,
        nx,
        ny,
        cell_x,
        cell_y,
        buckets: buckets.into_boxed_slice(),
        rects: rects.into_boxed_slice(),
        overflow_bounds,
        overflow_max_span_dbu,
        overflow: overflow.into_boxed_slice(),
        texts: texts.into_boxed_slice(),
    }
}

#[inline]
fn project_local(view: Viewport, p: Page, xy: [i32; 2]) -> Result<[i64; 2]> {
    project(view, p.transform.apply(p.offset, xy.map(i64::from))?)
}

#[inline]
fn project_bounds(view: Viewport, p: Page, b: Bounds) -> Result<([i64; 2], [i64; 2])> {
    let a = project(view, p.transform.apply(p.offset, b.min)?)?;
    let c = project(view, p.transform.apply(p.offset, b.max)?)?;
    Ok(([a[0].min(c[0]), a[1].min(c[1])], [a[0].max(c[0]), a[1].max(c[1])]))
}

#[inline]
fn overlaps_padded(lo: [i64; 2], hi: [i64; 2], area: Bounds, pad: i64) -> bool {
    (0..2).all(|i| {
        hi[i].saturating_add(pad) >= area.min[i] && lo[i].saturating_sub(pad) < area.max[i]
    })
}

#[inline]
fn max_projected_span(max_span_dbu: u64, scale: Ratio) -> u64 {
    if max_span_dbu == 0 || scale.num <= 0 || scale.den == 0 {
        return 0;
    }
    let num = scale.num.unsigned_abs();
    let px = (u128::from(max_span_dbu) * u128::from(scale.den)).div_ceil(u128::from(num));
    u64::try_from(px).unwrap_or(u64::MAX)
}

/// Exact conservative inverse of `project(view, p.transform.apply(p.offset, local))`
/// from padded device pixels back into local DBU coordinates.
fn local_query_bounds(view: Viewport, p: Page, area: Bounds, pad: i64) -> Option<Bounds> {
    let g = view.grid;
    let scale = g.dbu_per_pixel;
    if scale.num <= 0 || scale.den == 0 {
        return None;
    }
    let mut world_min = [0i128; 2];
    let mut world_max = [0i128; 2];
    for i in 0..2 {
        let c = g.center[i];
        let lo = view.device_box.min[i];
        let hi = view.device_box.max[i];
        if lo >= hi || c.den == 0 {
            return None;
        }
        let dev_lo = i128::from(area.min[i]) - i128::from(pad);
        let dev_hi = i128::from(area.max[i]) + i128::from(pad);
        let center = i128::from(lo) + i128::from(hi) + 2 * i128::from(g.offset[i]);
        let d = i128::from(c.den).checked_mul(i128::from(scale.num))?;
        let denom = 2i128.checked_mul(i128::from(scale.den))?.checked_mul(i128::from(c.den))?;
        let base = 2i128
            .checked_mul(i128::from(scale.den))?
            .checked_mul(i128::from(c.num))?
            .checked_sub(center.checked_mul(d)?)?;
        let n_lo = (2 * dev_lo - 2).checked_mul(d)?;
        let n_hi = (2 * dev_hi + 2).checked_mul(d)?;
        world_min[i] = n_lo.checked_add(base)?.div_euclid(denom);
        world_max[i] = n_hi.checked_add(base)?.checked_add(denom - 1)?.div_euclid(denom);
    }
    // Invert `world = offset + M * local` via exact orthogonal transpose `M^T`.
    let [a, b, c, d] = p.transform.matrix();
    let wx = [world_min[0] - i128::from(p.offset[0]), world_max[0] - i128::from(p.offset[0])];
    let wy = [world_min[1] - i128::from(p.offset[1]), world_max[1] - i128::from(p.offset[1])];
    let mut lmin = [i128::MAX; 2];
    let mut lmax = [i128::MIN; 2];
    for &x in &wx {
        for &y in &wy {
            let lx = i128::from(a) * x + i128::from(c) * y;
            let ly = i128::from(b) * x + i128::from(d) * y;
            lmin[0] = lmin[0].min(lx);
            lmax[0] = lmax[0].max(lx);
            lmin[1] = lmin[1].min(ly);
            lmax[1] = lmax[1].max(ly);
        }
    }
    Some(Bounds {
        min: [
            lmin[0].clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
            lmin[1].clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
        ],
        max: [
            lmax[0].clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
            lmax[1].clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
        ],
    })
}

#[inline]
fn paint_rect_slice(
    rects: &[[i32; 4]],
    r: &mut Raster<'_>,
    view: Viewport,
    p: Page,
    filter: &mut SizeFilter,
) -> Result<()> {
    for &[x0, y0, x1, y1] in rects {
        let a = project_local(view, p, [x0, y0])?;
        let b = project_local(view, p, [x1, y1])?;
        let lo = [a[0].min(b[0]), a[1].min(b[1])];
        let hi = [a[0].max(b[0]), a[1].max(b[1])];
        let span = lo[0].abs_diff(hi[0]).max(lo[1].abs_diff(hi[1]));
        if !filter.accepts(span) {
            continue;
        }
        r.paint(Shape::Rect(lo, hi))?;
    }
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "hot spatial rectangle query loop")]
fn paint_spatial_rects(
    sl: &SpatialLayer,
    r: &mut Raster<'_>,
    view: Viewport,
    p: Page,
    area: Bounds,
    pad: i64,
    subpixel_limit: u64,
    scale: Ratio,
    filter: &mut SizeFilter,
) -> Result<()> {
    let (bx_start, bx_end, by_start, by_end) = if let Some(q) =
        local_query_bounds(view, p, area, pad)
    {
        if q.max[0] < sl.bounds.min[0]
            || q.min[0] > sl.bounds.max[0]
            || q.max[1] < sl.bounds.min[1]
            || q.min[1] > sl.bounds.max[1]
        {
            return Ok(());
        }
        let cx0 = q.min[0].max(sl.bounds.min[0]);
        let cx1 = q.max[0].min(sl.bounds.max[0]);
        let cy0 = q.min[1].max(sl.bounds.min[1]);
        let cy1 = q.max[1].min(sl.bounds.max[1]);
        let qbx0 = (sl.bounds.min[0].abs_diff(cx0) / sl.cell_x).min(u64::from(sl.nx - 1)) as u32;
        let qbx1 = (sl.bounds.min[0].abs_diff(cx1) / sl.cell_x).min(u64::from(sl.nx - 1)) as u32;
        let qby0 = (sl.bounds.min[1].abs_diff(cy0) / sl.cell_y).min(u64::from(sl.ny - 1)) as u32;
        let qby1 = (sl.bounds.min[1].abs_diff(cy1) / sl.cell_y).min(u64::from(sl.ny - 1)) as u32;
        // Rectangles straddling a single bucket boundary live in `(bx0, by0)` with `bx1 <= bx0 + 1`,
        // so including one preceding column/row guarantees zero missed boundary-crossing shapes.
        (qbx0.saturating_sub(1), qbx1, qby0.saturating_sub(1), qby1)
    } else {
        (0, sl.nx - 1, 0, sl.ny - 1)
    };

    let nx = sl.nx as usize;
    for by in by_start..=by_end {
        let row_off = by as usize * nx;
        for bx in bx_start..=bx_end {
            let bucket = sl.buckets[row_off + bx as usize];
            if bucket.is_empty() {
                continue;
            }
            let (blo, bhi) = project_bounds(view, p, bucket.bounds)?;
            if !overlaps_padded(blo, bhi, area, pad) {
                continue;
            }
            // Deterministic 1x1-pixel micro folding (preview modes only): when every corner
            // of a non-empty bucket collapses onto a single integer pixel, every rectangle in
            // the bucket has `a == b == px` (`span == 0`) and maps to the identical micro bit.
            if subpixel_limit > 0 && blo == bhi {
                if filter.accepts(0) {
                    r.paint_micro(blo, blo)?;
                }
                continue;
            }
            let bmax_px = max_projected_span(bucket.max_span_dbu, scale);
            if filter.skip > 0 && bmax_px <= u64::from(filter.skip) {
                continue;
            }
            if let Some((limit, false)) = filter.split
                && bmax_px <= u64::from(limit)
            {
                filter.deferred = true;
                continue;
            }
            paint_rect_slice(
                &sl.rects[bucket.start as usize..bucket.end as usize],
                r,
                view,
                p,
                filter,
            )?;
        }
    }

    if let Some(ob) = sl.overflow_bounds {
        let (olo, ohi) = project_bounds(view, p, ob)?;
        if overlaps_padded(olo, ohi, area, pad) {
            let omax_px = max_projected_span(sl.overflow_max_span_dbu, scale);
            if filter.skip > 0 && omax_px <= u64::from(filter.skip) {
                return Ok(());
            }
            if let Some((limit, false)) = filter.split
                && omax_px <= u64::from(limit)
            {
                filter.deferred = true;
                return Ok(());
            }
            paint_rect_slice(&sl.overflow, r, view, p, filter)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ALL_PLANES, Budget, ElementFilter, Plane, Spec,
        engine::{Orientation, Part, paint_sizes},
    };
    use laylark_record::{CompactElement, PageSummary, SegmentBuilder};
    use laylark_view::{
        budget::{InputBytes, Lease, Usage},
        query::Store,
        session::Grid,
        traverse::Inventory,
        vector::Limits,
    };

    struct MemStore<'a> {
        segment: &'a Segment,
        page_bytes: &'a [u8],
        page_hash: Hash,
        lease: Lease<'a>,
        summary: Option<PageSummary>,
    }

    impl Inventory for MemStore<'_> {
        fn segment(&self, _node: u32, h: Hash) -> Option<&Segment> {
            (h == self.segment.hash()).then_some(self.segment)
        }
        fn has_page(&self, h: Hash) -> bool {
            h == self.page_hash
        }
        fn companion(&self, _node: u32, _page: u32) -> Option<&[laylark_record::graph::Placement]> {
            None
        }
    }

    impl Store for MemStore<'_> {
        fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
            (h == self.page_hash)
                .then(|| InputBytes::pinned(&self.lease, self.page_bytes).ok())
                .flatten()
        }
        fn verified_page_summary(&self, seg: Hash, h: Hash) -> Option<&PageSummary> {
            (seg == self.segment.hash() && h == self.page_hash)
                .then_some(self.summary.as_ref())
                .flatten()
        }
    }

    fn rect_pts(x0: i32, y0: i32, x1: i32, y1: i32) -> [[i32; 2]; 5] {
        [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
    }

    fn build_dummy_segment(count_side: i32) -> (Segment, Vec<Vec<u8>>) {
        let mut pages = Vec::new();
        let mut builder = SegmentBuilder::new(|_, bytes: &[u8]| {
            pages.push(bytes.to_vec());
            Ok(())
        });
        let l1 = Layer(1, 0);
        // Dense grid of dummy rectangles spanning full X/Y + straddling & giant overflow rects + texts.
        for gy in 0..count_side {
            for gx in 0..count_side {
                let x0 = gx * 200 + (gy % 3) * 17;
                let y0 = gy * 200 + (gx % 5) * 13;
                let w = 40 + ((gx + gy) % 4) * 15;
                let h = 35 + ((gx * 3 + gy) % 4) * 12;
                let pts = rect_pts(x0, y0, x0 + w, y0 + h);
                builder.push_compact(CompactElement::Boundary { layer: l1, points: &pts }).unwrap();
            }
        }
        // Boundary-straddling medium rectangles and giant overflow power rails.
        let span = count_side * 200;
        for i in 0..8i32 {
            let y = i * (span / 8) + 25;
            let rail = rect_pts(0, y, span, y + 60);
            builder.push_compact(CompactElement::Boundary { layer: l1, points: &rail }).unwrap();
            builder
                .push_compact(CompactElement::Text {
                    layer: l1,
                    origin: [span / 2, y + 30],
                    text: b"VDD",
                })
                .unwrap();
        }
        let seg = builder.finish().unwrap();
        (seg, pages)
    }

    fn assert_tiles_identical(a: &crate::Tile<'_>, b: &crate::Tile<'_>, ctx: &str) {
        for plane in [
            Plane::Interior,
            Plane::Left,
            Plane::Right,
            Plane::Bottom,
            Plane::Top,
            Plane::Vertex,
            Plane::CrossHorizontal,
            Plane::CrossVertical,
            Plane::TextOrigin,
        ] {
            assert_eq!(a.plane(plane).unwrap(), b.plane(plane).unwrap(), "{ctx} plane {plane:?}");
        }
        assert_eq!(a.micro(), b.micro(), "{ctx} micro plane");
    }

    #[test]
    fn spatial_page_matches_unindexed_across_all_8_d4_filters_and_deep_zoom() {
        let (seg, pages) = build_dummy_segment(40); // 1600+ rects + overflow rails + texts on 1 page
        assert_eq!(pages.len(), 1);
        let page_bytes = &pages[0];
        let entry = &seg.directory()[0];
        let summary = seg.validate_page(0, page_bytes).unwrap();
        let spatial = SpatialPage::build(&seg, 0, page_bytes, &summary).unwrap().unwrap();
        assert!(spatial.has_layer(Layer(1, 0)));
        assert!(
            spatial.allocated_bytes() <= SpatialPage::estimate_bytes(&summary).unwrap(),
            "SpatialPage estimate must bound actual allocated_bytes"
        );

        let budget = Budget::new(Usage { limit: 64 << 20, ..Default::default() }, None).unwrap();
        let lease =
            budget.reserve(laylark_view::budget::Class::Pinned, page_bytes.len() as u64).unwrap();
        let store = MemStore {
            segment: &seg,
            page_bytes,
            page_hash: entry.hash,
            lease,
            summary: Some(summary),
        };
        let d4_matrices: [[i8; 4]; 8] = [
            [1, 0, 0, 1],
            [0, -1, 1, 0],
            [-1, 0, 0, -1],
            [0, 1, -1, 0],
            [1, 0, 0, -1],
            [0, 1, 1, 0],
            [-1, 0, 0, 1],
            [0, -1, -1, 0],
        ];
        let limits = Limits {
            unit_scale: true,
            frame_bytes: 65536,
            path_scratch: 1 << 20,
            work: 32_000_000,
        };

        // Test overview (including 1x1-pixel bucket folding) and 2% deep zoom across all 8 D4 orientations.
        let cameras = [
            ("overview", Ratio { num: 120, den: 1 }, [4000i64, 4000], [-32, -32], 96u16, 96u16),
            ("subpixel_1px", Ratio { num: 2000, den: 1 }, [4000, 4000], [-16, -16], 32, 32),
            ("deep_zoom_2pct", Ratio { num: 2, den: 1 }, [1200, 1400], [0, 0], 128, 64),
        ];
        let regimes = [
            ("exact", 0u64, 0u32, None),
            ("hd_micro", 2u64, 0u32, None),
            ("light_16", 2u64, 16u32, None),
            ("minimal_64", 2u64, 64u32, None),
            ("cached_split", 2u64, 0u32, Some(64u32)),
        ];

        for (cam_name, scale, center, origin, w, h) in cameras {
            let view = Viewport {
                grid: Grid {
                    center: [Ratio { num: center[0], den: 1 }, Ratio { num: center[1], den: 1 }],
                    offset: [0, 0],
                    dbu_per_pixel: scale,
                    dpr: Ratio { num: 1, den: 1 },
                    cross_width: 1,
                    halo: true,
                },
                device_box: Bounds { min: [-1, -1], max: [1, 1] },
                credit: u64::MAX,
            };
            let spec = Spec {
                revision: 1,
                view: 1,
                layer: Layer(1, 0),
                group: 0,
                origin,
                width: w,
                height: h,
                step: 1,
                planes: ALL_PLANES,
                k: 1,
                cross_width: 1,
            };
            for mat in d4_matrices {
                let orient = Orientation::new(mat).unwrap();
                let page = Page {
                    node: 0,
                    segment: seg.hash(),
                    page_hash: entry.hash,
                    page: 0,
                    transform: orient,
                    offset: [317, -509],
                };
                for (reg_name, sub_limit, skip, split) in regimes {
                    let mut r_ref = Raster::new(&budget, spec, 5_000_000_000).unwrap();
                    let mut r_sp = Raster::new(&budget, spec, 5_000_000_000).unwrap();
                    if sub_limit > 0 {
                        r_ref.set_subpixel_limit(sub_limit);
                        r_sp.set_subpixel_limit(sub_limit);
                    }
                    if let Some(lim) = split {
                        let mut f_ref_c =
                            SizeFilter { skip, split: Some((lim, false)), deferred: false };
                        let mut f_sp_c =
                            SizeFilter { skip, split: Some((lim, false)), deferred: false };
                        paint_sizes(
                            &mut r_ref,
                            Layer(1, 0),
                            view,
                            Part::Page(page),
                            &store,
                            limits,
                            &mut f_ref_c,
                        )
                        .unwrap();
                        spatial
                            .paint_layer(&mut r_sp, view, page, Layer(1, 0), &mut f_sp_c)
                            .unwrap();
                        assert_tiles_identical(
                            &r_ref.finish().unwrap(),
                            &r_sp.finish().unwrap(),
                            &format!("{cam_name} {reg_name} coarse {mat:?}"),
                        );
                        // Also verify coarse + detail union parity.
                        let mut r_ref2 = Raster::new(&budget, spec, 5_000_000_000).unwrap();
                        let mut r_sp2 = Raster::new(&budget, spec, 5_000_000_000).unwrap();
                        r_ref2.set_subpixel_limit(sub_limit);
                        r_sp2.set_subpixel_limit(sub_limit);
                        for detail in [false, true] {
                            let mut fr =
                                SizeFilter { skip, split: Some((lim, detail)), deferred: false };
                            let mut fs =
                                SizeFilter { skip, split: Some((lim, detail)), deferred: false };
                            paint_sizes(
                                &mut r_ref2,
                                Layer(1, 0),
                                view,
                                Part::Page(page),
                                &store,
                                limits,
                                &mut fr,
                            )
                            .unwrap();
                            spatial
                                .paint_layer(&mut r_sp2, view, page, Layer(1, 0), &mut fs)
                                .unwrap();
                        }
                        assert_tiles_identical(
                            &r_ref2.finish().unwrap(),
                            &r_sp2.finish().unwrap(),
                            &format!("{cam_name} {reg_name} full {mat:?}"),
                        );
                    } else {
                        let mut fr = SizeFilter::new(skip);
                        let mut fs = SizeFilter::new(skip);
                        paint_sizes(
                            &mut r_ref,
                            Layer(1, 0),
                            view,
                            Part::Page(page),
                            &store,
                            limits,
                            &mut fr,
                        )
                        .unwrap();
                        spatial.paint_layer(&mut r_sp, view, page, Layer(1, 0), &mut fs).unwrap();
                        assert_tiles_identical(
                            &r_ref.finish().unwrap(),
                            &r_sp.finish().unwrap(),
                            &format!("{cam_name} {reg_name} {mat:?}"),
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn spatial_page_skips_coarse_dummy_pass_in_o1_and_cuts_deep_zoom_work() {
        // 10,000 small dummy rectangles (100x100) spanning 0..100_000 DBU, each 40x40 DBU.
        let mut pages = Vec::new();
        let mut builder = SegmentBuilder::new(|_, bytes: &[u8]| {
            pages.push(bytes.to_vec());
            Ok(())
        });
        let l1 = Layer(1, 0);
        for gy in 0..100i32 {
            for gx in 0..100i32 {
                let x0 = gx * 1000;
                let y0 = gy * 1000;
                let pts = rect_pts(x0, y0, x0 + 400, y0 + 400);
                builder.push_compact(CompactElement::Boundary { layer: l1, points: &pts }).unwrap();
            }
        }
        let seg = builder.finish().unwrap();
        let page_bytes = &pages[0];
        let entry = &seg.directory()[0];
        let summary = seg.validate_page(0, page_bytes).unwrap();
        let spatial = SpatialPage::build(&seg, 0, page_bytes, &summary).unwrap().unwrap();
        let page = Page {
            node: 0,
            segment: seg.hash(),
            page_hash: entry.hash,
            page: 0,
            transform: Orientation::default(),
            offset: [0, 0],
        };

        // 1. At 10 DBU/px, each 400 DBU dummy is 40 px <= 64 px: Mode B coarse pass skips in O(1)!
        let view_coarse = Viewport {
            grid: Grid {
                center: [Ratio { num: 50_000, den: 1 }; 2],
                offset: [0, 0],
                dbu_per_pixel: Ratio { num: 10, den: 1 },
                dpr: Ratio { num: 1, den: 1 },
                cross_width: 1,
                halo: true,
            },
            device_box: Bounds { min: [-1, -1], max: [1, 1] },
            credit: u64::MAX,
        };
        let mut coarse_filter = SizeFilter { skip: 0, split: Some((64, false)), deferred: false };
        let area = Bounds { min: [-500, -500], max: [500, 500] };
        assert!(
            !spatial
                .layer_may_draw(
                    view_coarse,
                    page,
                    l1,
                    area,
                    4,
                    ElementFilter::default(),
                    &mut coarse_filter
                )
                .unwrap(),
            "10k dummy page with max 40px <= 64px must skip coarse pass in O(1)"
        );
        assert!(coarse_filter.deferred, "coarse skip must set filter.deferred = true");

        // 2. At 2% deep zoom (2,000x2,000 DBU window out of 100,000x100,000), SpatialPage spends
        //    far less work than unindexed full-page scan while producing identical pixels.
        let budget = Budget::new(Usage { limit: 64 << 20, ..Default::default() }, None).unwrap();
        let lease =
            budget.reserve(laylark_view::budget::Class::Pinned, page_bytes.len() as u64).unwrap();
        let store = MemStore {
            segment: &seg,
            page_bytes,
            page_hash: entry.hash,
            lease,
            summary: Some(summary),
        };
        let view_zoom = Viewport {
            grid: Grid {
                center: [Ratio { num: 25_000, den: 1 }; 2],
                offset: [0, 0],
                dbu_per_pixel: Ratio { num: 10, den: 1 },
                dpr: Ratio { num: 1, den: 1 },
                cross_width: 1,
                halo: true,
            },
            device_box: Bounds { min: [-1, -1], max: [1, 1] },
            credit: u64::MAX,
        };
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: l1,
            group: 0,
            origin: [-100, -100],
            width: 200,
            height: 200,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        let limits = Limits {
            unit_scale: true,
            frame_bytes: 65536,
            path_scratch: 1 << 20,
            work: 32_000_000,
        };
        let mut r_unindexed = Raster::new(&budget, spec, 5_000_000_000).unwrap();
        let mut r_spatial = Raster::new(&budget, spec, 5_000_000_000).unwrap();
        paint_sizes(
            &mut r_unindexed,
            l1,
            view_zoom,
            Part::Page(page),
            &store,
            limits,
            &mut SizeFilter::new(0),
        )
        .unwrap();
        spatial.paint_layer(&mut r_spatial, view_zoom, page, l1, &mut SizeFilter::new(0)).unwrap();
        let t_unindexed = r_unindexed.finish().unwrap();
        let t_spatial = r_spatial.finish().unwrap();
        assert_tiles_identical(&t_unindexed, &t_spatial, "deep zoom 10k dummy");
        let work_unindexed = 5_000_000_000 - t_unindexed.remaining_work();
        let work_spatial = 5_000_000_000 - t_spatial.remaining_work();
        assert!(
            work_spatial * 5 < work_unindexed,
            "expected >=5x work reduction at 2% zoom (spatial={work_spatial}, unindexed={work_unindexed})"
        );
    }

    #[test]
    fn verified_page_simple_preserves_work_accounting_and_error_reduce() {
        // Mixed page: Layer 1/0 has rectangles + text (simple); Layer 2/0 has a rectangle + polygon (complex).
        let mut pages = Vec::new();
        let mut builder = SegmentBuilder::new(|_, bytes: &[u8]| {
            pages.push(bytes.to_vec());
            Ok(())
        });
        let l1 = Layer(1, 0);
        let l2 = Layer(2, 0);
        for i in 0..16i32 {
            let pts = rect_pts(i * 20, 0, i * 20 + 10, 10);
            builder.push_compact(CompactElement::Boundary { layer: l1, points: &pts }).unwrap();
        }
        builder
            .push_compact(CompactElement::Text { layer: l1, origin: [15, 5], text: b"T" })
            .unwrap();
        let r2 = rect_pts(0, 0, 20, 20);
        builder.push_compact(CompactElement::Boundary { layer: l2, points: &r2 }).unwrap();
        let poly = [[30, 0], [50, 0], [50, 10], [40, 10], [40, 20], [30, 20], [30, 0]];
        builder.push_compact(CompactElement::Boundary { layer: l2, points: &poly }).unwrap();
        let seg = builder.finish().unwrap();
        let page_bytes = &pages[0];
        let entry = &seg.directory()[0];
        let summary = seg.validate_page(0, page_bytes).unwrap();

        let budget = Budget::new(Usage { limit: 16 << 20, ..Default::default() }, None).unwrap();
        let l_verified =
            budget.reserve(laylark_view::budget::Class::Pinned, page_bytes.len() as u64).unwrap();
        let l_unverified =
            budget.reserve(laylark_view::budget::Class::Pinned, page_bytes.len() as u64).unwrap();
        let store_verified = MemStore {
            segment: &seg,
            page_bytes,
            page_hash: entry.hash,
            lease: l_verified,
            summary: Some(summary),
        };
        let store_unverified = MemStore {
            segment: &seg,
            page_bytes,
            page_hash: entry.hash,
            lease: l_unverified,
            summary: None,
        };
        let view = Viewport {
            grid: Grid {
                center: [Ratio { num: 100, den: 1 }, Ratio { num: 10, den: 1 }],
                offset: [0, 0],
                dbu_per_pixel: Ratio { num: 1, den: 1 },
                dpr: Ratio { num: 1, den: 1 },
                cross_width: 1,
                halo: true,
            },
            device_box: Bounds { min: [-1, -1], max: [1, 1] },
            credit: u64::MAX,
        };
        let page = Page {
            node: 0,
            segment: seg.hash(),
            page_hash: entry.hash,
            page: 0,
            transform: Orientation::default(),
            offset: [0, 0],
        };
        let limits =
            Limits { unit_scale: true, frame_bytes: 65536, path_scratch: 1 << 20, work: 1_000_000 };

        // 1. Both simple (l1) and complex (l2) layers spend the exact same work and produce exact
        //    identical tiles whether the store supplied a cached PageSummary or validated on demand.
        for layer in [l1, l2] {
            let spec = Spec {
                revision: 1,
                view: 1,
                layer,
                group: 0,
                origin: [-128, -32],
                width: 256,
                height: 64,
                step: 1,
                planes: ALL_PLANES,
                k: 1,
                cross_width: 1,
            };
            let mut r_v = Raster::new(&budget, spec, 5_000_000).unwrap();
            let mut r_u = Raster::new(&budget, spec, 5_000_000).unwrap();
            paint_sizes(
                &mut r_v,
                layer,
                view,
                Part::Page(page),
                &store_verified,
                limits,
                &mut SizeFilter::new(0),
            )
            .unwrap();
            paint_sizes(
                &mut r_u,
                layer,
                view,
                Part::Page(page),
                &store_unverified,
                limits,
                &mut SizeFilter::new(0),
            )
            .unwrap();
            let tv = r_v.finish().unwrap();
            let tu = r_u.finish().unwrap();
            assert_tiles_identical(&tv, &tu, "verified vs unverified store");
            assert_eq!(
                tv.remaining_work(),
                tu.remaining_work(),
                "work accounting must match identically between verified and unverified paths on {layer:?}"
            );
        }

        // 2. Tight work limit triggers Error::Reduce identically on both paths.
        let spec_l1 = Spec {
            revision: 1,
            view: 1,
            layer: l1,
            group: 0,
            origin: [-128, -32],
            width: 256,
            height: 64,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        // Just enough work to allocate the 256x64x9 bitmap, not enough to paint the page.
        let min_work = (256u64 * 64 / 8) * 9 + 10;
        let mut r_v = Raster::new(&budget, spec_l1, min_work).unwrap();
        let mut r_u = Raster::new(&budget, spec_l1, min_work).unwrap();
        assert!(matches!(
            paint_sizes(
                &mut r_v,
                l1,
                view,
                Part::Page(page),
                &store_verified,
                limits,
                &mut SizeFilter::new(0)
            ),
            Err(Error::Reduce)
        ));
        assert!(matches!(
            paint_sizes(
                &mut r_u,
                l1,
                view,
                Part::Page(page),
                &store_unverified,
                limits,
                &mut SizeFilter::new(0)
            ),
            Err(Error::Reduce)
        ));
    }
}
