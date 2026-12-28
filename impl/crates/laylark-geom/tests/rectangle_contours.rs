use laylark_geom::{Box2, CanonicalRegion, GeomContext, GeomLimits, Point, Region};
use laylark_num::Num;

type Test = Result<(), Box<dyn std::error::Error>>;

fn contours(rects: &[[i32; 4]]) -> CanonicalRegion {
    let ctx = &mut GeomContext::default();
    let boxes: Vec<_> = rects
        .iter()
        .map(|&[a, b, c, d]| Box2::new(ctx, Point::new(a, b), Point::new(c, d)).unwrap())
        .collect();
    Region::union_all(ctx, &boxes).unwrap().contours(ctx).unwrap()
}

fn points(p: &[(i32, i32)]) -> Vec<Point> {
    p.iter().map(|&(x, y)| Point::new(x, y)).collect()
}

#[test]
fn same_coordinate_updates_and_minimum_coherence() -> Test {
    // Spec 6.3.1–4: same-line hand-offs may have different coverage counts on either side.
    let solid = contours(&[[0, 0, 1, 3], [0, 0, 1, 2], [1, 0, 2, 1], [1, 1, 2, 3], [1, 2, 1, 9]]);
    assert_eq!(solid, contours(&[[0, 0, 2, 3]]));
    assert_eq!(solid.components().next().unwrap().outer, points(&[(0, 0), (2, 0), (2, 3), (0, 3)]));
    assert_eq!(
        contours(&[[0, 1, 1, 2], [1, 0, 2, 1], [2, 1, 3, 2], [1, 2, 2, 3]]).components().len(),
        4
    );
    assert_eq!(contours(&[[1, 2, 1, 5]]).components().len(), 0);

    // An internal void touches exterior empty space at (3,3). The block has one weak outer.
    let c = contours(&[[0, 0, 4, 1], [0, 1, 1, 4], [1, 3, 3, 4], [3, 1, 4, 3]]);
    let comp = c.components().next().unwrap();
    assert_eq!(comp.holes().len(), 0);
    assert_eq!(
        comp.outer,
        points(&[(0, 0), (4, 0), (4, 3), (3, 3), (3, 1), (1, 1), (1, 3), (3, 3), (3, 4), (0, 4)])
    );
    Ok(())
}

#[test]
fn touching_holes_nested_island_and_ray_through_previous_hole() -> Test {
    // Spec 6.3.4–5: background can cross a point. The right-hand hole's ray hits another hole.
    let shape = contours(&[
        [0, 0, 9, 1],
        [0, 4, 9, 5],
        [0, 1, 1, 4],
        [8, 1, 9, 4],
        [1, 3, 3, 4],
        [3, 1, 5, 2],
        [3, 3, 5, 4],
        [5, 1, 6, 4],
        [1, 2, 2, 3],
        [2, 1, 3, 2],
    ]);
    let c = shape.components().next().unwrap();
    let holes: Vec<_> = c.holes().collect();
    assert_eq!(holes.len(), 2);
    assert_eq!(holes[0], points(&[(1, 1), (1, 2), (2, 2), (2, 3), (5, 3), (5, 2), (2, 2), (2, 1)]));
    assert_eq!(holes[1], points(&[(6, 1), (6, 4), (8, 4), (8, 1)]));
    let nested = contours(&[
        [0, 0, 10, 1],
        [0, 9, 10, 10],
        [0, 1, 1, 9],
        [9, 1, 10, 9],
        [2, 2, 8, 3],
        [2, 7, 8, 8],
        [2, 3, 3, 7],
        [7, 3, 8, 7],
    ]);
    let comps: Vec<_> = nested.components().collect();
    assert_eq!(comps.len(), 2);
    assert_eq!(comps[0].holes().next().unwrap()[0], Point::new(1, 1));
    assert_eq!(comps[1].holes().next().unwrap()[0], Point::new(3, 3));
    Ok(())
}

#[test]
fn ordinary_union_snapshots_and_exact_coordinate_dictionary() -> Test {
    // Spec 6.1, 6.3.6: a later union cannot change a shared value, and ranks never round.
    let ctx = &mut GeomContext::default();
    let a = Num::ratio(-2, 3)?;
    let b = Num::from(i128::from(i64::MAX) + 1);
    let base = Box2::new(ctx, Point::new(a.clone(), 0), Point::new(1, 2))?;
    let tail = Box2::new(ctx, Point::new(1, 0), Point::new(b.clone(), 2))?;
    let first = Region::from_box(ctx, base.clone())?;
    let second = Region::from_box(ctx, tail.clone())?;
    let both = first.union(ctx, &second)?.contours(ctx)?;
    assert_eq!(first.contours(ctx)?.components().next().unwrap().bounds, &base);
    assert_eq!(both, Region::union_all(ctx, &[tail.clone(), base.clone()])?.contours(ctx)?);
    let c = both.components().next().unwrap();
    assert_eq!(
        c.outer,
        &[Point::new(a.clone(), 0), Point::new(b.clone(), 0), Point::new(b, 2), Point::new(a, 2)]
    );
    let bytes = c.outer.iter().map(|p| format!("{} {}\n", p.x, p.y)).collect::<String>();
    laylark_testkit::record_equal!("rectangles/rational-outline", bytes.as_bytes())?;
    Ok(())
}

#[test]
fn failed_materialization_is_retryable() -> Test {
    // Spec 3.6.2: reserving output, coordinates and working memory is fallible.
    let ctx = &mut GeomContext::default();
    let b = Box2::new(ctx, Point::new(0, 0), Point::new(1, 1))?;
    let region = Region::from_box(ctx, b)?;
    for (limits, code) in [
        (GeomLimits { scratch_bytes: 1, ..Default::default() }, "limit:geometry-scratch"),
        (GeomLimits { work: 2, ..Default::default() }, "limit:geometry-work"),
        (GeomLimits { vertices: 3, ..Default::default() }, "limit:geometry-vertices"),
    ] {
        let mut limited = GeomContext::new(limits);
        assert_eq!(
            region.contours(&mut limited).unwrap_err().diagnostic().unwrap().code.as_str(),
            code
        );
    }
    assert_eq!(region.contours(ctx)?.components().len(), 1);
    Ok(())
}

#[test]
fn self_union_and_cloned_forest_preserve_materialization_cost() -> Test {
    let ctx = &mut GeomContext::default();
    let mut r = Region::default();
    for x in [0, 2, 4] {
        let b = Box2::new(ctx, Point::new(x, 0), Point::new(x + 1, 1))?;
        let one = Region::from_box(ctx, b)?;
        r = r.union(ctx, &one)?;
    }
    let mut before = GeomContext::default();
    let expected = r.contours(&mut before)?;
    for _ in 0..80 {
        let snapshot = r.clone();
        r = r.union(ctx, &snapshot)?;
        r = r.union(ctx, &r)?;
    }
    let mut after =
        GeomContext::new(GeomLimits { work: before.usage().work, ..Default::default() });
    assert_eq!(r.contours(&mut after)?, expected);
    assert_eq!(after.usage(), before.usage());
    Ok(())
}

#[test]
fn logical_budgets_precede_target_capacity() -> Test {
    use laylark_diag::{Kind, Value};
    let ctx = &mut GeomContext::default();
    let b = Box2::new(ctx, Point::new(0, 0), Point::new(1, 1))?;
    let mut previous = Region::from_box(ctx, b.clone())?;
    let mut current = Region::from_box(ctx, b)?;
    let (mut prev_count, mut leaves) = (1u64, 1u64);
    // Distinct forests with shared subtrees. The reference table would exceed isize::MAX
    // bytes on 64-bit and usize::MAX entries on 32-bit; neither target can allocate it.
    while leaves < 1 << 60 {
        let next = current.union(ctx, &previous)?;
        (previous, current) = (current, next);
        (prev_count, leaves) = (leaves, prev_count + leaves);
    }
    for (limits, code, requested, limit) in [
        (
            GeomLimits { work: 12, scratch_bytes: 1, ..Default::default() },
            "limit:geometry-work",
            leaves,
            12,
        ),
        (
            GeomLimits { scratch_bytes: 1, ..Default::default() },
            "limit:geometry-scratch",
            leaves * 8,
            1,
        ),
    ] {
        let mut limited = GeomContext::new(limits);
        let d = current.contours(&mut limited).unwrap_err().into_diagnostic().unwrap();
        assert_eq!((d.kind, d.code.as_str()), (Kind::ResourceAbort, code));
        assert_eq!(
            d.extra,
            [
                ("requested".into(), Value::from(&Num::from(requested))),
                ("limit".into(), Value::from(&Num::from(limit))),
            ]
        );
        assert_eq!(limited.usage().peak_scratch_bytes, 0);
    }
    // Once both logical charges are admitted, report the unrepresentable capacity.
    assert_eq!(
        current
            .contours(&mut GeomContext::default())
            .unwrap_err()
            .diagnostic()
            .unwrap()
            .code
            .as_str(),
        "limit:geometry-capacity"
    );

    // Binary orthogonal ops must also enforce logical work/scratch budgets before unfolding DAGs.
    type BinOp = fn(&Region, &mut GeomContext, &Region) -> laylark_geom::GeomResult<Region>;
    let other_box = Box2::new(ctx, Point::new(0, 0), Point::new(2, 2))?;
    let other = Region::from_box(ctx, other_box)?;
    let ops: [(&str, BinOp); 3] = [
        ("intersection", Region::intersection),
        ("difference", Region::difference),
        ("xor", Region::xor),
    ];
    for (op_name, run_op) in ops {
        for (limits, code) in [
            (
                GeomLimits { work: 12, scratch_bytes: 1, ..Default::default() },
                "limit:geometry-work",
            ),
            (GeomLimits { scratch_bytes: 1, ..Default::default() }, "limit:geometry-scratch"),
        ] {
            let mut limited = GeomContext::new(limits);
            let d = run_op(&current, &mut limited, &other)
                .unwrap_err()
                .into_diagnostic()
                .unwrap();
            assert_eq!((d.kind, d.code.as_str()), (Kind::ResourceAbort, code), "{op_name}");
            assert_eq!(limited.usage().peak_scratch_bytes, 0, "{op_name}");
        }
        assert_eq!(
            run_op(&current, &mut GeomContext::default(), &other)
                .unwrap_err()
                .diagnostic()
                .unwrap()
                .code
                .as_str(),
            "limit:geometry-capacity",
            "{op_name}"
        );
    }
    Ok(())
}

#[test]
fn crossbars_with_quadratic_output() {
    // Spec 6.3.4: an n by n array of strips really does enclose (n-1)^2 positive-area holes.
    let n = 32;
    let bars: Vec<_> = (0..n)
        .flat_map(|i| [[0, 2 * i, 2 * n - 1, 2 * i + 1], [2 * i, 0, 2 * i + 1, 2 * n - 1]])
        .collect();
    let shape = contours(&bars);
    let c = shape.components().next().unwrap();
    assert_eq!(shape.components().len(), 1);
    assert_eq!(c.holes().len(), usize::try_from((n - 1) * (n - 1)).unwrap());
    for (i, h) in c.holes().enumerate() {
        let i = i32::try_from(i).unwrap();
        let x = 2 * (i / (n - 1)) + 1;
        let y = 2 * (i % (n - 1)) + 1;
        assert_eq!(h, points(&[(x, y), (x, y + 1), (x + 1, y + 1), (x + 1, y)]));
    }
}
