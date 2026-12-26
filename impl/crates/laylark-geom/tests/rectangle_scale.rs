//! Output-sensitive guards, spec 6.3.3–5 / W03. Timings belong to the host benchmark.
use laylark_geom::{Box2, GeomContext, Point, Region};

type Test = Result<(), Box<dyn std::error::Error>>;

#[derive(Copy, Clone)]
enum Family {
    Disjoint,
    Shared,
    Projection,
    Nested,
}

impl Family {
    fn coords(self, i: i64, n: i64) -> [i64; 4] {
        match self {
            Self::Disjoint => [3 * i, 3 * i, 3 * i + 1, 3 * i + 1],
            Self::Shared => [i, 0, i + 1, 1],
            Self::Projection => [i, 3 * i, i + n + 1, 3 * i + 1],
            Self::Nested => [i / 2, i / 2, 2 * n - i / 2, 2 * n - i / 2],
        }
    }
}

// FNV-1a over fixed-width little-endian counts and numeric coordinates. The entire outline
// is also checked against the directly known expected geometry independently on each target.
fn mix(hash: &mut u64, v: i64) {
    for b in v.to_le_bytes() {
        *hash = (*hash ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
}

fn guard(name: &str, family: Family) -> Test {
    let mut rows = String::new();
    let mut previous = 0;
    for n in [25_000, 50_000, 100_000_i64] {
        let mut ctx = GeomContext::default();
        let mut boxes = Vec::new();
        let mut chain = Region::default();
        for i in 0..n {
            let [a, b, c, d] = family.coords(i, n);
            let rect = Box2::new(&mut ctx, Point::new(a, b), Point::new(c, d))?;
            if matches!(family, Family::Shared) {
                let next = Region::from_box(&mut ctx, rect)?;
                chain = chain.union(&mut ctx, &next)?;
            } else {
                boxes.push(rect);
            }
        }
        let region = if matches!(family, Family::Shared) {
            chain
        } else {
            Region::union_all(&mut ctx, &boxes)?
        };
        let out = region.contours(&mut ctx)?;
        let blocks = if matches!(family, Family::Disjoint | Family::Projection) { n } else { 1 };
        assert_eq!(out.components().len(), usize::try_from(blocks)?);
        let mut hash = 0xcbf29ce484222325;
        mix(&mut hash, blocks);
        for (i, c) in out.components().enumerate() {
            let [x, y, u, v] = if matches!(family, Family::Shared) {
                [0, 0, n, 1]
            } else {
                family.coords(i64::try_from(i)?, n)
            };
            assert_eq!(c.holes().len(), 0);
            assert_eq!(c.outer.len(), 4);
            mix(&mut hash, 4);
            for (p, (a, b)) in c.outer.iter().zip([(x, y), (u, y), (u, v), (x, v)]) {
                let x = p.x.to_i64().unwrap();
                let y = p.y.to_i64().unwrap();
                assert_eq!((x, y), (a, b));
                mix(&mut hash, x);
                mix(&mut hash, y);
            }
        }
        let stats = ctx.usage();
        let size = u64::try_from(n)?;
        let depth = u64::from((2 * size).next_power_of_two().ilog2());
        assert_eq!(stats.rect_events, 4 * size);
        assert!(stats.tree_visits <= 16 * size * (1 + depth), "{name}, {n}: {stats:?}");
        assert!(stats.work <= 64 * size * (1 + depth), "{name}, {n}: {stats:?}");
        if previous != 0 {
            assert!(stats.tree_visits * 10 <= previous * 26, "{name}, {n}: {stats:?}");
        }
        previous = stats.tree_visits;
        rows.push_str(&format!(
            "{n} {} {} {} {hash:016x}\n",
            stats.rect_events, stats.tree_visits, stats.work
        ));
    }
    laylark_testkit::record_equal!(&format!("rectangles/scale-{name}"), rows.as_bytes())?;
    Ok(())
}

#[test]
fn disjoint_both_axes_unique() -> Test {
    guard("disjoint", Family::Disjoint)
}
#[test]
fn continuous_union_with_shared_edges() -> Test {
    guard("shared", Family::Shared)
}
#[test]
fn all_x_projections_overlap() -> Test {
    guard("projection", Family::Projection)
}
#[test]
fn nested_and_duplicate_rectangles() -> Test {
    guard("nested", Family::Nested)
}
