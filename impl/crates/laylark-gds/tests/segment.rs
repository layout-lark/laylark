use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    sync::atomic::{AtomicUsize, Ordering},
};

use laylark_gds::{
    ByteRange, Result,
    reader::{ByteSource, ImportedSegment, Input, ReadLimits, read_segment},
    record::RecordKind,
    units::Units,
    writer::{Element, ElementBody, LibraryHeader, PageOffset, Payload, StructureHeader, Writer},
};
use laylark_num::Num;
use laylark_record::{Hash, RecordError, blob::MemoryBlobStore};
use laylark_testkit::record_equal;

#[path = "segment/failure.rs"]
mod failure;
#[path = "segment/rows.rs"]
mod rows;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;
type Pages = BTreeMap<Hash, Vec<u8>>;

const LIMITS: ReadLimits = ReadLimits {
    max_bytes: 8 * 1024 * 1024,
    max_records: 500_000,
    max_structures: 1,
    max_record_bytes: 65_534,
    max_reference_depth: 16,
};

struct ShortSource<'a> {
    bytes: &'a [u8],
    reads: AtomicUsize,
}

impl ByteSource for ShortSource<'_> {
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let start = usize::try_from(offset).unwrap().min(self.bytes.len());
        let count = buffer.len().min(4093).min(self.bytes.len() - start);
        buffer[..count].copy_from_slice(&self.bytes[start..start + count]);
        Ok(count)
    }
}

struct StaticRange<'a>(&'a [u8]);

impl Read for StaticRange<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let limit = out.len().min(4093);
        self.0.read(&mut out[..limit])
    }
}

fn start(writer: &mut Writer<impl Write>) -> Result<u64> {
    writer.write_library_header(LibraryHeader {
        version: 600,
        timestamps: [1; 12],
        name: b"BRIDGE",
        reference_libraries: None,
        fonts: None,
        attribute_table: None,
        generations: None,
        units: Units::from_dbu_um(&Num::ratio(1, 1000).unwrap())?,
    })?;
    writer.begin_structure(StructureHeader { timestamps: [2; 12], name: b"TOP", class: Some(7) })
}

fn end<W: Write>(mut writer: Writer<W>) -> Result<(u64, W)> {
    let end = writer.write_record(RecordKind::EndStructure, Payload::NoData)? + 4;
    writer.end_library()?;
    writer.write_padding(&[0; 5])?;
    Ok((end, writer.finish()?))
}

fn plain(body: ElementBody<'_>) -> Element<'_> {
    Element { body, flags: None, plex: None, properties: &[] }
}

fn node<'a>(layer: (u16, u16), properties: &'a [(u16, &'a [u8])]) -> Element<'a> {
    Element { properties, ..plain(ElementBody::Node { layer, points: &[[1, 2]] }) }
}

fn import(
    original: &[u8],
    range: ByteRange,
    blobs: &MemoryBlobStore,
) -> Result<(ImportedSegment, Pages)> {
    let source = ShortSource { bytes: original, reads: AtomicUsize::new(0) };
    let mut pages = Pages::new();
    let segment = read_segment(Input::Source(&source), range, LIMITS, blobs, |hash, bytes| {
        pages.insert(hash, bytes.to_vec());
        Ok(())
    })?;
    assert!(
        source.reads.load(Ordering::Relaxed)
            >= usize::try_from((range.end - range.start).div_ceil(4093)).unwrap()
    );
    assert_eq!(segment.structure_offset, range.start);
    Ok((segment, pages))
}

fn load(pages: &Pages, hash: Hash) -> laylark_record::Result<&[u8]> {
    pages.get(&hash).map(Vec::as_slice).ok_or(RecordError::MissingBlob(hash))
}

fn reexport(
    imported: &ImportedSegment,
    pages: &Pages,
    blobs: &MemoryBlobStore,
    original: &[u8],
    element_offsets: &[u64],
) -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut writer = Writer::new(Vec::new());
    let bgnstr = start(&mut writer)?;
    let reports = writer.write_segment(&imported.segment, blobs, |hash| load(pages, hash))?;
    let (_, exported) = end(writer)?;
    assert_eq!(exported, original);
    assert_eq!(reports.len(), imported.segment.directory().len());
    assert_eq!(reports.len(), imported.page_ranges.len());
    let rebuilt_blobs = MemoryBlobStore::default();
    let mut evidence = Vec::new();
    evidence.extend(Hash::of(&exported).0);
    evidence.extend(imported.segment.hash().0);
    for (index, offset) in reports.iter().enumerate() {
        let entry = &imported.segment.directory()[index];
        let first = usize::try_from(entry.first_element)?;
        let after = usize::try_from(entry.first_element + entry.element_count)?;
        let start = element_offsets[first];
        let end = element_offsets[after];
        assert_eq!(imported.page_ranges[index], ByteRange { start, end });
        assert_eq!(
            *offset,
            PageOffset {
                structure_offset: bgnstr,
                first_element: entry.first_element,
                element_count: entry.element_count,
                source_offset: start,
                source_length: end - start,
            }
        );
        let range = &exported[usize::try_from(start)?..usize::try_from(end)?];
        let rebuilt = imported.segment.rebuild_page(index, StaticRange(range), &rebuilt_blobs)?;
        assert_eq!(rebuilt, load(pages, entry.hash)?);
        assert_eq!(Hash::of(&rebuilt), entry.hash);
        evidence.extend(entry.hash.0);
        for value in [bgnstr, entry.first_element, entry.element_count, start, end - start] {
            evidence.extend(value.to_le_bytes());
        }
    }
    use laylark_record::blob::BlobStore;
    assert_eq!(rebuilt_blobs.list()?, blobs.list()?);
    Ok(evidence)
}

#[test]
fn empty_structure_has_no_pages_or_ranges() -> TestResult {
    let mut writer = Writer::new(Vec::new());
    let start = start(&mut writer)?;
    let (end, original) = end(writer)?;
    let blobs = MemoryBlobStore::default();
    let (imported, pages) = import(&original, ByteRange { start, end }, &blobs)?;
    assert_eq!(imported.segment.element_count(), 0);
    assert!(pages.is_empty());
    let evidence = reexport(&imported, &pages, &blobs, &original, &[])?;
    record_equal!("segment/empty.bin", &evidence)?;
    Ok(())
}
