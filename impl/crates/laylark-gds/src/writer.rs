//! Per-structure output to a caller-owned sink, independent of the reader.

use std::io::{self, Write};

use crate::{
    GdsError, Result,
    error::invalid,
    real8::Real8,
    record::{Record, RecordKind, Scope, framed_length},
    units::Units,
    validate::Grammar,
};

mod encode;
mod model;
mod segment;

pub use model::{Element, ElementBody, LibraryHeader, PathFields, StructureHeader, Transform};

/// Typed payloads for record construction. `RecordKind` supplies the wire type and domain.
/// A `Bytes` value or an entry in `Slots` holds logical bytes before padding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Payload<'a> {
    NoData,
    Bits(u16),
    I16(i16),
    U16(u16),
    I16s(&'a [i16]),
    ColumnsRows { columns: u16, rows: u16 },
    I32(i32),
    Points(&'a [[i32; 2]]),
    Real8(Real8),
    Units(Units),
    Bytes(&'a [u8]),
    Slots(&'a [&'a [u8]]),
}

/// Writes a library one record or structure at a time, in caller-supplied order.
/// After an error the caller must discard the incomplete output.
pub struct Writer<W> {
    sink: W,
    grammar: Grammar,
    offset: u64,
    scratch: Vec<u8>,
    page: Option<PageProgress>,
    failed: bool,
}

/// The range of one page in the GDS stream, from its first element through its last `ENDEL`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageOffset {
    pub structure_offset: u64,
    pub first_element: u64,
    pub element_count: u64,
    pub source_offset: u64,
    pub source_length: u64,
}

struct PageProgress {
    structure_offset: u64,
    source_offset: u64,
    first_element: Option<u64>,
    element_count: u64,
}

impl<W: Write> Writer<W> {
    pub fn new(sink: W) -> Self {
        Self {
            sink,
            grammar: Grammar::new(Scope::Library, u64::MAX),
            offset: 0,
            scratch: Vec::new(),
            page: None,
            failed: false,
        }
    }

    /// Encode a typed record and return its absolute offset in the output.
    pub fn write_record(&mut self, kind: RecordKind, payload: Payload<'_>) -> Result<u64> {
        self.run(|this| {
            let mut scratch = std::mem::take(&mut this.scratch);
            let result = encode::record(kind, payload, &mut scratch)
                .map_err(|err| err.at(this.offset))
                .and_then(|()| this.transmit(&scratch));
            this.scratch = scratch;
            result
        })
    }

    /// Copy a record from a validated input and return its absolute output offset.
    pub fn copy_record(&mut self, record: Record<'_>) -> Result<u64> {
        self.run(|this| this.transmit(record.bytes()))
    }

    /// Validate and transmit a single framed GDS record byte slice (header + payload).
    pub fn write_raw_record(&mut self, bytes: &[u8]) -> Result<u64> {
        self.run(|this| {
            let header = bytes
                .first_chunk::<4>()
                .ok_or_else(|| invalid(this.offset, "malformed raw GDS record framing"))?;
            let expected = usize::from(framed_length(header, this.offset)?);
            if expected != bytes.len() {
                return Err(invalid(this.offset, "malformed raw GDS record framing"));
            }
            this.transmit(bytes)
        })
    }

    /// Copy a pre-validated contiguous range of complete elements (`[first_elem .. endstr)`)
    /// directly to the sink in coarse chunks without re-validating each record.
    ///
    /// The caller guarantees the range contains exactly `element_count` strictly validated
    /// complete GDS elements (each ending with `ENDEL`).
    pub fn write_validated_elements(
        &mut self,
        input: crate::reader::Input<'_>,
        range: crate::ByteRange,
        element_count: u64,
        buf: &mut Vec<u8>,
    ) -> Result<()> {
        self.run(|this| {
            let structure_offset = this.grammar.element_boundary().ok_or_else(|| {
                invalid(this.offset, "elements must start at an element boundary")
            })?;
            if element_count == 0 {
                if range.start != range.end {
                    return Err(invalid(this.offset, "non-empty range with zero elements"));
                }
                return Ok(());
            }
            if range.end <= range.start {
                return Err(invalid(this.offset, "empty range with nonzero elements"));
            }
            let first_ordinal = this.grammar.enter_structure_body_bulk(element_count);
            if let Some(page) = &mut this.page {
                if page.structure_offset != structure_offset {
                    return Err(invalid(this.offset, "page structure mismatch"));
                }
                page.first_element.get_or_insert(first_ordinal);
                page.element_count += element_count;
            }
            match input {
                crate::reader::Input::Slice(bytes) => {
                    let start = usize::try_from(range.start)
                        .map_err(|_| invalid(this.offset, "validated range overflow"))?;
                    let end = usize::try_from(range.end)
                        .map_err(|_| invalid(this.offset, "validated range overflow"))?;
                    let slice = bytes
                        .get(start..end)
                        .ok_or_else(|| invalid(this.offset, "validated range out of bounds"))?;
                    this.emit(slice)?;
                }
                crate::reader::Input::Source(source) => {
                    const CHUNK: usize = 4 << 20;
                    let total = range.end - range.start;
                    let target_len = usize::try_from(total.min(CHUNK as u64)).unwrap_or(CHUNK);
                    if buf.len() < target_len {
                        buf.resize(target_len, 0);
                    }
                    let mut pos = range.start;
                    while pos < range.end {
                        let want = usize::try_from((range.end - pos).min(buf.len() as u64))
                            .unwrap_or(buf.len());
                        let n = source
                            .read_at(pos, &mut buf[..want])
                            .map_err(|source| GdsError::Io { offset: this.offset, source })?;
                        if n == 0 {
                            return Err(invalid(
                                this.offset,
                                "unexpected EOF in validated element stream",
                            ));
                        }
                        this.emit(&buf[..n])?;
                        pos += n as u64;
                    }
                }
            }
            Ok(())
        })
    }

    /// Copy optional zero padding after `ENDLIB`.
    pub fn write_padding(&mut self, bytes: &[u8]) -> Result<()> {
        self.run(|this| {
            if !this.grammar.is_padding() || bytes.iter().any(|&byte| byte != 0) {
                return Err(invalid(this.offset, "only zero padding after ENDLIB is allowed"));
            }
            this.emit(bytes)
        })
    }

    /// Mark the start of a page after structure metadata or the preceding `ENDEL`.
    pub fn begin_page(&mut self) -> Result<()> {
        self.run(|this| {
            let structure_offset = this
                .grammar
                .element_boundary()
                .ok_or_else(|| invalid(this.offset, "a page must start at an element boundary"))?;
            if this.page.is_some() {
                return Err(invalid(this.offset, "the previous page is still open"));
            }
            this.page = Some(PageProgress {
                structure_offset,
                source_offset: this.offset,
                first_element: None,
                element_count: 0,
            });
            Ok(())
        })
    }

    /// End a nonempty page and report its byte range and element interval.
    pub fn end_page(&mut self) -> Result<PageOffset> {
        self.run(|this| {
            let page =
                this.page.take().ok_or_else(|| invalid(this.offset, "there is no open page"))?;
            let first_element = page
                .first_element
                .filter(|_| page.element_count != 0)
                .ok_or_else(|| invalid(this.offset, "a page must contain a complete element"))?;
            if this.grammar.element_boundary() != Some(page.structure_offset) {
                return Err(invalid(this.offset, "a page must end after ENDEL"));
            }
            Ok(PageOffset {
                structure_offset: page.structure_offset,
                first_element,
                element_count: page.element_count,
                source_offset: page.source_offset,
                source_length: this.offset - page.source_offset,
            })
        })
    }

    /// Flush a complete library and return the sink to its owner.
    pub fn finish(mut self) -> Result<W> {
        if self.failed {
            return Err(GdsError::FailedWriter);
        }
        if self.page.is_some() || !self.grammar.is_padding() {
            return Err(invalid(self.offset, "incomplete GDS output"));
        }
        self.sink.flush().map_err(|source| GdsError::Io { offset: self.offset, source })?;
        Ok(self.sink)
    }

    fn run<T>(&mut self, operation: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.failed {
            return Err(GdsError::FailedWriter);
        }
        let result = operation(self);
        self.failed = result.is_err();
        result
    }

    fn transmit(&mut self, bytes: &[u8]) -> Result<u64> {
        let offset = self.offset;
        let record = Record { offset, bytes };
        let position = self.grammar.read(record)?;
        if let Some(page) = &mut self.page {
            let element = position
                .element
                .ok_or_else(|| invalid(offset, "a page can contain only element records"))?;
            page.first_element.get_or_insert(element.ordinal);
            if record.kind() == Some(RecordKind::EndElement) {
                page.element_count += 1;
            }
        }
        self.emit(bytes)?;
        Ok(offset)
    }

    fn emit(&mut self, mut bytes: &[u8]) -> Result<()> {
        u64::try_from(bytes.len())
            .ok()
            .and_then(|length| self.offset.checked_add(length))
            .ok_or_else(|| invalid(self.offset, "output byte offset overflow"))?;
        while !bytes.is_empty() {
            let source = match self.sink.write(bytes) {
                Ok(n @ 1..) if n <= bytes.len() => {
                    self.offset += u64::try_from(n)
                        .map_err(|_| invalid(self.offset, "output byte offset overflow"))?;
                    bytes = &bytes[n..];
                    continue;
                }
                Ok(0) => io::Error::new(io::ErrorKind::WriteZero, "GDS sink wrote no bytes"),
                Ok(_) => io::Error::new(
                    io::ErrorKind::InvalidData,
                    "GDS sink reported an oversized write",
                ),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => err,
            };
            return Err(GdsError::Io { offset: self.offset, source });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_diag::codes;

    fn open_structure_writer() -> Writer<Vec<u8>> {
        let mut w = Writer::new(Vec::new());
        w.write_record(RecordKind::Header, Payload::I16(600)).unwrap();
        w.write_record(RecordKind::BeginLibrary, Payload::I16s(&[0; 12])).unwrap();
        w.write_record(RecordKind::LibraryName, Payload::Bytes(b"LIB")).unwrap();
        w.write_record(
            RecordKind::Units,
            Payload::Units(
                Units::from_bytes([
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ])
                .unwrap(),
            ),
        )
        .unwrap();
        w.write_record(RecordKind::BeginStructure, Payload::I16s(&[0; 12])).unwrap();
        w.write_record(RecordKind::StructureName, Payload::Bytes(b"TOP")).unwrap();
        w
    }

    #[test]
    fn write_raw_record_rejects_odd_and_malformed_framing() {
        for bad in [
            &[0x00u8, 0x05, 0x08, 0x00, 0x00][..], // odd length = 5
            &[0x00, 0x02, 0x08, 0x00][..],         // length < 4
            &[0x00, 0x06, 0x08, 0x00][..],         // length != slice len
            &[0x00, 0x04][..],                     // truncated header
        ] {
            let mut w = open_structure_writer();
            let err = w.write_raw_record(bad).unwrap_err();
            assert!(
                matches!(err, GdsError::Invalid { code, .. } if code == codes::E10_4),
                "expected E10-4 for {bad:02x?}, got {err:?}"
            );
        }

        // Valid 4-byte BOUNDARY record succeeds.
        let mut w = open_structure_writer();
        assert!(w.write_raw_record(&[0x00, 0x04, 0x08, 0x00]).is_ok());
    }
}
