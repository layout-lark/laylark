use std::io::{self, Write};

use laylark_record::{Hash, RecordError, Segment, blob::BlobStore};

use super::{PageOffset, Writer};
use crate::{
    GdsError, Result,
    error::invalid,
    record::{RecordKind, framed_length},
};

impl<W: Write> Writer<W> {
    /// Write a segment's elements after the caller writes its structure header.
    ///
    /// The loader returns one encoded page at a time by its content address. Returned
    /// offsets are provisional until the caller finishes the library. On any error,
    /// discard the staged GDS output and all its offset reports.
    pub fn write_segment<B: AsRef<[u8]>>(
        &mut self,
        segment: &Segment,
        blobs: &dyn BlobStore,
        mut load_page: impl FnMut(Hash) -> laylark_record::Result<B>,
    ) -> Result<Vec<PageOffset>> {
        self.run(|this| {
            if this.grammar.element_boundary().is_none() || this.page.is_some() {
                return Err(invalid(this.offset, "a segment must start between element records"));
            }
            let mut offsets = Vec::with_capacity(segment.directory().len());
            let mut pending = Vec::new();
            for (index, expected) in segment.directory().iter().enumerate() {
                let page_start = this.offset;
                let at = |source| GdsError::Segment { offset: page_start, source };
                let bytes = load_page(expected.hash).map_err(at)?;
                let page = segment.open_page(index, bytes.as_ref()).map_err(at)?;
                this.begin_page()?;
                for element in page.elements() {
                    let mut sink =
                        ElementSink { writer: this, pending: &mut pending, ended: false };
                    element.map_err(at)?.write_gds_stream(&mut sink, blobs).map_err(|error| {
                        let offset = sink.writer.offset;
                        match error {
                            RecordError::Io(source) => {
                                source.downcast::<GdsError>().unwrap_or_else(|source| {
                                    GdsError::Segment { offset, source: source.into() }
                                })
                            }
                            source => GdsError::Segment { offset, source },
                        }
                    })?;
                    if !sink.ended {
                        return Err(invalid(this.offset, "segment element ended without ENDEL"));
                    }
                }
                let offset = this.end_page()?;
                if offset.first_element != expected.first_element
                    || offset.element_count != expected.element_count
                {
                    return Err(invalid(
                        page_start,
                        "GDS page element interval does not match the segment directory",
                    ));
                }
                offsets.push(offset);
            }
            Ok(offsets)
        })
    }

    /// Write a single decoded segment element view directly into the active structure.
    pub fn write_element_view(
        &mut self,
        element: laylark_record::ElementView<'_>,
        blobs: &dyn BlobStore,
    ) -> Result<()> {
        self.run(|this| {
            let mut pending = Vec::new();
            let mut sink = ElementSink { writer: this, pending: &mut pending, ended: false };
            element.write_gds_stream(&mut sink, blobs).map_err(|error| {
                let offset = sink.writer.offset;
                match error {
                    RecordError::Io(source) => source
                        .downcast::<GdsError>()
                        .unwrap_or_else(|source| GdsError::Segment { offset, source: source.into() }),
                    source => GdsError::Segment { offset, source },
                }
            })?;
            if !sink.ended {
                return Err(invalid(this.offset, "segment element ended without ENDEL"));
            }
            Ok(())
        })
    }
}

/// Reframe arbitrary codec chunks. Complete records in a chunk can bypass scratch.
struct ElementSink<'a, W> {
    writer: &'a mut Writer<W>,
    pending: &'a mut Vec<u8>,
    ended: bool,
}

impl<W: Write> ElementSink<'_, W> {
    fn accept(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let offset = self.writer.offset;
            if self.ended {
                return Err(invalid(offset, "segment element has bytes after ENDEL"));
            }
            if self.pending.is_empty()
                && let Some((header, _)) = bytes.split_first_chunk::<4>()
            {
                let len = usize::from(framed_length(header, offset)?);
                if let Some((record, rest)) = bytes.split_at_checked(len) {
                    self.writer.transmit(record)?;
                    self.ended = record[2] == RecordKind::EndElement as u8;
                    bytes = rest;
                    continue;
                }
            }
            let (head, rest) =
                bytes.split_at(4usize.saturating_sub(self.pending.len()).min(bytes.len()));
            self.pending.extend_from_slice(head);
            let Some((header, _)) = self.pending.split_first_chunk::<4>() else { break };
            let len = usize::from(framed_length(header, offset)?);
            self.pending.reserve_exact(len - self.pending.len());
            let (body, rest) = rest.split_at((len - self.pending.len()).min(rest.len()));
            self.pending.extend_from_slice(body);
            if self.pending.len() == len {
                self.writer.transmit(self.pending)?;
                self.ended = self.pending[2] == RecordKind::EndElement as u8;
                self.pending.clear();
            }
            bytes = rest;
        }
        Ok(())
    }
}

impl<W: Write> Write for ElementSink<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.accept(bytes).map_err(io::Error::other)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
