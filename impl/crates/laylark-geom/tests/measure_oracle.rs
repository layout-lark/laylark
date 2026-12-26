//! Replay the frozen prototype's exact results. Emit the Rust answers for external comparison.
use laylark_geom::{
    Facing, GeomContext, GeomResult, Measure, Path, PathEnd, PathFields, RecordFields, RecordShape,
    XyKind, edges_face, quadratic_sign, segment_distance_cmp, segment_distance_squared,
};
use laylark_num::Num;
use std::cmp::Ordering;
use std::fmt::Write;

#[path = "support/oracle.rs"]
mod oracle;
use oracle::{num, points, region};

fn value(result: GeomResult<Option<Num>>) -> GeomResult<String> {
    match result {
        Ok(None) => Ok("none".into()),
        Ok(Some(n)) => Ok(n.to_string()),
        Err(e) if e.diagnostic().is_some_and(|d| d.code.as_str() == "E6-7") => Ok("!E6-7".into()),
        Err(e) => Err(e),
    }
}

fn run(ctx: &mut GeomContext, case: &str) -> GeomResult<String> {
    let args: Vec<_> = case.split_ascii_whitespace().collect();
    match args.as_slice() {
        ["sign", a, b, s] => Ok(quadratic_sign(ctx, &num(a), &num(b), &num(s))?.to_string()),
        ["segment", xy, d] => {
            let p = points(xy);
            let (a, b) = ((&p[0], &p[1]), (&p[2], &p[3]));
            let square = segment_distance_squared(ctx, a, b)?;
            let cmp = match segment_distance_cmp(ctx, a, b, &num(d))? {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            };
            let inner = u8::from(edges_face(ctx, a, b, Facing::Inner)?);
            let outer = u8::from(edges_face(ctx, a, b, Facing::Outer)?);
            Ok(format!("{square} {cmp} {inner} {outer}"))
        }
        ["path", xy, w, t, bg, en] => {
            let pts = points(xy);
            let opt = |s: &str| (s != "-").then(|| num(s));
            let fields = PathFields {
                width: opt(w),
                pathtype: if *t == "-" {
                    None
                } else {
                    Some(PathEnd::from_record(t.parse().unwrap())?)
                },
                bgnext: opt(bg),
                endext: opt(en),
            };
            let rec = RecordShape::from_xy(
                ctx,
                XyKind::Path(fields.clone()),
                &pts,
                RecordFields::default(),
            )?;
            let class = rec.path_class(ctx)?.unwrap();
            assert_eq!(rec.points(), pts);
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
                assert_eq!(path.classify(ctx)?, class);
                assert_eq!(path.points(), pts);
            }
            Ok(format!("{class:?}"))
        }
        ["region", left, right, grid, d] => {
            let a = region(ctx, left)?;
            let b = region(ctx, right)?;
            let g = num(grid);
            let modes = [Measure::Exact, Measure::Floor(&g), Measure::Ceil(&g), Measure::Round(&g)];
            let mut answers = Vec::new();
            for mode in modes {
                answers.push(value(a.min_distance(ctx, &b, mode))?);
            }
            for mode in modes {
                answers.push(value(a.min_width(ctx, mode))?);
            }
            for mode in modes {
                answers.push(value(a.min_space(ctx, mode))?);
            }
            answers.push(u8::from(a.encloses(ctx, &b, &num(d))?).to_string());
            Ok(answers.join(" "))
        }
        _ => panic!("bad case {case}"),
    }
}

#[test]
fn frozen_measures() -> Result<(), Box<dyn std::error::Error>> {
    let input = laylark_testkit::read_text("impl/crates/laylark-geom/tests/data/measure-v1.tsv");
    let mut record = String::new();
    for line in input.lines() {
        let (case, expected) = line.split_once('\t').unwrap();
        let actual = run(&mut GeomContext::default(), case)?;
        assert_eq!(actual, expected, "{case}");
        writeln!(record, "{case}\t{actual}")?;
    }
    laylark_testkit::record_equal!("v1/measurements", record.as_bytes())?;
    Ok(())
}
