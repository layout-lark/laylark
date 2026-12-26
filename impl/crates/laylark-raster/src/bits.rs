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
    pub(super) fn cover_micro(&mut self, a: Point, b: Point) -> Result<()> {
        let s = self.spec;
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
        if let Some(map) = &mut self.changes {
            map.mark(changes::MICRO_BIT, lo.map(|v| v as usize), hi.map(|v| v as usize - 1));
        }
        let rows = hi[1] - lo[1];
        let columns = hi[0] - lo[0];
        charge(&mut self.work, rows * (columns.div_ceil(8) + 2))?;
        if let Some(map) = &mut self.changes
            && map.sparse()
        {
            for y in lo[1]..hi[1] {
                map.span_micro(lo[0] as usize, hi[0] as usize, y as usize)?;
            }
            return Ok(());
        }
        if self.micro.is_empty() {
            let lease = self
                .budget
                .reserve(Class::Scratch, self.stride)
                .map_err(|e| match e {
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
        for y in lo[1]..hi[1] {
            let row = u64::from(s.height) - 1 - y;
            let start = row * u64::from(s.width) + lo[0];
            set_span(&mut self.micro, start, start + columns)?;
        }
        Ok(())
    }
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
