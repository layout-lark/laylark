//! Consumer-side contract checks for the I-04 draft.
use std::sync::{Arc, Mutex};

use laylark_diag::{Kind, Value};
use laylark_geom::{
    BOUNDARY_SPLITTER, Box2, ContourInput, GeomContext, GeomLimits, GeomResult, GeomUsage,
    GeometryRef, MAX_BOUNDARY_POINTS, Point, Polygon, Region,
};

type Test = Result<(), Box<dyn std::error::Error>>;

// W06, spec 19.2.1. Only an empty successful XOR establishes equivalence.
fn same_layer(ctx: &mut GeomContext, a: &Region, b: &Region) -> GeomResult<bool> {
    a.xor(ctx, b)?.is_empty(ctx)
}

#[test]
fn consumer_signatures_and_availability() -> Test {
    let ctx = &mut GeomContext::default();
    let points = [Point::new(0, 0), Point::new(1, 0), Point::new(0, 1), Point::new(0, 0)];
    let poly = Polygon::new(ctx, &points)?;
    let b = Box2::new(ctx, points[0].clone(), Point::new(1, 1))?;
    let r = Region::union_all(ctx, std::slice::from_ref(&b))?;
    let empty = Region::default();
    let group = Region::union_regions(ctx, &[empty.clone(), r.clone()])?;
    assert_eq!(group.contours(ctx)?, r.contours(ctx)?);
    assert!(empty.is_empty(ctx)?);
    assert!(!group.is_empty(ctx)?);

    let triangle = Region::from_polygon(ctx, &poly)?;
    let boundary = Region::from_boundaries(ctx, &[&points])?;
    let input = ContourInput { outer: &points[..3], holes: &[] };
    let from_group = Region::from_components(ctx, &[input])?;
    assert!(same_layer(ctx, &triangle, &from_group)?);
    assert!(same_layer(ctx, &triangle, &boundary)?);
    assert!(!same_layer(ctx, &triangle, &r)?);
    assert!(same_layer(ctx, &empty, &empty)?);
    assert_eq!(GeometryRef::Region(&r).to_json(ctx)?, GeometryRef::Region(&group).to_json(ctx)?);

    assert_eq!((BOUNDARY_SPLITTER, MAX_BOUNDARY_POINTS), ("laylark-proto-keyhole/1", 8191));
    // A writer may carry its own error type through the callback.
    let mut emitted = 0;
    let result: Test = empty.visit_boundaries(ctx, |_xy| {
        emitted += 1;
        Ok(())
    });
    result?;
    assert_eq!(emitted, 0);
    Ok(())
}

#[test]
fn directed_edges_keep_each_ring_separate() -> Test {
    // Spec 6.6.2: closure edge is included, no edge jumps from the outer ring to a hole.
    let ctx = &mut GeomContext::default();
    let mut boxes = Vec::new();
    for (a, b, c, d) in [(0, 0, 3, 1), (0, 2, 3, 3), (0, 1, 1, 2), (2, 1, 3, 2)] {
        boxes.push(Box2::new(ctx, Point::new(a, b), Point::new(c, d))?);
    }
    let contours = Region::union_all(ctx, &boxes)?.contours(ctx)?;
    let rings = [[(0, 0), (3, 0), (3, 3), (0, 3)], [(1, 1), (1, 2), (2, 2), (2, 1)]];
    let mut edges = contours.edges();
    for ring in rings {
        let ring = ring.map(|(x, y)| Point::new(x, y));
        for i in 0..4 {
            assert_eq!(edges.next(), Some((&ring[i], &ring[(i + 1) % 4])));
        }
    }
    assert_eq!(edges.next(), None);
    Ok(())
}

#[test]
fn boundary_consumer_stops_on_its_own_error_and_can_retry() -> Test {
    let ctx = &mut GeomContext::default();
    let rects = [0, 1].map(|i| Box2::new(ctx, Point::new(i, i), Point::new(i + 1, i + 1)).unwrap());
    let region = Region::union_all(ctx, &rects)?;
    let mut count = 0;
    let result: Test = region.visit_boundaries(ctx, |_| {
        count += 1;
        Err(std::io::Error::other("consumer stopped").into())
    });
    assert!(result.unwrap_err().downcast::<std::io::Error>().is_ok());
    assert_eq!(count, 1);
    region.visit_boundaries(ctx, |xy| -> GeomResult<()> {
        assert_eq!(xy.len(), 5);
        count += 1;
        Ok(())
    })?;
    assert_eq!(count, 3);
    let mut limited = GeomContext::new(GeomLimits { scratch_bytes: 1, ..Default::default() });
    let err = region
        .visit_boundaries(&mut limited, |_| -> GeomResult<()> {
            panic!("scratch must be admitted before emission")
        })
        .unwrap_err();
    assert_eq!(err.diagnostic().unwrap().kind, Kind::ResourceAbort);
    limited.with_scratch(1, |_| Ok(()))?;
    Ok(())
}

#[test]
fn caller_can_veto_a_charge_before_commit() -> Test {
    // Spec 3.6.2: fixed limits take precedence and a denied change never reaches usage().
    let observed = Arc::new(Mutex::new(Vec::new()));
    let sink = observed.clone();
    let mut ctx =
        GeomContext::with_budget_hook(GeomLimits { work: 10, ..Default::default() }, move |u| {
            sink.lock().unwrap().push(u);
            u.work <= 3 && u.peak_scratch_bytes <= 8
        });
    ctx.work(3)?;
    ctx.with_scratch(8, |_| Ok(()))?;
    let committed = ctx.usage();
    for err in [ctx.work(1).unwrap_err(), ctx.with_scratch(9, |_| Ok(())).unwrap_err()] {
        let d = err.into_diagnostic().unwrap();
        assert_eq!(d.kind, Kind::ResourceAbort);
        assert_eq!(d.code.as_str(), "limit:geometry-budget");
    }
    assert_eq!(committed, ctx.usage());
    let built_in = ctx.work(u64::MAX).unwrap_err().into_diagnostic().unwrap();
    assert_eq!(built_in.code.as_str(), "limit:geometry-work");
    let Value::Exact(n) = &built_in.extra[0].1 else { panic!("expected E.1 count") };
    assert_eq!((&*n.num, &*n.den, &*n.text), ("18446744073709551618", "1", "18446744073709551618"));
    assert_eq!(observed.lock().unwrap().len(), 4);
    Ok(())
}

#[test]
fn sweep_hook_receives_the_proposed_counters_atomically() -> Test {
    let proposed = Arc::new(Mutex::new(GeomUsage::default()));
    let last = proposed.clone();
    let mut ctx = GeomContext::with_budget_hook(GeomLimits::default(), move |u| {
        *last.lock().unwrap() = u;
        u.tree_visits == 0
    });
    let b = Box2::new(&mut ctx, Point::new(0, 0), Point::new(1, 1))?;
    let r = Region::from_box(&mut ctx, b)?;
    assert_eq!(
        r.contours(&mut ctx).unwrap_err().diagnostic().unwrap().code.as_str(),
        "limit:geometry-budget"
    );
    let rejected = *proposed.lock().unwrap();
    assert_eq!(rejected.tree_visits, 1);
    assert_eq!(ctx.usage().tree_visits, 0);
    assert_eq!(rejected.work, ctx.usage().work + 1);
    assert!(ctx.usage().rect_events > 0 && ctx.usage().max_number_bits > 0);
    assert_eq!(r.contours(&mut GeomContext::default())?.components().len(), 1);
    Ok(())
}
