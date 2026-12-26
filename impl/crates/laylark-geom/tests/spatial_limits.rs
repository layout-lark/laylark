//! The slot owns no context. Each caller pays for the memory in use and its own traversal.
use laylark_diag::Kind;
use laylark_geom::{
    Box2,
    ContentEnvelope::{Empty, Known, Unknown},
    GeomContext, GeomLimits, GeomResult, LayerIndex, LayerItem, Point,
};

type Test = Result<(), Box<dyn std::error::Error>>;

fn source() -> Vec<LayerItem> {
    let ctx = &mut GeomContext::default();
    let mut v: Vec<_> = (0..17)
        .map(|n| LayerItem {
            ordinal: n,
            content_envelope: Known(
                Box2::new(ctx, Point::new(n, 0), Point::new(n + 1, 1)).unwrap(),
            ),
        })
        .collect();
    v.push(LayerItem { ordinal: 0, content_envelope: Unknown });
    v.push(LayerItem { ordinal: 21, content_envelope: Empty });
    v
}

fn abort<T>(r: GeomResult<T>, code: &str) {
    let d = r.err().expect("expected abort").into_diagnostic().unwrap();
    assert_eq!((d.kind, d.code.as_str()), (Kind::ResourceAbort, code));
}

fn limit(bytes: u64) -> GeomContext {
    GeomContext::new(GeomLimits { scratch_bytes: bytes, ..GeomLimits::default() })
}

#[test]
fn exact_memory_and_query_admission() -> Test {
    let items = source();
    let bytes = 96 + 17 * 16 + 8 + 3 * 48;
    let mut slot = LayerIndex::new(&items);
    let mut small = limit(bytes - 1);
    abort(slot.prepare(&mut small), "limit:geometry-scratch");
    assert_eq!(slot.resident_bytes(), 0);
    assert_eq!(small.usage().index_build_bytes, 0);
    let mut build = limit(bytes);
    let tree = slot.prepare(&mut build)?;
    assert_eq!(tree.resident_bytes(), bytes);
    assert_eq!(build.usage().index_build_bytes, bytes);
    abort(tree.query(&mut small, None), "limit:geometry-scratch");
    let w = Box2::new(&mut build, Point::new(1, 1), Point::new(1, 1))?;
    // Both adjacent known boxes and an unknown are collected. Ordinal 0 repeats.
    let mut low = limit(bytes + 23);
    abort(tree.query(&mut low, Some(&w)), "limit:geometry-scratch");
    low.with_scratch(bytes + 23, |_| Ok(()))?;
    let mut exact = limit(bytes + 24 + 7);
    let ids = exact.with_scratch(7, |ctx| tree.query(ctx, Some(&w)))?;
    assert_eq!(ids, [0, 1]);
    assert_eq!(exact.usage().peak_scratch_bytes, bytes + 24 + 7);
    assert_eq!(exact.usage().index_build_bytes, 0);
    assert_eq!(exact.usage().index_node_visits, 6);
    let mut all = limit(bytes + 18 * 8);
    assert!(tree.query(&mut all, None)?.iter().copied().eq(0..17));
    assert_eq!(all.usage().peak_scratch_bytes, bytes + 18 * 8);
    let rows =
        format!("{:?}\n{:?}\n{:?}\n{:?}\n", build.usage(), low.usage(), exact.usage(), all.usage());
    laylark_testkit::record_equal!("v1/spatial-limits", rows.as_bytes())?;
    Ok(())
}

#[test]
fn veto_work_and_retry() -> Test {
    let items = source();
    let mut slot = LayerIndex::new(&items);
    let mut blocked =
        GeomContext::with_budget_hook(GeomLimits::default(), |u| u.index_build_bytes == 0);
    abort(slot.prepare(&mut blocked), "limit:geometry-budget");
    assert_eq!(blocked.usage().index_build_bytes, 0);
    assert_eq!(slot.resident_bytes(), 0);
    let mut short = GeomContext::new(GeomLimits { work: 40, ..GeomLimits::default() });
    abort(slot.prepare(&mut short), "limit:geometry-work");
    assert_eq!(slot.resident_bytes(), 0);
    let mut cold = GeomContext::default();
    let tree = slot.prepare(&mut cold)?;
    let bytes = tree.resident_bytes();
    let window = Box2::new(&mut cold, Point::new(0, 0), Point::new(17, 1))?;
    let mut veto = GeomContext::with_budget_hook(GeomLimits::default(), move |u| {
        u.peak_scratch_bytes <= bytes
    });
    abort(tree.query(&mut veto, Some(&window)), "limit:geometry-budget");
    assert_eq!(veto.usage().peak_scratch_bytes, bytes);
    let mut stop =
        GeomContext::with_budget_hook(GeomLimits::default(), |u| u.index_node_visits <= 3);
    abort(tree.query(&mut stop, Some(&window)), "limit:geometry-budget");
    assert_eq!(stop.usage().index_node_visits, 3);
    let mut exact = GeomContext::default();
    let full = slot.query(&mut exact, Some(&window))?;
    assert_eq!(full.len(), 17);
    assert_eq!(exact.usage().index_build_bytes, 0);
    let mut tight =
        GeomContext::new(GeomLimits { work: exact.usage().work - 1, ..GeomLimits::default() });
    abort(slot.query(&mut tight, Some(&window)), "limit:geometry-work");
    assert_eq!(slot.resident_bytes(), bytes);
    Ok(())
}

#[test]
fn recheck_snapshot_and_query_precision() -> Test {
    let items = source();
    let mut slot = LayerIndex::new(&items);
    let mut ctx = GeomContext::default();
    let window = Box2::new(&mut ctx, Point::new(100, 100), Point::new(100, 100))?;
    let mut tight = GeomContext::new(GeomLimits { number_bits: 4, ..GeomLimits::default() });
    abort(slot.query(&mut tight, None), "limit:number-size");
    assert_eq!(slot.resident_bytes(), 0);
    assert_eq!(slot.query(&mut ctx, Some(&window))?, [0]);
    abort(slot.query(&mut tight, None), "limit:number-size");
    let mut medium = GeomContext::new(GeomLimits { number_bits: 5, ..GeomLimits::default() });
    abort(slot.query(&mut medium, Some(&window)), "limit:number-size");
    assert_eq!(slot.query(&mut medium, None)?.len(), 17);
    Ok(())
}
