//! I-06 round-trips and deterministic encoding on native and wasm32.

#[path = "roundtrip/fixture.rs"]
mod fixture;
#[path = "roundtrip/storage.rs"]
mod storage;

use std::{collections::BTreeMap, sync::Arc};

use laylark_record::{
    Bounds, CompactElement, ElementData, Hash, Layer, PAGE_SIZE, PathEnds, RecordError, Segment,
    SegmentBuilder,
};
use laylark_testkit::{read_bytes, read_text, record_equal};

type Blobs = BTreeMap<Hash, Arc<[u8]>>;

fn retain(blobs: &mut Blobs, hash: Hash, bytes: &[u8]) {
    blobs.entry(hash).or_insert_with(|| Arc::from(bytes));
}

fn import<'a>(elements: impl IntoIterator<Item = &'a [u8]>) -> (Segment, Blobs) {
    let mut blobs = Blobs::new();
    let mut builder = SegmentBuilder::new(|hash, bytes: &[u8]| {
        retain(&mut blobs, hash, bytes);
        Ok(())
    });
    for bytes in elements {
        builder.push_gds_element(bytes).unwrap();
    }
    (builder.finish().unwrap(), blobs)
}

fn hashes(segment: &Segment, out: &mut Vec<u8>) {
    out.extend(segment.hash().0);
    out.extend(segment.directory().iter().flat_map(|page| page.hash.0));
}

fn export(segment: &Segment, blobs: &Blobs, out: &mut Vec<u8>) -> [usize; 4] {
    let header = segment.encode_header().unwrap();
    let restored = Segment::decode_header(segment.hash(), &header).unwrap();
    assert_eq!(restored.encode_header().unwrap(), header);
    assert_eq!(segment.directory(), restored.directory());
    let mut counts = [0; 4];
    let mut ordinal = 0;
    for (i, entry) in restored.directory().iter().enumerate() {
        assert!(usize::try_from(entry.byte_length).unwrap() <= PAGE_SIZE);
        let page = restored.open_page(i, &blobs[&entry.hash]).unwrap();
        for element in page.elements() {
            let element = element.unwrap();
            assert_eq!(element.ordinal, ordinal);
            assert_eq!(restored.page_for_element(ordinal), Some(i));
            ordinal += 1;
            let kind = match element.data {
                ElementData::Raw(_) => 0,
                ElementData::External { .. } => 1,
                ElementData::Rectangle { .. } => 2,
                ElementData::Polygon(_) | ElementData::Compact(_) => 3,
            };
            counts[kind] += 1;
            element.write_gds(out, |hash| Ok(blobs.get(&hash).cloned())).unwrap();
        }
    }
    assert_eq!(ordinal, restored.element_count());
    assert_eq!(restored.page_for_element(ordinal), None);
    counts
}

fn round_trip_library(source: &[u8], recorded: &mut Vec<u8>) {
    let mut input = source;
    let mut output = Vec::with_capacity(source.len());
    let mut structures = 0;
    while !input.is_empty() {
        let rec = fixture::take_record(&mut input);
        output.extend_from_slice(rec);
        if rec[2] == 0x05 {
            let mut elements = Vec::new();
            loop {
                let start = input;
                let rec = fixture::take_record(&mut input);
                match rec[2] {
                    0x07 => {
                        let (segment, blobs) = import(elements);
                        export(&segment, &blobs, &mut output);
                        hashes(&segment, recorded);
                        output.extend_from_slice(rec);
                        break;
                    }
                    code if fixture::element_opener(code) => {
                        while fixture::take_record(&mut input)[2] != 0x11 {}
                        elements.push(&start[..start.len() - input.len()]);
                    }
                    _ => {
                        assert!(elements.is_empty(), "structure metadata after elements");
                        output.extend_from_slice(rec);
                    }
                }
            }
            structures += 1;
        }
    }
    assert!(structures > 0);
    assert!(output == source, "library changed after element round trip");
}

#[test]
fn conformance_gds() -> std::io::Result<()> {
    let mut recorded = Vec::new();
    for file in [
        "conformance/flatten/support/ext_leaf.gds",
        "conformance/open-pdk-rulings/support/ext_leaf.gds",
    ] {
        round_trip_library(&read_bytes(file), &mut recorded);
    }
    record_equal!("gds/conformance", &recorded)
}

#[test]
#[ignore = "generate the prototype GDS files with tools/difftest/drivers/record/gds.py"]
fn open_process_gds() {
    let manifest = read_text("impl/target/record/gds/manifest.txt");
    let mut recorded = Vec::new();
    for process in ["sky130", "gf180mcu"] {
        assert!(manifest.lines().any(|entry| entry.starts_with(process)));
    }
    for name in manifest.lines() {
        assert!(
            name.ends_with(".gds")
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        );
        round_trip_library(&read_bytes(&format!("impl/target/record/gds/{name}")), &mut recorded);
    }
}

fn rectangle_points(x: i32, y: i32) -> [[i32; 2]; 5] {
    [[x, y], [x + 3, y], [x + 3, y + 5], [x, y + 5], [x, y]]
}

#[test]
fn seeded_gds_mutations() -> std::io::Result<()> {
    let mut elements = Vec::new();
    let mut state = 0xa063_5e2c_8b34_1097u64;
    for i in 0..20_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let [a, b, c, d, e, f, g, _] = state.to_le_bytes();
        let x = i32::from(i16::from_le_bytes([a, b]));
        let y = i32::from(i16::from_le_bytes([c, d]));
        let layer = Layer(u16::from(e), u16::from(f));
        let mut rectangle = rectangle_points(x, y);
        rectangle[..4].rotate_left(usize::from(g % 4));
        if g & 4 != 0 {
            rectangle[..4].reverse();
        }
        rectangle[4] = rectangle[0];
        if i < 8 {
            let mut points = [[x, y]; 5];
            points[0] = [x, y];
            points[1] = [x + 8, y];
            points[2] = [x + 7, y + 2];
            points[3] = [x, y + 3];
            elements.push(fixture::shape(0x08, layer, 0x0e, &points));
        }
        let mut element = match i % 8 {
            0 => fixture::shape(0x08, layer, 0x0e, &rectangle),
            1 => fixture::path(
                layer,
                &rectangle[..3],
                -3,
                [0, 1, 2, 4][usize::from(g % 4)],
                [-9, 21],
            ),
            2 => fixture::reference(false),
            3 => fixture::reference(true),
            4 => fixture::text(layer, &[b't', 0xff, 0]),
            5 => fixture::shape(0x15, layer, 0x2a, &rectangle[..2]),
            6 => fixture::shape(0x2d, layer, 0x2e, &rectangle),
            _ => fixture::path(layer, &rectangle[..2], 0, 0, [0; 2]),
        };
        match i % 19 {
            1 => insert_field(&mut element, 4, 0x26, 1, &[0, 1]),
            2 => insert_field(&mut element, 4, 0x2f, 3, &16i32.to_be_bytes()),
            3 => {
                let position = element.len() - 4;
                insert_field(&mut element, position, 0x2b, 2, &[0, 1]);
                insert_field(&mut element, position + 6, 0x2c, 6, b"odd");
            }
            _ if i % 8 == 7 && g % 4 == 0 => {
                insert_field(&mut element, 16, 0x0f, 3, &[0; 4]);
            }
            _ => {}
        }
        elements.push(element);
    }
    let long: Vec<_> = (0..8191).map(|i| [i, i % 9]).collect();
    for _ in 0..5 {
        elements.push(fixture::path(Layer(12, 3), &long, 3, 2, [0; 2]));
    }

    let (segment, blobs) = import(elements.iter().map(Vec::as_slice));
    assert!(segment.directory().len() > 1);
    let mut out = Vec::new();
    let [raw, external, rectangles, compact] = export(&segment, &blobs, &mut out);
    assert!(raw > 5000 && rectangles > 1500 && compact > 8000 && external == 0);
    assert!(out.into_iter().eq(elements.into_iter().flatten()));
    let mut recorded = Vec::new();
    hashes(&segment, &mut recorded);
    record_equal!("gds/seeded", &recorded)
}

fn insert_field(element: &mut Vec<u8>, position: usize, code: u8, ty: u8, bytes: &[u8]) {
    let mut record = Vec::new();
    fixture::record(&mut record, code, ty, bytes);
    element.splice(position..position, record);
}

#[test]
fn oversized_raw_element() -> std::io::Result<()> {
    // Spec 10.4.3 permits this sequence of individually bounded property records.
    let mut element = fixture::text(Layer(9, 41), b"large");
    element.truncate(element.len() - 4);
    let payload = vec![b'p'; 65530];
    for attribute in 0..5u16 {
        fixture::record(&mut element, 0x2b, 2, &attribute.to_be_bytes());
        fixture::record(&mut element, 0x2c, 6, &payload);
    }
    fixture::record(&mut element, 0x11, 0, &[]);
    assert!(element.len() > PAGE_SIZE);
    let rect = fixture::shape(0x08, Layer(9, 1), 0x0e, &rectangle_points(0, 0));
    let (segment, blobs) = import([rect.as_slice(), element.as_slice()]);
    assert_eq!(segment.directory().len(), 1);
    let page = segment.open_page(0, &blobs[&segment.directory()[0].hash]).unwrap();
    let raw = page.elements().nth(1).unwrap().unwrap();
    let hash = Hash::of(&element);
    assert!(matches!(raw.data, ElementData::External { hash: actual, length }
        if actual == hash && usize::try_from(length).unwrap() == element.len()));
    let mut out = Vec::new();
    assert!(matches!(raw.write_gds(&mut out, |_| Ok(None)), Err(RecordError::MissingBlob(_))));
    assert!(out.is_empty());

    let mut changed = element.clone();
    changed[1000] = b'q';
    let (changed_segment, _) = import([rect.as_slice(), changed.as_slice()]);
    assert_ne!(changed_segment.hash(), segment.hash());
    assert_ne!(changed_segment.directory()[0].hash, segment.directory()[0].hash);
    assert!(matches!(
        raw.write_gds(&mut out, |_| Ok(Some(changed.clone().into()))),
        Err(RecordError::HashMismatch { .. })
    ));
    assert!(out.is_empty());
    assert_eq!(export(&segment, &blobs, &mut out), [0, 1, 1, 0]);
    assert!(out.into_iter().eq(rect.into_iter().chain(element)));
    let mut recorded = Vec::new();
    hashes(&segment, &mut recorded);
    hashes(&changed_segment, &mut recorded);
    record_equal!("gds/overflow", &recorded)
}

#[test]
fn wide_layer_column() -> std::io::Result<()> {
    let mut blobs = Blobs::new();
    let mut builder = SegmentBuilder::new(|hash, bytes: &[u8]| {
        retain(&mut blobs, hash, bytes);
        Ok(())
    });
    let points = rectangle_points(0, 0);
    for i in 0..=65_536u32 {
        let [a, b, c, d] = i.to_le_bytes();
        let layer = Layer(u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
        builder.push_compact(CompactElement::Boundary { layer, points: &points }).unwrap();
    }
    let segment = builder.finish().unwrap();
    assert_eq!(segment.layers().len(), 65_537);
    assert_eq!(segment.layers()[65_535], Layer(u16::MAX, 0));
    assert_eq!(segment.layers()[65_536], Layer(0, 1));
    for (i, entry) in segment.directory().iter().enumerate() {
        let page_bytes = &blobs[&entry.hash];
        let includes_wide = i + 1 == segment.directory().len();
        assert_eq!(page_bytes[16], u8::from(includes_wide));
        assert_eq!(usize::try_from(entry.byte_length).unwrap(), page_bytes.len());
        let page = segment.open_page(i, page_bytes).unwrap();
        for item in page.elements() {
            let element = item.unwrap();
            assert_eq!(
                element.layer,
                Some(segment.layers()[usize::try_from(element.ordinal).unwrap()])
            );
        }
    }
    let mut recorded = Vec::new();
    hashes(&segment, &mut recorded);
    record_equal!("gds/wide-layer", &recorded)
}

#[test]
fn conservative_path_bounds() {
    let points = [[i32::MIN, 0], [0, i32::MAX]];
    let even_extent = i64::from(i32::MIN).abs();
    let custom_extent = even_extent / 2 + even_extent;
    for (cap, extra, pad) in [(0, 0, 5), (1, 0, 5), (2, 0, 5), (4, -22, 25)] {
        let bytes = fixture::path(Layer(1, 2), &points, -5, cap, [extra, 1]);
        let (segment, _) = import([bytes.as_slice()]);
        let [layer] = segment.directory()[0].layer_bounds.as_slice() else {
            panic!("missing path layer");
        };
        assert_eq!(layer.layer, Layer(1, 2));
        assert!(layer.has_absolute_width);
        assert_eq!(
            layer.bounds,
            Bounds {
                min: [i64::from(i32::MIN) - pad, -pad],
                max: [pad, i64::from(i32::MAX) + pad]
            }
        );
    }
    let mut builder = SegmentBuilder::new(|_, _: &[u8]| Ok(()));
    builder
        .push_compact(CompactElement::Path {
            layer: Layer(1, 2),
            points: &points,
            width: i32::MIN,
            ends: PathEnds::Extended { start: i32::MIN, end: 0 },
        })
        .unwrap();
    let segment = builder.finish().unwrap();
    assert_eq!(
        segment.directory()[0].layer_bounds[0].bounds,
        Bounds {
            min: [i64::from(i32::MIN) - custom_extent, -custom_extent],
            max: [custom_extent, i64::from(i32::MAX) + custom_extent],
        }
    );
}

#[test]
fn typed_gds_and_encoded_pages_agree() {
    let points = rectangle_points(-2, 1);
    let gds = fixture::shape(0x08, Layer(3, 7), 0x0e, &points);
    let (raw_import, blobs) = import([gds.as_slice()]);
    let mut builder = SegmentBuilder::new(|hash, bytes: &[u8]| {
        assert_eq!(&*blobs[&hash], bytes);
        Ok(())
    });
    builder.push_compact(CompactElement::Boundary { layer: Layer(3, 7), points: &points }).unwrap();
    let typed = builder.finish().unwrap();
    assert_eq!(typed.hash(), raw_import.hash());

    let mut header = typed.encode_header().unwrap();
    let mut page = blobs[&typed.directory()[0].hash].to_vec();
    page[16] = 0x80;
    assert!(matches!(typed.open_page(0, &page), Err(RecordError::HashMismatch { .. })));
    // Re-sign the invalid page to exercise format validation independently of the hash check.
    let addresses = header.len() - 32;
    header[addresses..].copy_from_slice(&Hash::of(&page).0);
    let broken = Segment::decode_header(Hash::of(&header), &header).unwrap();
    assert!(matches!(broken.open_page(0, &page), Err(RecordError::Format(_))));
    // A short page claiming 2^32 coordinate bytes is malformed on both pointer widths.
    page[16] = 0;
    page[8..12].copy_from_slice(&(1u32 << 29).to_le_bytes());
    header[addresses..].copy_from_slice(&Hash::of(&page).0);
    let short = Segment::decode_header(Hash::of(&header), &header).unwrap();
    assert!(matches!(short.open_page(0, &page), Err(RecordError::Format(_))));
    assert!(matches!(
        Segment::decode_header(typed.hash(), &header),
        Err(RecordError::HashMismatch { .. })
    ));
    assert!(matches!(
        Segment::decode_header(Hash::of(&header[..5]), &header[..5]),
        Err(RecordError::Format(_))
    ));
}

#[test]
fn styled_gds_text_stays_raw_while_plain_text_stays_compact() {
    fn rec(code: u8, ty: u8, data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(4 + data.len()).unwrap();
        [&len.to_be_bytes()[..], &[code, ty], data].concat()
    }
    let plain_text = [
        rec(0x0c, 0, &[]),
        rec(0x0d, 2, &1u16.to_be_bytes()),
        rec(0x16, 2, &0u16.to_be_bytes()),
        rec(0x10, 3, &[0, 0, 0, 10, 0, 0, 0, 20]),
        rec(0x19, 6, b"OK"),
        rec(0x11, 0, &[]),
    ]
    .concat();
    // Styled TEXT with PRESENTATION, STRANS, MAG (2.0), ANGLE (90.0)
    let styled_text = [
        rec(0x0c, 0, &[]),
        rec(0x0d, 2, &1u16.to_be_bytes()),
        rec(0x16, 2, &0u16.to_be_bytes()),
        rec(0x17, 1, &0x0005u16.to_be_bytes()),
        rec(0x1a, 1, &0x8002u16.to_be_bytes()),
        rec(0x1b, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]),
        rec(0x1c, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]),
        rec(0x10, 3, &[0, 0, 0, 30, 0, 0, 0, 40]),
        rec(0x19, 6, b"HI"),
        rec(0x11, 0, &[]),
    ]
    .concat();
    let width_text = [
        rec(0x0c, 0, &[]),
        rec(0x0d, 2, &1u16.to_be_bytes()),
        rec(0x16, 2, &0u16.to_be_bytes()),
        rec(0x0f, 3, &50i32.to_be_bytes()),
        rec(0x10, 3, &[0, 0, 0, 5, 0, 0, 0, 6]),
        rec(0x19, 6, b"W\0"),
        rec(0x11, 0, &[]),
    ]
    .concat();

    let (seg, blobs) =
        import([plain_text.as_slice(), styled_text.as_slice(), width_text.as_slice()]);
    let page = seg.open_page(0, &blobs[&seg.directory()[0].hash]).unwrap();
    let elems: Vec<_> = page.elements().map(|e| e.unwrap()).collect();
    assert_eq!(elems.len(), 3);
    assert!(matches!(elems[0].data, ElementData::Compact(CompactElement::Text { .. })));
    assert!(matches!(elems[1].data, ElementData::Raw(_)));
    assert!(matches!(elems[2].data, ElementData::Raw(_)));

    let mut out_styled = Vec::new();
    elems[1].write_gds(&mut out_styled, |h| Ok(blobs.get(&h).cloned())).unwrap();
    assert_eq!(out_styled, styled_text);
    let mut out_width = Vec::new();
    elems[2].write_gds(&mut out_width, |h| Ok(blobs.get(&h).cloned())).unwrap();
    assert_eq!(out_width, width_text);
}
