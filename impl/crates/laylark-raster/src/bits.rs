use super::*;

impl Tile<'_> {
    pub(super) fn range(&self, p: Plane) -> Result<std::ops::Range<usize>> {
        if !self.spec.has(p) {
            return Err(Error::Protocol("unrequested plane"));
        }
        let lower = self.spec.planes & ((1u16 << p as u8) - 1);
        let first = u64::from(lower.count_ones()) * self.stride;
        Ok(index(first)?..index(first + self.stride)?)
    }

    /// Top row first, low bit first, no row padding.
    pub fn plane(&self, p: Plane) -> Result<&[u8]> {
        self.bytes.get(self.range(p)?).ok_or(Error::Capacity)
    }

    pub fn sample(&self, p: Plane, col: u16, row: u16) -> Result<bool> {
        if col >= self.spec.width || row >= self.spec.height {
            return Err(Error::Protocol("sample outside tile"));
        }
        bit(self.plane(p)?, u64::from(row) * u64::from(self.spec.width) + u64::from(col))
    }

    pub(super) fn mark(&mut self, p: Plane, at: Point) -> Result<()> {
        let [x, y] = at.map(i128::from);
        self.cover(p, [x, y], [x + 1, y + 1])
    }

    /// OR an integer device rectangle into every sample it touches. Clip
    /// before narrowing, and only then invert y for LLDB's memory order.
    pub(super) fn cover(&mut self, p: Plane, min: [i128; 2], max: [i128; 2]) -> Result<()> {
        let s = self.spec;
        if !s.has(p) {
            return Ok(());
        }
        let mut lo = [0u64; 2];
        let mut hi = lo;
        for i in 0..2 {
            let a = min[i].max(s.lo(i));
            let b = max[i].min(s.hi(i));
            if a >= b {
                return Ok(());
            }
            let offset = |v| u64::try_from(v - s.lo(i)).map_err(|_| Error::Reduce);
            lo[i] = offset(a)? / u64::from(s.step);
            hi[i] = offset(b)?.div_ceil(u64::from(s.step));
        }
        if let Some(map) = &mut self.changes {
            map.mark(1 << p as u8, lo.map(|v| v as usize), hi.map(|v| v as usize - 1));
        }
        let rows = hi[1] - lo[1];
        let columns = hi[0] - lo[0];
        charge(&mut self.work, rows * (columns.div_ceil(8) + 2))?;
        if let Some(map) = &mut self.changes
            && map.sparse()
        {
            for y in lo[1]..hi[1] {
                map.span(p, lo[0] as usize, hi[0] as usize, y as usize)?;
            }
            return Ok(());
        }
        let range = self.range(p)?;
        let data = self.bytes.get_mut(range).ok_or(Error::Capacity)?;
        for y in lo[1]..hi[1] {
            let row = u64::from(s.height) - 1 - y;
            let start = row * u64::from(s.width) + lo[0];
            set_span(data, start, start + columns)?;
        }
        Ok(())
    }

    /// Record a subpixel/micro primitive into the dedicated RGBA micro coverage plane without
    /// touching the 7 frame/vertex/cross planes.
    #[inline]
    pub(super) fn cover_micro_cached(&mut self, a: Point, b: Point) -> Result<()> {
        if let Some(map) = &self.changes
            && let Some((lo, hi, cost)) = map.last
            && a == lo
            && b == hi
        {
            return charge(&mut self.work, cost);
        }
        let before = self.work;
        self.cover_micro(a, b)?;
        if let Some(map) = &mut self.changes {
            map.last = Some((a, b, before - self.work));
        }
        Ok(())
    }

    /// Record a subpixel/micro primitive into the dedicated RGBA micro coverage plane without
    /// touching the 7 frame/vertex/cross planes.
    pub(super) fn cover_micro(&mut self, a: Point, b: Point) -> Result<()> {
        let s = self.spec;
        let (lo, hi) = if s.step == 1 {
            let ox = i64::from(s.origin[0]);
            let oy = i64::from(s.origin[1]);
            let ex = ox + i64::from(s.width);
            let ey = oy + i64::from(s.height);
            let (ax, mut bx) = if a[0] <= b[0] { (a[0], b[0]) } else { (b[0], a[0]) };
            let (ay, mut by) = if a[1] <= b[1] { (a[1], b[1]) } else { (b[1], a[1]) };
            if ax >= ex || ay >= ey {
                return Ok(());
            }
            if bx == ax {
                bx = ax + 1;
            }
            if by == ay {
                by = ay + 1;
            }
            if bx <= ox || by <= oy {
                return Ok(());
            }
            (
                [(ax.max(ox) - ox) as u64, (ay.max(oy) - oy) as u64],
                [(bx.min(ex) - ox) as u64, (by.min(ey) - oy) as u64],
            )
        } else {
            let min = [i128::from(a[0].min(b[0])), i128::from(a[1].min(b[1]))];
            let max = [
                i128::from(a[0].max(b[0])).max(min[0] + 1),
                i128::from(a[1].max(b[1])).max(min[1] + 1),
            ];
            let mut lo = [0u64; 2];
            let mut hi = lo;
            for i in 0..2 {
                let x0 = min[i].max(s.lo(i));
                let x1 = max[i].min(s.hi(i));
                if x0 >= x1 {
                    return Ok(());
                }
                let offset = |v| u64::try_from(v - s.lo(i)).map_err(|_| Error::Reduce);
                lo[i] = offset(x0)? / u64::from(s.step);
                hi[i] = offset(x1)?.div_ceil(u64::from(s.step));
            }
            (lo, hi)
        };
        let rows = hi[1] - lo[1];
        let columns = hi[0] - lo[0];
        charge(&mut self.work, rows * (((columns + 7) >> 3) + 2))?;
        if let Some(map) = &mut self.changes {
            if map.sparse() {
                let x0 = lo[0] as usize;
                let x1 = hi[0] as usize;
                let y0 = lo[1] as usize;
                let y1 = hi[1] as usize;
                let bx0 = x0 >> 6;
                let bx1 = (x1 - 1) >> 6;
                let by0 = y0 >> 6;
                let by1 = (y1 - 1) >> 6;
                if bx0 == bx1 && by0 == by1 {
                    let mask = (u64::MAX << (x0 & 63)) & (u64::MAX >> (63 - ((x1 - 1) & 63)));
                    let words = map.micro_block_words_mut(bx0, by0)?;
                    let ly0 = y0 & 63;
                    let ly1 = (y1 - 1) & 63;
                    if ly0 == ly1 {
                        words[ly0] |= mask;
                    } else {
                        for dst in &mut words[ly0..=ly1] {
                            *dst |= mask;
                        }
                    }
                    return Ok(());
                }
                for y in y0..y1 {
                    map.span_micro(x0, x1, y)?;
                }
                return Ok(());
            }
            map.mark(changes::MICRO_BIT, lo.map(|v| v as usize), hi.map(|v| v as usize - 1));
        }
        if self.micro.is_empty() {
            let n = index(self.stride)?;
            let need_alloc = self.micro.capacity() < n
                || self.micro_lease.as_ref().is_none_or(|l| l.bytes() < self.stride);
            if need_alloc {
                let lease =
                    self.budget.reserve(Class::Scratch, self.stride).map_err(|e| match e {
                        Error::Reduce => Error::Capacity,
                        other => other,
                    })?;
                self.micro = buffer(n).map_err(|e| match e {
                    Error::Reduce => Error::Capacity,
                    other => other,
                })?;
                self.micro_lease = Some(lease);
            }
            self.micro.resize(n, 0);
        }
        for y in lo[1]..hi[1] {
            let row = u64::from(s.height) - 1 - y;
            let start = row * u64::from(s.width) + lo[0];
            set_span(&mut self.micro, start, start + columns)?;
        }
        Ok(())
    }

    pub(super) fn blit_stamp_layer(
        &mut self,
        stamp_origin: Point,
        width: u16,
        row_words: u16,
        layer: &StampLayer,
    ) -> Result<()> {
        let s = self.spec;
        if s.step != 1 {
            return Err(Error::Protocol("stamp blit requires step 1"));
        }
        let rw = usize::from(row_words);
        if width == 0 || width > 128 || rw == 0 || rw > 2 || layer.y_lo >= layer.y_hi {
            return Ok(());
        }
        let src_dev_x0 = i128::from(stamp_origin[0]);
        let src_dev_x1 = src_dev_x0 + i128::from(width);
        let clip_x0 = src_dev_x0.max(s.lo(0));
        let clip_x1 = src_dev_x1.min(s.hi(0));
        if clip_x0 >= clip_x1 {
            return Ok(());
        }
        let src_dev_y0 = i128::from(stamp_origin[1]) + i128::from(layer.y_lo);
        let src_dev_y1 = i128::from(stamp_origin[1]) + i128::from(layer.y_hi);
        let clip_y0 = src_dev_y0.max(s.lo(1));
        let clip_y1 = src_dev_y1.min(s.hi(1));
        if clip_y0 >= clip_y1 {
            return Ok(());
        }

        let src_x0 = (clip_x0 - src_dev_x0) as usize;
        let cols = (clip_x1 - clip_x0) as usize;
        let dst_x0 = (clip_x0 - s.lo(0)) as usize;
        let dst_x1 = (clip_x1 - s.lo(0)) as usize;
        let src_row_start = (clip_y0 - src_dev_y0) as usize;
        let src_row_end = (clip_y1 - src_dev_y0) as usize;
        let dst_y0 = (clip_y0 - s.lo(1)) as usize;
        let dst_y1 = (clip_y1 - s.lo(1)) as usize;
        let rows = src_row_end - src_row_start;
        let active_rows = usize::from(layer.y_hi - layer.y_lo);
        let plane_stride = active_rows * rw;
        let mask = if cols == 128 { u128::MAX } else { (1u128 << cols) - 1 };

        let touched_planes = layer.plane_mask & s.planes;
        let plane_ops = u64::from(touched_planes.count_ones()) + u64::from(layer.has_micro);
        if plane_ops == 0 {
            return Ok(());
        }
        charge(&mut self.work, (rows as u64) * (rw as u64 + 1) * plane_ops)?;

        let row_bits = |plane_offset: usize, r: usize| -> u128 {
            let base = plane_offset + r * rw;
            let raw = if rw == 1 {
                u128::from(layer.words[base])
            } else {
                u128::from(layer.words[base]) | (u128::from(layer.words[base + 1]) << 64)
            };
            (raw >> src_x0) & mask
        };

        if let Some(map) = &mut self.changes
            && map.sparse()
        {
            let col = dst_x0 / 64;
            let shift = dst_x0 % 64;
            let mut offset = 0usize;
            for plane in crate::stamp::ALL_PLANE_LIST {
                if layer.plane_mask & (1u16 << (plane as u8)) == 0 {
                    continue;
                }
                if s.has(plane) {
                    for (dy, r) in (src_row_start..src_row_end).enumerate() {
                        let bits = row_bits(offset, r);
                        if bits == 0 {
                            continue;
                        }
                        let dst_y = dst_y0 + dy;
                        let w0 = (bits as u64) << shift;
                        if w0 != 0 {
                            map.put(plane, col, dst_y, w0)?;
                        }
                        let rem = if shift == 0 { bits >> 64 } else { bits >> (64 - shift) };
                        let w1 = rem as u64;
                        if w1 != 0 {
                            map.put(plane, col + 1, dst_y, w1)?;
                        }
                        let w2 = (rem >> 64) as u64;
                        if w2 != 0 {
                            map.put(plane, col + 2, dst_y, w2)?;
                        }
                    }
                }
                offset += plane_stride;
            }
            if layer.has_micro {
                for (dy, r) in (src_row_start..src_row_end).enumerate() {
                    let bits = row_bits(offset, r);
                    if bits == 0 {
                        continue;
                    }
                    let dst_y = dst_y0 + dy;
                    let w0 = (bits as u64) << shift;
                    if w0 != 0 {
                        map.put_micro(col, dst_y, w0)?;
                    }
                    let rem = if shift == 0 { bits >> 64 } else { bits >> (64 - shift) };
                    let w1 = rem as u64;
                    if w1 != 0 {
                        map.put_micro(col + 1, dst_y, w1)?;
                    }
                    let w2 = (rem >> 64) as u64;
                    if w2 != 0 {
                        map.put_micro(col + 2, dst_y, w2)?;
                    }
                }
            }
            return Ok(());
        }

        // Dense (or tracked-dense) tile path.
        let mut mark_bits = 0u16;
        let mut offset = 0usize;
        for plane in crate::stamp::ALL_PLANE_LIST {
            if layer.plane_mask & (1u16 << (plane as u8)) == 0 {
                continue;
            }
            if s.has(plane) {
                let range = self.range(plane)?;
                let data = self.bytes.get_mut(range).ok_or(Error::Capacity)?;
                let mut wrote = false;
                for (dy, r) in (src_row_start..src_row_end).enumerate() {
                    let bits = row_bits(offset, r);
                    if bits == 0 {
                        continue;
                    }
                    wrote = true;
                    let dst_y = dst_y0 + dy;
                    let top_row = u64::from(s.height) - 1 - dst_y as u64;
                    let bit_start = top_row * u64::from(s.width) + dst_x0 as u64;
                    or_bits_dense(data, bit_start, bits)?;
                }
                if wrote {
                    mark_bits |= 1u16 << (plane as u8);
                }
            }
            offset += plane_stride;
        }
        if layer.has_micro {
            let mut wrote_micro = false;
            for (dy, r) in (src_row_start..src_row_end).enumerate() {
                let bits = row_bits(offset, r);
                if bits == 0 {
                    continue;
                }
                if self.micro.is_empty() {
                    let lease =
                        self.budget.reserve(Class::Scratch, self.stride).map_err(|e| match e {
                            Error::Reduce => Error::Capacity,
                            other => other,
                        })?;
                    let n = index(self.stride)?;
                    let mut buf = buffer(n).map_err(|e| match e {
                        Error::Reduce => Error::Capacity,
                        other => other,
                    })?;
                    buf.resize(n, 0);
                    self.micro = buf;
                    self.micro_lease = Some(lease);
                }
                wrote_micro = true;
                let dst_y = dst_y0 + dy;
                let top_row = u64::from(s.height) - 1 - dst_y as u64;
                let bit_start = top_row * u64::from(s.width) + dst_x0 as u64;
                or_bits_dense(&mut self.micro, bit_start, bits)?;
            }
            if wrote_micro {
                mark_bits |= changes::MICRO_BIT;
            }
        }
        if mark_bits != 0
            && let Some(map) = &mut self.changes
        {
            map.mark(mark_bits, [dst_x0, dst_y0], [dst_x1 - 1, dst_y1 - 1]);
        }
        Ok(())
    }
}

#[inline]
fn or_bits_dense(data: &mut [u8], bit_start: u64, mut bits: u128) -> Result<()> {
    let mut idx = index(bit_start / 8)?;
    let shift = (bit_start % 8) as u32;
    if shift != 0 {
        let slot = data.get_mut(idx).ok_or(Error::Capacity)?;
        *slot |= (bits as u8) << shift;
        bits >>= 8 - shift;
        idx += 1;
    }
    while bits != 0 {
        let slot = data.get_mut(idx).ok_or(Error::Capacity)?;
        *slot |= bits as u8;
        bits >>= 8;
        idx += 1;
    }
    Ok(())
}

pub(super) fn bit(data: &[u8], i: u64) -> Result<bool> {
    Ok(data.get(index(i / 8)?).ok_or(Error::Capacity)? & (1 << (i % 8)) != 0)
}

fn set_span(data: &mut [u8], first: u64, end: u64) -> Result<()> {
    let bytes = data.get_mut(index(first / 8)?..index(end.div_ceil(8))?).ok_or(Error::Capacity)?;
    let left = u8::MAX << (first % 8);
    let right = u8::MAX >> (7 - (end - 1) % 8);
    match bytes {
        [byte] => *byte |= left & right,
        [a, middle @ .., b] => {
            *a |= left;
            middle.fill(u8::MAX);
            *b |= right;
        }
        [] => return Err(Error::Capacity),
    }
    Ok(())
}
