//! Native/WASI replay of the frozen 0.1 grid and edge witnesses.
#[path = "support/oracle.rs"]
mod oracle;
use laylark_geom::{
    GeomContext, GeomResult, Point, SegmentLocation, closest_points, parallel_projection,
    point_at_projection, projection_interval,
};
use oracle::{points, region};
use std::fmt::Write;

fn pair(a: &Point, b: &Point) -> String {
    format!("{},{};{},{}", a.x, a.y, b.x, b.y)
}

fn witness(ctx: &mut GeomContext, pts: &[Point]) -> GeomResult<String> {
    let a = (&pts[0], &pts[1]);
    let b = (&pts[2], &pts[3]);
    let (p, q) = closest_points(ctx, a, b)?;
    assert_eq!(closest_points(ctx, b, a)?, (q.clone(), p.clone()));
    assert_eq!(closest_points(ctx, (a.1, a.0), (b.1, b.0))?, (p.clone(), q.clone()));
    let span = projection_interval(ctx, a, &pts[2..])?
        .map_or_else(|| "-".into(), |s| format!("{},{}", s.lo, s.hi));
    let strip = if let Some(s) = parallel_projection(ctx, a, b)? {
        let mut endpoints = |t| -> GeomResult<String> {
            Ok(pair(
                &point_at_projection(ctx, a, a, t)?.unwrap(),
                &point_at_projection(ctx, b, a, t)?.unwrap(),
            ))
        };
        format!("{},{}:{};{}", s.lo, s.hi, endpoints(&s.lo)?, endpoints(&s.hi)?)
    } else {
        "-".into()
    };
    Ok(format!("{} {span} {strip}", pair(&p, &q)))
}

fn run(case: &str) -> GeomResult<String> {
    let ctx = &mut GeomContext::default();
    let args = case.split_ascii_whitespace().collect::<Vec<_>>();
    match args.as_slice() {
        ["pair", xy] => witness(ctx, &points(xy)),
        ["grid", r, args] => {
            let region = region(ctx, r)?;
            let pts = points(args);
            let sites = region.grid_sites(ctx, &pts[0], &pts[1], &pts[2])?;
            if sites.is_empty() {
                return Ok("-".into());
            }
            Ok(sites
                .iter()
                .map(|b| format!("{},{},{},{}", b.x0(), b.y0(), b.x1(), b.y1()))
                .collect::<Vec<_>>()
                .join(";"))
        }
        ["cover", r, xy] => {
            let region = region(ctx, r)?;
            let pts = points(xy);
            let edge = (&pts[0], &pts[1]);
            let c = region.segment_coverage(ctx, edge)?;
            let pieces = region.segment_pieces(ctx, edge)?;
            let fragments = pieces
                .iter()
                .map(|p| {
                    let where_ = match p.location {
                        SegmentLocation::Interior => "I",
                        SegmentLocation::Exterior => "E",
                        SegmentLocation::Boundary => "B",
                    };
                    format!("{where_}{}", pair(&p.start, &p.end))
                })
                .collect::<Vec<_>>()
                .join("|");
            Ok(format!(
                "{}{}{} {fragments}",
                u8::from(c.contained),
                u8::from(c.meets_interior),
                u8::from(c.intersects)
            ))
        }
        _ => panic!("invalid case {case}"),
    }
}

#[test]
fn frozen_sites_and_witnesses() -> Result<(), Box<dyn std::error::Error>> {
    let data = laylark_testkit::read_text("impl/crates/laylark-geom/tests/data/sites-v1.tsv");
    let mut record = String::new();
    for line in data.lines() {
        let (query, expected) = line.split_once('\t').unwrap();
        let actual = run(query)?;
        assert_eq!(actual, expected, "{query}");
        writeln!(record, "{query}\t{actual}")?;
    }
    laylark_testkit::record_equal!("v1/sites", record.as_bytes())?;
    Ok(())
}
