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

#[test]
fn tapeout_compat_whitelist_and_strict_rejections() -> Result<()> {
    use laylark_gds::{
        CompatWarnings, ReadPolicy, reader::index_library_with_policy, real8::Real8,
    };

    let text_with_mag = |mag: &[u8], angle: Option<&[u8]>, with_strans: bool| {
        let mut e = [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &1u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
        ]
        .concat();
        if with_strans {
            e.extend(rec(0x1a, 1, &0u16.to_be_bytes()));
        }
        e.extend(rec(0x1b, 5, mag));
        if let Some(a) = angle {
            e.extend(rec(0x1c, 5, a));
        }
        e.extend(rec(0x10, 3, &[0; 8]));
        e.extend(rec(0x19, 6, b"L0"));
        e.extend(rec(0x11, 0, &[]));
        e
    };
    let sref_with = |mag: Option<&[u8]>, angle: Option<&[u8]>| {
        let mut e =
            [rec(0x0a, 0, &[]), rec(0x12, 6, b"C\0"), rec(0x1a, 1, &0u16.to_be_bytes())].concat();
        if let Some(m) = mag {
            e.extend(rec(0x1b, 5, m));
        }
        if let Some(a) = angle {
            e.extend(rec(0x1c, 5, a));
        }
        e.extend(rec(0x10, 3, &[0; 8]));
        e.extend(rec(0x11, 0, &[]));
        e
    };
    let aref_with = |mag: &[u8]| {
        [
            rec(0x0b, 0, &[]),
            rec(0x12, 6, b"C\0"),
            rec(0x1a, 1, &0u16.to_be_bytes()),
            rec(0x1b, 5, mag),
            rec(0x13, 2, &[0, 1, 0, 1]),
            rec(0x10, 3, &[0; 24]),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };

    // Real8 unit checks
    assert_eq!(
        Real8::from_bytes_with_policy([0x40, 0, 0, 0, 0, 0, 0, 0], ReadPolicy::TapeoutCompat)?,
        Real8::ZERO
    );
    assert_eq!(
        Real8::from_bytes_with_policy([0x80, 0, 0, 0, 0, 0, 0, 0], ReadPolicy::TapeoutCompat)?,
        Real8::ZERO
    );
    assert!(matches!(
        Real8::from_bytes_with_policy([0x40, 0, 0, 0, 0, 0, 0, 0], ReadPolicy::Strict),
        Err(GdsError::Invalid { code, .. }) if code.id() == "E10-4"
    ));
    assert!(matches!(
        Real8::from_bytes_with_policy([0x41, 0x01, 0, 0, 0, 0, 0, 0], ReadPolicy::TapeoutCompat),
        Err(GdsError::Invalid { code, .. }) if code.id() == "E10-4"
    ));

    // Positive TapeoutCompat cases: TEXT MAG=0, TEXT MAG=0x4000..., TEXT MAG=0x8000..., SREF ANGLE=0x4000...
    let ok_gds = library([
        structure(b"C\0", Vec::new()),
        structure(
            b"T\0",
            [
                text_with_mag(&[0x00, 0, 0, 0, 0, 0, 0, 0], None, true),
                text_with_mag(&[0x40, 0, 0, 0, 0, 0, 0, 0], None, true),
                text_with_mag(
                    &[0x80, 0, 0, 0, 0, 0, 0, 0],
                    Some(&[0x40, 0, 0, 0, 0, 0, 0, 0]),
                    true,
                ),
                sref_with(None, Some(&[0x40, 0, 0, 0, 0, 0, 0, 0])),
            ]
            .concat(),
        ),
    ]);
    assert!(index_library(Input::Slice(&ok_gds), LIMITS).is_err(), "Strict default must reject");
    let (index, warnings) =
        index_library_with_policy(Input::Slice(&ok_gds), LIMITS, ReadPolicy::TapeoutCompat)?;
    assert_eq!(index.structures.len(), 2);
    assert_eq!(warnings, CompatWarnings { non_normalized_zero_real8: 4, zero_text_mag: 3 });

    // Negative cases: MUST STILL REJECT under TapeoutCompat
    let rejected_cases: &[(&str, Vec<u8>, &str)] = &[
        (
            "SREF MAG=0",
            library([
                structure(b"C\0", Vec::new()),
                structure(b"T\0", sref_with(Some(&[0; 8]), None)),
            ]),
            "E10-3",
        ),
        (
            "SREF MAG=0x4000...",
            library([
                structure(b"C\0", Vec::new()),
                structure(b"T\0", sref_with(Some(&[0x40, 0, 0, 0, 0, 0, 0, 0]), None)),
            ]),
            "E10-3",
        ),
        (
            "AREF MAG=0",
            library([structure(b"C\0", Vec::new()), structure(b"T\0", aref_with(&[0; 8]))]),
            "E10-3",
        ),
        (
            "TEXT negative MAG",
            library([structure(
                b"T\0",
                text_with_mag(&[0xc1, 0x10, 0, 0, 0, 0, 0, 0], None, true),
            )]),
            "E10-3",
        ),
        (
            "TEXT non-zero unnormalized MAG",
            library([structure(
                b"T\0",
                text_with_mag(&[0x41, 0x01, 0, 0, 0, 0, 0, 0], None, true),
            )]),
            "E10-4",
        ),
        (
            "SREF non-zero unnormalized ANGLE",
            library([
                structure(b"C\0", Vec::new()),
                structure(b"T\0", sref_with(None, Some(&[0x41, 0x01, 0, 0, 0, 0, 0, 0]))),
            ]),
            "E10-4",
        ),
        (
            "TEXT MAG without STRANS",
            library([structure(b"T\0", text_with_mag(&[0; 8], None, false))]),
            "E10-4",
        ),
        (
            "TEXT MAG bad payload length",
            library([structure(b"T\0", text_with_mag(&[0; 4], None, true))]),
            "E10-4",
        ),
    ];
    for (label, gds, expected_code) in rejected_cases {
        let err = index_library_with_policy(Input::Slice(gds), LIMITS, ReadPolicy::TapeoutCompat)
            .expect_err(label);
        assert!(
            matches!(&err, GdsError::Invalid { code, .. } if code.id() == *expected_code),
            "{label}: expected {expected_code}, got {err:?}"
        );
    }

    // UNITS with non-normalized zero must still reject in TapeoutCompat
    let mut bad_units = [
        rec(0, 2, &600i16.to_be_bytes()),
        rec(1, 2, &[0; 24]),
        rec(2, 6, b"L\0"),
        rec(3, 5, &[0x40, 0, 0, 0, 0, 0, 0, 0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b, 0x5a, 0x53]),
        rec(4, 0, &[]),
    ]
    .concat();
    assert!(
        index_library_with_policy(Input::Slice(&bad_units), LIMITS, ReadPolicy::TapeoutCompat)
            .is_err()
    );
    bad_units.clear();
    Ok(())
}

#[test]
fn pass1_skim_matches_full_reader_and_preserves_policy_rejections() -> Result<()> {
    use laylark_gds::{
        CompatWarnings, ReadPolicy,
        reader::{DEFAULT_WINDOW_BYTES, LARGE_WINDOW_BYTES, index_library_with_window},
    };

    let xy_pts = |coords: &[i32]| -> Vec<u8> {
        let mut p = Vec::with_capacity(coords.len() * 4);
        for &c in coords {
            p.extend(c.to_be_bytes());
        }
        rec(0x10, 3, &p)
    };
    let rect_el = |layer: u16, x0: i32, y0: i32, x1: i32, y1: i32| -> Vec<u8> {
        [
            rec(0x08, 0, &[]),
            rec(0x0d, 2, &layer.to_be_bytes()),
            rec(0x0e, 2, &0u16.to_be_bytes()),
            xy_pts(&[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };
    let box_el = |layer: u16, x0: i32, y0: i32, x1: i32, y1: i32| -> Vec<u8> {
        [
            rec(0x2d, 0, &[]),
            rec(0x0d, 2, &layer.to_be_bytes()),
            rec(0x2e, 2, &0u16.to_be_bytes()),
            xy_pts(&[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };
    let path_el = |layer: u16, pt: u16, width: i32| -> Vec<u8> {
        [
            rec(0x09, 0, &[]),
            rec(0x0d, 2, &layer.to_be_bytes()),
            rec(0x0e, 2, &0u16.to_be_bytes()),
            rec(0x21, 2, &pt.to_be_bytes()),
            rec(0x0f, 3, &width.to_be_bytes()),
            xy_pts(&[0, 0, 50, 0, 50, 50]),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };
    let plain_text = |layer: u16, label: &[u8]| -> Vec<u8> {
        [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &layer.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            xy_pts(&[10, 20]),
            rec(0x19, 6, label),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };
    let sref_strans = |name: &[u8], flags: u16| -> Vec<u8> {
        [
            rec(0x0a, 0, &[]),
            rec(0x12, 6, name),
            rec(0x1a, 1, &flags.to_be_bytes()),
            xy_pts(&[100, 200]),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };

    // Build a structure exceeding DEFAULT_WINDOW_BYTES (64 KiB) mixing all skimmed and
    // non-skimmed records (including compat TEXT MAG=0 and PROPATTR).
    let mut top = Vec::new();
    for i in 0..1200i32 {
        top.extend(rect_el((i % 8 + 1) as u16, i * 10, 0, i * 10 + 6, 8));
    }
    top.extend(path_el(2, 2, 4));
    top.extend(box_el(3, 0, 0, 20, 20));
    top.extend(plain_text(4, b"NET1"));
    top.extend(reference(b"A\0"));
    top.extend(sref_strans(b"B\0", 0x8000));
    // Interleave TapeoutCompat-only TEXT MAG=0 (non-normalized zero Real8) inside skimmed stream.
    top.extend(
        [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &1u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            rec(0x1a, 1, &0u16.to_be_bytes()),
            rec(0x1b, 5, &[0x40, 0, 0, 0, 0, 0, 0, 0]),
            xy_pts(&[5, 5]),
            rec(0x19, 6, b"Z0"),
            rec(0x11, 0, &[]),
        ]
        .concat(),
    );
    for i in 0..200i32 {
        top.extend(rect_el(1, i * 5, 100, i * 5 + 3, 104));
    }

    let gds = library([
        structure(b"A\0", rect_el(1, 0, 0, 10, 10)),
        structure(b"B\0", rect_el(2, 0, 0, 10, 10)),
        structure(b"T\0", top),
    ]);
    assert!(gds.len() > DEFAULT_WINDOW_BYTES);

    // Strict rejects the embedded TEXT MAG=0 at the exact same error code and byte offset as Reader.
    let mut full_strict =
        Reader::new_with_policy(Input::Slice(&gds), Scope::Library, LIMITS, ReadPolicy::Strict);
    let full_err = loop {
        match full_strict.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("Strict Reader must reject TEXT MAG=0"),
            Err(e) => break e,
        }
    };
    let skim_err = index_library_with_window(
        Input::Slice(&gds),
        LIMITS,
        ReadPolicy::Strict,
        LARGE_WINDOW_BYTES,
    )
    .expect_err("Strict skim must reject TEXT MAG=0");
    assert_eq!(skim_err.to_string(), full_err.to_string());

    // TapeoutCompat accepts across both slice and chunked ShortReads source (64 KiB and 4 MiB windows)
    // with identical structure ranges, references, and CompatWarnings.
    let src = ShortReads { bytes: &gds, start: 0, largest: AtomicUsize::new(0) };
    let (idx_slice, warn_slice) = index_library_with_window(
        Input::Slice(&gds),
        LIMITS,
        ReadPolicy::TapeoutCompat,
        LARGE_WINDOW_BYTES,
    )?;
    let (idx_stream, warn_stream) = index_library_with_window(
        Input::Source(&src),
        LIMITS,
        ReadPolicy::TapeoutCompat,
        DEFAULT_WINDOW_BYTES,
    )?;
    assert_eq!(idx_slice, idx_stream);
    assert_eq!(warn_slice, CompatWarnings { non_normalized_zero_real8: 1, zero_text_mag: 1 });
    assert_eq!(warn_stream, warn_slice);
    assert_eq!(idx_slice.structures[2].references.len(), 2);

    // Negative cases embedded AFTER hundreds of skimmed records must still fail at the exact
    // same offset/code as full Reader under TapeoutCompat.
    let prefix: Vec<u8> = (0..100i32).flat_map(|i| rect_el(1, i * 10, 0, i * 10 + 5, 5)).collect();
    let bad_cases = [
        (
            "SREF MAG=0 after skimmed rects",
            library([
                structure(b"C\0", Vec::new()),
                structure(
                    b"T\0",
                    [
                        prefix.clone(),
                        rec(0x0a, 0, &[]),
                        rec(0x12, 6, b"C\0"),
                        rec(0x1a, 1, &0u16.to_be_bytes()),
                        rec(0x1b, 5, &[0; 8]),
                        xy_pts(&[0, 0]),
                        rec(0x11, 0, &[]),
                    ]
                    .concat(),
                ),
            ]),
        ),
        (
            "unclosed BOUNDARY after skimmed rects",
            library([structure(
                b"T\0",
                [
                    prefix.clone(),
                    rec(0x08, 0, &[]),
                    rec(0x0d, 2, &1u16.to_be_bytes()),
                    rec(0x0e, 2, &0u16.to_be_bytes()),
                    xy_pts(&[0, 0, 10, 0, 10, 10, 0, 10, 1, 1]),
                    rec(0x11, 0, &[]),
                ]
                .concat(),
            )]),
        ),
        (
            "non-rect BOX after skimmed rects",
            library([structure(
                b"T\0",
                [
                    prefix.clone(),
                    rec(0x2d, 0, &[]),
                    rec(0x0d, 2, &1u16.to_be_bytes()),
                    rec(0x2e, 2, &0u16.to_be_bytes()),
                    xy_pts(&[0, 0, 10, 1, 10, 10, 0, 10, 0, 0]),
                    rec(0x11, 0, &[]),
                ]
                .concat(),
            )]),
        ),
        (
            "invalid odd record length after skimmed rects",
            library([structure(b"T\0", [prefix, vec![0x00, 0x05, 0x08, 0x00, 0x00]].concat())]),
        ),
    ];
    for (label, bad_gds) in bad_cases {
        let mut r = Reader::new_with_policy(
            Input::Slice(&bad_gds),
            Scope::Library,
            LIMITS,
            ReadPolicy::TapeoutCompat,
        );
        let expected = loop {
            match r.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("{label}: expected full Reader error"),
                Err(e) => break e,
            }
        };
        let actual = index_library_with_window(
            Input::Slice(&bad_gds),
            LIMITS,
            ReadPolicy::TapeoutCompat,
            LARGE_WINDOW_BYTES,
        )
        .expect_err(label);
        assert_eq!(actual.to_string(), expected.to_string(), "{label}");
    }
    Ok(())
}

#[test]
fn index_library_with_options_records_flat_splits_and_preserves_compat_rules() -> Result<()> {
    use laylark_gds::{
        CompatWarnings, ReadPolicy,
        reader::{DEFAULT_WINDOW_BYTES, LARGE_WINDOW_BYTES, index_library_with_options},
    };

    let xy_pts = |coords: &[i32]| {
        let mut p = Vec::with_capacity(coords.len() * 4);
        for &c in coords {
            p.extend(c.to_be_bytes());
        }
        rec(0x10, 3, &p)
    };
    let rect_el = |layer: u16, dtype: u16, x0: i32, y0: i32, x1: i32, y1: i32| {
        [
            rec(0x08, 0, &[]),
            rec(0x0d, 2, &layer.to_be_bytes()),
            rec(0x0e, 2, &dtype.to_be_bytes()),
            xy_pts(&[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };
    let plain_text = |layer: u16, ttype: u16, x: i32, y: i32, s: &[u8]| {
        let mut payload = s.to_vec();
        if payload.len() % 2 == 1 {
            payload.push(0);
        }
        [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &layer.to_be_bytes()),
            rec(0x16, 2, &ttype.to_be_bytes()),
            xy_pts(&[x, y]),
            rec(0x19, 6, &payload),
            rec(0x11, 0, &[]),
        ]
        .concat()
    };

    let mut flat_body = Vec::new();
    for i in 0..1200i32 {
        let layer = match i % 3 {
            0 => (1u16, 0u16),
            1 => (2, 1),
            _ => (1, 0),
        };
        flat_body.extend(rect_el(layer.0, layer.1, i * 10, 0, i * 10 + 5, 5));
        if i == 250 {
            flat_body.extend(plain_text(5, 2, i * 10, 20, b"PIN_A"));
            flat_body.extend(plain_text(5, 2, i * 10, 30, b"PIN_ODD"));
            flat_body.extend(plain_text(5, 2, i * 10, 40, b"PIN_A"));
        }
        if i == 600 {
            let nonnorm_zero: [u8; 8] = [0x41, 0, 0, 0, 0, 0, 0, 0];
            flat_body.extend(
                [
                    rec(0x0c, 0, &[]),
                    rec(0x0d, 2, &7u16.to_be_bytes()),
                    rec(0x16, 2, &3u16.to_be_bytes()),
                    rec(0x1a, 1, &0u16.to_be_bytes()),
                    rec(0x1b, 5, &[0; 8]),
                    rec(0x1c, 5, &nonnorm_zero),
                    xy_pts(&[0, 0]),
                    rec(0x19, 6, b"RAW_ONLY"),
                    rec(0x11, 0, &[]),
                ]
                .concat(),
            );
        }
        if i == 900 {
            // Non-canonical BOUNDARY with PROPATTR/PROPVALUE -> exits skim burst to slow path.
            flat_body.extend(
                [
                    rec(0x08, 0, &[]),
                    rec(0x0d, 2, &9u16.to_be_bytes()),
                    rec(0x0e, 2, &4u16.to_be_bytes()),
                    xy_pts(&[0, 0, 10, 0, 10, 10, 0, 10, 0, 0]),
                    rec(0x2b, 2, &1u16.to_be_bytes()),
                    rec(0x2c, 6, b"P1"),
                    rec(0x11, 0, &[]),
                ]
                .concat(),
            );
        }
    }

    let mut hier_body = Vec::new();
    let mut sref_only_body = Vec::new();
    for i in 0..1100i32 {
        hier_body.extend(rect_el(1, 0, i * 10, 0, i * 10 + 5, 5));
        if i == 250 {
            // Canonical SREF (hits skim fast path) with 2-byte SNAME.
            hier_body.extend(
                [rec(0x0a, 0, &[]), rec(0x12, 6, b"LF"), xy_pts(&[i * 10, 0]), rec(0x11, 0, &[])]
                    .concat(),
            );
        }
        if i == 550 {
            // Canonical AREF (hits slow path) referencing second cell with odd padded name "A\0".
            hier_body.extend(
                [
                    rec(0x0b, 0, &[]),
                    rec(0x12, 6, b"A\0"),
                    rec(0x13, 2, &[0, 2, 0, 2]),
                    xy_pts(&[0, 0, 20, 0, 0, 20]),
                    rec(0x11, 0, &[]),
                ]
                .concat(),
            );
        }
        if i == 800 {
            // Duplicate SREF to "LF" (must not duplicate split_names).
            hier_body.extend(
                [rec(0x0a, 0, &[]), rec(0x12, 6, b"LF"), xy_pts(&[i * 10, 5]), rec(0x11, 0, &[])]
                    .concat(),
            );
        }
    }
    // Pure canonical SREF run (>32 KiB) verifies SkimEvent::SRef advances split_offsets too.
    for i in 0..1400i32 {
        sref_only_body.extend(
            [rec(0x0a, 0, &[]), rec(0x12, 6, b"LF"), xy_pts(&[i * 10, 0]), rec(0x11, 0, &[])]
                .concat(),
        );
    }

    let gds = library([
        structure(b"LF", rect_el(1, 0, 0, 0, 10, 10)),
        structure(b"A\0", rect_el(2, 0, 0, 0, 5, 5)),
        structure(b"FL", flat_body),
        structure(b"HR", hier_body),
        structure(b"SR", sref_only_body),
    ]);

    assert!(
        index_library_with_options(
            Input::Slice(&gds),
            LIMITS,
            ReadPolicy::Strict,
            LARGE_WINDOW_BYTES,
            32 << 10,
            16 << 10,
        )
        .is_err()
    );

    let src = ShortReads { bytes: &gds, start: 0, largest: AtomicUsize::new(0) };
    let (idx_slice, warn_slice) = index_library_with_options(
        Input::Slice(&gds),
        LIMITS,
        ReadPolicy::TapeoutCompat,
        LARGE_WINDOW_BYTES,
        32 << 10,
        16 << 10,
    )?;
    let (idx_stream, warn_stream) = index_library_with_options(
        Input::Source(&src),
        LIMITS,
        ReadPolicy::TapeoutCompat,
        DEFAULT_WINDOW_BYTES,
        32 << 10,
        16 << 10,
    )?;
    assert_eq!(idx_slice, idx_stream);
    assert_eq!(warn_slice, CompatWarnings { non_normalized_zero_real8: 1, zero_text_mag: 1 });
    assert_eq!(warn_stream, warn_slice);

    let leaf = &idx_slice.structures[0];
    let flat = &idx_slice.structures[2];
    let hier = &idx_slice.structures[3];
    let sref_only = &idx_slice.structures[4];
    assert!(leaf.split_offsets.is_empty(), "small structure must not split");
    assert!(flat.split_offsets.len() >= 3, "expected >= 3 split offsets on >64 KiB flat cell");
    assert!(
        hier.split_offsets.len() >= 3,
        "expected >= 3 split offsets on >64 KiB mixed SREF/AREF cell"
    );
    assert!(
        sref_only.split_offsets.len() >= 2,
        "expected >= 2 split offsets on >32 KiB canonical SREF-only cell"
    );
    for cell_info in [flat, hier, sref_only] {
        for w in cell_info.split_offsets.windows(2) {
            assert!(w[0] < w[1], "split offsets must strictly increase");
        }
        for &off in &cell_info.split_offsets {
            assert!(off > cell_info.range.start && off < cell_info.range.end - 4);
            assert_eq!(
                &gds[off as usize - 4..off as usize],
                &[0x00, 0x04, 0x11, 0x00],
                "split offset must land directly after ENDEL"
            );
        }
    }
    assert_eq!(flat.split_layers, vec![(1, 0), (2, 1), (5, 2), (7, 3), (9, 4)]);
    assert!(flat.split_names.is_empty());
    let got_strings: Vec<&[u8]> = flat.split_strings.iter().map(|s| s.as_ref()).collect();
    assert_eq!(got_strings, vec![&b"PIN_A"[..], &b"PIN_ODD"[..]]);

    assert_eq!(hier.split_layers, vec![(1, 0)]);
    let hier_names: Vec<&[u8]> = hier.split_names.iter().map(|s| s.as_ref()).collect();
    assert_eq!(hier_names, vec![&b"LF"[..], &b"A"[..]]);
    assert!(sref_only.split_layers.is_empty());
    let sref_names: Vec<&[u8]> = sref_only.split_names.iter().map(|s| s.as_ref()).collect();
    assert_eq!(sref_names, vec![&b"LF"[..]]);

    // Distinct SNAME count exceeding MAX_PRECOLLECTED_NAMES disables splitting cleanly.
    let mut overflow_body = Vec::new();
    for i in 0..(laylark_gds::reader::MAX_PRECOLLECTED_NAMES + 5) {
        let cname = format!("C{i:04}");
        let mut padded = cname.as_bytes().to_vec();
        if padded.len() % 2 == 1 {
            padded.push(0);
        }
        overflow_body.extend(
            [rec(0x0a, 0, &[]), rec(0x12, 6, &padded), xy_pts(&[i as i32, 0]), rec(0x11, 0, &[])]
                .concat(),
        );
    }
    let overflow_gds = library([structure(b"OV", overflow_body)]);
    let (ov_idx, _) = index_library_with_options(
        Input::Slice(&overflow_gds),
        LIMITS,
        ReadPolicy::Strict,
        LARGE_WINDOW_BYTES,
        32 << 10,
        16 << 10,
    )?;
    let ov = ov_idx.structures.last().unwrap();
    assert_eq!(ov.references.len(), laylark_gds::reader::MAX_PRECOLLECTED_NAMES + 5);
    assert!(ov.split_offsets.is_empty(), "SNAME overflow must disable parallel splitting");
    assert!(ov.split_names.is_empty());
    Ok(())
}
