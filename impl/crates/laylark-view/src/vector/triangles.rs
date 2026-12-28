//! Ear clipping in original dbu. Repeated bridge endpoints represent one geometric vertex.
use super::*;

fn turn(a: Point, b: Point, c: Point) -> i128 {
    let dx = |p: Point| i128::from(p[0]) - i128::from(a[0]);
    let dy = |p: Point| i128::from(p[1]) - i128::from(a[1]);
    dx(b) * dy(c) - dy(b) * dx(c)
}

fn contains(a: Point, b: Point, c: Point, p: Point) -> bool {
    p != a && p != b && p != c && turn(a, b, p) >= 0 && turn(b, c, p) >= 0 && turn(c, a, p) >= 0
}

pub(super) fn polygon(mesh: &mut Mesh<'_>, source: Source, input: &[Point]) -> Result<()> {
    let invalid = || Error::Unsupported {
        ordinal: source.ordinal,
        reason: "non-simple or degenerate boundary",
    };
    let n = size(input.len())?;
    mesh.consume(n)?;
    let _scratch = mesh.budget.reserve(Class::Scratch, n.checked_mul(8).ok_or(Error::Reduce)?)?;
    let mut ring = crate::buffer(input.len())?;
    ring.extend_from_slice(input);
    ring.dedup();
    if ring.first() == ring.last() {
        ring.pop();
    }
    if ring.len() < 3 {
        return Err(invalid());
    }
    let area: i128 = ring.windows(2).map(|p| turn(ring[0], p[0], p[1])).sum();
    if area == 0 {
        return Err(invalid());
    }
    if area < 0 {
        ring.reverse();
    }
    if let &[a, b, c, d] = ring.as_slice()
        && ((a[0] == b[0] && b[1] == c[1] && c[0] == d[0] && d[1] == a[1])
            || (a[1] == b[1] && b[0] == c[0] && c[1] == d[1] && d[0] == a[0]))
    {
        return mesh.rectangle(
            source,
            [a[0].min(c[0]), a[1].min(c[1])],
            [a[0].max(c[0]), a[1].max(c[1])],
        );
    }
    // A return along part of a longer side need not repeat its endpoints
    // on the outbound path. Split at existing contacts before emitting
    // either edges or ears, so reversed intervals cancel in both streams.
    let mut split = Rows::new(mesh.budget, 8);
    let len = ring.len();
    if len <= 16 {
        for i in 0..len {
            let (a, b) = (ring[i], ring[(i + 1) % len]);
            mesh.consume(size(len)?)?;
            if !split.data.is_empty() {
                split.push(a)?;
            }
            let mut start = split.data.len();
            for &p in &ring {
                if a.min(b) < p && p < a.max(b) && turn(a, b, p) == 0 {
                    if split.data.is_empty() {
                        split.room(i + 1)?;
                        split.data.extend_from_slice(&ring[..=i]);
                        start = i + 1;
                    }
                    split.push(p)?;
                }
            }
            let cuts = &mut split.data[start..];
            cuts.sort_unstable();
            if a > b {
                cuts.reverse();
            }
        }
    } else {
        // O(V log V) sorted spatial lookup for collinear contact points on large polygons.
        let _sort_scratch =
            mesh.budget.reserve(Class::Scratch, size(len)?.checked_mul(16).ok_or(Error::Reduce)?)?;
        let mut by_x = crate::buffer(len)?;
        by_x.extend_from_slice(&ring);
        by_x.sort_unstable();
        by_x.dedup();
        let mut by_y = crate::buffer(by_x.len())?;
        by_y.extend_from_slice(&by_x);
        by_y.sort_unstable_by_key(|&[x, y]| (y, x));
        mesh.consume(size(len)?)?;
        for i in 0..len {
            let (a, b) = (ring[i], ring[(i + 1) % len]);
            if !split.data.is_empty() {
                split.push(a)?;
            }
            let mut start = split.data.len();
            let mut push_cut = |p: Point| -> Result<()> {
                mesh.consume(1)?;
                if split.data.is_empty() {
                    split.room(i + 1)?;
                    split.data.extend_from_slice(&ring[..=i]);
                    start = i + 1;
                }
                split.push(p)
            };
            if a[1] == b[1] {
                let (x_lo, x_hi, y) = (a[0].min(b[0]), a[0].max(b[0]), a[1]);
                let lo = by_y.partition_point(|&[px, py]| (py, px) <= (y, x_lo));
                for &p in &by_y[lo..] {
                    if p[1] != y || p[0] >= x_hi {
                        break;
                    }
                    push_cut(p)?;
                }
            } else if a[0] == b[0] {
                let (y_lo, y_hi, x) = (a[1].min(b[1]), a[1].max(b[1]), a[0]);
                let lo = by_x.partition_point(|&[px, py]| (px, py) <= (x, y_lo));
                for &p in &by_x[lo..] {
                    if p[0] != x || p[1] >= y_hi {
                        break;
                    }
                    push_cut(p)?;
                }
            } else {
                let (x_lo, x_hi) = (a[0].min(b[0]), a[0].max(b[0]));
                let (y_lo, y_hi) = (a[1].min(b[1]), a[1].max(b[1]));
                let lo = by_x.partition_point(|&[px, _]| px <= x_lo);
                for &p in &by_x[lo..] {
                    if p[0] >= x_hi {
                        break;
                    }
                    if p[1] > y_lo && p[1] < y_hi && turn(a, b, p) == 0 {
                        push_cut(p)?;
                    }
                }
            }
            let cuts = &mut split.data[start..];
            cuts.sort_unstable();
            if a > b {
                cuts.reverse();
            }
        }
    }
    if !split.data.is_empty() {
        split.data.dedup();
        ring = split.data;
    }
    for i in 0..ring.len() {
        mesh.edge(source, ring[i], ring[(i + 1) % ring.len()])?;
    }
    if mesh.mode == MeshMode::BitmapCoverage {
        // Bitmap consumers discard all triangles and scan-fill directly from the directed
        // contour edges. Keep one synthetic bounds row so `filter_elements` sees exact
        // per-element bounds while skipping the O(V^2) ear-clipping pass completely.
        let mut lo = ring[0];
        let mut hi = ring[0];
        for &p in &ring[1..] {
            lo[0] = lo[0].min(p[0]);
            lo[1] = lo[1].min(p[1]);
            hi[0] = hi[0].max(p[0]);
            hi[1] = hi[1].max(p[1]);
        }
        return mesh.triangle(source, [lo, hi, hi]);
    }
    let mut i = 0;
    let mut tried = 0;
    let mut emitted = 0i128;
    while ring.len() >= 3 {
        let len = ring.len();
        // Peel A-B-A before either copy of A can become a false ear.
        // Removing B and the second A preserves the exact perimeter parity.
        if tried == 0 {
            mesh.consume(size(len)?)?;
            if let Some(start) = (0..len).find(|&j| ring[j] == ring[(j + 2) % len]) {
                ring.rotate_left(start);
                ring.drain(1..3);
                i = 0;
                continue;
            }
        }
        let a = ring[(i + len - 1) % len];
        let b = ring[i];
        let c = ring[(i + 1) % len];
        let cross = turn(a, b, c);
        mesh.consume(size(len)?)?;
        // A collinear vertex can be the junction of an earlier ear and
        // the original perimeter. Keep it for the next positive-area ear
        // so triangle sides still cancel exactly before device snapping.
        // At a repeated tip, another incident edge can leave the tip
        // through the ear and cross its diagonal even if neither endpoint
        // is strictly inside it. A bridge on the ear boundary is harmless.
        let enters = |p| turn(a, b, p) > 0 && turn(b, c, p) > 0;
        let blocked = |(j, &p): (usize, &Point)| {
            contains(a, b, c, p)
                || (p == b
                    && j != i
                    && (enters(ring[(j + len - 1) % len]) || enters(ring[(j + 1) % len])))
        };
        if cross > 0 && !ring.iter().enumerate().any(blocked) {
            mesh.triangle(source, [a, b, c])?;
            emitted += cross;
            ring.remove(i);
            i %= ring.len();
            tried = 0;
        } else {
            i = (i + 1) % len;
            tried += 1;
            if tried == len {
                // A subdivided return can leave a line with no adjacent
                // inverse pair. Only an entirely collinear tail is harmless.
                mesh.consume(size(len)?)?;
                if ring.iter().all(|&p| turn(a, b, p) == 0) {
                    break;
                }
                return Err(invalid());
            }
        }
    }
    if emitted != area.abs() {
        return Err(invalid());
    }
    Ok(())
}
