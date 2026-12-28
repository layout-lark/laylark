use std::cell::Cell;

use laylark_record::{Hash, Segment, SegmentBuilder, blob::BlobStore};

use super::{Event, Input, ReadLimits, Reader, Scope};
use crate::{
    ByteRange, CompatWarnings, GdsError, ReadPolicy, Result, error::invalid, record::RecordKind,
};

/// One structure's elements and the absolute GDS ranges of its pages, in directory order.
pub struct ImportedSegment {
    pub structure_offset: u64,
    pub segment: Segment,
    pub page_ranges: Vec<ByteRange>,
}

/// Validate one complete structure range and append its elements in input order.
///
/// The caller can persist sealed pages as they arrive. A failed read or save yields no
/// segment or ranges. Previously saved content-addressed pages and blobs can be reused.
pub fn read_segment(
    input: Input<'_>,
    range: ByteRange,
    limits: ReadLimits,
    blobs: &dyn BlobStore,
    save_page: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
) -> Result<ImportedSegment> {
    read_segment_with_policy(input, range, limits, ReadPolicy::Strict, blobs, save_page)
        .map(|(segment, _)| segment)
}

/// Validate one complete structure range under `policy`, returning the segment and compatibility
/// warning counts.
pub fn read_segment_with_policy(
    input: Input<'_>,
    range: ByteRange,
    limits: ReadLimits,
    policy: ReadPolicy,
    blobs: &dyn BlobStore,
    mut save_page: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
) -> Result<(ImportedSegment, CompatWarnings)> {
    let mut reader = Reader::new_with_policy(input, Scope::Structure(range), limits, policy);
    let sealed_page = Cell::new(false);
    let mut builder = SegmentBuilder::new(|hash, bytes: &[u8]| {
        save_page(hash, bytes)?;
        sealed_page.set(true);
        Ok(())
    });
    let mut page_ranges = Vec::new();
    let mut page_start = None;
    let mut page_end = range.start;

    while let Some(Event::Record { mut record, element, .. }) = reader.next_event()? {
        let Some(element) = element else { continue };
        let at = |offset| move |source| GdsError::Segment { offset, source };
        let mut appender = builder.begin_gds_element(blobs).map_err(at(element.offset))?;
        let end = loop {
            appender.push_chunk(record.bytes()).map_err(at(record.offset()))?;
            if record.kind() == Some(RecordKind::EndElement) {
                break record.offset() + 4;
            }
            let Some(Event::Record { record: next, .. }) = reader.next_event()? else {
                return Err(invalid(element.offset, "element ended without ENDEL"));
            };
            record = next;
        };
        appender.finish().map_err(at(element.offset))?;

        // Appending a row can seal the previous page before it adds the new row.
        if sealed_page.replace(false) {
            let start =
                page_start.ok_or_else(|| invalid(element.offset, "unexpected segment page"))?;
            page_ranges.push(ByteRange { start, end: page_end });
            page_start = Some(element.offset);
        } else {
            page_start.get_or_insert(element.offset);
        }
        page_end = end;
    }
    if let Some(start) = page_start {
        page_ranges.push(ByteRange { start, end: page_end });
    }
    let segment =
        builder.finish().map_err(|source| GdsError::Segment { offset: page_end, source })?;
    if page_ranges.len() != segment.directory().len() {
        return Err(invalid(page_end, "GDS page ranges do not match the segment directory"));
    }
    let warnings = reader.warnings();
    Ok((ImportedSegment { structure_offset: range.start, segment, page_ranges }, warnings))
}
