mod common;
use common::*;
use laylark_record::{
    Hash,
    cache::{Admission, CacheClass, Pressure},
    display::{DisplayBlock, Encoding, Payload, Plane, VerifiedInputs},
};
use laylark_view::{
    Error, Result,
    budget::{Budget, Class, Usage},
    session::*,
};

fn tile(key: Key, plane: Plane, step: u32) -> DisplayBlock<'static> {
    DisplayBlock {
        revision: key.stamp.revision,
        view: key.stamp.view,
        layer: LAYER,
        group: 9,
        payload: Payload::Tile {
            origin: [0, 0],
            width: 128,
            height: 128,
            step,
            plane,
            encoding: Encoding::Full,
            data: &[],
        },
    }
}

#[test]
fn partial_cancel_stale_and_zero_clear() -> Result<()> {
    let budget = Budget::new(Usage { limit: 1000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    assert_eq!(s.viewport().grid.style_pixel()?, 2);
    assert!(!s.negotiated().electrical.check_full);
    let scope = Scope { target: Target::Tiles { plane_mask: 1 << 6 }, ..SCOPE };
    let a = key(&s, 1);
    s.begin(Begin { key: a, scope, expected: Some(1) })?;
    let f = tile(a, Plane::CrossHorizontal, 1);
    assert!(s.stage(a, 0, tile(a, Plane::Top, 1)).is_err());
    assert!(s.stage(a, 1, f).is_err());
    assert!(s.stage(a, 0, tile(a, Plane::CrossHorizontal, 2)).is_err());
    s.update_budget(budget.usage(), 55)?;
    assert!(matches!(s.stage(a, 0, f), Err(Error::Backpressure)));
    s.update_budget(budget.usage(), 200)?;
    s.stage(a, 0, f)?;
    assert_eq!(budget.charged(Class::Transfer), 120);
    let end = End { count: 1, complete: true };
    let old = s.finish(a, end)?;
    assert_eq!(budget.charged(Class::Display), 120);
    let b = key(&s, 2);
    s.begin(Begin { key: b, scope, expected: Some(2) })?;
    s.stage(b, 0, f)?;
    assert!(s.finish(b, end).is_err());
    assert_eq!(budget.charged(Class::Transfer), 0);
    assert!(matches!(s.stage(b, 1, f), Err(Error::Stale)));
    let c = key(&s, 3);
    s.begin(Begin { key: c, scope, expected: None })?;
    s.stage(c, 0, f)?;
    assert_eq!(s.cancel(c)?.key, c);
    assert_eq!(Cancelled::NAME, "run:cancelled");
    let d = key(&s, 4);
    s.begin(Begin { key: d, scope, expected: None })?;
    s.stage(d, 0, f)?;
    s.view(s.viewport())?;
    assert!(matches!(s.finish(d, end), Err(Error::Stale)));
    let e = key(&s, 5);
    s.begin(Begin { key: e, scope, expected: None })?;
    assert!(matches!(s.stage(e, 0, f), Err(Error::Stale)));
    let trusted =
        VerifiedInputs { identity_map: true, complete_evidence: true, connectivity_rules: true };
    let hash = Some(Hash::of(b"segment"));
    let changes = [Change { node: 2, segment_hash: hash }, Change { node: 3, segment_hash: None }];
    let event = s.invalidate(&changes, trusted)?;
    assert_eq!(event.changes, changes);
    assert_eq!(event.stamp.revision, 2);
    assert_eq!(event.electrical, OFFER.electrical);
    assert_eq!(s.negotiated().electrical, OFFER.electrical);
    assert!(matches!(s.cancel(e), Err(Error::Stale)));
    let g = key(&s, 6);
    s.begin(Begin { key: g, scope, expected: Some(0) })?;
    let clear = s.finish(g, End { count: 0, complete: true })?;
    assert!(clear.frames().is_empty());
    assert_eq!(DisplayBlock::decode(old.frames()[0].bytes(), 56)?, f);
    drop(old);
    assert_eq!(budget.charged(Class::Display), 0);
    Ok(())
}

#[test]
fn cache_pins_and_serial_floor() -> Result<()> {
    let usage = Usage { limit: 20, kernel: 3, evaluator: 5, serial_minimum: 2, cpu: 1, gpu: 1 };
    let budget = Budget::new(usage, None)?;
    let h = Hash::of(b"abcd");
    assert_eq!(
        budget.cache(h, b"abcd".as_slice().into(), CacheClass::Ordinary)?,
        Admission::Cached
    );
    let pin = budget.pin(h).unwrap();
    assert_eq!(pin.bytes(), b"abcd");
    let input = budget.reserve(Class::Pinned, 6)?;
    assert_eq!(budget.cached_bytes(), 4);
    assert!(matches!(budget.reserve(Class::Decoded, 1), Err(Error::Reduce)));
    drop(pin);
    let decoded = budget.reserve(Class::Decoded, 4)?;
    assert_eq!(budget.cached_bytes(), 0);
    assert_eq!(budget.update(Usage { limit: 5, ..usage })?, Pressure::Reduce);
    drop((input, decoded));
    assert_eq!(budget.pressure()?, Pressure::Reduce);
    assert_eq!(budget.update(Usage { limit: 4, ..usage })?, Pressure::SerialLimit);
    assert!(matches!(budget.reserve(Class::Scratch, 1), Err(Error::SerialLimit)));
    Ok(())
}

struct Coverage;
impl CoverageProvider for Coverage {
    fn cover(&mut self, tx: &mut Transaction<'_>) -> Result<()> {
        let step = tx.scope().step;
        let _lease = tx.budget().reserve(Class::Scratch, 200 / u64::from(step))?;
        tx.stage(0, tile(tx.key(), Plane::Interior, step))
    }
}
#[test]
fn pressure_records_and_recovery() -> std::io::Result<()> {
    use laylark_record::display::Primitive;
    use std::fmt::Write;
    let mut events = String::new();
    events.try_reserve_exact(2048).unwrap();
    let budget = Budget::new(Usage { limit: 230, ..Default::default() }, None).unwrap();
    let mut s = session(&budget);
    let generate = |tx: &mut Transaction<'_>| {
        let _scratch = tx.budget().reserve(Class::Scratch, 200)?;
        let mut data = [0; 24];
        data[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        let stamp = tx.key().stamp;
        tx.stage(
            0,
            DisplayBlock {
                revision: stamp.revision,
                view: stamp.view,
                layer: LAYER,
                group: 9,
                payload: Payload::Vectors {
                    node: 1,
                    page: 2,
                    kind: Primitive::Rect,
                    count: 1,
                    data: &data,
                },
            },
        )
    };
    let low = s
        .render(key(&s, 1), SCOPE, Admission::Cached, &[1, 2], generate, Some(&mut Coverage))
        .unwrap();
    assert_eq!(low.report.reason, Reason::Memory);
    assert_eq!(low.report.scope.step, 2);
    writeln!(events, "{}", low.report).unwrap();
    let old = low.batch.unwrap();
    assert_eq!(old.frames().len(), 1);
    laylark_testkit::record_equal!("session/tile.bin", old.frames()[0].bytes())?;
    let miss = s.render(key(&s, 2), SCOPE, Admission::Bitmap, &[1], generate, None).unwrap();
    assert!(miss.batch.is_none() && !miss.report.complete);
    assert_eq!(miss.report.reason, Reason::CacheBypass);
    writeln!(events, "{}", miss.report).unwrap();
    s.update_budget(Usage { limit: 500, ..Default::default() }, 500).unwrap();
    let restored = s.render(key(&s, 3), SCOPE, Admission::Cached, &[], generate, None).unwrap();
    writeln!(events, "{}", restored.report).unwrap();
    assert_eq!(restored.report.reason, Reason::Vector);
    assert_eq!(budget.charged(Class::Display), 264);
    drop(old);
    assert_eq!(budget.charged(Class::Display), 144);
    let outside =
        Scope { covered_box: laylark_record::Bounds { min: [256, 0], max: [512, 256] }, ..SCOPE };
    let extra = s.render(key(&s, 4), outside, Admission::Cached, &[], generate, None).unwrap();
    let mut batches = [restored.batch, extra.batch];
    assert_eq!(s.evict_offscreen(&mut batches, 1), 144);
    assert!(batches[0].is_some() && batches[1].is_none());
    assert!(events.contains(r#""revision":"1","view":"1""#));
    laylark_testkit::record_equal!("session/pressure.jsonl", events.as_bytes())
}
#[test]
fn rejected_filter_does_not_consume_render_ids() -> Result<()> {
    let budget = Budget::new(Usage { limit: 1000, ..Default::default() }, None)?;
    let mut s = Session::open(
        &budget,
        session(&budget).viewport(),
        OFFER,
        Offer { filter_groups: false, ..OFFER },
        Default::default(),
    )?;
    let id = key(&s, 1);
    for admission in [Admission::Bitmap, Admission::Cached] {
        assert!(matches!(
            s.render(id, SCOPE, admission, &[], |_| panic!(), None),
            Err(Error::Protocol(_))
        ));
    }
    let valid = Scope { group: 0, ..SCOPE };
    let result = s.render(id, valid, Admission::Cached, &[], |_| Ok(()), None)?;
    assert!(result.report.complete);
    Ok(())
}

#[test]
fn negotiated_kinds_and_live_budget_gate_publication() -> Result<()> {
    use laylark_record::display::Primitive;
    let usage = Usage { limit: 200, ..Default::default() };
    let budget = Budget::new(usage, None)?;
    let view = session(&budget).viewport();
    let open = |peer| Session::open(&budget, view, OFFER, peer, Default::default());
    assert!(open(Offer { lldb_version: 2, ..OFFER }).is_err());
    let mut s = open(Offer { vectors: 1, planes: BASE_PLANES, filter_groups: false, ..OFFER })?;
    let a = key(&s, 1);
    for target in [
        Target::Tiles { plane_mask: 1 << 6 },
        Target::Vectors,
        Target::Page { node: 1, page: 2, kinds: 3 },
    ] {
        assert!(
            s.begin(Begin { key: a, scope: Scope { group: 0, target, ..SCOPE }, expected: None })
                .is_err()
        );
    }
    let target = Target::Page { node: 1, page: 2, kinds: 1 };
    assert!(s.begin(Begin { key: a, scope: Scope { target, ..SCOPE }, expected: None }).is_err());
    let scope = Scope { group: 0, target, ..SCOPE };
    s.begin(Begin { key: a, scope, expected: None })?;
    let rect = |page| DisplayBlock {
        revision: 1,
        view: 1,
        layer: LAYER,
        group: 0,
        payload: Payload::Vectors {
            node: 1,
            page,
            kind: Primitive::Rect,
            count: 1,
            data: &[0; 24],
        },
    };
    assert!(s.stage(a, 0, rect(3)).is_err());
    s.stage(a, 0, rect(2))?;
    assert_eq!(s.update_budget(Usage { gpu: 100, ..usage }, 200)?, Pressure::Reduce);
    assert!(matches!(s.finish(a, End { count: 1, complete: true }), Err(Error::Reduce)));
    assert_eq!(budget.charged(Class::Transfer), 0);
    Ok(())
}

#[test]
fn source_notifications_require_a_canonical_root_and_file() {
    use laylark_record::sidecar::Json;
    use laylark_view::session::SourceFile;
    let row = Json::parse(r#"{"root":"pdk-2","file":"src/local.lyk"}"#).unwrap();
    let loc = SourceFile::from_json(&row).unwrap();
    assert_eq!(SourceFile::from_record_path("pdk-2/src/local.lyk"), Some(loc));
    for bad in [
        "@slot/local.lyk",
        "local.lyk",
        "pdk/../local.lyk",
        "pdk/.git/f.lyk",
        "pdk//local.lyk",
        "pdk/./local.lyk",
        "pdk/d.gds",
    ] {
        assert_eq!(SourceFile::from_record_path(bad), None);
    }
}

#[test]
fn watch_batches_are_revision_bound_and_atomic() -> Result<()> {
    use laylark_record::sidecar::Json;
    let budget = Budget::new(Usage { limit: 1000, ..Default::default() }, None)?;
    let mut s = session(&budget);
    let request = Json::parse(
        r#"{"op":"invalidate","revision":"1","files":[{"root":"top","file":"main.lyk"},{"root":"dep","file":"main.lyk"}]}"#,
    )?;
    let affects = |root: &str| {
        s.should_invalidate(&request, |files| {
            Ok(files.iter().any(|f| f.root == root && f.file == "main.lyk"))
        })
    };
    assert!(!affects("other")?);
    assert!(affects("dep")?);
    assert!(s.should_invalidate(&Json::parse(r#"{"op":"invalidate"}"#)?, |_| unreachable!())?);
    for raw in [
        r#"{"op":"invalidate","files":[{"root":"top","file":"main.lyk"}]}"#,
        r#"{"op":"invalidate","revision":"1","files":[]}"#,
        r#"{"op":"invalidate","revision":"1","files":[{"root":"top","file":"main.lyk"},{"file":"main.lyk"}]}"#,
    ] {
        assert!(s.should_invalidate(&Json::parse(raw)?, |_| unreachable!()).is_err());
    }
    assert_eq!(budget.charged(Class::Scratch), 0);
    assert_eq!(s.invalidate(&[], VerifiedInputs::default())?.stamp, Stamp { revision: 2, view: 1 });
    assert!(matches!(s.should_invalidate(&request, |_| unreachable!()), Err(Error::Stale)));
    Ok(())
}
