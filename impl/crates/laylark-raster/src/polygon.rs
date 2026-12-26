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

    /// Scan the complete boundary of one element. The caller reserves
    /// storage for the supplied edges and one 32-byte cut per edge.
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
        let mut cuts = buffer(kept)?;
        for y in self.rows(bottom, top) {
            charge(&mut self.work, size(kept)?)?;
            cuts.clear();
            for edge in edges {
                if let Some(cut) = edge.cut(y)? {
                    cuts.push(cut);
                }
            }
            charge(&mut self.work, sort_cost(size(cuts.len())?)?)?;
            cuts.sort_unstable();
            let (pairs, odd) = cuts.as_chunks::<2>();
            if !odd.is_empty() {
                return Err(Error::Protocol("open scanline"));
            }
            for &[left, right] in pairs {
                // A collapsed span through a pixel center otherwise emits
                // that pixel because both sloping boundaries are inclusive.
                if left != right {
                    self.span(y, left, right)?;
                }
            }
        }
        Ok(())
    }
}
