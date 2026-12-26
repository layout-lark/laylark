//! GDS output and identity round trips (spec 10.1, 10.3, 10.4, and 19.3).

use std::io::{self, Write};

use laylark_gds::{
    GdsError, Result,
    reader::{Event, Input, RawReader, Reader, Scope},
    record::RecordKind as Kind,
    units::Units,
    writer::{Element, ElementBody, LibraryHeader, PageOffset, Payload, StructureHeader, Writer},
};
use laylark_num::Num;
use laylark_testkit::record_equal;

#[path = "writing/ch10.rs"]
mod ch10;
#[path = "support/corpus.rs"]
mod corpus;
#[path = "writing/mutation.rs"]
mod mutation;
#[path = "support/roundtrip.rs"]
mod roundtrip;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn header(name: &[u8]) -> Result<LibraryHeader<'_>> {
    let nm = Num::from(1).div(&Num::from(1000)).expect("nonzero divisor");
    Ok(LibraryHeader {
        version: 600,
        timestamps: [0; 12],
        name,
        reference_libraries: None,
        fonts: None,
        attribute_table: None,
        generations: None,
        units: Units::from_dbu_um(&nm)?,
    })
}

fn structure(name: &[u8]) -> StructureHeader<'_> {
    StructureHeader { timestamps: [0; 12], name, class: None }
}

fn plain(body: ElementBody<'_>) -> Element<'_> {
    Element { body, flags: None, plex: None, properties: &[] }
}

fn tiny(elements: &[Element<'_>]) -> Result<Vec<u8>> {
    let mut out = Writer::new(Vec::new());
    out.write_library_header(header(b"L")?)?;
    out.begin_structure(structure(b"S"))?;
    for &element in elements {
        out.write_element(element)?;
    }
    out.end_structure()?;
    out.end_library()?;
    out.finish()
}

fn wire(bytes: &[u8]) -> Result<Vec<Kind>> {
    let mut reader = Reader::new(Input::Slice(bytes), Scope::Library, roundtrip::LIMITS);
    let mut kinds = Vec::new();
    while let Some(event) = reader.next_event()? {
        if let Event::Record { record, .. } = event
            && let Some(kind) = record.kind()
        {
            kinds.push(kind);
        }
    }
    Ok(kinds)
}

#[test]
fn page_offsets_span_whole_elements() -> TestResult {
    let value = vec![b'v'; 65_530];
    let props = [
        (1, value.as_slice()),
        (2, value.as_slice()),
        (3, value.as_slice()),
        (4, value.as_slice()),
    ];
    let mut out = Writer::new(Vec::new());
    out.write_library_header(header(b"PAGES")?)?;
    let structure_offset =
        out.begin_structure(StructureHeader { class: Some(7), ..structure(b"ROOT") })?;
    out.begin_page()?;
    let start = out.write_element(Element {
        properties: &props,
        ..plain(ElementBody::Node { layer: (1, 2), points: &[[1, 2]] })
    })?;
    let first = out.end_page()?;
    assert_eq!((first.structure_offset, first.source_offset), (structure_offset, start));
    assert_eq!((first.first_element, first.element_count), (0, 1));
    assert!(first.source_length > 256 * 1024);
    out.begin_page()?;
    let second_start = out.write_element(plain(ElementBody::Boundary {
        layer: (9, 0),
        points: &[[0, 0], [1, 0], [1, 1], [0, 0]],
    }))?;
    out.write_element(plain(ElementBody::Node { layer: (2, 0), points: &[[0, 0]] }))?;
    let second = out.end_page()?;
    assert_eq!((second.first_element, second.element_count), (1, 2));
    assert_eq!(second_start, start + first.source_length);
    assert_eq!(second.source_offset, second_start);
    out.end_structure()?;
    out.end_library()?;
    out.write_padding(&[0; 9])?;
    let bytes = out.finish()?;
    assert_eq!(roundtrip::copy(&bytes)?, bytes);
    let mut offsets = Vec::new();
    for PageOffset {
        structure_offset,
        source_offset,
        source_length,
        first_element,
        element_count,
    } in [first, second]
    {
        let end = source_offset + source_length;
        let mut records = RawReader::new(
            Input::Slice(&bytes),
            laylark_gds::ByteRange { start: source_offset, end },
            roundtrip::LIMITS,
        );
        let mut first_kind = None;
        let mut last_kind = None;
        let mut count = 0;
        while let Some(record) = records.next_record()? {
            let kind = record.kind().ok_or("unknown record in page")?;
            first_kind.get_or_insert(kind);
            last_kind = Some(kind);
            count += u64::from(kind == Kind::EndElement);
        }
        assert!(matches!(first_kind, Some(Kind::Node | Kind::Boundary)));
        assert_eq!(last_kind, Some(Kind::EndElement));
        assert_eq!(count, element_count);
        for value in [structure_offset, source_offset, source_length, first_element, element_count]
        {
            offsets.extend(value.to_le_bytes());
        }
    }
    record_equal!("writer/page-offsets.bin", &offsets)?;
    record_equal!("writer/pages.gds", &bytes)?;
    Ok(())
}

struct ShortSink {
    remaining: usize,
    interrupted: bool,
}

impl Write for ShortSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.interrupted {
            self.interrupted = true;
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = self.remaining.min(bytes.len()).min(3);
        self.remaining -= n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn output_failures_close_the_writer() -> Result<()> {
    let mut output = Writer::new(ShortSink { remaining: 8, interrupted: false });
    assert!(
        matches!(output.write_library_header(header(b"L")?), Err(GdsError::Io { offset: 8, source }) if source.kind() == io::ErrorKind::WriteZero)
    );
    assert!(matches!(output.end_library(), Err(GdsError::FailedWriter)));
    assert!(matches!(output.finish(), Err(GdsError::FailedWriter)));
    let mut output = Writer::new(Vec::new());
    output.write_library_header(header(b"L")?)?;
    assert!(output.finish().is_err());
    let mut output = Writer::new(Vec::new());
    output.write_library_header(header(b"L")?)?;
    output.begin_structure(structure(b"S"))?;
    output.begin_page()?;
    output.write_record(Kind::Node, Payload::NoData)?;
    assert!(output.end_page().is_err());
    assert!(matches!(output.finish(), Err(GdsError::FailedWriter)));
    Ok(())
}
