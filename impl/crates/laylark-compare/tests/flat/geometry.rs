use laylark_compare::{
    CoordinateUnit, FlatDifference, FlatLimits, FlatStatus, RootPair, compare_flat,
};
use laylark_gds::units::Units;
use laylark_geom::{GeomContext, GeomLimits};
use laylark_num::Num;
use laylark_testkit::record_equal;

use super::{fixture::*, *};

const FLAT: FlatLimits = FlatLimits { record: LIMITS, max_instances: 100, max_depth: 16 };
const QUARTER_TURN: &[u8] = &[0x42, 0x5a, 0, 0, 0, 0, 0, 0];

fn boundary(points: &[[i32; 2]], marked: bool) -> Vec<Wire> {
    let mut fields = vec![short(Kind::Layer, 3), short(Kind::DataType, 1), xy(points)];
    if marked {
        fields.extend([short(Kind::PropertyAttribute, 1), ascii(Kind::PropertyValue, b"source")]);
    }
    element(Kind::Boundary, &fields)
}

fn text(p: [i32; 2], angle: bool) -> Vec<Wire> {
    let mut fields = vec![short(Kind::Layer, 7), short(Kind::TextType, 2)];
    if angle {
        fields.extend([short(Kind::Transform, 0), bytes(Kind::Angle, QUARTER_TURN)]);
    }
    fields.extend([xy(&[p]), ascii(Kind::String, &[0xff])]);
    element(Kind::Text, &fields)
}

#[test]
fn fractional_aref_steps_are_in_parent_coordinates_and_cross_dbu_is_exact() -> TestResult {
    let leaf = cell(b"LEAF", None, &[boundary(RECT, true), text([1, 2], false)]);
    let instance = element(
        Kind::ARef,
        &[
            ascii(Kind::ReferenceName, b"LEAF"),
            short(Kind::Transform, 0),
            bytes(Kind::Angle, QUARTER_TURN),
            bytes(Kind::ColumnsRows, &[0, 2, 0, 2]),
            xy(&[[10, 20], [15, 20], [10, 26]]),
        ],
    );
    let a = library(&header(), &[leaf, cell(b"ROOT_A", None, &[instance])]).0;
    let finer = Units::from_dbu_um(&Num::ratio(1, 2000)?)?.bytes();
    let finer_header = changed(&header(), bytes(Kind::Units, &finer));
    let mut shapes = Vec::new();
    for row in 0..2 {
        for col in 0..2 {
            let (x, y) = (6 + col * 5, 40 + row * 6);
            shapes.push(boundary(
                &[[x, y], [x + 14, y], [x + 14, y + 10], [x, y + 10], [x, y]],
                false,
            ));
            shapes.push(text([x + 10, y + 2], true));
        }
    }
    let b = library(&finer_header, &[cell(b"ROOT_B", None, &shapes)]).0;
    let mut evidence = String::new();
    for (left, right) in [(&a, &b), (&b, &a)] {
        let report = compare_flat(
            Input::Slice(left),
            Input::Slice(right),
            None,
            FLAT,
            &mut GeomContext::new(GeomLimits::default()),
        )?;
        assert_eq!(report.status(), FlatStatus::Equivalent, "{:?}", report.difference);
        assert_eq!(report.coordinate_unit, CoordinateUnit::Micrometre);
        report.write_json(&mut evidence)?;
        evidence.push('\n');
    }
    let moved = changed(shapes.last().unwrap(), xy(&[[99, 100]]));
    *shapes.last_mut().unwrap() = moved;
    let moved = library(&finer_header, &[cell(b"ROOT_B", None, &shapes)]).0;
    let report = compare_flat(
        Input::Slice(&a),
        Input::Slice(&moved),
        None,
        FLAT,
        &mut GeomContext::new(GeomLimits::default()),
    )?;
    assert!(matches!(&report.difference, Some(FlatDifference::Record(d)) if d.field == Kind::Xy));
    report.write_json(&mut evidence)?;
    record_equal!("compare/flat-cross-dbu.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn path_area_and_record_fallbacks_use_distinct_semantics() -> TestResult {
    let layer = [short(Kind::Layer, 3), short(Kind::DataType, 1)];
    let path = |width, kind, begin, end, points: &[[i32; 2]]| {
        let mut fields = layer.to_vec();
        fields.extend([short(Kind::PathType, kind), long(Kind::Width, width)]);
        if kind == 4 {
            fields.extend([long(Kind::BeginExtension, begin), long(Kind::EndExtension, end)]);
        }
        fields.push(xy(points));
        element(Kind::Path, &fields)
    };
    let (paths, shapes) = (
        vec![
            path(4, 4, -1, 3, &[[0, 0], [6, 0]]),
            path(0, 0, 0, 0, &[[20, 0], [24, 0]]),
            path(8, 4, -8, 0, &[[20, 0], [24, 0]]),
            path(-4, 4, -1, 3, &[[20, 0], [24, 0]]),
        ],
        vec![
            boundary(&[[1, -2], [9, -2], [9, 2], [1, 2], [1, -2]], false),
            path(-4, 4, -1, 3, &[[20, 0], [24, 0]]),
        ],
    );
    let a = library(&header(), &[cell(b"A", None, &paths), cell(b"UNUSED", None, &[])]).0;
    let b = library(&header(), &[cell(b"B", None, &shapes)]).0;
    let roots = Some(RootPair { left: b"A", right: b"B" });
    let mut ctx = GeomContext::new(GeomLimits::default());
    let report = compare_flat(Input::Slice(&a), Input::Slice(&b), roots, FLAT, &mut ctx)?;
    assert_eq!(report.status(), FlatStatus::Equivalent, "{:?}", report.difference);
    assert_eq!(report.coordinate_unit, CoordinateUnit::Dbu);
    let changed = changed(&shapes[1], long(Kind::EndExtension, 4));
    let c = library(&header(), &[cell(b"B", None, &[shapes[0].clone(), changed])]).0;
    let report = compare_flat(Input::Slice(&a), Input::Slice(&c), roots, FLAT, &mut ctx)?;
    assert!(
        matches!(&report.difference, Some(FlatDifference::Record(d)) if d.field == Kind::EndExtension)
    );
    Ok(())
}

#[test]
fn degenerate_boundaries_box_node_and_mirrored_text_preserve_root_fields() -> TestResult {
    let shapes = [
        element(Kind::Node, &[short(Kind::Layer, 1), short(Kind::NodeType, 2), xy(&[[1, 2]])]),
        element(Kind::Box, &[short(Kind::Layer, 1), short(Kind::BoxType, 3), xy(RECT)]),
        boundary(&[[0, 1], [1, 1], [4, 1], [0, 1]], true),
        boundary(&[[0, 0], [4, 4], [0, 4], [4, 0], [0, 0]], true),
        text([1, 2], true),
    ];
    let reference = element(
        Kind::SRef,
        &[ascii(Kind::ReferenceName, b"L"), short(Kind::Transform, 0x8000), xy(&[[0, 0]])],
    );
    let a = library(&header(), &[cell(b"A", None, &[reference]), cell(b"L", None, &shapes)]).0;
    let mut reflected = [
        changed(&shapes[0], xy(&[[1, -2]])),
        changed(&shapes[1], xy(&[[0, 0], [5, 0], [5, -7], [0, -7], [0, 0]])),
        changed(&shapes[2], xy(&[[0, -1], [1, -1], [4, -1], [0, -1]])),
        changed(&shapes[3], xy(&[[0, 0], [4, -4], [0, -4], [4, 0], [0, 0]])),
        changed(
            &changed(
                &changed(&shapes[4], short(Kind::Transform, 0x8000)),
                bytes(Kind::Angle, &[0x43, 0x10, 0xe0, 0, 0, 0, 0, 0]),
            ),
            xy(&[[1, -2]]),
        ),
    ];
    // 270 degrees is 0x4310e0..., the effective angle after reflecting the parent.
    let b = library(&header(), &[cell(b"B", None, &reflected)]).0;
    let mut ctx = GeomContext::new(GeomLimits::default());
    let report = compare_flat(Input::Slice(&a), Input::Slice(&b), None, FLAT, &mut ctx)?;
    assert_eq!(report.status(), FlatStatus::Equivalent, "{:?}", report.difference);
    reflected[0] = changed(&reflected[0], xy(&[[2, -2]]));
    let c = library(&header(), &[cell(b"B", None, &reflected)]).0;
    let report = compare_flat(Input::Slice(&a), Input::Slice(&c), None, FLAT, &mut ctx)?;
    assert!(matches!(&report.difference, Some(FlatDifference::Record(d)) if d.field == Kind::Xy));
    Ok(())
}
