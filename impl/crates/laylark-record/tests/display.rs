use laylark_record::{
    Hash, Layer, RecordError,
    cache::{Admission, CacheClass, Charges, Level2, Pressure},
    display::{DisplayBlock, Encoding, Payload, Plane, Primitive},
};
use laylark_testkit::record_equal;

fn block(payload: Payload<'_>) -> DisplayBlock<'_> {
    DisplayBlock { revision: u64::MAX, view: 7, layer: Layer(1, 2), group: 3, payload }
}

fn tile(encoding: Encoding, data: &[u8]) -> DisplayBlock<'_> {
    block(Payload::Tile {
        origin: [-256, 0],
        width: 17,
        height: 3,
        step: 2,
        plane: Plane::Left,
        encoding,
        data,
    })
}

#[test]
fn portable_frames_are_bounded_and_borrow_the_payload() -> std::io::Result<()> {
    let mut golden = Vec::new();
    let mut text = u64::MAX.to_le_bytes().to_vec();
    text.extend(i32::MIN.to_le_bytes());
    text.extend(7i32.to_le_bytes());
    text.extend([3, 0xff, 0, 1]);
    for frame in [
        block(Payload::Vectors { node: 1, page: 4, kind: Primitive::Text, count: 1, data: &text }),
        block(Payload::Vectors {
            node: 1,
            page: 4,
            kind: Primitive::Triangle,
            count: 1,
            data: &[0; 32],
        }),
        tile(Encoding::Full, &[]),
        tile(Encoding::Raw, &[1, 2, 3, 4, 5, 6, 7]),
        tile(Encoding::Runs, &[0, 1, 45, 5]),
    ] {
        let bytes = frame.encode(1024).unwrap();
        let size = u64::try_from(bytes.len()).unwrap();
        assert_eq!(DisplayBlock::decode(&bytes, size).unwrap(), frame);
        assert!(matches!(frame.encode(size - 1), Err(RecordError::Limit)));
        assert!(matches!(DisplayBlock::decode(&bytes, size - 1), Err(RecordError::Limit)));
        for end in 0..bytes.len() {
            assert!(DisplayBlock::decode(&bytes[..end], size).is_err());
        }
        let mut bad = bytes.clone();
        bad[39] = 1;
        assert!(DisplayBlock::decode(&bad, size).is_err());
        golden.extend(bytes);
    }
    for (plane, tag) in [(Plane::CrossHorizontal, 6), (Plane::CrossVertical, 7), (Plane::Vertex, 8)]
    {
        let mut frame = tile(Encoding::Full, &[]);
        if let Payload::Tile { plane: selected, .. } = &mut frame.payload {
            *selected = plane;
        }
        let mut bytes = frame.encode(1024).unwrap();
        assert_eq!(bytes[37], tag);
        assert_eq!(DisplayBlock::decode(&bytes, 1024).unwrap(), frame);
        golden.extend_from_slice(&bytes);
        bytes[37] = 9;
        assert!(matches!(DisplayBlock::decode(&bytes, 1024), Err(RecordError::Format(_))));
    }
    record_equal!("display/frames.bin", &golden)
}

#[test]
fn reject_bad_tile_runs_and_vector_lengths() -> std::io::Result<()> {
    for runs in [&[][..], &[1, 0], &[1, 51], &[0, 1, 0, 2], &[0, 1, 128], &[1; 8]] {
        assert!(tile(Encoding::Runs, runs).encode(1024).is_err());
    }
    assert!(tile(Encoding::Raw, &[255; 7]).encode(1024).is_err());
    assert!(matches!(tile(Encoding::Raw, &[0; 7]).encode(1024), Err(RecordError::Format(_))));
    let mut empty = tile(Encoding::Raw, &[1; 7]).encode(1024).unwrap();
    empty[56..].fill(0);
    assert!(matches!(DisplayBlock::decode(&empty, 1024), Err(RecordError::Format(_))));
    assert!(tile(Encoding::Full, &[0]).encode(1024).is_err());
    let mut errors = Vec::new();
    for kind in [Primitive::Rect, Primitive::Edge, Primitive::Triangle, Primitive::Text] {
        let value = block(Payload::Vectors { node: 1, page: 0, kind, count: u32::MAX, data: &[] });
        let result = value.encode(1024);
        assert!(matches!(result, Err(RecordError::Format(_))));
        errors.extend(result.unwrap_err().to_string().as_bytes());
    }
    record_equal!("display/oversize-errors", &errors)
}

#[test]
fn reclaim_before_reducing_and_abort_only_at_serial_floor() -> laylark_record::Result<()> {
    let mut cache = Level2::new(8);
    let mut usage =
        Charges { budget: 10, kernel: 1, evaluator: 1, serial_minimum: 1, workspace: 4 };
    for bytes in [b"aaaa", b"bbbb"] {
        assert_eq!(
            cache.insert(Hash::of(bytes), bytes.as_slice().into(), CacheClass::Ordinary, None)?,
            Admission::Cached
        );
    }
    let lease = cache.pin(Hash::of(b"aaaa")).unwrap();
    assert_eq!(cache.rebalance(usage, None)?, Pressure::Fits);
    assert_eq!(cache.used(), 4);
    usage.workspace += 1;
    assert_eq!(cache.rebalance(usage, None)?, Pressure::Reduce);
    assert_eq!(cache.used(), 4);
    drop(lease);
    assert_eq!(cache.rebalance(usage, None)?, Pressure::Fits);
    assert_eq!(cache.used(), 0);
    usage.workspace = u64::MAX;
    assert_eq!(cache.rebalance(usage, None)?, Pressure::Reduce);
    usage.budget = u64::MAX;
    usage.kernel = u64::MAX;
    assert_eq!(cache.rebalance(usage, None)?, Pressure::SerialLimit);
    usage.serial_minimum = 0;
    assert_eq!(cache.rebalance(usage, None)?, Pressure::Reduce);
    Ok(())
}

#[test]
fn txa1_text_display_block_validation() {
    let mut base = Vec::new();
    // 2 ordinals (16B) + 2 xy pairs (16B) + 2 varint-prefixed strings
    for ord in [1u64, 2u64] {
        base.extend(ord.to_le_bytes());
    }
    for coord in [10i32, 20, 30, 40] {
        base.extend(coord.to_le_bytes());
    }
    base.extend([2, b'O', b'K', 3, b'C', b'L', b'K']);

    let mut good = base.clone();
    good.extend(b"TXA1");
    good.extend([0u8; 40]); // 2 * 20B
    let frame =
        block(Payload::Vectors { node: 1, page: 0, kind: Primitive::Text, count: 2, data: &good });
    let wire = frame.encode(1024).unwrap();
    assert_eq!(DisplayBlock::decode(&wire, 1024).unwrap(), frame);

    let mut bad_magic = base.clone();
    bad_magic.extend(b"TXA2");
    bad_magic.extend([0u8; 40]);
    assert!(matches!(
        block(Payload::Vectors {
            node: 1,
            page: 0,
            kind: Primitive::Text,
            count: 2,
            data: &bad_magic
        })
        .encode(1024),
        Err(RecordError::Format(_))
    ));

    let mut short_tail = base.clone();
    short_tail.extend(b"TXA1");
    short_tail.extend([0u8; 20]); // missing 2nd row
    assert!(matches!(
        block(Payload::Vectors {
            node: 1,
            page: 0,
            kind: Primitive::Text,
            count: 2,
            data: &short_tail
        })
        .encode(1024),
        Err(RecordError::Format(_))
    ));

    let mut extra_tail = good.clone();
    extra_tail.push(0);
    assert!(matches!(
        block(Payload::Vectors {
            node: 1,
            page: 0,
            kind: Primitive::Text,
            count: 2,
            data: &extra_tail
        })
        .encode(1024),
        Err(RecordError::Format(_))
    ));
}
