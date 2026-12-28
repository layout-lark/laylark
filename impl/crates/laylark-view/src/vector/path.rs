//! W03 supplies exact P5 joins (Manhattan miter reach sqrt(2) h).
//! No non-integral point is ever cast to an LLDB coordinate.
mod bevel;
use super::*;
use laylark_geom::{
    GeomContext, GeomLimits, Path, PathClass, PathEnd, Point as Exact, Polygon, Region,
};
use laylark_num::Num;
use laylark_record::PathEnds;

fn round_cap(ctx: &mut GeomContext, [x, y]: Point, h: i64) -> Result<Region> {
    // Inscribed display-only octagon, or a diamond at h = 1.
    let d = (h * h / 2).isqrt();
    let p = |a, b| Exact::new(i64::from(x) + a, i64::from(y) + b);
    let polygon = if d == 0 {
        Polygon::new(ctx, &[p(h, 0), p(0, h), p(-h, 0), p(0, -h)])?
    } else {
        Polygon::new(
            ctx,
            &[p(h, 0), p(d, d), p(0, h), p(-d, d), p(-h, 0), p(-d, -d), p(0, -h), p(d, -d)],
        )?
    };
    Ok(Region::from_polygon(ctx, &polygon)?)
}

fn i32_point(x: i64, y: i64) -> Option<Point> {
    Some([i32::try_from(x).ok()?, i32::try_from(y).ok()?])
}

/// Pure-`i64` fast path for standard Manhattan paths and single integral Pythagorean diagonals
/// with `Flush`/`Square`/`Extended` caps. Bypasses `Num` allocation and `Region::from_path`
/// sweep-line overlay while staying 100% geometrically identical to P5 canonical outlines.
/// Returns `Ok(true)` when handled, `Ok(false)` to fall back to the exact `Region` path.
fn try_fast_i64_path(
    mesh: &mut Mesh<'_>,
    source: Source,
    points: &[Point],
    width: i64,
    ends: PathEnds,
) -> Result<bool> {
    if width % 2 != 0 {
        return Ok(false);
    }
    let h = width / 2;
    let (start_ext, end_ext) = match ends {
        PathEnds::Flush => (0i64, 0i64),
        PathEnds::Square => (h, h),
        PathEnds::Extended { start, end } => (i64::from(start), i64::from(end)),
        PathEnds::Round => return Ok(false),
    };

    // Merge consecutive duplicate points and collinear forward runs.
    let mut runs: Vec<([i64; 2], [i64; 2], [i64; 2])> = Vec::new();
    let mut manhattan = true;
    let mut start_pt = points[0].map(i64::from);
    let mut prev = start_pt;
    let mut cur_dir: Option<[i64; 2]> = None;
    let mut has_non_zero = false;

    for &raw_pt in &points[1..] {
        let p = raw_pt.map(i64::from);
        if p == prev {
            continue;
        }
        has_non_zero = true;
        let dx = p[0] - prev[0];
        let dy = p[1] - prev[1];
        if dx != 0 && dy != 0 {
            manhattan = false;
            break;
        }
        let dir = [dx.signum(), dy.signum()];
        if let Some(d) = cur_dir {
            if d != dir {
                runs.push((start_pt, prev, d));
                start_pt = prev;
                cur_dir = Some(dir);
            }
        } else {
            cur_dir = Some(dir);
        }
        prev = p;
    }

    if !manhattan {
        // Check single collinear Pythagorean-triple diagonal (exact integer P5 rectangle).
        let a = points[0].map(i64::from);
        let mut last = a;
        let mut first_vec: Option<[i64; 2]> = None;
        for &raw_pt in &points[1..] {
            let p = raw_pt.map(i64::from);
            if p == last {
                continue;
            }
            let v = [p[0] - last[0], p[1] - last[1]];
            if let Some(fv) = first_vec {
                let cross = i128::from(fv[0]) * i128::from(v[1])
                    - i128::from(fv[1]) * i128::from(v[0]);
                let dot = i128::from(fv[0]) * i128::from(v[0])
                    + i128::from(fv[1]) * i128::from(v[1]);
                if cross != 0 || dot <= 0 {
                    return Ok(false);
                }
            } else {
                first_vec = Some(v);
            }
            last = p;
        }
        let dx = i128::from(last[0] - a[0]);
        let dy = i128::from(last[1] - a[1]);
        let sq = dx * dx + dy * dy;
        let len = sq.isqrt();
        if len == 0 || len * len != sq {
            return Ok(false);
        }
        if len + i128::from(start_ext) + i128::from(end_ext) <= 0 {
            mesh.consume(size(points.len())?)?;
            return Ok(true);
        }
        let scale = |d: i128, k: i64| -> Option<i64> {
            let n = d.checked_mul(i128::from(k))?;
            if n % len != 0 {
                return None;
            }
            i64::try_from(n / len).ok()
        };
        let Some(nx) = scale(-dy, h) else { return Ok(false) };
        let Some(ny) = scale(dx, h) else { return Ok(false) };
        let Some(sx) = scale(dx, start_ext) else { return Ok(false) };
        let Some(sy) = scale(dy, start_ext) else { return Ok(false) };
        let Some(ex) = scale(dx, end_ext) else { return Ok(false) };
        let Some(ey) = scale(dy, end_ext) else { return Ok(false) };
        let (x0, y0) = match (a[0].checked_sub(sx), a[1].checked_sub(sy)) {
            (Some(x), Some(y)) => (x, y),
            _ => return Ok(false),
        };
        let (x1, y1) = match (last[0].checked_add(ex), last[1].checked_add(ey)) {
            (Some(x), Some(y)) => (x, y),
            _ => return Ok(false),
        };
        let (Some(c0), Some(c1), Some(c2), Some(c3)) = (
            x0.checked_sub(nx).zip(y0.checked_sub(ny)).and_then(|(x, y)| i32_point(x, y)),
            x1.checked_sub(nx).zip(y1.checked_sub(ny)).and_then(|(x, y)| i32_point(x, y)),
            x1.checked_add(nx).zip(y1.checked_add(ny)).and_then(|(x, y)| i32_point(x, y)),
            x0.checked_add(nx).zip(y0.checked_add(ny)).and_then(|(x, y)| i32_point(x, y)),
        ) else {
            return Ok(false);
        };
        mesh.consume(size(points.len())?)?;
        mesh.polygon(source, &[c0, c1, c2, c3])?;
        return Ok(true);
    }

    if !has_non_zero {
        mesh.consume(size(points.len())?)?;
        return Ok(true);
    }
    if let Some(d) = cur_dir {
        runs.push((start_pt, prev, d));
    }

    // Single Manhattan run -> direct rectangle (O(1), zero polygon/sweep overhead).
    if runs.len() == 1 {
        let (a, b, d) = runs[0];
        let (min, max) = if d[1] == 0 {
            let (lo, hi) = if d[0] > 0 {
                (a[0].checked_sub(start_ext), b[0].checked_add(end_ext))
            } else {
                (b[0].checked_sub(end_ext), a[0].checked_add(start_ext))
            };
            let (Some(lo), Some(hi)) = (lo, hi) else { return Ok(false) };
            if hi <= lo {
                mesh.consume(size(points.len())?)?;
                return Ok(true);
            }
            let (Some(ylo), Some(yhi)) = (a[1].checked_sub(h), a[1].checked_add(h)) else {
                return Ok(false);
            };
            ([lo, ylo], [hi, yhi])
        } else {
            let (lo, hi) = if d[1] > 0 {
                (a[1].checked_sub(start_ext), b[1].checked_add(end_ext))
            } else {
                (b[1].checked_sub(end_ext), a[1].checked_add(start_ext))
            };
            let (Some(lo), Some(hi)) = (lo, hi) else { return Ok(false) };
            if hi <= lo {
                mesh.consume(size(points.len())?)?;
                return Ok(true);
            }
            let (Some(xlo), Some(xhi)) = (a[0].checked_sub(h), a[0].checked_add(h)) else {
                return Ok(false);
            };
            ([xlo, lo], [xhi, hi])
        };
        let (Some(min), Some(max)) = (i32_point(min[0], min[1]), i32_point(max[0], max[1])) else {
            return Ok(false);
        };
        mesh.consume(size(points.len())?)?;
        mesh.rectangle(source, min, max)?;
        return Ok(true);
    }

    // Multi-segment simple Manhattan polyline (L/Z/U/serpentine wires without self-overlap).
    let k = runs.len();
    if k > 64 {
        return Ok(false);
    }
    let Some(two_h) = h.checked_mul(2) else { return Ok(false) };
    let mut boxes: Vec<([i64; 2], [i64; 2])> = Vec::with_capacity(k);
    for (idx, &(a, b, d)) in runs.iter().enumerate() {
        if idx > 0 {
            let prev_d = runs[idx - 1].2;
            // Reject 180-degree foldbacks; only strict 90-degree turns take the direct miter path.
            if prev_d[0] * d[0] + prev_d[1] * d[1] != 0 {
                return Ok(false);
            }
        }
        let seg_len = (b[0] - a[0]).abs() + (b[1] - a[1]).abs();
        let begin = if idx == 0 { start_ext } else { h };
        let end = if idx + 1 == k { end_ext } else { h };
        // Guarantee inner miter edges retain positive length and never invert.
        if idx == 0 {
            if seg_len.checked_add(start_ext).is_none_or(|v| v <= h) {
                return Ok(false);
            }
        } else if idx + 1 == k {
            if seg_len.checked_add(end_ext).is_none_or(|v| v <= h) {
                return Ok(false);
            }
        } else if seg_len <= two_h {
            return Ok(false);
        }
        let (min, max) = if d[1] == 0 {
            let (lo, hi) = if d[0] > 0 {
                (a[0].checked_sub(begin), b[0].checked_add(end))
            } else {
                (b[0].checked_sub(end), a[0].checked_add(begin))
            };
            let (Some(lo), Some(hi), Some(ylo), Some(yhi)) =
                (lo, hi, a[1].checked_sub(h), a[1].checked_add(h))
            else {
                return Ok(false);
            };
            if hi <= lo {
                return Ok(false);
            }
            ([lo, ylo], [hi, yhi])
        } else {
            let (lo, hi) = if d[1] > 0 {
                (a[1].checked_sub(begin), b[1].checked_add(end))
            } else {
                (b[1].checked_sub(end), a[1].checked_add(begin))
            };
            let (Some(lo), Some(hi), Some(xlo), Some(xhi)) =
                (lo, hi, a[0].checked_sub(h), a[0].checked_add(h))
            else {
                return Ok(false);
            };
            if hi <= lo {
                return Ok(false);
            }
            ([xlo, lo], [xhi, hi])
        };
        boxes.push((min, max));
    }
    // Verify no non-adjacent run boxes touch or overlap (strict separation guarantees simple ring).
    for i in 0..k.saturating_sub(2) {
        let (amin, amax) = boxes[i];
        for &(bmin, bmax) in &boxes[i + 2..k] {
            if amax[0] >= bmin[0] && bmax[0] >= amin[0] && amax[1] >= bmin[1] && bmax[1] >= amin[1]
            {
                return Ok(false);
            }
        }
    }

    // Emit exact 2*(k+1) CCW perimeter vertices: right side forward, then left side backward.
    // All coordinates, extensions, and half-widths come from i32, so i64 sums cannot overflow.
    let normal = |d: [i64; 2]| [-d[1], d[0]];
    let mut ring: Vec<Point> = Vec::with_capacity(2 * (k + 1));
    let push_pt = |ring: &mut Vec<Point>, x: i64, y: i64| -> bool {
        let Some(p) = i32_point(x, y) else { return false };
        ring.push(p);
        true
    };

    // Start cap right corner.
    let (p0, _, d0) = runs[0];
    let n0 = normal(d0);
    if !push_pt(&mut ring, p0[0] - start_ext * d0[0] - h * n0[0], p0[1] - start_ext * d0[1] - h * n0[1]) {
        return Ok(false);
    }
    // Right corners along junctions 1..k.
    for i in 1..k {
        let pt = runs[i].0;
        let np = normal(runs[i - 1].2);
        let nc = normal(runs[i].2);
        if !push_pt(&mut ring, pt[0] - h * (np[0] + nc[0]), pt[1] - h * (np[1] + nc[1])) {
            return Ok(false);
        }
    }
    // End cap right and left corners.
    let (_, pk, dk) = runs[k - 1];
    let nk = normal(dk);
    if !push_pt(&mut ring, pk[0] + end_ext * dk[0] - h * nk[0], pk[1] + end_ext * dk[1] - h * nk[1]) {
        return Ok(false);
    }
    if !push_pt(&mut ring, pk[0] + end_ext * dk[0] + h * nk[0], pk[1] + end_ext * dk[1] + h * nk[1]) {
        return Ok(false);
    }
    // Left corners backward along junctions (k-1)..=1.
    for i in (1..k).rev() {
        let pt = runs[i].0;
        let np = normal(runs[i - 1].2);
        let nc = normal(runs[i].2);
        if !push_pt(&mut ring, pt[0] + h * (np[0] + nc[0]), pt[1] + h * (np[1] + nc[1])) {
            return Ok(false);
        }
    }
    // Start cap left corner.
    if !push_pt(&mut ring, p0[0] - start_ext * d0[0] + h * n0[0], p0[1] - start_ext * d0[1] + h * n0[1]) {
        return Ok(false);
    }

    mesh.consume(size(points.len())?)?;
    mesh.polygon(source, &ring)?;
    Ok(true)
}

pub(super) fn decode(
    mesh: &mut Mesh<'_>,
    source: Source,
    points: &[Point],
    width: i32,
    ends: PathEnds,
) -> Result<()> {
    let unsupported = |reason| Error::Unsupported { ordinal: source.ordinal, reason };
    if width < 0 && !mesh.limits.unit_scale {
        return Err(unsupported("absolute WIDTH requires unit magnification"));
    }
    let width = i64::from(width).abs();
    if points.len() < 2 {
        return Err(Error::Protocol("short path"));
    }
    if width == 0 {
        return Ok(());
    }
    if try_fast_i64_path(mesh, source, points, width, ends)? {
        return Ok(());
    }
    let _scratch = mesh.budget.reserve(Class::Scratch, mesh.limits.path_scratch)?;
    let _input = mesh
        .budget
        .reserve(Class::Scratch, size(points.len())?.checked_mul(128).ok_or(Error::Reduce)?)?;
    let mut ctx = GeomContext::new(GeomLimits {
        work: mesh.limits.work,
        scratch_bytes: mesh.limits.path_scratch,
        ..Default::default()
    });
    let mut xy = crate::buffer(points.len())?;
    for &[x, y] in points {
        xy.push(Exact::new(i64::from(x), i64::from(y)));
    }
    let (end, a, b) = match ends {
        PathEnds::Round | PathEnds::Flush => (PathEnd::Flush, 0, 0),
        PathEnds::Square => (PathEnd::HalfWidth, 0, 0),
        PathEnds::Extended { start, end } => (PathEnd::Custom, start, end),
    };
    let path =
        Path::new(&mut ctx, &xy, Num::from(width), end, i64::from(a).into(), i64::from(b).into())?;
    let mut region = match path.classify(&mut ctx)? {
        PathClass::P3 if ends == PathEnds::Round => Region::default(),
        PathClass::P3 | PathClass::P4 => return mesh.consume(ctx.usage().work),
        PathClass::P5 => Region::from_path(&mut ctx, &path)?,
        PathClass::P7 => bevel::outline(&mut ctx, points, width, ends, source.ordinal)?,
        _ => return Err(unsupported("path requires coverage")),
    };
    if ends == PathEnds::Round {
        if width % 2 != 0 {
            return Err(unsupported("fractional radius"));
        }
        let [first, last] = [points[0], points[points.len() - 1]];
        for point in std::iter::once(first).chain((last != first).then_some(last)) {
            let cap = round_cap(&mut ctx, point, width / 2)?;
            region = region.union(&mut ctx, &cap)?;
        }
        mesh.stats.round_caps_approximated += 1;
    }
    let dbu = |v: &Num| {
        v.to_i64()
            .and_then(|i| i32::try_from(i).ok())
            .ok_or_else(|| unsupported("outline not representable in i32 dbu"))
    };
    region.visit_boundaries::<Error>(&mut ctx, |closed| {
        let mut ring = Rows::new(mesh.budget, 8);
        for point in closed {
            ring.push([dbu(&point.x)?, dbu(&point.y)?])?;
        }
        mesh.polygon(source, &ring.data)
    })?;
    mesh.consume(ctx.usage().work)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::{Budget, Usage};
    use laylark_record::display::Primitive;

    fn decode_edges(mode: MeshMode, fast: bool, points: &[Point], width: i32, ends: PathEnds)
        -> Result<(Vec<(Primitive, [Point; 3], bool)>, Vec<(Point, Point)>)>
    {
        let budget = Budget::new(Usage { limit: 8 << 20, ..Default::default() }, None).unwrap();
        let limits =
            Limits { unit_scale: true, frame_bytes: 65536, path_scratch: 4 << 20, work: 4_000_000 };
        let mut mesh = Mesh::new_with_mode(&budget, limits, mode);
        let src = Source { layer: Layer(1, 0), ordinal: 0, page: 0, placement: None, is_pin: false };
        if fast {
            decode(&mut mesh, src, points, width, ends)?;
        } else {
            // Exact reference path bypassing `try_fast_i64_path`.
            let width_abs = i64::from(width).abs();
            if width_abs != 0 {
                let mut ctx = GeomContext::new(GeomLimits {
                    work: mesh.limits.work,
                    scratch_bytes: mesh.limits.path_scratch,
                    ..Default::default()
                });
                let xy: Vec<_> =
                    points.iter().map(|&[x, y]| Exact::new(i64::from(x), i64::from(y))).collect();
                let (end, a, b) = match ends {
                    PathEnds::Round | PathEnds::Flush => (PathEnd::Flush, 0, 0),
                    PathEnds::Square => (PathEnd::HalfWidth, 0, 0),
                    PathEnds::Extended { start, end } => (PathEnd::Custom, start, end),
                };
                let path = Path::new(
                    &mut ctx,
                    &xy,
                    Num::from(width_abs),
                    end,
                    i64::from(a).into(),
                    i64::from(b).into(),
                )?;
                let region = match path.classify(&mut ctx)? {
                    PathClass::P3 | PathClass::P4 => Region::default(),
                    PathClass::P5 => Region::from_path(&mut ctx, &path)?,
                    PathClass::P7 => bevel::outline(&mut ctx, points, width_abs, ends, 0)?,
                    _ => return Err(Error::Unsupported { ordinal: 0, reason: "unsupported" }),
                };
                region.visit_boundaries::<Error>(&mut ctx, |closed| {
                    let ring: Vec<Point> = closed
                        .iter()
                        .map(|p| {
                            Ok([
                                p.x.to_i64()
                                    .and_then(|v| i32::try_from(v).ok())
                                    .ok_or(Error::Unsupported { ordinal: 0, reason: "overflow" })?,
                                p.y.to_i64()
                                    .and_then(|v| i32::try_from(v).ok())
                                    .ok_or(Error::Unsupported { ordinal: 0, reason: "overflow" })?,
                            ])
                        })
                        .collect::<Result<_>>()?;
                    mesh.polygon(src, &ring)
                })?;
            }
        }
        let mut prims = Vec::new();
        mesh.visit(|_, kind, pts, whole| {
            prims.push((kind, pts, whole));
            Ok(())
        })?;
        prims.sort_unstable_by_key(|&(k, pts, w)| (k as u8, pts, w));
        let mut sides: Vec<(Point, Point)> =
            mesh.contours().sides().map(|(_, a, b)| (a, b)).collect();
        sides.sort_unstable();
        Ok((prims, sides))
    }

    #[test]
    fn fast_i64_path_matches_exact_region_across_shapes_and_caps() {
        let cases: &[(&str, &[Point], i32, PathEnds)] = &[
            ("horiz-flush", &[[0, 0], [100, 0]], 10, PathEnds::Flush),
            ("horiz-rev-square", &[[100, 20], [0, 20]], 10, PathEnds::Square),
            ("vert-ext-pos", &[[5, 10], [5, 80]], 6, PathEnds::Extended { start: 4, end: 8 }),
            ("vert-ext-neg", &[[5, 10], [5, 80]], 6, PathEnds::Extended { start: -10, end: -5 }),
            ("exhausted-p4", &[[0, 0], [10, 0]], 4, PathEnds::Extended { start: -6, end: -4 }),
            ("collinear-merge", &[[0, 0], [10, 0], [10, 0], [40, 0]], 8, PathEnds::Square),
            ("l-bend-ccw", &[[0, 0], [40, 0], [40, 50]], 8, PathEnds::Flush),
            ("l-bend-cw", &[[0, 0], [40, 0], [40, -50]], -8, PathEnds::Square),
            (
                "l-bend-ext",
                &[[0, 0], [50, 0], [50, 50]],
                8,
                PathEnds::Extended { start: -10, end: 12 },
            ),
            ("z-bend", &[[0, 0], [40, 0], [40, 30], [90, 30]], 6, PathEnds::Flush),
            ("u-bend", &[[0, 0], [40, 0], [40, 30], [0, 30]], 6, PathEnds::Square),
            (
                "serpentine",
                &[[0, 0], [50, 0], [50, 30], [10, 30], [10, 60], [60, 60]],
                4,
                PathEnds::Flush,
            ),
            // Self-overlapping & foldback cases safely fall back and stay identical.
            ("foldback-180", &[[0, 0], [40, 0], [20, 0]], 6, PathEnds::Flush),
            ("tight-u-overlap", &[[0, 0], [40, 0], [40, 4], [0, 4]], 6, PathEnds::Flush),
            ("self-cross", &[[0, 0], [40, 0], [40, 40], [20, 40], [20, -20]], 4, PathEnds::Flush),
            // Rational Pythagorean diagonal (3-4-5).
            ("pythagorean-345", &[[0, 0], [30, 40]], 10, PathEnds::Flush),
            ("pythagorean-sq", &[[0, 0], [30, 40]], 10, PathEnds::Square),
        ];

        for &(name, pts, width, ends) in cases {
            let exact = decode_edges(MeshMode::VectorTriangles, false, pts, width, ends).unwrap();
            let fast_vec = decode_edges(MeshMode::VectorTriangles, true, pts, width, ends).unwrap();
            let fast_bmp = decode_edges(MeshMode::BitmapCoverage, true, pts, width, ends).unwrap();
            assert_eq!(fast_vec, exact, "VectorTriangles mismatch on {name}");
            assert_eq!(fast_bmp, exact, "BitmapCoverage mismatch on {name}");
        }

        // Irrational 45-deg and odd width must still fail with Unsupported.
        assert!(decode_edges(MeshMode::BitmapCoverage, true, &[[0, 0], [10, 10]], 4, PathEnds::Flush).is_err());
        assert!(decode_edges(MeshMode::BitmapCoverage, true, &[[0, 0], [10, 0]], 3, PathEnds::Flush).is_err());
    }

    #[test]
    fn bitmap_coverage_skips_ear_clipping_and_matches_vector_contours() {
        let budget = Budget::new(Usage { limit: 8 << 20, ..Default::default() }, None).unwrap();
        let limits =
            Limits { unit_scale: true, frame_bytes: 65536, path_scratch: 4 << 20, work: 4_000_000 };
        let src = Source { layer: Layer(1, 0), ordinal: 7, page: 0, placement: None, is_pin: false };
        // Concave polygon with keyhole bridge and >16 vertices (exercises O(V log V) contact split).
        let ring: Vec<Point> = vec![
            [0, 0], [100, 0], [100, 20], [80, 20], [80, 40], [100, 40], [100, 60], [80, 60],
            [80, 80], [100, 80], [100, 100], [0, 100], [0, 80], [20, 80], [20, 60], [0, 60],
            [0, 40], [20, 40], [20, 20], [0, 20], [0, 0],
            [40, 30], [40, 70], [60, 70], [60, 30], [40, 30], [0, 0],
        ];
        let run = |mode| {
            let mut mesh = Mesh::new_with_mode(&budget, limits, mode);
            mesh.polygon(src, &ring).unwrap();
            let mut bounds_seen = None;
            mesh.filter_elements(|is_text, is_pin, lo, hi| {
                assert!(!is_text && !is_pin);
                bounds_seen = Some((lo, hi));
                Ok(true)
            })
            .unwrap();
            let mut prims = Vec::new();
            mesh.visit(|_, k, pts, w| {
                prims.push((k, pts, w));
                Ok(())
            })
            .unwrap();
            prims.sort_unstable_by_key(|&(k, pts, w)| (k as u8, pts, w));
            let mut sides: Vec<_> = mesh.contours().sides().collect();
            sides.sort_unstable();
            (bounds_seen, prims, sides)
        };
        let vec_res = run(MeshMode::VectorTriangles);
        let bmp_res = run(MeshMode::BitmapCoverage);
        assert_eq!(bmp_res, vec_res, "BitmapCoverage must match VectorTriangles bounds, edges, and contours");
    }
}
