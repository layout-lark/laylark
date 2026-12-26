//! Compare every query with a linear scan independent of tree shape and input order.
use laylark_geom::{
    Box2,
    ContentEnvelope::{self, Empty, Known, Unknown},
    GeomContext, LayerIndex, LayerItem, Orient, PackedLayer, Point, Region, Transform,
};
use laylark_num::Num;
use std::fmt::Write;

type Test = Result<(), Box<dyn std::error::Error>>;

fn item(ordinal: u64, content_envelope: ContentEnvelope) -> LayerItem {
    LayerItem { ordinal, content_envelope }
}

fn bounds(a: Point, b: Point) -> Box2 {
    Box2::new(&mut GeomContext::default(), a, b).unwrap()
}

fn rect(x: i64, y: i64, u: i64, v: i64) -> Box2 {
    bounds(Point::new(x, y), Point::new(u, v))
}

fn linear(items: &[LayerItem], window: Option<&Box2>) -> Vec<u64> {
    let mut out: Vec<_> = items
        .iter()
        .filter(|entry| match &entry.content_envelope {
            Empty => false,
            Unknown => true,
            Known(b) => window.is_none_or(|w| {
                !(w.x1() < b.x0() || w.x0() > b.x1() || w.y1() < b.y0() || w.y0() > b.y1())
            }),
        })
        .map(|e| e.ordinal)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[test]
fn exact_closed_contacts() -> Test {
    let (lo, hi) = (i64::MIN, i64::MAX);
    let far = Num::parse_int("10000000000000000000000000000000000000000000000000000000000000", 10)?;
    let a = &far + &Num::ratio(1, 7)?;
    let b = &far + &Num::ratio(1, 3)?;
    let point = bounds(Point::new(a.clone(), 0), Point::new(a.clone(), 0));
    let line = bounds(Point::new(b.clone(), -1), Point::new(b.clone(), 1));
    let snapshot = [
        item(4, Known(rect(lo, lo, hi, lo))),
        item(15, Known(rect(hi, lo, hi, hi))),
        item(0, Known(rect(0, 0, 2, 2))),
        item(u64::MAX, Unknown),
        item(3, Empty),
        item(2, Known(point.clone())),
        item(11, Known(line.clone())),
        item(4, Known(rect(-9, -9, -9, -9))),
        item(15, Unknown),
        item(15, Unknown),
    ];
    let mut slot = LayerIndex::new(&snapshot);
    let ctx = &mut GeomContext::default();
    let mut rows = String::new();
    let windows = [
        Some(point),
        Some(line),
        Some(bounds(Point::new(a, 0), Point::new(b, 0))),
        Some(rect(lo, lo, hi, hi)),
        Some(rect(hi, lo, hi, lo)),
        Some(rect(2, 2, 3, 3)),
        Some(rect(1, 2, 2, 4)),
        Some(rect(3, 1, 4, 3)),
        Some(rect(-9, -9, -9, -9)),
        None,
    ];
    for w in &windows {
        let result = slot.query(ctx, w.as_ref())?;
        assert_eq!(result, linear(&snapshot, w.as_ref()));
        writeln!(rows, "{result:?}")?;
    }
    for items in [&[][..], &[item(9, Empty)], &[item(1, Unknown), item(0, Unknown)]] {
        let mut index = LayerIndex::new(items);
        let w = rect(0, 0, 0, 0);
        assert_eq!(index.query(ctx, Some(&w))?, linear(items, Some(&w)));
        assert_eq!(index.query(ctx, None)?, linear(items, None));
    }
    laylark_testkit::record_equal!("v1/spatial-contact", rows.as_bytes())?;
    Ok(())
}

#[test]
fn local_versions_and_inverse_windows() -> Test {
    fn shareable<T: Send + Sync>() {}
    shareable::<PackedLayer<'_>>();
    let ctx = &mut GeomContext::default();
    let declared = rect(0, 0, 1, 1);
    let rail = rect(-2, 0, 6, 1);
    let outer = Region::from_box(ctx, rect(10, 10, 20, 20))?;
    let hole = Region::from_box(ctx, rect(11, 11, 19, 19))?;
    let ring = outer.difference(ctx, &hole)?;
    let source = [item(5, Known(rail)), item(3, Known(ring.bbox(ctx)?.unwrap()))];
    let special = [item(42, Known(rect(6, 1, 6, 1)))];
    let mut prefix = LayerIndex::new(&source[..1]);
    let mut sealed = LayerIndex::new(&source);
    let mut extra = LayerIndex::new(&special);
    let w = rect(12, 12, 13, 13);
    assert!(prefix.query(ctx, Some(&w))?.is_empty());
    assert_eq!(sealed.query(ctx, Some(&w))?, [3]);
    let area = Region::from_box(ctx, w)?;
    assert!(!ring.intersects(ctx, &area)?);
    assert_eq!(extra.resident_bytes(), 0);
    let local = rect(6, 1, 7, 2);
    assert!(declared.x1() < local.x0());
    let before = ctx.usage().index_build_bytes;
    for pose in [
        Orient::R0,
        Orient::R90,
        Orient::R180,
        Orient::R270,
        Orient::MX,
        Orient::MXR90,
        Orient::MY,
        Orient::MYR90,
    ] {
        let t = Transform::new(pose, Num::ratio(1, 3)?, Num::ratio(-20, 21)?);
        let parent = local.transformed(ctx, &t)?;
        let back = parent.transformed(ctx, &t.inverse(&mut GeomContext::default())?)?;
        assert_eq!(back, local);
        let mut placed = source.clone();
        for e in &mut placed {
            if let Known(b) = &mut e.content_envelope {
                *b = b.transformed(ctx, &t)?;
            }
        }
        assert_eq!(sealed.query(ctx, Some(&back))?, linear(&placed, Some(&parent)));
    }
    assert_eq!(ctx.usage().index_build_bytes, before);
    assert_eq!(extra.query(ctx, Some(&local))?, [42]);
    Ok(())
}

struct Sequence(u64);
impl Sequence {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 16
    }
    fn coord(&mut self) -> Num {
        Num::ratio(
            i64::try_from(self.next() % 2049).unwrap() - 1024,
            i64::try_from(1 + self.next() % 11).unwrap(),
        )
        .unwrap()
    }
    fn rect(&mut self) -> Box2 {
        let (x, y) = (self.coord(), self.coord());
        let hi = Point::new(&x + &Num::from(self.next() % 37), &y + &Num::from(self.next() % 29));
        bounds(Point::new(x, y), hi)
    }
}

#[test]
fn permutation_and_linear_scan() -> Test {
    let mut rng = Sequence(0xed197);
    let mut rows = String::new();
    for n in [1u64, 15, 16, 17, 255, 256, 257, 1027, 4097] {
        let items: Vec<_> = (0..n)
            .map(|i| {
                item(
                    (n - i) % 991,
                    match i % 97 {
                        37 => Unknown,
                        48 => Empty,
                        15 | 16 => Known(rect(-3, -2, 4, 5)),
                        _ => Known(rng.rect()),
                    },
                )
            })
            .collect();
        let reversed: Vec<_> = items.iter().rev().cloned().collect();
        let mut a = LayerIndex::new(&items);
        let mut b = LayerIndex::new(&reversed);
        let (mut ca, mut cb) = (GeomContext::default(), GeomContext::default());
        for i in 0..64 {
            let w = match i {
                0 => None,
                1 => Some(rect(-2000, -2000, 2000, 2000)),
                2 => Some(rect(0, 0, 0, 0)),
                _ => Some(rng.rect()),
            };
            let actual = a.query(&mut ca, w.as_ref())?;
            assert_eq!(actual, linear(&items, w.as_ref()));
            assert_eq!(actual, b.query(&mut cb, w.as_ref())?);
            writeln!(rows, "{n} {i} {actual:?}")?;
        }
        assert_eq!(ca.usage(), cb.usage());
        writeln!(rows, "{:?}", ca.usage())?;
    }
    laylark_testkit::record_equal!("v1/spatial-linear", rows.as_bytes())?;
    Ok(())
}
