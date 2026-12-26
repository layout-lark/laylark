//! Shared exact input syntax for frozen geometry oracle records.
use laylark_geom::{ContourInput, GeomContext, GeomResult, Point, Region};
use laylark_num::Num;

pub(super) fn num(s: &str) -> Num {
    let (p, q) = s.split_once('/').unwrap_or((s, "1"));
    Num::parse_int(p, 10).unwrap().div(&Num::parse_int(q, 10).unwrap()).unwrap()
}

pub(super) fn points(s: &str) -> Vec<Point> {
    s.split(';')
        .map(|xy| {
            let (x, y) = xy.split_once(',').unwrap();
            Point::new(num(x), num(y))
        })
        .collect()
}

pub(super) fn region(ctx: &mut GeomContext, s: &str) -> GeomResult<Region> {
    let mut out = Region::default();
    if s != "-" {
        for group in s.split('|') {
            let rings: Vec<_> = group.split(':').map(points).collect();
            let holes: Vec<_> = rings[1..].iter().map(Vec::as_slice).collect();
            let one =
                Region::from_components(ctx, &[ContourInput { outer: &rings[0], holes: &holes }])?;
            out = out.union(ctx, &one)?;
        }
    }
    Ok(out)
}
