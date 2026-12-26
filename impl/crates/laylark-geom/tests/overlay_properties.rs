use laylark_geom::{Box2, GeomContext, GeomResult, Point, Region};
use laylark_num::Num;

type Test = Result<(), Box<dyn std::error::Error>>;
type Vertex = (i64, i64);
type Triangle = [Vertex; 3];

struct Samples(u32);
impl Samples {
    fn integer(&mut self) -> i64 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        i64::from((self.0 >> 16) % 37) - 12
    }
    fn triangle(&mut self) -> Triangle {
        loop {
            let t = std::array::from_fn(|_| (self.integer(), self.integer()));
            if side(t[0], t[1], t[2]) != 0 {
                return t;
            }
        }
    }
}

fn side(a: Vertex, b: Vertex, p: Vertex) -> i64 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

fn inside(t: &Triangle, p: Vertex) -> Option<bool> {
    // Independent integer point-in-triangle oracle. All inputs use the common scale 1/6.
    let signs = [side(t[0], t[1], p), side(t[1], t[2], p), side(t[2], t[0], p)];
    if signs.contains(&0) {
        return None;
    }
    Some(signs.iter().all(|v| *v > 0) || signs.iter().all(|v| *v < 0))
}

fn region(ctx: &mut GeomContext, triangles: &[Triangle]) -> GeomResult<Region> {
    let boundaries: Vec<_> = triangles
        .iter()
        .map(|t| {
            let p =
                t.map(|(x, y)| Point::new(Num::ratio(x, 6).unwrap(), Num::ratio(y, 6).unwrap()));
            vec![p[0].clone(), p[1].clone(), p[2].clone(), p[0].clone()]
        })
        .collect();
    Region::from_boundaries(ctx, &boundaries.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

#[test]
fn independent_triangle_membership_and_boolean_laws() -> Test {
    // Chapter 6 TestBooleanRandom: independent oracle, 12 pairs of 3 triangles, 40 probes each.
    let mut rng = Samples(20261206);
    let ctx = &mut GeomContext::default();
    let mut checked = 0;
    for trial in 0..12 {
        let ta: [Triangle; 3] = std::array::from_fn(|_| rng.triangle());
        let tb: [Triangle; 3] = std::array::from_fn(|_| rng.triangle());
        let a = region(ctx, &ta)?;
        let b = region(ctx, &tb)?;
        let union = a.union(ctx, &b)?;
        let common = a.intersection(ctx, &b)?;
        let diff = a.difference(ctx, &b)?;
        let xor = a.xor(ctx, &b)?;
        for _ in 0..40 {
            let p = (rng.integer(), rng.integer());
            let flags = |ts: &[Triangle]| {
                ts.iter().try_fold(false, |acc, t| inside(t, p).map(|v| v || acc))
            };
            let (Some(ia), Some(ib)) = (flags(&ta), flags(&tb)) else {
                continue;
            };
            let point = Point::new(Num::ratio(p.0, 6)?, Num::ratio(p.1, 6)?);
            for (r, want) in
                [(&union, ia || ib), (&common, ia && ib), (&diff, ia && !ib), (&xor, ia != ib)]
            {
                assert_eq!(r.contains_point(ctx, &point)?, want, "trial {trial}, probe {p:?}");
            }
            checked += 1;
        }
        let eq = |ctx: &mut GeomContext, l: Region, r: Region| -> GeomResult<bool> {
            Ok(l.contours(ctx)? == r.contours(ctx)?)
        };
        let other = b.union(ctx, &a)?;
        assert!(eq(ctx, union.clone(), other)?);
        let other = b.intersection(ctx, &a)?;
        assert!(eq(ctx, common.clone(), other)?);
        let twice = a.difference(ctx, &diff)?;
        assert!(eq(ctx, common.clone(), twice)?);
        let reverse = b.difference(ctx, &a)?;
        let parts = diff.union(ctx, &reverse)?;
        assert!(eq(ctx, xor, parts)?);
        assert_eq!(union.area(ctx)?, &(&a.area(ctx)? + &b.area(ctx)?) - &common.area(ctx)?);
        let c = region(ctx, &[rng.triangle()])?;
        let bc = b.union(ctx, &c)?;
        let lhs = a.intersection(ctx, &bc)?;
        let ac = a.intersection(ctx, &c)?;
        let rhs = common.union(ctx, &ac)?;
        assert!(eq(ctx, lhs, rhs)?);
        let left = union.union(ctx, &c)?;
        let right = a.union(ctx, &bc)?;
        assert!(eq(ctx, left, right)?);
        let left = common.intersection(ctx, &c)?;
        let b_and_c = b.intersection(ctx, &c)?;
        let right = a.intersection(ctx, &b_and_c)?;
        assert!(eq(ctx, left, right)?);
        let window = Box2::new(ctx, Point::new(-8, -8), Point::new(8, 8))?;
        let window = Region::from_box(ctx, window)?;
        let not_a = window.difference(ctx, &a)?;
        let not_b = window.difference(ctx, &b)?;
        let not_union = window.difference(ctx, &union)?;
        let both = not_a.intersection(ctx, &not_b)?;
        assert!(eq(ctx, not_union, both)?);
        let not_common = window.difference(ctx, &common)?;
        let either = not_a.union(ctx, &not_b)?;
        assert!(eq(ctx, not_common, either)?);
    }
    assert!(checked > 350);
    Ok(())
}

#[test]
fn many_holes_and_sparse_general_candidates() -> Test {
    // test_ch06_geometry.TestKernelIndex.test_many_holes, with a general difference.
    let ctx = &mut GeomContext::default();
    let mut holes = Vec::new();
    for i in 0..20 {
        for j in 0..20 {
            holes.push(Box2::new(
                ctx,
                Point::new(3 * i + 1, 3 * j + 1),
                Point::new(3 * i + 2, 3 * j + 2),
            )?);
        }
    }
    let box2 = Box2::new(ctx, Point::new(0, 0), Point::new(61, 61))?;
    let full = Region::from_box(ctx, box2)?;
    let holes = Region::union_all(ctx, &holes)?;
    let c = full.difference(ctx, &holes)?;
    let shape = c.contours(ctx)?;
    assert_eq!(shape.components().len(), 1);
    assert_eq!(shape.components().next().unwrap().holes().len(), 400);
    assert_eq!(c.area(ctx)?, Num::from(61 * 61 - 400));
    assert_eq!(full.contours(ctx)?, c.fill_holes(ctx)?.contours(ctx)?);
    assert!(ctx.usage().candidate_pairs < 20_000);
    Ok(())
}
