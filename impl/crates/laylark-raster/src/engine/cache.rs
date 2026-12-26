use super::*;

// Bounded hot set. It owns only charged plane storage. Pinned display
// batches are independent and are never reclaimed by this cache.
#[derive(Default)]
pub(super) struct Cache<'a> {
    slots: [Option<Entry<'a>>; 4],
}

pub(super) struct Entry<'a> {
    pub digest: Hash,
    pub view: Viewport,
    pub tile: Tile<'a>,
}

impl<'a> Cache<'a> {
    pub(super) fn insert(&mut self, entry: Entry<'a>) {
        self.slots.rotate_right(1);
        self.slots[0] = Some(entry);
    }
    pub(super) fn publish(&mut self, pending: &mut Self) {
        for slot in pending.slots.iter_mut().rev() {
            if let Some(e) = slot.take() {
                self.insert(e);
            }
        }
    }
    pub(super) fn evict(&mut self, stamp: Stamp, viewport: Viewport) -> u64 {
        let mut n = 0;
        for slot in self.slots.iter_mut().rev() {
            let Some(e) = slot else { continue };
            let s = e.tile.spec;
            if s.view != stamp.view
                || (!viewport.grid.halo
                    && (0..2).any(|i| {
                        s.hi(i) <= i128::from(viewport.device_box.min[i])
                            || s.lo(i) >= i128::from(viewport.device_box.max[i])
                    }))
            {
                *slot = None;
                n += 1;
            }
        }
        n
    }
    pub(super) fn find(&mut self, digest: Hash, view: Viewport, s: Spec) -> Option<&mut Tile<'a>> {
        self.slots
            .iter_mut()
            .flatten()
            .find(|e| {
                e.digest == digest
                    && e.view.grid == view.grid
                    && e.view.device_box == view.device_box
                    && e.tile.spec == s
            })
            .map(|e| &mut e.tile)
    }
    pub(super) fn preview(
        &self,
        digest: Hash,
        view: Viewport,
        dst: &mut Raster<'_>,
        z: Zoom,
    ) -> Result<()> {
        let t = dst.spec();
        for e in self.slots.iter().flatten() {
            let s = e.tile.spec;
            if e.digest != digest
                || s.revision != t.revision
                || s.layer != t.layer
                || s.group != t.group
                || t.planes & !s.planes != 0
                || s.k != t.k
                || s.cross_width != t.cross_width
                || e.view.grid.dpr != view.grid.dpr
                || !aligned(e.view, view, z).unwrap_or(false)
            {
                continue;
            }
            let scaled = |i: usize, x: i128| x * i128::from(z.numerator) + i128::from(z.offset[i]);
            if (0..2).all(|i| {
                scaled(i, s.lo(i)) <= t.lo(i) * i128::from(z.denominator)
                    && scaled(i, s.hi(i)) >= t.hi(i) * i128::from(z.denominator)
            }) {
                return dst.preview(&e.tile, z);
            }
        }
        Err(Error::Unavailable("no aligned preview source"))
    }
}

// Check both coefficients of the affine device map, including half-pixel
// viewport centers. Arithmetic overflow disables this optional optimization.
fn aligned(old: Viewport, new: Viewport, z: Zoom) -> Option<bool> {
    let (n, d) = (i128::from(z.numerator), i128::from(z.denominator));
    let (a, b) = (old.grid.dbu_per_pixel, new.grid.dbu_per_pixel);
    if n == 0
        || d == 0
        || d * i128::from(b.den) * i128::from(a.num) != n * i128::from(a.den) * i128::from(b.num)
    {
        return Some(false);
    }
    for i in 0..2 {
        let center = |v: Viewport| {
            i128::from(v.device_box.min[i])
                + i128::from(v.device_box.max[i])
                + 2 * i128::from(v.grid.offset[i])
        };
        let delta = d * center(new) - n * center(old) - 2 * i128::from(z.offset[i]);
        let (x, y) = (old.grid.center[i], new.grid.center[i]);
        let left = delta
            .checked_mul(i128::from(b.num))?
            .checked_mul(i128::from(x.den))?
            .checked_mul(i128::from(y.den))?;
        let right = (i128::from(y.num) * i128::from(x.den) - i128::from(x.num) * i128::from(y.den))
            .checked_mul(2 * d * i128::from(b.den))?;
        if left != right {
            return Some(false);
        }
    }
    Some(true)
}
