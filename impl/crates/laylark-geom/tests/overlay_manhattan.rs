use laylark_geom::{Box2, GeomContext, GeomResult, Point, Region};
use laylark_num::Num;

fn shape(
    ctx: &mut GeomContext,
    boxes: &[[i32; 4]],
    den: i64,
    polygons: bool,
) -> GeomResult<Region> {
    let mut bounds = Vec::new();
    let mut boundaries = Vec::new();
    let q = |x: i32| Num::ratio(i64::from(x), den).unwrap();
    for &[x, y, u, v] in boxes {
        bounds.push(Box2::new(ctx, Point::new(q(x), q(y)), Point::new(q(u), q(v)))?);
        boundaries
            .push([(x, y), (u, y), (u, v), (x, v), (x, y)].map(|(a, b)| Point::new(q(a), q(b))));
    }
    if polygons {
        Region::from_boundaries(ctx, &boundaries.iter().map(|a| a.as_slice()).collect::<Vec<_>>())
    } else {
        Region::union_all(ctx, &bounds)
    }
}

fn operations(ctx: &mut GeomContext, a: &Region, b: &Region) -> GeomResult<[Region; 4]> {
    Ok([a.union(ctx, b)?, a.intersection(ctx, b)?, a.difference(ctx, b)?, a.xor(ctx, b)?])
}

#[test]
fn rectangular_and_polygonal_paths_match_under_rational_scaling()
-> Result<(), Box<dyn std::error::Error>> {
    // Chapter 6 TestBooleanRandom.test_manhattan_inputs_agree_with_rational_scaling and
    // TestKernelIndex.test_fast_path_equals_full_engine. Compare every ring and vertex.
    let mut state = 11_u32;
    let mut draw = |m: u32| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        i32::try_from((state >> 16) % m).unwrap()
    };
    let ctx = &mut GeomContext::default();
    for _ in 0..30 {
        let boxes: Vec<_> = (0..12)
            .map(|_| {
                let (x, y) = (draw(12), draw(12));
                [x, y, x + draw(6) + 1, y + draw(6) + 1]
            })
            .collect();
        let a = shape(ctx, &boxes[..6], 1, false)?;
        let b = shape(ctx, &boxes[6..], 1, false)?;
        let c = shape(ctx, &boxes[..6], 3, true)?;
        let d = shape(ctx, &boxes[6..], 3, true)?;
        let batch = shape(ctx, &boxes[..6], 3, false)?;
        let dx = Num::ratio(1, 2)?;
        let dy = Num::ratio(2, 3)?;
        assert_eq!(
            batch.grow(ctx, &dx, Some(&dy))?.contours(ctx)?,
            c.grow(ctx, &dx, Some(&dy))?.contours(ctx)?
        );
        let comparisons = operations(ctx, &a, &b)?.into_iter().zip(operations(ctx, &c, &d)?);
        for (integer, rational) in comparisons {
            let lhs = integer.contours(ctx)?;
            let rhs = rational.contours(ctx)?;
            assert_eq!(lhs.components().len(), rhs.components().len());
            for (x, y) in lhs.components().zip(rhs.components()) {
                assert_eq!(x.holes().len(), y.holes().len());
                for (left, right) in std::iter::once(x.outer)
                    .chain(x.holes())
                    .zip(std::iter::once(y.outer).chain(y.holes()))
                {
                    assert_eq!(left.len(), right.len());
                    for (p, q) in left.iter().zip(right) {
                        assert_eq!(p.x, &q.x * &Num::from(3));
                        assert_eq!(p.y, &q.y * &Num::from(3));
                    }
                }
            }
        }
    }
    Ok(())
}
