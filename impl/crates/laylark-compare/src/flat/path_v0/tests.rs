use std::fmt::Write;

use laylark_geom::{GeomContext, GeomLimits, Point};
use laylark_testkit::{record_equal, try_read_text};

use super::{Path, outline};

#[test]
fn classifications_and_contours_match_prototype_pathgeom() -> Result<(), Box<dyn std::error::Error>>
{
    let Some(vectors) = try_read_text("impl/tools/difftest/drivers/compare/path_v0.tsv") else {
        return Ok(());
    };
    let mut result = String::new();
    for line in vectors.lines() {
        let parts: Vec<_> = line.split('\t').collect();
        let &[name, width, kind, begin, end, xy, class, rings] = parts.as_slice() else {
            panic!("malformed PATH vector {line}");
        };
        let xy: Vec<_> = xy
            .split(';')
            .map(|p| {
                let (x, y) = p.split_once(',').unwrap();
                [x.parse().unwrap(), y.parse().unwrap()]
            })
            .collect();
        let path = Path {
            xy: &xy,
            width: width.parse()?,
            kind: kind.parse()?,
            extensions: [begin.parse()?, end.parse()?],
        };
        let mut ctx = GeomContext::new(GeomLimits::default());
        let (actual_class, region) = outline(&mut ctx, path, &mut |_, p| Ok(p.clone()))?;
        let actual = match region {
            None => "record".into(),
            Some(region) if region.is_empty(&mut ctx)? => "empty".into(),
            Some(region) => region
                .contours(&mut ctx)?
                .components()
                .map(|part| {
                    std::iter::once(part.outer)
                        .chain(part.holes())
                        .map(encode_ring)
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .collect::<Vec<_>>()
                .join("|"),
        };
        assert_eq!(format!("{actual_class:?}"), class, "{name}");
        assert_eq!(actual, rings, "{name}");
        writeln!(result, "{name}\t{actual_class:?}\t{actual}")?;
    }
    record_equal!("compare/path-v0.tsv", result.as_bytes())?;
    Ok(())
}

fn encode_ring(points: &[Point]) -> String {
    points
        .iter()
        .map(|point| {
            format!(
                "{}/{},{}/{}",
                point.x.numerator(),
                point.x.denominator(),
                point.y.numerator(),
                point.y.denominator()
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}
