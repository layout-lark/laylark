//! Even-odd scan conversion for jointly supplied rings. A W16 triangle
//! contributes fill only. Outlines are separate and retain their direction.
use super::stroke::Cut;
use super::*;

#[derive(Clone, Copy)]
pub(crate) struct Edge(pub(crate) Point, pub(crate) Point);
impl Edge {
    fn key(self) -> (Point, Point) {
        (self.0.min(self.1), self.0.max(self.1))
    }
    fn cut(self, y: i128) -> Result<Option<Cut>> {
        let (a, b) = if self.0[1] < self.1[1] { (self.0, self.1) } else { (self.1, self.0) };
        if i128::from(a[1]) <= y && y < i128::from(b[1]) {
            Ok(Some(Cut::at(a, b, 1, y)?))
        } else {
            Ok(None)
        }
    }
}

fn collinear(a: Point, b: Point, c: Point) -> bool {
    let delta = |p: Point, i: usize| i128::from(p[i]) - i128::from(a[i]);
    // Each factor is a difference of two signed 64-bit values.
    let product = |x: i128, y: i128| (x.signum() * y.signum(), x.unsigned_abs() * y.unsigned_abs());
    product(delta(b, 0), delta(c, 1)) == product(delta(c, 0), delta(b, 1))
}

pub(crate) fn sort_cost(n: u64) -> Result<u64> {
    n.checked_mul(u64::from(n.max(1).ilog2()) + 1).ok_or(Error::Reduce)
}

impl Tile<'_> {
    pub(super) fn triangle(&mut self, [a, b, c]: [Point; 3]) -> Result<()> {
        if !self.spec.has(Plane::Interior) || collinear(a, b, c) {
            return Ok(());
        }
        let edges = [Edge(a, b), Edge(b, c), Edge(c, a)];
        let bottom = a[1].min(b[1]).min(c[1]);
        let top = a[1].max(b[1]).max(c[1]);
        for y in self.rows(bottom, top) {
            charge(&mut self.work, 3)?;
            let mut left = None;
            for edge in edges {
                if let Some(cut) = edge.cut(y)? {
                    if let Some(prev) = left {
                        self.span(y, cut.min(prev), cut.max(prev))?;
                    }
                    left = Some(cut);
                }
            }
        }
        Ok(())
    }

    fn span(&mut self, y: i128, left: Cut, right: Cut) -> Result<()> {
        self.cover(Plane::Interior, [left.start(0), y], [right.end(0), y + 1])
    }

    fn rows(&self, min: i64, max: i64) -> std::ops::Range<i128> {
        i128::from(min).max(self.spec.lo(1))..i128::from(max).min(self.spec.hi(1))
    }

    pub(super) fn polygon(&mut self, rings: &[&[Point]], units_per_pixel: u32) -> Result<()> {
        if units_per_pixel == 0 {
            return Err(Error::Protocol("zero polygon denominator"));
        }
        charge(&mut self.work, size(rings.len())?)?;
        let n = rings
            .iter()
            .try_fold(0usize, |sum, r| sum.checked_add(r.len()).ok_or(Error::Reduce))?;
        let count = size(n)?;
        charge(&mut self.work, sort_cost(count)?)?;
        // Two i64 points per edge. Cut has an i128 and a flag, charged at 32 bytes.
        let _scratch =
            self.budget.reserve(Class::Scratch, count.checked_mul(64).ok_or(Error::Reduce)?)?;
        let mut edges = buffer(n)?;
        for &ring in rings {
            let Some(&a) = ring.first() else { continue };
            let Some(&b) = ring.iter().find(|&&p| p != a) else { continue };
            if ring.iter().all(|&c| collinear(a, b, c)) {
                continue;
            }
            let mut from = a;
            for &to in ring[1..].iter().chain(std::iter::once(&a)) {
                if from != to {
                    edges.push(Edge(from, to));
                }
                from = to;
            }
        }
        // Pair bridges on exact numerators. Distinct sides of a narrow tab can
        // coincide on the device grid and must still emit both directed outlines.
        edges.sort_unstable_by_key(|e| (e.key(), e.0 > e.1));
        let pixel = |[x, y]: Point| -> Result<Point> {
            if units_per_pixel == 1 {
                return Ok([x, y]);
            }
            let d = i128::from(units_per_pixel);
            Ok([snap(i128::from(x), d)?, snap(i128::from(y), d)?])
        };
        let mut at = 0;
        let mut kept = 0;
        while at < edges.len() {
            let e = edges[at];
            let mut net = 0i128;
            while at < edges.len() && edges[at].key() == e.key() {
                net += if edges[at].0 < edges[at].1 { 1 } else { -1 };
                at += 1;
            }
            if net == 0 {
                continue;
            }
            let (a, b) = e.key();
            let (a, b) = (pixel(a)?, pixel(b)?);
            let directed = if net >= 0 { Edge(a, b) } else { Edge(b, a) };
            for _ in 0..net.unsigned_abs() {
                edges[kept] = directed;
                kept += 1;
            }
        }
        edges.truncate(kept);
        for &Edge(a, b) in &edges {
            self.outline(a, b)?;
        }
        self.fill_edges(&edges)
    }

    /// Scan the complete boundary of one element using a Y-bucketed / sorted Active Edge Table
    /// (AET). The caller reserves storage for the supplied edges and one 32-byte cut per edge.
    pub(crate) fn fill_edges(&mut self, edges: &[Edge]) -> Result<()> {
        if !self.spec.has(Plane::Interior) || edges.is_empty() {
            return Ok(());
        }
        let kept = edges.len();
        charge(&mut self.work, size(kept)?)?;
        let (mut bottom, mut top) = (i64::MAX, i64::MIN);
        for &Edge(a, b) in edges {
            bottom = bottom.min(a[1]).min(b[1]);
            top = top.max(a[1]).max(b[1]);
        }
        let rows = self.rows(bottom, top);
        if rows.is_empty() {
            return Ok(());
        }
        let (y_start, y_end) = (rows.start, rows.end);

        #[derive(Clone, Copy)]
        struct SpanEdge {
            a: Point,
            b: Point,
            enter_y: i128,
            exit_y: i128,
        }
        let mut span_edges: Vec<SpanEdge> = buffer(kept)?;
        let mut actual_start = y_end;
        let mut actual_end = y_start;
        for &Edge(p, q) in edges {
            if p[1] == q[1] {
                continue;
            }
            let (a, b) = if p[1] < q[1] { (p, q) } else { (q, p) };
            let y_lo = i128::from(a[1]);
            let y_hi = i128::from(b[1]);
            if y_hi <= y_start || y_lo >= y_end {
                continue;
            }
            let enter_y = y_lo.max(y_start);
            actual_start = actual_start.min(enter_y);
            actual_end = actual_end.max(y_hi.min(y_end));
            span_edges.push(SpanEdge { a, b, enter_y, exit_y: y_hi });
        }
        let m = span_edges.len();
        if m == 0 || actual_start >= actual_end {
            return Ok(());
        }
        let mut cuts = buffer(m)?;
        let emit_row = |tile: &mut Tile<'_>, y: i128, cuts: &mut Vec<Cut>| -> Result<()> {
            charge(&mut tile.work, sort_cost(size(cuts.len())?)?)?;
            cuts.sort_unstable();
            let (pairs, odd) = cuts.as_chunks::<2>();
            if !odd.is_empty() {
                return Err(Error::Protocol("open scanline"));
            }
            for &[left, right] in pairs {
                // A collapsed span through a pixel center otherwise emits
                // that pixel because both sloping boundaries are inclusive.
                if left != right {
                    tile.span(y, left, right)?;
                }
            }
            Ok(())
        };

        if m <= 8 {
            for y in actual_start..actual_end {
                charge(&mut self.work, size(m)?)?;
                cuts.clear();
                for e in &span_edges {
                    if e.enter_y <= y && y < e.exit_y {
                        cuts.push(Cut::at(e.a, e.b, 1, y)?);
                    }
                }
                if !cuts.is_empty() {
                    emit_row(self, y, &mut cuts)?;
                }
            }
            return Ok(());
        }

        let h_span = usize::try_from(actual_end - actual_start).unwrap_or(usize::MAX);
        let mut active: Vec<SpanEdge> = buffer(m)?;
        if h_span <= 4096 && m >= 32 {
            // O(H + E) Y-bucketed AET with compact intrusive lists.
            let mut heads: Vec<u32> = buffer(h_span)?;
            heads.resize(h_span, u32::MAX);
            let mut next: Vec<u32> = buffer(m)?;
            for (idx, e) in span_edges.iter().enumerate() {
                let bucket = usize::try_from(e.enter_y - actual_start).unwrap_or(0);
                next.push(heads[bucket]);
                heads[bucket] = u32::try_from(idx).map_err(|_| Error::Capacity)?;
            }
            for (row, &head) in heads.iter().enumerate() {
                let y = actual_start + row as i128;
                active.retain(|e| e.exit_y > y);
                let mut cur = head;
                while cur != u32::MAX {
                    let i = cur as usize;
                    active.push(span_edges[i]);
                    cur = next[i];
                }
                if active.is_empty() {
                    continue;
                }
                charge(&mut self.work, size(active.len())?)?;
                cuts.clear();
                for e in &active {
                    cuts.push(Cut::at(e.a, e.b, 1, y)?);
                }
                emit_row(self, y, &mut cuts)?;
            }
        } else {
            // Sorted-by-enter_y AET with O(1) vertical gap skipping.
            span_edges.sort_unstable_by_key(|e| e.enter_y);
            let mut cursor = 0usize;
            let mut y = actual_start;
            while y < actual_end {
                active.retain(|e| e.exit_y > y);
                while cursor < m && span_edges[cursor].enter_y <= y {
                    active.push(span_edges[cursor]);
                    cursor += 1;
                }
                if active.is_empty() {
                    if cursor < m {
                        y = span_edges[cursor].enter_y;
                        continue;
                    }
                    break;
                }
                charge(&mut self.work, size(active.len())?)?;
                cuts.clear();
                for e in &active {
                    cuts.push(Cut::at(e.a, e.b, 1, y)?);
                }
                emit_row(self, y, &mut cuts)?;
                y += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_view::budget::Usage;

    fn reference_fill(spec: Spec, edges: &[Edge]) -> Vec<u8> {
        let budget = Budget::new(Usage { limit: 4 << 20, ..Default::default() }, None).unwrap();
        let mut tile = Raster::new(&budget, spec, 10_000_000).unwrap().tile;
        let (mut bottom, mut top) = (i64::MAX, i64::MIN);
        for &Edge(a, b) in edges {
            bottom = bottom.min(a[1]).min(b[1]);
            top = top.max(a[1]).max(b[1]);
        }
        let mut cuts = Vec::new();
        for y in tile.rows(bottom, top) {
            cuts.clear();
            for edge in edges {
                if let Some(cut) = edge.cut(y).unwrap() {
                    cuts.push(cut);
                }
            }
            cuts.sort_unstable();
            for pair in cuts.chunks_exact(2) {
                if pair[0] != pair[1] {
                    tile.span(y, pair[0], pair[1]).unwrap();
                }
            }
        }
        tile.plane(Plane::Interior).unwrap().to_vec()
    }

    #[test]
    fn aet_fill_edges_matches_naive_scanline_pixel_for_pixel() {
        let budget = Budget::new(Usage { limit: 8 << 20, ..Default::default() }, None).unwrap();
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [-16, -16],
            width: 256,
            height: 256,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };

        // 1. Small (<= 8 edges): sloped diamond + clipped top/bottom.
        let diamond = [
            Edge([10, -30], [120, 40]),
            Edge([120, 40], [30, 260]),
            Edge([30, 260], [-40, 80]),
            Edge([-40, 80], [10, -30]),
        ];

        // 2. Medium (9..31 edges): concave star + disjoint islands with vertical gap.
        let mut medium = Vec::new();
        let island_a = [[0, 0], [80, 0], [80, 30], [40, 15], [0, 30]];
        let island_b = [[10, 150], [120, 160], [110, 210], [60, 180], [20, 220]];
        for ring in [&island_a[..], &island_b[..]] {
            for i in 0..ring.len() {
                medium.push(Edge(ring[i], ring[(i + 1) % ring.len()]));
            }
        }

        // 3. Large (>= 32 edges, exercises Y-bucketed AET): serrated comb with sloped teeth & holes.
        let mut large = Vec::new();
        let mut outer = vec![[0i64, 0], [200, 0]];
        for k in (0..20).rev() {
            let x = k * 10;
            outer.push([x + 10, if k % 2 == 0 { 180 } else { 120 }]);
            outer.push([x, if k % 2 == 0 { 170 } else { 110 }]);
        }
        for i in 0..outer.len() {
            large.push(Edge(outer[i], outer[(i + 1) % outer.len()]));
        }
        // Add 4 diamond holes inside the comb.
        for h in 0..4 {
            let cx = 25 + h * 45;
            let cy = 55;
            let hole = [[cx, cy - 20], [cx - 15, cy], [cx, cy + 20], [cx + 15, cy]];
            for i in 0..hole.len() {
                large.push(Edge(hole[i], hole[(i + 1) % hole.len()]));
            }
        }
        assert!(large.len() >= 56);

        for (label, edges) in [
            ("small-diamond", &diamond[..]),
            ("medium-gap", &medium[..]),
            ("large-y-bucket-comb-holes", &large[..]),
        ] {
            let expected = reference_fill(spec, edges);
            let mut tile = Raster::new(&budget, spec, 10_000_000).unwrap().tile;
            tile.fill_edges(edges).unwrap();
            let actual = tile.plane(Plane::Interior).unwrap();
            assert_eq!(actual, expected.as_slice(), "AET pixel mismatch on {label}");
            assert!(actual.iter().any(|&b| b != 0), "{label} must produce non-empty fill");
        }
    }
}
