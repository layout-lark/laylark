//! Edge evaluation at a pixel center, using unsigned products up to
//! (2^64 - 1)^2. No signed determinant or doubled product can overflow.
use super::*;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Cut {
    // floor(2 * intersection), and whether that floor discarded a fraction.
    twice: i128,
    fractional: bool,
}

impl Cut {
    /// a and b are ordered on axis i and a[i] <= at < b[i].
    pub(super) fn at(a: Point, b: Point, i: usize, at: i128) -> Result<Self> {
        let j = 1 - i;
        let span =
            u128::try_from(i128::from(b[i]) - i128::from(a[i])).map_err(|_| Error::Reduce)?;
        let offset = u128::try_from(at - i128::from(a[i])).map_err(|_| Error::Reduce)?;
        if offset >= span {
            return Err(Error::Protocol("invalid scan position"));
        }
        let delta = i128::from(b[j]) - i128::from(a[j]);
        if delta == 0 {
            return Ok(Self { twice: 2 * i128::from(a[j]), fractional: false });
        }
        let mag = delta.unsigned_abs();
        let product = offset.checked_mul(mag).ok_or(Error::Reduce)?;
        // 2 * mag * (offset + 1/2) / span. The tail is below 3 * 2^64.
        let tail = 2 * (product % span) + mag;
        let magnitude =
            i128::try_from(2 * (product / span) + tail / span).map_err(|_| Error::Reduce)?;
        let fractional = !tail.is_multiple_of(span);
        let step = if delta < 0 { -magnitude - i128::from(fractional) } else { magnitude };
        Ok(Self { twice: 2 * i128::from(a[j]) + step, fractional })
    }

    // A center exactly on a sloped side passes raster.js convex's e >= 0.
    // Shifts are doubled so half-widths of odd cross bands stay exact.
    pub(super) fn start(self, shift: i128) -> i128 {
        (self.twice + shift + i128::from(self.fractional)).div_euclid(2)
    }
    pub(super) fn end(self, shift: i128) -> i128 {
        (self.twice + shift + 1).div_euclid(2)
    }
}

// Row masks of the two diagonals at unit stroke. Keep both pixels
// at an integral intersection, as in band() below.
struct SmallBox {
    cross: [u8; 8],
    work: u64,
}
const fn small_box(w: usize, h: usize) -> SmallBox {
    let (major, minor) = if w >= h { (w, h) } else { (h, w) };
    let mut cross = [0u8; 8];
    let mut work = 34 + 9 * h + 8 * major;
    let mut i = 0;
    while i < major {
        let n = (2 * i + 1) * minor;
        let end = n / (2 * major);
        let tie = n % (2 * major) == 0;
        if w >= h && tie {
            work += 6;
        }
        let mut j = end - tie as usize;
        while j <= end {
            if w >= h {
                cross[j] |= 1 << i;
                cross[minor - 1 - j] |= 1 << i;
            } else {
                cross[i] |= (1 << j) | (1 << (minor - 1 - j));
            }
            j += 1;
        }
        i += 1;
    }
    SmallBox { cross, work: work as u64 }
}
static BOXES: [SmallBox; 64] = {
    let mut table = [const { small_box(1, 1) }; 64];
    let mut i = 0;
    while i < 64 {
        table[i] = small_box(i % 8 + 1, i / 8 + 1);
        i += 1;
    }
    table
};

// For a two-device-pixel pen, the diagonal caps and the inner frame
// extend beyond some small rectangles. Generate the exact row masks with
// the ordinary rasterizer, once per size, rather than approximating them.
struct Stamp {
    runs: Vec<(Plane, usize, u32)>,
    planes: u16,
    work: u64,
}
static STAMPS: [std::sync::OnceLock<Stamp>; 256] = [const { std::sync::OnceLock::new() }; 256];

impl Tile<'_> {
    fn stamp(&mut self, x: usize, y: usize, w: usize, h: usize) -> Result<()> {
        let slot = &STAMPS[(h - 1) * 16 + w - 1];
        if slot.get().is_none() {
            let spec = Spec { width: 32, height: 32, origin: [-2, -2], ..self.spec };
            let mut temp = Raster::new(self.budget, spec, 1_000_000)?;
            let before = temp.tile.work;
            temp.tile.rectangle([0; 2], [w as i64, h as i64], true)?;
            let mut runs = Vec::new();
            let mut planes = 0u16;
            for plane in [
                Plane::Interior,
                Plane::Bottom,
                Plane::Top,
                Plane::Left,
                Plane::Right,
                Plane::Vertex,
                Plane::CrossHorizontal,
                Plane::CrossVertical,
            ] {
                for (i, row) in temp.tile.plane(plane)?.as_chunks::<4>().0.iter().rev().enumerate()
                {
                    let word = u32::from_le_bytes(*row);
                    if word != 0 {
                        planes |= 1u16 << (plane as u8);
                        runs.push((plane, i, word));
                    }
                }
            }
            let _ = slot.set(Stamp { runs, planes, work: before - temp.tile.work });
        }
        let stamp = slot.get().unwrap();
        charge(&mut self.work, stamp.work)?;
        let map = self.changes.as_mut().unwrap();
        let start = x - 2;
        let shift = start % 64;
        for &(plane, row, word) in &stamp.runs {
            let py = y - 2 + row;
            if map.sparse() {
                map.put(plane, start / 64, py, u64::from(word) << shift)?;
                if shift > 44 {
                    let hi = u64::from(word) >> (64 - shift);
                    if hi != 0 {
                        map.put(plane, start / 64 + 1, py, hi)?;
                    }
                }
            } else {
                let bit = (self.spec.height as usize - 1 - py) * self.spec.width as usize + start;
                let mut j = plane as usize * self.stride as usize + bit / 8;
                let mut v = word << (bit % 8);
                while v != 0 {
                    self.bytes[j] |= v as u8;
                    v >>= 8;
                    j += 1;
                }
            }
        }
        if !map.sparse() {
            map.mark(stamp.planes, [start, y - 2], [x + w + 1, y + h + 1]);
        }
        Ok(())
    }

    // Folded cells are whole rectangles, never clipped in this path.
    // Mark only the 7 planes actually written (never TextOrigin or the unused cross plane),
    // and use a single-block fast loop on sparse writers when the box fits inside one 64x64 block.
    fn small_box(&mut self, x: usize, y: usize, w: usize, h: usize) -> Result<()> {
        let glyph = &BOXES[(h - 1) * 8 + w - 1];
        charge(&mut self.work, glyph.work)?;
        let cross = if w >= h { Plane::CrossHorizontal } else { Plane::CrossVertical };
        if let Some(map) = &mut self.changes
            && map.sparse()
        {
            let shift = x % 64;
            if y / 64 == (y + h) / 64 && shift + w < 64 {
                let bx = x / 64;
                let by = y / 64;
                let y0 = y % 64;
                let span = ((1u64 << w) - 1) << shift;
                let left = 1u64 << shift;
                let right = 1u64 << (shift + w - 1);
                let verts = (1u64 | (1u64 << w)) << shift;
                map.block_words_mut(Plane::Bottom, bx, by)?[y0] |= span;
                map.block_words_mut(Plane::Top, bx, by)?[y0 + h - 1] |= span;
                {
                    let vw = map.block_words_mut(Plane::Vertex, bx, by)?;
                    vw[y0] |= verts;
                    vw[y0 + h] |= verts;
                }
                for dst in &mut map.block_words_mut(Plane::Interior, bx, by)?[y0..y0 + h] {
                    *dst |= span;
                }
                for dst in &mut map.block_words_mut(Plane::Left, bx, by)?[y0..y0 + h] {
                    *dst |= left;
                }
                for dst in &mut map.block_words_mut(Plane::Right, bx, by)?[y0..y0 + h] {
                    *dst |= right;
                }
                let cw = map.block_words_mut(cross, bx, by)?;
                for (dst, &bits) in cw[y0..y0 + h].iter_mut().zip(&glyph.cross[..h]) {
                    *dst |= u64::from(bits) << shift;
                }
                return Ok(());
            }
            let bx = x / 64;
            let mut put_sparse = |p: Plane, row: usize, bits: u16| -> Result<()> {
                if bits == 0 {
                    return Ok(());
                }
                map.put(p, bx, y + row, u64::from(bits) << shift)?;
                if shift > 55 {
                    let hi = u64::from(bits) >> (64 - shift);
                    if hi != 0 {
                        map.put(p, bx + 1, y + row, hi)?;
                    }
                }
                Ok(())
            };
            let span = (1 << w) - 1;
            put_sparse(Plane::Bottom, 0, span)?;
            put_sparse(Plane::Top, h - 1, span)?;
            put_sparse(Plane::Vertex, 0, 1 | (1 << w))?;
            put_sparse(Plane::Vertex, h, 1 | (1 << w))?;
            for row in 0..h {
                put_sparse(Plane::Interior, row, span)?;
                put_sparse(Plane::Left, row, 1)?;
                put_sparse(Plane::Right, row, 1 << (w - 1))?;
                put_sparse(cross, row, u16::from(glyph.cross[row]))?;
            }
            return Ok(());
        }
        if let Some(map) = &mut self.changes {
            let planes_mask: u16 = (1 << Plane::Interior as u8)
                | (1 << Plane::Bottom as u8)
                | (1 << Plane::Top as u8)
                | (1 << Plane::Left as u8)
                | (1 << Plane::Right as u8)
                | (1 << Plane::Vertex as u8)
                | (1 << cross as u8);
            map.mark(planes_mask, [x, y], [x + w, y + h]);
        }
        let pitch = self.spec.width as usize;
        let base = (self.spec.height as usize - 1 - y) * pitch + x;
        let stride = self.stride as usize;
        let mut put_dense = |p: Plane, row: usize, bits: u16| {
            let i = base - row * pitch;
            let j = p as usize * stride + i / 8;
            let v = bits << (i % 8);
            self.bytes[j] |= v as u8;
            if v > 255 {
                self.bytes[j + 1] |= (v >> 8) as u8;
            }
        };
        let span = (1 << w) - 1;
        put_dense(Plane::Bottom, 0, span);
        put_dense(Plane::Top, h - 1, span);
        put_dense(Plane::Vertex, 0, 1 | (1 << w));
        put_dense(Plane::Vertex, h, 1 | (1 << w));
        for row in 0..h {
            put_dense(Plane::Interior, row, span);
            put_dense(Plane::Left, row, 1);
            put_dense(Plane::Right, row, 1 << (w - 1));
            put_dense(cross, row, u16::from(glyph.cross[row]));
        }
        Ok(())
    }

    pub(super) fn rectangle(&mut self, a: Point, b: Point, whole: bool) -> Result<()> {
        if a[0] > b[0] || a[1] > b[1] {
            return Err(Error::Protocol("inverted rectangle"));
        }
        if whole
            && self.subpixel_limit > 0
            && a[0].abs_diff(b[0]) <= self.subpixel_limit
            && a[1].abs_diff(b[1]) <= self.subpixel_limit
        {
            return self.cover_micro_cached(a, b);
        }
        // A snapped point has no interior, nonzero side or diagonal.
        // Repeated vertex hits are idempotent on an OR plane.
        if a == b {
            return if whole { self.mark(Plane::Vertex, a) } else { Ok(()) };
        }
        if whole
            && let Some(map) = &self.changes
            && let Some((lo, hi, cost)) = map.last
            && a == lo
            && b == hi
        {
            return charge(&mut self.work, cost);
        }
        if whole
            && self.changes.is_some()
            && self.spec.k == 2
            && self.spec.cross_width == 2
            && self.spec.step == 1
            && self.spec.planes == ALL_PLANES
            && (1..=16).contains(&a[0].abs_diff(b[0]))
            && (1..=16).contains(&a[1].abs_diff(b[1]))
            && (0..2).all(|i| {
                i128::from(a[i]) >= self.spec.lo(i) + 2 && i128::from(b[i]) + 1 < self.spec.hi(i)
            })
        {
            let before = self.work;
            self.stamp(
                (a[0] - i64::from(self.spec.origin[0])) as usize,
                (a[1] - i64::from(self.spec.origin[1])) as usize,
                (b[0] - a[0]) as usize,
                (b[1] - a[1]) as usize,
            )?;
            self.changes.as_mut().unwrap().last = Some((a, b, before - self.work));
            return Ok(());
        }
        if whole
            && self.spec.k == 1
            && self.spec.cross_width == 1
            && self.spec.step == 1
            && self.spec.planes == ALL_PLANES
            && (1..=8).contains(&a[0].abs_diff(b[0]))
            && (1..=8).contains(&a[1].abs_diff(b[1]))
            && (0..2)
                .all(|i| i128::from(a[i]) >= self.spec.lo(i) && i128::from(b[i]) < self.spec.hi(i))
        {
            let before = self.work;
            self.small_box(
                (a[0] - i64::from(self.spec.origin[0])) as usize,
                (a[1] - i64::from(self.spec.origin[1])) as usize,
                (b[0] - a[0]) as usize,
                (b[1] - a[1]) as usize,
            )?;
            if let Some(map) = &mut self.changes {
                map.last = Some((a, b, before - self.work));
            }
            return Ok(());
        }
        // A unit folded box at unit stroke covers the same sample with
        // all four sides and both diagonals. Vertices include the far edges.
        if whole
            && self.spec.k == 1
            && self.spec.cross_width == 1
            && self.spec.step == 1
            && a[0].abs_diff(b[0]) == 1
            && a[1].abs_diff(b[1]) == 1
            && self.spec.planes == ALL_PLANES
        {
            let x = i128::from(a[0]) - self.spec.lo(0);
            let y = i128::from(a[1]) - self.spec.lo(1);
            let w = i128::from(self.spec.width);
            let h = i128::from(self.spec.height);
            if x >= 0 && x + 1 < w && y >= 0 && y + 1 < h {
                charge(&mut self.work, 51)?;
                let bit = ((h - 1 - y) * w + x) as usize;
                let stride = self.stride as usize;
                for p in [
                    Plane::Interior,
                    Plane::Top,
                    Plane::Bottom,
                    Plane::Left,
                    Plane::Right,
                    Plane::CrossHorizontal,
                    Plane::Vertex,
                ] {
                    self.bytes[p as usize * stride + bit / 8] |= 1 << (bit % 8);
                }
                for i in [bit + 1, bit - w as usize, bit - w as usize + 1] {
                    self.bytes[Plane::Vertex as usize * stride + i / 8] |= 1 << (i % 8);
                }
                return Ok(());
            }
        }
        self.cover(Plane::Interior, a.map(i128::from), b.map(i128::from))?;
        if whole {
            let c = [b[0], a[1]];
            let d = [a[0], b[1]];
            for (p, q) in [(a, c), (c, b), (b, d), (d, a)] {
                self.outline(p, q)?;
            }
            self.band(a, b, true)?;
            self.band(c, d, true)?;
        }
        Ok(())
    }

    pub(super) fn outline(&mut self, a: Point, b: Point) -> Result<()> {
        self.mark(Plane::Vertex, a)?;
        self.mark(Plane::Vertex, b)?;
        self.band(a, b, false)
    }

    pub(super) fn band(&mut self, a: Point, b: Point, cross: bool) -> Result<()> {
        if a == b {
            return Ok(());
        }
        let horizontal = a[0].abs_diff(b[0]) >= a[1].abs_diff(b[1]);
        let i = usize::from(!horizontal);
        let j = 1 - i;
        let increasing = a[i] < b[i];
        let plane = match (cross, horizontal, increasing) {
            (true, true, _) => Plane::CrossHorizontal,
            (true, false, _) => Plane::CrossVertical,
            (false, true, true) => Plane::Bottom,
            (false, true, false) => Plane::Top,
            (false, false, true) => Plane::Right,
            (false, false, false) => Plane::Left,
        };
        if !self.spec.has(plane) {
            return Ok(());
        }
        let (a, b) = if increasing { (a, b) } else { (b, a) };
        let start = i128::from(a[i]).max(self.spec.lo(i));
        let end = i128::from(b[i]).min(self.spec.hi(i));
        if start >= end {
            return Ok(());
        }
        // Short unit-width diagonals dominate dense overview boxes. At
        // each major-axis center the inclusive strip covers floor(y),
        // and also y-1 exactly when the intersection is integral. Relative
        // products fit i64 even when the world origin is near i64::MIN.
        if cross && self.spec.step == 1 && self.spec.cross_width == 1 && a[i].abs_diff(b[i]) <= 4096
        {
            let span = b[i] - a[i];
            let delta = b[j] - a[j];
            let pitch = 2 * span;
            let origin = self.spec.origin.map(i64::from);
            let width = i64::from(self.spec.width);
            let height = i64::from(self.spec.height);
            let minor = if horizontal { height } else { width };
            let at0 = (start - i128::from(a[i])) as i64;
            let mut n = (2 * at0 + 1) * delta;
            let length = (end - start) as i64;
            let base = start as i64 - origin[i];
            let range = self.range(plane)?;
            if let Some(map) = &mut self.changes {
                let mut lo = [0; 2];
                let mut hi = [0; 2];
                lo[i] = base as usize;
                hi[i] = (base + length - 1) as usize;
                let sample = |v: i64| v.saturating_sub(origin[j]).clamp(0, minor - 1) as usize;
                lo[j] = sample(a[j].min(b[j]).saturating_sub(1));
                hi[j] = sample(a[j].max(b[j]));
                map.mark(1 << plane as u8, lo, hi);
            }
            let sparse = self.changes.as_mut().filter(|m| m.sparse());
            let mut sparse = sparse;
            let bits = if sparse.is_some() { &mut self.bytes[..0] } else { &mut self.bytes[range] };
            let mut work = length as u64;
            for t in 0..length {
                let y = i128::from(a[j]) + i128::from(n.div_euclid(pitch)) - i128::from(origin[j]);
                let low = y - i128::from(n.rem_euclid(pitch) == 0);
                for m in low.max(0)..=y.min(i128::from(minor - 1)) {
                    let (x, y) =
                        if horizontal { (base + t, m as i64) } else { (m as i64, base + t) };
                    let bit = ((height - 1 - y) * width + x) as usize;
                    if let Some(map) = &mut sparse {
                        map.put(plane, x as usize / 64, y as usize, 1 << (x % 64))?;
                    } else {
                        bits[bit / 8] |= 1 << (bit % 8);
                    }
                    work += 3;
                }
                // The general path charges a two-pixel horizontal span once.
                if !horizontal && low < y && low >= 0 && y < i128::from(minor) {
                    work -= 3;
                }
                n += 2 * delta;
            }
            return charge(&mut self.work, work);
        }
        let k = 2 * i128::from(self.spec.k);
        let width = i128::from(self.spec.cross_width);
        let (lower, upper) = if cross {
            (-width, width)
        } else if increasing == horizontal {
            (0, k)
        } else {
            (-k, 0)
        };
        let mut lo = [0; 2];
        let mut hi = lo;
        // Constant or monotone strip along the major axis. Its centers
        // advance by at most one minor pixel at a time. Within one coarse
        // sample, the first and last cuts therefore bound a gapless union.
        let mut at = start;
        while at < end {
            charge(&mut self.work, 1)?;
            let step = i128::from(self.spec.step);
            let next =
                if a[j] == b[j] { end } else { end.min(at + step - (at - self.spec.lo(i)) % step) };
            let first = Cut::at(a, b, i, at)?;
            let last =
                if next == at + 1 || a[j] == b[j] { first } else { Cut::at(a, b, i, next - 1)? };
            lo[i] = at;
            hi[i] = next;
            lo[j] = first.min(last).start(lower);
            hi[j] = first.max(last).end(upper);
            self.cover(plane, lo, hi)?;
            at = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_view::budget::Usage;

    #[test]
    fn unit_cross_matches_exact_cuts_for_horizontal_vertical_and_clipped_lines() -> Result<()> {
        let budget = Budget::new(Usage { limit: 65536, ..Default::default() }, None)?;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [-4, -5],
            width: 19,
            height: 17,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        for dy in -18i64..=18 {
            for dx in 1i64..=18 {
                let mut actual = Raster::new(&budget, spec, 100000)?;
                let mut expected = Raster::new(&budget, spec, 100000)?;
                let (mut a, mut b) = ([-6, 4], [dx - 6, dy + 4]);
                actual.paint(Shape::Cross(b, a))?;
                let i = usize::from(dy.abs() > dx);
                let j = 1 - i;
                if a[i] > b[i] {
                    std::mem::swap(&mut a, &mut b);
                }
                let plane = if i == 0 { Plane::CrossHorizontal } else { Plane::CrossVertical };
                for x in a[i]..b[i] {
                    let cut = Cut::at(a, b, i, x.into())?;
                    let mut p = [0; 2];
                    p[i] = x;
                    for y in cut.start(-1)..cut.end(1) {
                        p[j] = y as i64;
                        expected.tile.mark(plane, p)?;
                    }
                }
                assert_eq!(actual.tile.bytes, expected.tile.bytes, "{dx} {dy}");
            }
        }
        Ok(())
    }

    #[test]
    fn tracked_small_boxes_match_bits_and_charges() -> Result<()> {
        let budget = Budget::new(Usage { limit: 1 << 20, ..Default::default() }, None)?;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [-5, -5],
            width: 135,
            height: 75,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        for w in 1..=8 {
            for h in 1..=8 {
                let mut plain = Raster::new(&budget, spec, 1000000)?;
                let mut tracked = Raster::tracked(&budget, spec, 1000000, false)?;
                for x in 53..=60 {
                    for writer in [&mut plain, &mut tracked] {
                        writer.paint(Shape::Rect([x, 58], [x + w, 58 + h]))?;
                    }
                }
                let a = plain.finish()?;
                tracked.extract(|b, dirty| {
                    assert!(dirty.intersects(Plane::Vertex, [64, 64], [65, 65]));
                    assert_eq!(a.remaining_work(), b.remaining_work(), "{w} {h}");
                    assert!(a.bytes == b.bytes, "{w} {h}");
                    Ok(())
                })?;
                tracked.extract(|_, _| panic!("unchanged"))?;
            }
        }
        Ok(())
    }

    #[test]
    fn unit_box_fast_path_matches_clipped_general_path() -> Result<()> {
        let budget = Budget::new(Usage { limit: 65536, ..Default::default() }, None)?;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [-5, -5],
            width: 23,
            height: 19,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        let mut full = Raster::new(&budget, spec, 10000)?;
        let mut general = Raster::new(
            &budget,
            Spec { planes: ALL_PLANES & !(1 << Plane::TextOrigin as u8), ..spec },
            10000,
        )?;
        for x in [-6, -5, 2, 6, 16, 17] {
            for y in [-6, -5, 0, 7, 12, 13] {
                full.paint(Shape::Rect([x, y], [x + 1, y + 1]))?;
                general.paint(Shape::Rect([x, y], [x + 1, y + 1]))?;
            }
        }
        let a = full.finish()?;
        let b = general.finish()?;
        for p in [
            Plane::Interior,
            Plane::Left,
            Plane::Right,
            Plane::Top,
            Plane::Bottom,
            Plane::Vertex,
            Plane::CrossHorizontal,
            Plane::CrossVertical,
        ] {
            assert_eq!(a.plane(p)?, b.plane(p)?, "{p:?}");
        }
        Ok(())
    }

    #[test]
    fn small_box_sparse_fast_path_and_exact_7_plane_dirty_mask() -> Result<()> {
        let budget = Budget::new(Usage { limit: 4 << 20, ..Default::default() }, None)?;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [0; 2],
            width: 128,
            height: 128,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        // Test both single-block ([10, 12]) and 64x64 block-straddling ([60, 60]) positions.
        for [ox, oy] in [[10i64, 12], [60, 60]] {
            for w in 1..=8i64 {
                for h in 1..=8i64 {
                    let mut dense = Raster::new(&budget, spec, 1_000_000)?;
                    let mut sparse = Raster::sparse(&budget, spec, 1_000_000, false)?;
                    dense.paint(Shape::Rect([ox, oy], [ox + w, oy + h]))?;
                    sparse.paint(Shape::Rect([ox, oy], [ox + w, oy + h]))?;
                    let dt = dense.finish()?;
                    sparse.extract(|_, changes| {
                        // TextOrigin must NEVER be marked dirty by small_box.
                        assert!(
                            !changes.intersects(Plane::TextOrigin, [0, 0], [127, 127]),
                            "TextOrigin falsely dirtied for w={w} h={h} at ({ox},{oy})"
                        );
                        // Unused cross plane must NOT be marked dirty.
                        let unused_cross =
                            if w >= h { Plane::CrossVertical } else { Plane::CrossHorizontal };
                        assert!(
                            !changes.intersects(unused_cross, [0, 0], [127, 127]),
                            "unused {unused_cross:?} falsely dirtied for w={w} h={h} at ({ox},{oy})"
                        );
                        for plane in crate::stamp::ALL_PLANE_LIST {
                            for y in 0..128usize {
                                for col in 0..2usize {
                                    let got = changes.word(plane, col, y);
                                    let mut want = 0u64;
                                    for bit in 0..64usize {
                                        let top_row = (127 - y) as u16;
                                        let x = (col * 64 + bit) as u16;
                                        if dt.sample(plane, x, top_row)? {
                                            want |= 1u64 << bit;
                                        }
                                    }
                                    assert_eq!(
                                        got, want,
                                        "sparse!=dense plane={plane:?} w={w} h={h} ox={ox} oy={oy} col={col} y={y}"
                                    );
                                }
                            }
                        }
                        Ok(())
                    })?;
                }
            }
        }
        // k=2 Stamp must also keep TextOrigin clean on tracked/sparse tiles.
        let spec_k2 = Spec { k: 2, cross_width: 2, ..spec };
        let mut sparse_k2 = Raster::sparse(&budget, spec_k2, 1_000_000, false)?;
        sparse_k2.paint(Shape::Rect([16, 16], [24, 20]))?;
        sparse_k2.extract(|_, changes| {
            assert!(!changes.intersects(Plane::TextOrigin, [0, 0], [127, 127]));
            assert!(changes.intersects(Plane::Interior, [16, 16], [24, 20]));
            Ok(())
        })?;
        Ok(())
    }
}
