//! Geometry facts used by the round-two language and connectivity rules.
//! Attachment matching and electrical graph edges belong to the checker.
use laylark_geom::{
    Box2, GeomContext, GeomResult, GeometryRef, Orient, Path, PathEnd, Point, Polygon, Region,
    Transform,
};
use laylark_num::Num;
use laylark_testkit::record_equal;

type Test = Result<(), Box<dyn std::error::Error>>;

fn rect(ctx: &mut GeomContext, x0: i32, y0: i32, x1: i32, y1: i32) -> GeomResult<Region> {
    let b = Box2::new(ctx, Point::new(x0, y0), Point::new(x1, y1))?;
    Region::from_box(ctx, b)
}

#[test]
fn points_preserve_open_guides_and_polygon_visits() -> Test {
    let ctx = &mut GeomContext::default();
    let a = Point::new(0, 0);
    let b = Point::new(1, 2);
    let guide = [a.clone(), b.clone(), b.clone()];
    let path = Path::new(ctx, &guide, Num::ZERO, PathEnd::Flush, Num::ZERO, Num::ZERO)?;
    let raw = [a.clone(), Point::new(1, 0), b, a.clone(), a];
    let polygon = Polygon::new(ctx, &raw)?;
    let offset = Num::ratio(1, 3)?;
    let t = Transform::new(Orient::R90, offset.clone(), -1);
    let path_image = path.transformed(ctx, &t)?;
    let polygon_image = polygon.transformed(ctx, &t)?;
    let p = Point::new(offset.clone(), -1);
    let q = Point::new(Num::ratio(-5, 3)?, 0);
    assert_eq!(path.points(), guide);
    assert_eq!(path_image.points(), [p.clone(), q.clone(), q.clone()]);
    assert_eq!(path_image.fields(), path.fields());
    // One terminal sentinel is stripped at construction only. Transformations preserve
    // the second visit and the original order, including after the inverse transform.
    assert_eq!(polygon.points(), &raw[..4]);
    assert_eq!(polygon_image.points(), [p.clone(), Point::new(offset, 0), q, p]);
    let inverse = t.inverse(ctx)?;
    assert_eq!(path_image.transformed(ctx, &inverse)?, path);
    assert_eq!(polygon_image.transformed(ctx, &inverse)?, polygon);
    let guide_json = GeometryRef::Path(&path_image).to_json(ctx)?;
    let polygon_json = GeometryRef::Polygon(&polygon_image).to_json(ctx)?;
    record_equal!("round2/points", format!("{guide_json}\n{polygon_json}").as_bytes())?;
    Ok(())
}

#[test]
fn shared_pin_point_is_on_two_closed_islands() -> Test {
    let ctx = &mut GeomContext::default();
    let sw = rect(ctx, -2, -2, 0, 0)?;
    let ne = rect(ctx, 0, 0, 2, 2)?;
    let metal = sw.union(ctx, &ne)?;
    let islands = metal.components(ctx)?;
    assert_eq!(islands.len(), 2);
    let pin = Point::new(0, 0);
    for island in &islands {
        assert!(island.contains_point(ctx, &pin)?);
    }
    assert!(islands[0].touches(ctx, &islands[1])?);
    assert!(!islands[0].intersects(ctx, &islands[1])?);
    assert!(!metal.contains_point(ctx, &Point::new(-1, 1))?);
    let record = GeometryRef::Region(&metal).to_json(ctx)?;
    record_equal!("round2/point-attachment", record.as_bytes())?;
    Ok(())
}

#[test]
fn mim_rules_partition_one_via_before_finding_components() -> Test {
    let ctx = &mut GeomContext::default();
    let via = rect(ctx, -6, -1, 6, 1)?;
    let marker = rect(ctx, -2, -3, 2, 3)?;
    let outside = via.difference(ctx, &marker)?;
    let inside = via.intersection(ctx, &marker)?;
    assert_eq!(via.components(ctx)?.len(), 1);
    let pieces = outside.components(ctx)?;
    assert_eq!(pieces.len(), 2);
    assert_eq!(inside.components(ctx)?.len(), 1);
    for (piece, x0, x1) in [(&pieces[0], -6, -2), (&inside, -2, 2), (&pieces[1], 2, 6)] {
        assert_eq!(piece.contours(ctx)?, rect(ctx, x0, -1, x1, 1)?.contours(ctx)?);
    }
    // A shared cut edge has no positive area for the other rule.
    assert!(outside.touches(ctx, &inside)?);
    assert!(!outside.intersects(ctx, &marker)?);
    assert!(inside.union(ctx, &outside)?.xor(ctx, &via)?.is_empty(ctx)?);
    let a = GeometryRef::Region(&outside).to_json(ctx)?;
    let b = GeometryRef::Region(&inside).to_json(ctx)?;
    record_equal!("round2/mim", format!("{a}\n{b}").as_bytes())?;
    Ok(())
}

#[test]
fn stop_splits_a_via_even_when_both_contacts_are_inside_the_window() -> Test {
    let ctx = &mut GeomContext::default();
    let via = rect(ctx, 0, 0, 9, 3)?;
    let window = rect(ctx, 1, 0, 8, 3)?;
    let stop = rect(ctx, 4, 0, 5, 3)?;
    let low = rect(ctx, 1, 1, 4, 2)?;
    let high = rect(ctx, 5, 1, 8, 2)?;
    let clipped = via.intersection(ctx, &window)?;
    assert!(clipped.intersects(ctx, &low)? && clipped.intersects(ctx, &high)?);
    let effective = clipped.difference(ctx, &stop)?;
    let pieces = effective.components(ctx)?;
    assert_eq!(pieces.len(), 2);
    assert!(pieces[0].intersects(ctx, &low)? && !pieces[0].intersects(ctx, &high)?);
    assert!(pieces[1].intersects(ctx, &high)? && !pieces[1].intersects(ctx, &low)?);
    assert_eq!(effective.area(ctx)?, Num::from(18));
    assert!(clipped.difference(ctx, &window)?.components(ctx)?.is_empty());
    let record = GeometryRef::Region(&effective).to_json(ctx)?;
    record_equal!("round2/stop", record.as_bytes())?;
    Ok(())
}
