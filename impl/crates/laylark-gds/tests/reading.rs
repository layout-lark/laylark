//! Streaming tests beyond the prototype corpus (spec 10.1, 10.4 and 12.6.2).

#[path = "reading/mutation.rs"]
mod mutation;

use std::{
    io,
    sync::atomic::{AtomicUsize, Ordering},
};

use laylark_gds::{
    ByteRange, GdsError, LimitKind, Result,
    reader::{
        ByteSource, Event, Input, RawReader, ReadLimits, Reader, Scope, index_library,
        validate_references,
    },
    record::RecordKind,
};
use laylark_testkit::record_equal;

const LIMITS: ReadLimits = ReadLimits {
    max_bytes: 1_048_576,
    max_records: 100_000,
    max_structures: 1000,
    max_record_bytes: 65_534,
    max_reference_depth: 1000,
};
const UNITS: [u8; 16] = [
    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b, 0x5a, 0x53,
];

fn rec(code: u8, dtype: u8, payload: &[u8]) -> Vec<u8> {
    let n = u16::try_from(4 + payload.len()).expect("test record fits the wire length");
    [n.to_be_bytes().as_slice(), &[code, dtype], payload].concat()
}

fn library(structures: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let mut bytes = [
        rec(0, 2, &600i16.to_be_bytes()),
        rec(1, 2, &[0; 24]),
        rec(2, 6, b"L\0"),
        rec(3, 5, &UNITS),
    ]
    .concat();
    for s in structures {
        bytes.extend(s);
    }
    bytes.extend(rec(4, 0, &[]));
    bytes
}

fn structure(name: &[u8; 2], elements: Vec<u8>) -> Vec<u8> {
    [rec(5, 2, &[0; 24]), rec(6, 6, name), elements, rec(7, 0, &[])].concat()
}

fn reference(name: &[u8; 2]) -> Vec<u8> {
    [rec(0x0a, 0, &[]), rec(0x12, 6, name), rec(0x10, 3, &[0; 8]), rec(0x11, 0, &[])].concat()
}

fn collect(input: Input<'_>, scope: Scope, limits: ReadLimits) -> Result<Vec<u8>> {
    let mut reader = Reader::new(input, scope, limits);
    let mut bytes = Vec::new();
    while let Some(item) = reader.next_event()? {
        match item {
            Event::Record { record, .. } => bytes.extend_from_slice(record.bytes()),
            Event::Padding { bytes: padding, .. } => bytes.extend_from_slice(padding),
            _ => {}
        }
    }
    Ok(bytes)
}

struct ShortReads<'a> {
    bytes: &'a [u8],
    start: u64,
    largest: AtomicUsize,
}

impl ByteSource for ShortReads<'_> {
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        self.largest.fetch_max(buffer.len(), Ordering::Relaxed);
        let offset =
            offset.checked_sub(self.start).and_then(|n| usize::try_from(n).ok()).ok_or_else(
                || io::Error::new(io::ErrorKind::InvalidInput, "offset outside test source"),
            )?;
        let source = self.bytes.get(offset..).unwrap_or_default();
        let n = source.len().min(buffer.len()).min(137);
        buffer[..n].copy_from_slice(&source[..n]);
        Ok(n)
    }
}

#[test]
fn crosses_windows_and_reopens_a_large_structure()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut element = [
        rec(0x0c, 0, &[]),
        rec(0x0d, 2, &[0xff; 2]),
        rec(0x16, 2, &[0xff; 2]),
        rec(0x10, 3, &[0; 8]),
        rec(0x19, 6, &[b'a'; 65_530]),
    ]
    .concat();
    for id in 0..4u16 {
        element.extend(rec(0x2b, 2, &id.to_be_bytes()));
        element.extend(rec(0x2c, 6, &[b'p'; 65_530]));
    }
    element.extend(rec(0x11, 0, &[]));
    assert!(element.len() > 256 * 1024);
    let mut bytes = library([structure(b"L\0", Vec::new()), structure(b"T\0", element)]);
    bytes.extend([0; 300]);
    let source = ShortReads { bytes: &bytes, start: 0, largest: AtomicUsize::new(0) };
    let input = Input::Source(&source);
    let index = index_library(input, LIMITS)?;
    let range = index.structures[1].range;
    let mut cursor = Reader::new(input, Scope::Structure(range), LIMITS);
    let mut emitted = Vec::new();
    while let Some(Event::Record { record, structure_offset, element }) = cursor.next_event()? {
        assert_eq!(structure_offset, Some(range.start));
        if let Some(element) = element {
            assert_eq!(element.ordinal, 0);
            assert!(element.offset <= record.offset());
        }
        if record.kind() == Some(RecordKind::EndElement) {
            assert!(element.is_some());
        }
        emitted.extend_from_slice(record.bytes());
    }
    let start = usize::try_from(range.start)?;
    let end = usize::try_from(range.end)?;
    assert_eq!(emitted, bytes[start..end]);
    assert_eq!(collect(input, Scope::Library, LIMITS)?, bytes);
    assert!(source.largest.load(Ordering::Relaxed) <= 65_536);
    record_equal!("reader/large-structure.gds", &emitted)?;
    Ok(())
}

#[test]
fn limits_and_unknown_framing() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let bytes = library([structure(b"S\0", Vec::new())]);
    let source = ShortReads { bytes: &bytes, start: 0, largest: AtomicUsize::new(0) };
    let len = u64::try_from(bytes.len())?;
    for input in [Input::Slice(&bytes), Input::Source(&source)] {
        assert_eq!(collect(input, Scope::Library, ReadLimits { max_bytes: len, ..LIMITS })?, bytes);
        for (kind, limits) in [
            (LimitKind::Bytes, ReadLimits { max_bytes: len - 1, ..LIMITS }),
            (LimitKind::Records, ReadLimits { max_records: 2, ..LIMITS }),
            (LimitKind::RecordBytes, ReadLimits { max_record_bytes: 27, ..LIMITS }),
            (LimitKind::Structures, ReadLimits { max_structures: 0, ..LIMITS }),
        ] {
            assert!(
                matches!(collect(input, Scope::Library, limits), Err(GdsError::Limit { kind: found, .. }) if found == kind)
            );
        }
    }
    let unknown = [0, 6, 0x3c, 0x7f, 0xff, 0xf0];
    let mut raw = RawReader::new(Input::Slice(&unknown), ByteRange { start: 0, end: 6 }, LIMITS);
    let record = raw.next_record()?.ok_or("missing unknown record")?;
    assert_eq!(record.bytes(), unknown);
    assert_eq!(record.kind(), None);
    assert!(raw.next_record()?.is_none());
    Ok(())
}

#[test]
fn structure_reference_scope_and_depth() -> Result<()> {
    let bytes = library([
        structure(b"R\0", [reference(b"A\0"), reference(b"B\0"), reference(b"A\0")].concat()),
        structure(b"A\0", reference(b"C\0")),
        structure(b"B\0", reference(b"A\0")),
        structure(b"C\0", Vec::new()),
        structure(b"U\0", reference(b"Z\0")),
        structure(b"V\0", reference(b"V\0")),
    ]);
    let index = index_library(Input::Slice(&bytes), LIMITS)?;
    assert_eq!(index.structures[0].references.len(), 2);
    validate_references(&index, b"R", ReadLimits { max_reference_depth: 3, ..LIMITS })?;
    assert!(matches!(
        validate_references(&index, b"R", ReadLimits { max_reference_depth: 2, ..LIMITS }),
        Err(GdsError::Limit { kind: LimitKind::ReferenceDepth, .. })
    ));
    for root in [b"U", b"V"] {
        assert!(
            matches!(validate_references(&index, root, LIMITS), Err(GdsError::Invalid { code, .. }) if code.id() == "E12-8")
        );
    }
    Ok(())
}

#[test]
fn range_offsets_and_logical_strings_are_lossless()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let bytes = structure(b"\xff\0", reference(b"X\0"));
    let start = 1u64 << 32;
    let range = ByteRange { start, end: start + u64::try_from(bytes.len())? };
    let source = ShortReads { bytes: &bytes, start, largest: AtomicUsize::new(0) };
    let mut reader = Reader::new(Input::Source(&source), Scope::Structure(range), LIMITS);
    let mut offset = start;
    let mut names = Vec::new();
    while let Some(Event::Record { record, structure_offset, .. }) = reader.next_event()? {
        assert_eq!((record.offset(), structure_offset), (offset, Some(start)));
        if let Some(name) = record.logical_bytes() {
            names.push(name.to_vec());
        }
        offset += u64::try_from(record.bytes().len())?;
    }
    assert_eq!(offset, range.end);
    assert_eq!(names, [vec![0xff], b"X".to_vec()]);
    record_equal!("reader/absolute-offset.bin", &offset.to_le_bytes())?;
    Ok(())
}
