mod common;
use common::*;
use laylark_record::{
    Hash,
    display::{DisplayBlock, Encoding, Payload, Plane, Primitive},
    sidecar::Json,
};
use laylark_view::{
    Error, Result,
    budget::{Budget, Usage},
    session::{
        control::{Command, Name, decode, signed, unsigned, viewport},
        *,
    },
};
use std::fmt::Write;

#[test]
fn canonical_json_controls() -> std::io::Result<()> {
    for s in [
        "",
        "+1",
        "01",
        "-0",
        "-01",
        "1.0",
        "1e2",
        "1 ",
        " 1",
        "abc",
        "１２",
        "18446744073709551616",
        "-9223372036854775809",
    ] {
        let v = Json::String(s.into());
        assert!(unsigned(&v).is_err() && signed(&v).is_err());
    }
    assert!(unsigned(&Json::Number("1".into())).is_err());
    assert_eq!(signed(&Json::String(i64::MIN.to_string())).unwrap(), i64::MIN);
    assert_eq!(unsigned(&Json::String(u64::MAX.to_string())).unwrap(), u64::MAX);
    assert!(signed(&Json::String("9223372036854775808".into())).is_err());
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None).unwrap();
    let s = session(&budget);
    let mut view = s.viewport();
    view.credit = u64::MAX;
    view.grid.center[0].num = i64::MIN;
    let mut bytes = String::new();
    bytes.try_reserve_exact(1024).unwrap();
    view.write_json(&mut bytes).unwrap();
    let mut parsed = Json::parse(&bytes).unwrap();
    assert_eq!(decode(&parsed).unwrap(), Command::View(view));
    let Json::Object(root) = &mut parsed else { panic!() };
    let Some(Json::Object(grid)) = root.get_mut("grid") else { panic!() };
    grid.insert("k".into(), Json::Number("3".into()));
    assert!(viewport(&parsed).is_err());
    let name = Name(&[255, 0]);
    writeln!(bytes, "\n{}\n{}\n{}", key(&s, 1), name, Name(b"a\"\\b")).unwrap();
    for line in bytes.lines() {
        Json::parse(line).unwrap();
    }
    laylark_testkit::record_equal!("query/controls.jsonl", bytes.as_bytes())
}

#[test]
fn retained_pages_and_invalidation() -> Result<()> {
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let id = key(&s, 1);
    s.begin(Begin { key: id, scope: SCOPE, expected: None })?;
    let pages = [RetainedPage { node: 1, page: 2, segment_hash: Hash::of(b"page") }];
    s.transaction(id)?.retain_pages(&pages)?;
    let frame = DisplayBlock {
        revision: 1,
        view: 1,
        layer: LAYER,
        group: 9,
        payload: Payload::Vectors {
            node: 1,
            page: 2,
            kind: Primitive::Rect,
            count: 1,
            data: &[0; 24],
        },
    };
    assert!(matches!(s.stage(id, 0, frame), Err(Error::Protocol(_))));
    let batch = s.finish(id, End { count: 0, complete: true })?;
    assert_eq!(batch.retained_pages(), pages);
    let bad = [Change { node: 2, segment_hash: None }, Change { node: 2, segment_hash: None }];
    assert!(s.invalidate(&bad, Default::default()).is_err());
    assert_eq!(s.stamp().revision, 1);
    let event = s.invalidate(&[], Default::default())?;
    assert_eq!(event.electrical, Default::default());
    assert_eq!(event.stamp.revision, 2);
    Ok(())
}

#[test]
fn tile_sets_reject_overlap_in_the_same_plane() -> Result<()> {
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let id = key(&s, 1);
    let scope = Scope { target: Target::Tiles { plane_mask: BASE_PLANES }, ..SCOPE };
    s.begin(Begin { key: id, scope, expected: None })?;
    let frame = |x, plane| DisplayBlock {
        revision: 1,
        view: 1,
        layer: LAYER,
        group: 9,
        payload: Payload::Tile {
            origin: [x, 0],
            width: 8,
            height: 8,
            step: 1,
            plane,
            encoding: Encoding::Full,
            data: &[],
        },
    };
    s.stage(id, 0, frame(0, Plane::Top))?;
    assert!(s.stage(id, 1, frame(7, Plane::Top)).is_err());
    s.stage(id, 1, frame(8, Plane::Top))?;
    s.stage(id, 2, frame(0, Plane::Bottom))?;
    Ok(())
}
#[test]
fn step_and_representation_switch_retire_stale_planes() {
    let key = Key { stamp: Stamp { revision: 1, view: 1 }, request: 2, tx_id: 3 };
    let mut begin = Begin { key, scope: SCOPE, expected: Some(0) };
    assert_eq!(begin.retire_mask(key.stamp, 1), ALL_PLANES);
    begin.scope.target = Target::Tiles { plane_mask: BASE_PLANES };
    assert_eq!(begin.retire_mask(key.stamp, 2), ALL_PLANES);
    assert_eq!(begin.retire_mask(key.stamp, 1), BASE_PLANES);
    begin.scope.target = Target::Tiles { plane_mask: 1 << 6 };
    assert_eq!(begin.retire_mask(key.stamp, 1), 1 << 6);
}
fn retained_begin() -> Result<Json> {
    Ok(Json::parse(
        r#"{"op":"tx_begin","view":"1","revision":"1","tx_id":"101","request":"1","group":9,"step":1,
        "covered_box":["0","0","256","256"],"layer":[1,2],"target":"vectors","kinds":15,"expected":"0",
        "retained_pages":[{"node":7,"page":4,"segment_hash":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#,
    )?)
}

#[test]
fn preview_is_a_boolean_preserved_through_commit() -> Result<()> {
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None)?;
    for preview in [None, Some(false), Some(true)] {
        let mut s = session(&budget);
        let mut begin = retained_begin()?;
        if let Some(flag) = preview {
            let Json::Object(fields) = &mut begin else { panic!() };
            fields.insert("preview".into(), Json::Bool(flag));
        }
        assert_eq!(control::decode_begin(&begin)?.preview, preview.unwrap_or(false));
        s.begin_json(&begin)?;
        let batch = s.finish(key(&s, 1), End { count: 0, complete: true })?;
        assert_eq!(batch.preview, preview.unwrap_or(false));
        assert_eq!(batch.retained_pages().len(), 1);
    }
    for bad in [Json::Null, Json::Number("1".into()), Json::String("true".into())] {
        let mut begin = retained_begin()?;
        let Json::Object(fields) = &mut begin else { panic!() };
        fields.insert("preview".into(), bad);
        assert!(matches!(decode(&begin), Err(Error::Protocol(_))));
        assert!(matches!(session(&budget).begin_json(&begin), Err(Error::Protocol(_))));
    }
    Ok(())
}

#[test]
fn retained_json_is_not_an_empty_clear() -> Result<()> {
    let budget = Budget::new(Usage { limit: 10000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    s.begin_json(&retained_begin()?)?;
    let batch = s.finish(key(&s, 1), End { count: 0, complete: true })?;
    assert_eq!(
        batch.retained_pages(),
        [RetainedPage { node: 7, page: 4, segment_hash: Hash([0; 32]) }]
    );
    Ok(())
}

#[test]
fn regional_vectors_require_the_full_integer_mask() -> Result<()> {
    let budget = Budget::new(Usage { limit: 1000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    for mask in [
        None,
        Some(Json::Number("1".into())),
        Some(Json::Number("0".into())),
        Some(Json::String("bad".into())),
        Some(Json::String("15".into())),
        Some(Json::Number("31".into())),
    ] {
        let mut begin = retained_begin()?;
        let Json::Object(fields) = &mut begin else { panic!() };
        fields.remove("retained_pages");
        fields.remove("kinds");
        if let Some(value) = mask {
            fields.insert("kinds".into(), value);
        }
        assert!(matches!(s.begin_json(&begin), Err(Error::Protocol(_))));
    }
    s.begin_json(&retained_begin()?)?;
    Ok(())
}

#[test]
fn stale_or_busy_begin_does_not_evict_cached_pages() -> Result<()> {
    use laylark_record::cache::{Admission, CacheClass};
    let begin = retained_begin()?;
    for limit in [32, 64] {
        let b = Budget::new(Usage { limit, ..Default::default() }, None)?;
        let bytes = [7; 32];
        let hash = Hash::of(&bytes);
        assert_eq!(
            b.cache(hash, bytes.as_slice().into(), CacheClass::Ordinary)?,
            Admission::Cached
        );
        let mut s = session(&b);
        s.view(s.viewport())?;
        assert!(matches!(s.begin_json(&begin), Err(Error::Stale)));
        assert_eq!(b.cached_bytes(), 32);
        let mut s = session(&b);
        let id = key(&s, 1);
        s.begin(Begin { key: id, scope: SCOPE, expected: None })?;
        assert!(matches!(s.begin_json(&begin), Err(Error::Stale)));
        let mut newer = retained_begin()?;
        let Json::Object(fields) = &mut newer else { panic!() };
        fields.insert("request".into(), Json::String("2".into()));
        fields.insert("tx_id".into(), Json::String("102".into()));
        assert!(matches!(s.begin_json(&newer), Err(Error::Backpressure)));
        assert_eq!(b.cached_bytes(), 32);
        assert_eq!(b.pin(hash).unwrap().bytes(), bytes);
    }
    Ok(())
}

#[test]
fn embedded_nul_names_are_byte_encoded() {
    let mut out = String::new();
    out.try_reserve_exact(64).unwrap();
    write!(out, "{}", Name(b"A\0\0")).unwrap();
    assert_eq!(out, r#"{"bytes_hex":"410000"}"#);
}

#[test]
fn exhausted_overlap_budget_cannot_commit_a_prefix() -> Result<()> {
    let budget = Budget::new(Usage { limit: 1_000_000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let id = key(&s, 1);
    let scope = Scope {
        target: Target::Tiles { plane_mask: BASE_PLANES },
        covered_box: laylark_record::Bounds { min: [0, 0], max: [5000, 1] },
        ..SCOPE
    };
    s.begin(Begin { key: id, scope, expected: None })?;
    let tile = |x| DisplayBlock {
        revision: 1,
        view: 1,
        layer: LAYER,
        group: 9,
        payload: Payload::Tile {
            origin: [x, 0],
            width: 1,
            height: 1,
            step: 1,
            plane: Plane::Top,
            encoding: Encoding::Full,
            data: &[],
        },
    };
    for x in 0..4096 {
        s.stage(id, u64::try_from(x).unwrap(), tile(x))?;
    }
    assert!(matches!(s.stage(id, 4096, tile(4096)), Err(Error::Reduce)));
    assert!(matches!(s.finish(id, End { count: 4096, complete: true }), Err(Error::Protocol(_))));
    assert_eq!(budget.charged(laylark_view::budget::Class::Transfer), 0);
    Ok(())
}

#[test]
fn failed_transfer_or_descriptor_reservation_invalidates_prefix() -> Result<()> {
    let b = Budget::new(Usage { limit: 32, ..Default::default() }, None)?;
    let mut s = session(&b);
    let id = key(&s, 1);
    s.begin(Begin { key: id, scope: SCOPE, expected: None })?;
    let page = RetainedPage { node: 1, page: 0, segment_hash: Hash::of(b"retained") };
    assert!(matches!(s.transaction(id)?.retain_pages(&[page]), Err(Error::Reduce)));
    assert!(s.finish(id, End { count: 0, complete: true }).is_err());
    for limit in [120, 240] {
        let budget = Budget::new(Usage { limit, ..Default::default() }, None)?;
        let mut s = session(&budget);
        let id = key(&s, 1);
        s.begin(Begin {
            key: id,
            scope: Scope { target: Target::Tiles { plane_mask: BASE_PLANES }, ..SCOPE },
            expected: None,
        })?;
        let frame = |x| DisplayBlock {
            revision: 1,
            view: 1,
            layer: LAYER,
            group: 9,
            payload: Payload::Tile {
                origin: [x, 0],
                width: 1,
                height: 1,
                step: 1,
                plane: Plane::Top,
                encoding: Encoding::Full,
                data: &[],
            },
        };
        s.stage(id, 0, frame(0))?;
        assert!(matches!(s.stage(id, 1, frame(1)), Err(Error::Reduce)));
        assert!(s.finish(id, End { count: 1, complete: true }).is_err());
        assert_eq!(budget.charged(laylark_view::budget::Class::Transfer), 0);
    }
    Ok(())
}
