//! Replay exact path geometry against the frozen Python 0.1 corpus.
#[path = "support/oracle.rs"]
mod oracle;

use laylark_geom::{
    Box2, GeomContext, GeomError, GeomResult, Path, PathEnd, PathFields, Point, RecordFields,
    RecordShape, Region, XyKind,
};
use laylark_num::Num;
use oracle::{num, points, region};
use std::fmt::Write;

fn diagnostic(e: GeomError) -> String {
    format!("!{}", e.diagnostic().unwrap().code.as_str())
}

fn bounds(b: GeomResult<Option<Box2>>) -> String {
    match b {
        Ok(None) => "-".into(),
        Ok(Some(b)) => format!("{},{},{},{}", b.x0(), b.y0(), b.x1(), b.y1()),
        Err(e) => diagnostic(e),
    }
}

fn ring(pts: &[Point]) -> String {
    pts.iter().map(|p| format!("{},{}", p.x, p.y)).collect::<Vec<_>>().join(";")
}

fn contours(ctx: &mut GeomContext, result: GeomResult<Region>) -> GeomResult<String> {
    let r = match result {
        Ok(r) => r,
        Err(e) => return Ok(diagnostic(e)),
    };
    if r.is_empty(ctx)? {
        return Ok("-".into());
    }
    Ok(r.contours(ctx)?
        .components()
        .map(|c| std::iter::once(c.outer).chain(c.holes()).map(ring).collect::<Vec<_>>().join(":"))
        .collect::<Vec<_>>()
        .join("|"))
}

fn run(query: &str) -> GeomResult<String> {
    let ctx = &mut GeomContext::default();
    let args = query.split_ascii_whitespace().collect::<Vec<_>>();
    let [xy, w, t, bg, en, g, window] = args.as_slice() else { panic!("bad query {query}") };
    let pts = points(xy);
    let opt = |s: &str| (s != "-").then(|| num(s));
    let fields = PathFields {
        width: opt(w),
        pathtype: if *t == "-" { None } else { Some(PathEnd::from_record(t.parse().unwrap())?) },
        bgnext: opt(bg),
        endext: opt(en),
    };
    let grid = num(g);
    let w = region(ctx, window)?;
    let rec =
        RecordShape::from_xy(ctx, XyKind::Path(fields.clone()), &pts, RecordFields::default())?;
    let view = rec.path_outline(ctx)?.unwrap();
    let class = view.class();
    let bbox = bounds(rec.bbox(ctx, Some(&grid)));
    let result = Region::from_record(ctx, &rec);
    let area = contours(ctx, result)?;
    let hit = view
        .intersects_interior(ctx, &w)
        .map(|b| u8::from(b).to_string())
        .unwrap_or_else(diagnostic);
    let corners = match view.p6_corners(ctx)? {
        None => "-".into(),
        Some(rect) => {
            let values = rect
                .corners
                .iter()
                .map(|q| {
                    format!("{},{},{},{}", q.base.x, q.base.y, q.coefficient.x, q.coefficient.y)
                })
                .collect::<Vec<_>>()
                .join(";");
            format!("{}:{values}", rect.radicand)
        }
    };
    let width = fields.width.unwrap_or(Num::ZERO);
    if !width.is_negative() {
        let path = Path::new(
            ctx,
            &pts,
            width,
            fields.pathtype.unwrap_or_default(),
            fields.bgnext.unwrap_or(Num::ZERO),
            fields.endext.unwrap_or(Num::ZERO),
        )?;
        assert_eq!(bounds(path.bbox(ctx, Some(&grid))), bbox);
        let result = Region::from_path(ctx, &path);
        assert_eq!(contours(ctx, result)?, area);
        assert_eq!(
            path.outline(ctx)?
                .intersects_interior(ctx, &w)
                .map(|b| u8::from(b).to_string())
                .unwrap_or_else(diagnostic),
            hit
        );
        assert_eq!(path.points(), pts);
    }
    assert_eq!(rec.points(), pts);
    Ok(format!("{class:?} {bbox} {area} {hit} {corners}"))
}

#[test]
fn frozen_outlines() -> Result<(), Box<dyn std::error::Error>> {
    let data = laylark_testkit::read_text("impl/crates/laylark-geom/tests/data/path-v1.tsv");
    let mut record = String::new();
    for line in data.lines() {
        let (query, expected) = line.split_once('\t').unwrap();
        let actual = run(query)?;
        assert_eq!(actual, expected, "{query}");
        writeln!(record, "{query}\t{actual}")?;
    }
    laylark_testkit::record_equal!("v1/outlines", record.as_bytes())?;
    Ok(())
}
