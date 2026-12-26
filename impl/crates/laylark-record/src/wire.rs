use crate::{RecordError, Result};

pub(crate) fn size(value: usize) -> Result<u64> {
    u64::try_from(value).map_err(|_| RecordError::Limit)
}

pub(crate) fn index(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| RecordError::Limit)
}

/// Check the wire domain before narrowing, including on 32-bit hosts.
pub(crate) fn bounded(value: u64, maximum: usize) -> Result<usize> {
    if value > size(maximum)? {
        return Err(RecordError::Format("field exceeds its enclosing range"));
    }
    index(value)
}

/// Check decoded row storage independently of the encoded byte length.
pub(crate) fn vector<T>(count: usize) -> Result<Vec<T>> {
    let bytes = count.checked_mul(size_of::<T>()).ok_or(RecordError::Capacity)?;
    if bytes > isize::MAX as usize {
        return Err(RecordError::Capacity);
    }
    let mut result = Vec::new();
    result.try_reserve_exact(count).map_err(|_| RecordError::Capacity)?;
    Ok(result)
}

pub(crate) fn copy_bytes(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut owned = vector(bytes.len())?;
    owned.extend_from_slice(bytes);
    Ok(owned)
}

/// A representable wire offset need not fit in one allocation (especially on wasm32).
pub(crate) fn buffer_len(length: u64) -> Result<usize> {
    usize::try_from(length)
        .ok()
        .filter(|&len| len <= isize::MAX as usize)
        .ok_or(RecordError::Capacity)
}

pub(crate) fn byte_buffer(length: u64) -> Result<Vec<u8>> {
    let len = buffer_len(length)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| RecordError::Capacity)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

pub(crate) fn u32_size(value: usize) -> Result<u32> {
    u32::try_from(value).map_err(|_| RecordError::Limit)
}

#[test]
fn buffer_larger_than_platform_capacity_reports_capacity() {
    let over = (isize::MAX as u64) + 1;
    assert!(matches!(byte_buffer(over), Err(RecordError::Capacity)));
    assert!(matches!(vector::<[u64; 8]>(usize::MAX / 64), Err(RecordError::Capacity)));
    assert!(matches!(vector::<u64>(usize::MAX), Err(RecordError::Capacity)));
}

#[test]
fn wire_bounds_precede_pointer_width() {
    for n in [u64::from(u32::MAX) + 1, u64::MAX] {
        let mut bytes = Vec::new();
        put_var(n, &mut bytes);
        assert!(matches!(Reader::new(&bytes).bytes(), Err(RecordError::Format(_))));
        assert!(matches!(Reader::new(&bytes).count(3), Err(RecordError::Format(_))));
        assert!(matches!(bounded(n, 1), Err(RecordError::Format(_))));
    }
}

pub(crate) fn put_var(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 {
        out.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}

#[derive(Clone)]
pub(crate) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub(crate) fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) =
            self.0.split_at_checked(len).ok_or(RecordError::Format("truncated field"))?;
        self.0 = tail;
        Ok(head)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| RecordError::Format("truncated field"))
    }

    pub(crate) fn byte(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn flag(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(RecordError::Format("invalid boolean")),
        }
    }

    pub(crate) fn id(&mut self) -> Result<u32> {
        u32::try_from(self.var()?).map_err(|_| RecordError::Format("ID exceeds u32"))
    }

    pub(crate) fn optional_id(&mut self) -> Result<Option<u32>> {
        self.var()?
            .checked_sub(1)
            .map(|n| u32::try_from(n).map_err(|_| RecordError::Format("optional ID exceeds u32")))
            .transpose()
    }

    pub(crate) fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.var()?;
        self.take_wire(len)
    }

    pub(crate) fn take_wire(&mut self, length: u64) -> Result<&'a [u8]> {
        self.take(bounded(length, self.len())?)
    }

    /// All variable-length lists in the graph and provenance have nonempty rows.
    pub(crate) fn count(&mut self, minimum: usize) -> Result<usize> {
        bounded(self.var()?, self.len() / minimum)
    }

    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub(crate) fn var(&mut self) -> Result<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            if shift == 63 && byte > 1 || shift != 0 && byte == 0 {
                return Err(RecordError::Format("noncanonical or overflowing varint"));
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(RecordError::Format("overflowing varint"))
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn finish(self) -> Result<()> {
        if self.0.is_empty() { Ok(()) } else { Err(RecordError::Format("trailing data")) }
    }
}
