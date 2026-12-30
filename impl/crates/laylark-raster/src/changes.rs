//! Optional writer-local damage map. Coordinates are bottom-up sample
//! indices, independent of the top-down storage order of a plane.
#![forbid(unsafe_code)]
use super::*;

pub(super) const MICRO_BIT: u16 = 1u16 << 9;

pub struct ChangedBlocks<'a> {
    cols: usize,
    pub(super) last: Option<(Point, Point, u64)>,
    planes: Vec<u16>,
    sparse: Vec<Option<Box<Block<'a>>>>,
    micro_sparse: Vec<Option<Box<Block<'a>>>>,
    micro_slots_lease: Option<Lease<'a>>,
    budget: &'a Budget<'a>,
    _lease: Lease<'a>,
}

struct Block<'a> {
    words: [u64; 64],
    _lease: Lease<'a>,
}

impl ChangedBlocks<'_> {
    pub fn sparse(&self) -> bool {
        !self.sparse.is_empty()
    }
    /// Return an aligned row word in device y-up order. An untouched plane
    /// has no backing allocation, including in a partially painted column.
    pub fn word(&self, plane: Plane, col: usize, row: usize) -> u64 {
        let i = ((row / 64) * self.cols + col) * 9 + plane as usize;
        self.sparse[i].as_ref().map_or(0, |b| b.words[row % 64])
    }
    /// Return an aligned micro-plane row word in device y-up order.
    pub fn micro_word(&self, col: usize, row: usize) -> u64 {
        if self.micro_sparse.is_empty() {
            return 0;
        }
        let i = (row / 64) * self.cols + col;
        self.micro_sparse[i].as_ref().map_or(0, |b| b.words[row % 64])
    }
    #[inline]
    pub(super) fn micro_block_words_mut(
        &mut self,
        col: usize,
        block_y: usize,
    ) -> Result<&mut [u64; 64]> {
        let i = block_y * self.cols + col;
        if !matches!(self.micro_sparse.get(i), Some(Some(_))) {
            self.alloc_micro_block(col, block_y)?;
        }
        Ok(&mut self.micro_sparse[i].as_mut().unwrap().words)
    }
    #[cold]
    #[inline(never)]
    fn alloc_micro_block(&mut self, col: usize, block_y: usize) -> Result<()> {
        if self.micro_sparse.is_empty() {
            let n = self.planes.len();
            let lease = self
                .budget
                .reserve(Class::Scratch, size(n * size_of::<Option<Box<Block>>>())?)
                .map_err(|e| match e {
                    Error::Reduce => Error::Capacity,
                    other => other,
                })?;
            let mut slots = buffer(n)?;
            slots.resize_with(n, || None);
            self.micro_sparse = slots;
            self.micro_slots_lease = Some(lease);
        }
        let i = block_y * self.cols + col;
        let block = &mut self.micro_sparse[i];
        if block.is_none() {
            let lease = self.budget.reserve(Class::Scratch, size_of::<Block>() as u64).map_err(
                |e| match e {
                    Error::Reduce => Error::Capacity,
                    other => other,
                },
            )?;
            *block = Some(Box::new(Block { words: [0; 64], _lease: lease }));
        }
        self.planes[i] |= MICRO_BIT;
        Ok(())
    }
    #[inline]
    pub(super) fn put_micro(&mut self, col: usize, row: usize, bits: u64) -> Result<()> {
        let words = self.micro_block_words_mut(col, row / 64)?;
        words[row % 64] |= bits;
        Ok(())
    }
    pub(super) fn span_micro(&mut self, x: usize, end: usize, y: usize) -> Result<()> {
        let first = x / 64;
        let last = (end - 1) / 64;
        let left = u64::MAX << (x % 64);
        let right = u64::MAX >> (63 - (end - 1) % 64);
        if first == last {
            return self.put_micro(first, y, left & right);
        }
        self.put_micro(first, y, left)?;
        for col in first + 1..last {
            self.put_micro(col, y, u64::MAX)?;
        }
        self.put_micro(last, y, right)
    }
    #[inline]
    pub(super) fn block_words_mut(
        &mut self,
        plane: Plane,
        col: usize,
        block_y: usize,
    ) -> Result<&mut [u64; 64]> {
        let idx = (block_y * self.cols + col) * 9 + plane as usize;
        if !matches!(self.sparse.get(idx), Some(Some(_))) {
            self.alloc_plane_block(plane, col, block_y)?;
        }
        Ok(&mut self.sparse[idx].as_mut().unwrap().words)
    }
    #[cold]
    #[inline(never)]
    fn alloc_plane_block(&mut self, plane: Plane, col: usize, block_y: usize) -> Result<()> {
        let i = block_y * self.cols + col;
        let block = &mut self.sparse[i * 9 + plane as usize];
        if block.is_none() {
            let lease = self.budget.reserve(Class::Scratch, size_of::<Block>() as u64).map_err(
                |e| match e {
                    Error::Reduce => Error::Capacity,
                    other => other,
                },
            )?;
            *block = Some(Box::new(Block { words: [0; 64], _lease: lease }));
        }
        self.planes[i] |= 1 << plane as u8;
        Ok(())
    }
    #[inline]
    pub(super) fn put(&mut self, plane: Plane, col: usize, row: usize, bits: u64) -> Result<()> {
        let words = self.block_words_mut(plane, col, row / 64)?;
        words[row % 64] |= bits;
        Ok(())
    }
    pub(super) fn span(&mut self, plane: Plane, x: usize, end: usize, y: usize) -> Result<()> {
        let first = x / 64;
        let last = (end - 1) / 64;
        let left = u64::MAX << (x % 64);
        let right = u64::MAX >> (63 - (end - 1) % 64);
        if first == last {
            return self.put(plane, first, y, left & right);
        }
        self.put(plane, first, y, left)?;
        for col in first + 1..last {
            self.put(plane, col, y, u64::MAX)?;
        }
        self.put(plane, last, y, right)
    }

    pub(super) fn mark(&mut self, bits: u16, lo: [usize; 2], hi: [usize; 2]) {
        for row in lo[1] / 64..=hi[1] / 64 {
            let start = row * self.cols;
            for value in &mut self.planes[start + lo[0] / 64..=start + hi[0] / 64] {
                *value |= bits;
            }
        }
    }

    /// Inclusive sample bounds, clipped to the allocated grid.
    pub fn intersects(&self, plane: Plane, lo: [usize; 2], hi: [usize; 2]) -> bool {
        self.intersects_bit(1 << plane as u8, lo, hi)
    }
    /// Inclusive sample bounds for the RGBA micro coverage plane.
    pub fn micro_intersects(&self, lo: [usize; 2], hi: [usize; 2]) -> bool {
        self.intersects_bit(MICRO_BIT, lo, hi)
    }
    fn intersects_bit(&self, bit: u16, lo: [usize; 2], hi: [usize; 2]) -> bool {
        let end = (hi[1] / 64 + 1).min(self.planes.len() / self.cols);
        let right = (hi[0] / 64 + 1).min(self.cols);
        let left = lo[0] / 64;
        left < right
            && (lo[1] / 64..end).any(|row| {
                self.planes[row * self.cols + left..row * self.cols + right]
                    .iter()
                    .any(|v| v & bit != 0)
            })
    }
}
impl<'a> Raster<'a> {
    /// A resident writer can be evicted and reconstructed. Charge the
    /// initial clear only once per logical raster; retain all paint charges.
    pub fn tracked(budget: &'a Budget<'a>, spec: Spec, work: u64, resume: bool) -> Result<Self> {
        Self::writer(budget, spec, work, resume, false)
    }
    /// Sparse writers are incremental only. Successful extraction transfers
    /// the accumulated OR bits to the caller and retires the backing blocks.
    pub fn sparse(budget: &'a Budget<'a>, spec: Spec, work: u64, resume: bool) -> Result<Self> {
        Self::writer(budget, spec, work, resume, true)
    }
    fn writer(
        budget: &'a Budget<'a>,
        spec: Spec,
        work: u64,
        resume: bool,
        sparse: bool,
    ) -> Result<Self> {
        let mut raster =
            Self::allocate(budget, spec, if resume { u64::MAX } else { work }, sparse)?;
        if resume {
            raster.tile.work = work;
        }
        let cols = usize::from(spec.width).div_ceil(64);
        let n = cols * usize::from(spec.height).div_ceil(64);
        let slots = if sparse { 9 * n } else { 0 };
        let lease = budget
            .reserve(Class::Scratch, size(n * 2 + slots * size_of::<Option<Box<Block>>>())?)?;
        let mut sparse = buffer(slots)?;
        sparse.resize_with(slots, || None);
        let mut planes = buffer(n)?;
        planes.resize(n, 0);
        raster.tile.changes = Some(ChangedBlocks {
            last: None,
            cols,
            planes,
            sparse,
            micro_sparse: Vec::new(),
            micro_slots_lease: None,
            budget,
            _lease: lease,
        });
        Ok(raster)
    }
    /// Acknowledge touched blocks only after the consumer accepts them.
    pub fn extract(
        &mut self,
        consume: impl FnOnce(&Tile<'_>, &ChangedBlocks<'_>) -> Result<()>,
    ) -> Result<u64> {
        if self.failed {
            return Err(Error::Reduce);
        }
        let tile = &mut self.tile;
        let changes = tile.changes.as_ref().ok_or(Error::Protocol("untracked raster"))?;
        if changes.planes.iter().any(|v| *v != 0) {
            consume(tile, changes)?;
            let changes = tile.changes.as_mut().unwrap();
            changes.planes.fill(0);
            if changes.sparse() {
                changes.sparse.fill_with(|| None);
                changes.micro_sparse.fill_with(|| None);
                changes.last = None;
            }
        }
        Ok(tile.work)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_view::budget::Usage;

    #[test]
    fn sparse_words_match_dense_at_scale_and_across_block_edges() -> Result<()> {
        let budget = Budget::new(Usage { limit: 2 << 20, ..Default::default() }, None)?;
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
            k: 2,
            cross_width: 2,
        };
        let mut sparse = Raster::sparse(&budget, spec, 10_000_000, false)?;
        let base = budget.managed_bytes();
        for w in 1..=16 {
            for h in 1..=16 {
                let mut plain = Raster::new(&budget, spec, 100_000)?;
                let a = [63 - w / 2, 64 - h / 2];
                for raster in [&mut plain, &mut sparse] {
                    raster.paint(Shape::Rect(a, [a[0] + w, a[1] + h]))?;
                }
                let full = plain.finish()?;
                sparse.extract(|_, map| {
                    for plane in [
                        Plane::Interior,
                        Plane::Left,
                        Plane::Right,
                        Plane::Top,
                        Plane::Bottom,
                        Plane::Vertex,
                        Plane::CrossHorizontal,
                        Plane::CrossVertical,
                    ] {
                        let data = full.plane(plane)?.as_chunks::<8>().0;
                        for y in 0..128 {
                            for col in 0..2 {
                                assert_eq!(
                                    map.word(plane, col, y),
                                    u64::from_le_bytes(data[(127 - y) * 2 + col]),
                                    "{w}x{h} {plane:?}"
                                );
                            }
                        }
                    }
                    Ok(())
                })?;
                drop(full);
                assert_eq!(budget.managed_bytes(), base);
            }
        }
        Ok(())
    }

    #[test]
    fn extraction_is_incremental_and_retryable() -> Result<()> {
        let budget = Budget::new(Usage { limit: 1 << 20, ..Default::default() }, None)?;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [0; 2],
            width: 192,
            height: 128,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        let mut raster = Raster::tracked(&budget, spec, 100_000, false)?;
        raster.paint(Shape::Text([128, 64]))?;
        let failed = raster.extract(|_, _| Err(Error::Capacity));
        assert!(matches!(failed, Err(Error::Capacity)));
        raster.extract(|_, map| {
            assert!(map.intersects(Plane::TextOrigin, [128, 64], [191, 127]));
            assert!(!map.intersects(Plane::TextOrigin, [0, 0], [127, 63]));
            Ok(())
        })?;
        raster.paint(Shape::Cross([59, 1], [87, 8]))?;
        let work = raster.extract(|_, map| {
            for x in [0, 64] {
                assert!(map.intersects(Plane::CrossHorizontal, [x, 0], [x + 63, 63]));
            }
            assert!(!map.intersects(Plane::TextOrigin, [0; 2], [191, 127]));
            Ok(())
        })?;
        let resumed = Raster::tracked(&budget, spec, work, true)?;
        assert_eq!(resumed.finish()?.remaining_work(), work);
        Ok(())
    }

    #[test]
    fn sparse_raster_reports_capacity_on_oom_and_rejects_finish() -> Result<()> {
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [0; 2],
            width: 64,
            height: 64,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        let budget = Budget::new(Usage { limit: 1 << 20, ..Default::default() }, None)?;
        let sparse = Raster::sparse(&budget, spec, 100_000, false)?;
        assert!(matches!(sparse.finish(), Err(Error::Protocol(_))));

        let tight = Budget::new(Usage { limit: 512, ..Default::default() }, None)?;
        let mut sparse_oom = Raster::sparse(&tight, spec, 100_000, false)?;
        assert!(matches!(sparse_oom.paint(Shape::Rect([0, 0], [10, 10])), Err(Error::Capacity)));
        Ok(())
    }

    #[test]
    fn cover_micro_i64_fast_path_and_paint_micro_cached_parity() -> Result<()> {
        let budget = Budget::new(Usage { limit: 4 << 20, ..Default::default() }, None)?;
        let spec = Spec {
            revision: 1,
            view: 1,
            layer: Layer(1, 0),
            group: 0,
            origin: [-8, -8],
            width: 128,
            height: 128,
            step: 1,
            planes: ALL_PLANES,
            k: 1,
            cross_width: 1,
        };
        let boxes = [
            // Single pixel, 1x1, 2x2, 8x8 (HD ks=1), 16x16 (HD ks=2)
            ([0i64, 0], [0, 0]),
            ([0, 0], [1, 1]),
            ([5, 7], [7, 9]),
            // 64-bit word seam & 64x64 block seam in tile-local coords (origin=-8 -> local 64 is dev 56)
            ([52, 52], [60, 60]),
            ([50, 50], [66, 66]),
            // Negative & far-edge clips + completely outside
            ([-12, -10], [-6, -5]),
            ([114, 114], [126, 126]),
            ([-30, -30], [-20, -20]),
            ([200, 200], [204, 204]),
            // Repeated box to verify map.last deduplication and identical work accounting
            ([52, 52], [60, 60]),
        ];
        let mut dense_rect = Raster::new(&budget, spec, 1_000_000)?;
        let mut sparse_rect = Raster::sparse(&budget, spec, 1_000_000, false)?;
        let mut sparse_cached = Raster::sparse(&budget, spec, 1_000_000, false)?;
        dense_rect.set_subpixel_limit(16);
        sparse_rect.set_subpixel_limit(16);
        sparse_cached.set_subpixel_limit(16);

        for &(a, b) in &boxes {
            dense_rect.paint(Shape::Rect(a, b))?;
            sparse_rect.paint(Shape::Rect(a, b))?;
            sparse_cached.paint_micro_cached(a, b)?;
        }
        let dt = dense_rect.finish()?;
        let dense_micro = dt.micro().expect("micro plane allocated");

        let mut sr_words = vec![0u64; 128 * 2];
        let w_rect = sparse_rect.extract(|_, ch| {
            for y in 0..128usize {
                for col in 0..2usize {
                    sr_words[y * 2 + col] = ch.micro_word(col, y);
                }
            }
            Ok(())
        })?;
        let mut sc_words = vec![0u64; 128 * 2];
        let w_cached = sparse_cached.extract(|_, ch| {
            for y in 0..128usize {
                for col in 0..2usize {
                    sc_words[y * 2 + col] = ch.micro_word(col, y);
                }
            }
            Ok(())
        })?;
        assert_eq!(
            w_rect, w_cached,
            "paint_micro_cached work accounting diverged from Shape::Rect"
        );
        assert_eq!(sr_words, sc_words, "paint_micro_cached bits diverged from Shape::Rect");

        for y in 0..128usize {
            let top_row = 127 - y;
            for col in 0..2usize {
                let mut want = 0u64;
                for bit in 0..64usize {
                    let idx = top_row * 128 + col * 64 + bit;
                    if (dense_micro[idx / 8] >> (idx % 8)) & 1 != 0 {
                        want |= 1u64 << bit;
                    }
                }
                assert_eq!(
                    sc_words[y * 2 + col],
                    want,
                    "sparse micro != dense micro at col={col} y={y}"
                );
            }
        }
        Ok(())
    }
}
