use laylark_gds::{
    real8::Real8,
    writer::{PathFields, Transform},
};
use laylark_record::{CompactElement, ElementData, Layer, PAGE_SIZE, blob::BlobStore};

use super::*;

const RECT: &[[i32; 2]] = &[[4, 5], [4, 2], [1, 2], [1, 5], [4, 5]];

#[test]
fn streamed_raw_and_compact_records_round_trip_through_static_ranges() -> TestResult {
    let mut writer = Writer::new(Vec::new());
    let bgnstr = start(&mut writer)?;
    let value = vec![b'v'; 65_530];
    // The first pair ends at byte 65,534 in the element, so a 64 KiB
    // codec chunk splits the next record header. Later chunks split payloads.
    let mut properties: Vec<_> = (1..=5).map(|attr| (attr, value.as_slice())).collect();
    properties[0].1 = &value[..65_496];
    let transform = Some(Transform {
        flags: 0x8000,
        magnification: Some(Real8::encode_exact(&Num::from(2))?),
        angle: Some(Real8::encode_exact(&Num::from(90))?),
    });
    let path = ElementBody::Path {
        layer: (2, 0),
        fields: PathFields { path_type: Some(4), width: Some(-11) },
        begin_extension: Some(3),
        end_extension: Some(-2),
        points: &[[0, 1], [8, 9]],
    };
    let text = ElementBody::Text {
        layer: (4, 9),
        origin: [1, 2],
        text: b"label",
        presentation: None,
        fields: PathFields::default(),
        transform: None,
    };
    let mut offsets = [
        plain(ElementBody::Boundary { layer: (0, 0), points: RECT }),
        node((1, 2), &properties),
        plain(path),
        plain(ElementBody::SRef { target: b"LEAF", origin: [4, 7], transform }),
        plain(ElementBody::ARef {
            target: b"LEAF",
            points: [[2, 3], [8, 3], [2, 15]],
            columns: 2,
            rows: 3,
            transform,
        }),
        plain(text),
        plain(ElementBody::Text {
            layer: (4, 9),
            origin: [1, 2],
            text: b"label",
            presentation: Some(0),
            fields: PathFields::default(),
            transform: None,
        }),
    ]
    .into_iter()
    .map(|element| writer.write_element(element))
    .collect::<Result<Vec<_>>>()?;
    let (end, original) = end(writer)?;
    offsets.push(end - 4);
    let blobs = MemoryBlobStore::default();
    let (imported, pages) = import(&original, ByteRange { start: bgnstr, end }, &blobs)?;
    let segment = &imported.segment;
    assert_eq!(segment.element_count(), 7);
    let page_index = segment.page_for_element(1).unwrap();
    let page =
        segment.open_page(page_index, load(&pages, segment.directory()[page_index].hash)?)?;
    let kinds = page
        .elements()
        .map(|element| element.map(|view| view.data))
        .collect::<laylark_record::Result<Vec<_>>>()?;
    let external = &original[usize::try_from(offsets[1])?..usize::try_from(offsets[2])?];
    assert!(external.len() > PAGE_SIZE);
    assert!(matches!(
        kinds.as_slice(),
        [
            ElementData::Rectangle { .. },
            ElementData::External { hash, length },
            ElementData::Compact(CompactElement::Path { .. }),
            ElementData::Compact(CompactElement::SRef { .. }),
            ElementData::Compact(CompactElement::ARef { .. }),
            ElementData::Compact(CompactElement::Text { .. }),
            ElementData::Raw(_)
        ] if *hash == Hash::of(external) && *length == u64::try_from(external.len())?
    ));
    assert_eq!(blobs.list()?.len(), 1);
    let evidence = reexport(&imported, &pages, &blobs, &original, &offsets)?;
    let ByteRange { start, end } = imported.page_ranges[page_index];
    let range = &original[usize::try_from(start)?..usize::try_from(end)?];
    let mut corrupt = range.to_vec();
    let property = usize::try_from(offsets[1] - start)? + 100;
    corrupt[property] ^= 1;
    assert!(matches!(
        segment.rebuild_page(page_index, StaticRange(&corrupt), &MemoryBlobStore::default()),
        Err(RecordError::HashMismatch { .. })
    ));
    record_equal!("segment/streamed.bin", &evidence)?;
    Ok(())
}

#[test]
fn layer_width_changes_per_page_and_recovers_after_the_wide_page() -> TestResult {
    let mut writer = Writer::new(Vec::new());
    let bgnstr = start(&mut writer)?;
    let mut offsets = Vec::new();
    for layer in 0..u16::MAX {
        offsets.push(
            writer
                .write_element(plain(ElementBody::Boundary { layer: (layer, 0), points: RECT }))?,
        );
    }
    // Four property pairs leave less space than a rectangle. Each following row
    // must start a fresh page, even when a wide page is followed by a narrow one.
    let value = vec![b'p'; 65_508];
    let properties: Vec<_> = (1..=4).map(|attr| (attr, value.as_slice())).collect();
    for layer in [(u16::MAX, 0), (0, 1), (0, 0)] {
        offsets.push(writer.write_element(node(layer, &properties))?);
    }
    let (end, original) = end(writer)?;
    offsets.push(end - 4);
    let blobs = MemoryBlobStore::default();
    let (imported, pages) = import(&original, ByteRange { start: bgnstr, end }, &blobs)?;
    let segment = &imported.segment;
    assert_eq!(segment.layers().len(), 65_537);
    assert_eq!(segment.layers()[65_535..], [Layer(65_535, 0), Layer(0, 1)]);
    let page_for_wide = segment.page_for_element(65_536).unwrap();
    for (index, entry) in segment.directory().iter().enumerate() {
        let bytes = load(&pages, entry.hash)?;
        assert_eq!(bytes[16], u8::from(index == page_for_wide));
    }
    for (ordinal, layer) in
        [(65_535, Layer(65_535, 0)), (65_536, Layer(0, 1)), (65_537, Layer(0, 0))]
    {
        let index = segment.page_for_element(ordinal).unwrap();
        let entry = &segment.directory()[index];
        assert_eq!((entry.first_element, entry.element_count), (ordinal, 1));
        let bytes = load(&pages, entry.hash)?;
        let page = segment.open_page(index, bytes)?;
        let element = page.elements().next().unwrap()?;
        assert_eq!(element.layer, Some(layer));
        assert!(matches!(element.data, ElementData::Raw(_)));
    }
    assert!(blobs.list()?.is_empty());
    let evidence = reexport(&imported, &pages, &blobs, &original, &offsets)?;
    record_equal!("segment/layer-width.bin", &evidence)?;
    Ok(())
}
