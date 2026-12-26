use super::*;
use laylark_record::display::{DisplayBlock, Payload};

/// One independently transferable LLDB frame. The host keeps it charged
/// until transfer completes or an independent copy has been admitted.
pub struct Frame<'a> {
    bytes: Vec<u8>,
    _lease: Lease<'a>,
}

impl Frame<'_> {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn block(&self) -> Result<DisplayBlock<'_>> {
        Ok(DisplayBlock::decode(&self.bytes, size(self.bytes.len())?)?)
    }
}

fn var(mut n: u64, mut put: impl FnMut(u8)) {
    while n >= 128 {
        put(n.to_le_bytes()[0] | 128);
        n >>= 7;
    }
    put(n.to_le_bytes()[0]);
}

/// Emit LLDB gap/run pairs, coalescing across non-byte-aligned rows.
pub fn runs(data: &[u8], samples: u64, mut put: impl FnMut(u8)) -> Result<()> {
    let mut i = 0;
    while i < samples {
        let after = i;
        while i < samples && !bits::bit(data, i)? {
            i += 1;
        }
        if i == samples {
            break;
        }
        let begin = i;
        while i < samples && bits::bit(data, i)? {
            i += 1;
        }
        var(begin - after, &mut put);
        var(i - begin, &mut put);
    }
    Ok(())
}

impl<'a> Tile<'a> {
    /// Call in increasing tag order for deterministic publication. Stage the
    /// entire set privately. On any error discard it, including earlier frames.
    pub fn frame(&mut self, plane: Plane) -> Result<Option<Frame<'a>>> {
        if !self.spec.has(plane) {
            return Err(Error::Protocol("unrequested plane"));
        }
        let samples = self.spec.samples();
        charge(&mut self.work, self.stride)?;
        let count: u64 = self.plane(plane)?.iter().map(|b| u64::from(b.count_ones())).sum();
        if count == 0 {
            return Ok(None);
        }
        let (encoding, length) = if count == samples {
            (Encoding::Full, 0)
        } else {
            charge(&mut self.work, samples)?;
            let mut n = 0u64;
            runs(self.plane(plane)?, samples, |_| n += 1)?;
            if n < self.stride { (Encoding::Runs, n) } else { (Encoding::Raw, self.stride) }
        };
        if encoding == Encoding::Runs {
            charge(&mut self.work, samples)?;
        }
        let total = 56 + length;
        charge(&mut self.work, total)?;
        let lease = self.budget.reserve(Class::Transfer, total)?;
        let raw = self.plane(plane)?;
        let mut encoded;
        let _scratch;
        let data = match encoding {
            Encoding::Full => &[][..],
            Encoding::Raw => raw,
            Encoding::Runs => {
                _scratch = self.budget.reserve(Class::Scratch, length)?;
                encoded = buffer(index(length)?)?;
                runs(raw, samples, |b| encoded.push(b))?;
                &encoded
            }
        };
        let s = self.spec;
        let block = DisplayBlock {
            revision: s.revision,
            view: s.view,
            layer: s.layer,
            group: s.group,
            payload: Payload::Tile {
                origin: s.origin,
                width: s.width,
                height: s.height,
                step: s.step,
                plane,
                encoding,
                data,
            },
        };
        let bytes = block.encode(total)?;
        Ok(Some(Frame { bytes, _lease: lease }))
    }
}
