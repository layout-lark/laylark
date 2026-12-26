use laylark_geom::{
    Box2, ContourInput, GeomContext, GeomResult, Point, Polygon, Region, Transform,
};
use laylark_num::Num;
use std::fmt::Write;

enum Output {
    Geometry(Region),
    Query(String),
}

fn num(s: &str) -> Num {
    let (p, q) = s.split_once('/').unwrap_or((s, "1"));
    Num::parse_int(p, 10).unwrap().div(&Num::parse_int(q, 10).unwrap()).unwrap()
}

fn points(words: &[&str]) -> Vec<Point> {
    words
        .iter()
        .map(|p| {
            let (x, y) = p.split_once(',').unwrap();
            Point::new(num(x), num(y))
        })
        .collect()
}

fn run(ctx: &mut GeomContext, command: &str, values: &[Option<Region>]) -> GeomResult<Output> {
    let args: Vec<_> = command.split_ascii_whitespace().collect();
    let r = |i: usize| values[args[i].parse::<usize>().unwrap()].as_ref().unwrap();
    let q = |i: usize| num(args[i]);
    let shape = match args[0] {
        "box" => {
            let b = Box2::new(ctx, Point::new(q(1), q(2)), Point::new(q(3), q(4)))?;
            Region::from_box(ctx, b)?
        }
        "poly" => {
            let p = Polygon::new(ctx, &points(&args[1..]))?;
            Region::from_polygon(ctx, &p)?
        }
        "group" | "records" => {
            let rings: Vec<_> = args[1..].split(|p| *p == "|").map(points).collect();
            let views: Vec<_> = rings.iter().map(Vec::as_slice).collect();
            if args[0] == "records" {
                Region::from_boundaries(ctx, &views)?
            } else {
                Region::from_components(
                    ctx,
                    &[ContourInput { outer: views[0], holes: &views[1..] }],
                )?
            }
        }
        "union" => r(1).union(ctx, r(2))?,
        "diff" => r(1).difference(ctx, r(2))?,
        "xor" => r(1).xor(ctx, r(2))?,
        "inter" => r(1).intersection(ctx, r(2))?,
        "fill" => r(1).fill_holes(ctx)?,
        "move" => r(1).transformed(ctx, &Transform::new(args[2].parse()?, q(3), q(4)))?,
        "grow" => r(1).grow(ctx, &q(2), Some(&q(3)))?,
        "shrink" => r(1).shrink(ctx, &q(2), Some(&q(3)))?,
        "component" => r(1).components(ctx)?.remove(args[2].parse().unwrap()),
        op => {
            return Ok(Output::Query(match op {
                "area" => r(1).area(ctx)?.to_string(),
                "bbox" => r(1).bbox(ctx)?.map_or("empty".into(), |b| {
                    format!("{} {} {} {}", b.x0(), b.y0(), b.x1(), b.y1())
                }),
                "at" => r(1).contains_point(ctx, &Point::new(q(2), q(3)))?.to_string(),
                "contains" => r(1).contains(ctx, r(2))?.to_string(),
                "intersects" => r(1).intersects(ctx, r(2))?.to_string(),
                "touches" => r(1).touches(ctx, r(2))?.to_string(),
                _ => panic!("unknown instruction {command}"),
            }));
        }
    };
    Ok(Output::Geometry(shape))
}

fn outline(ctx: &mut GeomContext, r: &Region) -> GeomResult<String> {
    let c = r.contours(ctx)?;
    let mut s = String::new();
    for (i, b) in c.components().enumerate() {
        if i > 0 {
            s.push_str(" | ");
        }
        for (j, ring) in std::iter::once(b.outer).chain(b.holes()).enumerate() {
            if j > 0 {
                s.push_str(" / ");
            }
            for (k, p) in ring.iter().enumerate() {
                if k > 0 {
                    s.push(' ');
                }
                write!(s, "{},{}", p.x, p.y).unwrap();
            }
        }
    }
    if s.is_empty() {
        s.push_str("empty");
    }
    Ok(s)
}

#[test]
fn per_instruction_prototype_agreement() -> Result<(), Box<dyn std::error::Error>> {
    // Spec 6.2.3, 6.3–6.6. A compact JSON array of unescaped ASCII instructions per line.
    const DIR: &str = "impl/tools/difftest/drivers/geom/";
    let (Some(programs), Some(expected), Some(split_golden)) = (
        laylark_testkit::try_read_text(&format!("{DIR}overlay.jsonl")),
        laylark_testkit::try_read_text(&format!("{DIR}overlay.expected")),
        laylark_testkit::try_read_text(&format!("{DIR}keyhole.expected")),
    ) else {
        return Ok(());
    };
    let mut rows = expected.lines();
    let mut record = String::new();
    let mut boundaries = String::new();
    for (i, program) in programs.lines().enumerate() {
        let commands =
            program.strip_prefix("[\"").unwrap().strip_suffix("\"]").unwrap().split("\",\"");
        let mut values = Vec::new();
        let ctx = &mut GeomContext::default();
        for (j, cmd) in commands.enumerate() {
            let (value, text) = match run(ctx, cmd, &values) {
                Ok(Output::Geometry(r)) => {
                    write!(boundaries, "{i}.{j}")?;
                    split_record(ctx, &r, &mut boundaries)?;
                    let text = outline(ctx, &r)?;
                    (Some(r), text)
                }
                Ok(Output::Query(s)) => (None, s),
                Err(err) => (None, format!("!{}", err.diagnostic().unwrap().code)),
            };
            let row = format!("{i}.{j} {text}");
            assert_eq!(Some(row.as_str()), rows.next(), "case {i} step {j}: {cmd}");
            writeln!(record, "{row}")?;
            values.push(value);
        }
    }
    assert_eq!(rows.next(), None);
    assert_eq!(boundaries, split_golden);
    laylark_testkit::record_equal!("overlay/operations", record.as_bytes())?;
    laylark_testkit::record_equal!("split/programs", boundaries.as_bytes())?;
    Ok(())
}

fn split_record(ctx: &mut GeomContext, r: &Region, text: &mut String) -> GeomResult<()> {
    let contours = r.contours(ctx)?;
    let vertices: std::collections::BTreeSet<_> = contours.edges().map(|(p, _)| p).collect();
    let mut records = Vec::new();
    r.visit_boundaries(ctx, |xy| -> GeomResult<()> {
        assert!(xy.first() == xy.last() && (4..=8191).contains(&xy.len()));
        text.push_str(" |");
        for p in xy {
            assert!(vertices.contains(p));
            write!(text, " {},{}", p.x, p.y).unwrap();
        }
        records.push(xy.to_vec());
        Ok(())
    })?;
    text.push('\n');
    let refs: Vec<_> = records.iter().map(Vec::as_slice).collect();
    let rebuilt = Region::from_boundaries(ctx, &refs)?;
    assert!(rebuilt.xor(ctx, r)?.is_empty(ctx)?);
    Ok(())
}

#[test]
fn closed_xy_point_limit() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = &mut GeomContext::default();
    let mut text = String::new();
    for n in [8190, 8191] {
        let points: Vec<_> = (0..n).map(|i: i64| Point::new(i, i * i)).collect();
        let poly = Polygon::new(ctx, &points)?;
        let r = Region::from_polygon(ctx, &poly)?;
        write!(text, "{n}")?;
        split_record(ctx, &r, &mut text)?;
    }
    assert_eq!(text.lines().map(|s| s.matches(" |").count()).collect::<Vec<_>>(), [1, 2]);
    laylark_testkit::record_equal!("split/point-limit", text.as_bytes())?;
    Ok(())
}
