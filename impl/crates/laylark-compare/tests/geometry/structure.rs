use laylark_compare::{
    CompareError, ExitCode, GeometryDifference, GeometryReport, compare_geometry,
};
use laylark_geom::{GeomContext, GeomLimits, Point, Region};
use laylark_testkit::record_equal;

use super::{fixture::*, *};

fn boundary(points: &[[i32; 2]], properties: &[(u16, &[u8])]) -> Vec<Wire> {
    let mut fields = vec![short(Kind::Layer, 7), short(Kind::DataType, 1), xy(points)];
    for &(attribute, value) in properties {
        fields
            .extend([short(Kind::PropertyAttribute, attribute), ascii(Kind::PropertyValue, value)]);
    }
    element(Kind::Boundary, &fields)
}

fn layout(elements: &[Vec<Wire>]) -> Vec<u8> {
    library(&header(), &[cell(b"TOP", None, elements)]).0
}

fn compare(left: &[u8], right: &[u8]) -> Result<GeometryReport, CompareError> {
    compare_geometry(
        Input::Slice(left),
        Input::Slice(right),
        None,
        LIMITS,
        &mut GeomContext::new(GeomLimits::default()),
    )
}

#[test]
fn area_groups_compare_point_sets_and_keep_attributes_separate() -> TestResult {
    let attrs: &[(u16, &[u8])] = &[(4, b"A"), (1, &[0xff])];
    let whole = boundary(RECT, attrs);
    let a = layout(std::slice::from_ref(&whole));
    let mut reversed = attrs.to_vec();
    reversed.reverse();
    let lo = boundary(&[[0, 0], [5, 0], [5, 7], [0, 0]], &reversed);
    let hi = boundary(&[[0, 0], [5, 7], [0, 7], [0, 0]], &reversed);
    let b = layout(&[hi.clone(), lo]);
    let mut evidence = String::new();
    let report = compare(&a, &b)?;
    assert!(report.is_equivalent());
    assert_eq!(library_report(&a, &b).status(), RecordStatus::Different);
    report.write_json(&mut evidence)?;
    evidence.push('\n');

    let right_lower = boundary(&[[0, 0], [5, 0], [5, 7], [0, 0]], &[]);
    let c = layout(&[right_lower, hi]);
    let report = compare(&a, &c)?;
    let Some(GeometryDifference::Boundary(difference)) = &report.difference else {
        panic!("expected a boundary group difference");
    };
    assert_eq!((difference.layer, difference.datatype), (7, 1));
    assert_eq!(difference.structure.as_ref(), b"TOP");
    assert!(difference.properties.is_empty());
    assert_eq!(difference.xor.components().len(), 1);
    report.write_json(&mut evidence)?;
    evidence.push('\n');

    let centre = boundary(&[[1, 1], [2, 1], [2, 2], [1, 2], [1, 1]], attrs);
    let d = layout(&[centre]);
    let report = compare(&a, &d)?;
    let Some(GeometryDifference::Boundary(difference)) = &report.difference else {
        panic!("expected the surrounding region");
    };
    assert_eq!(difference.bbox.lower_left(), &Point::new(0, 0));
    assert_eq!(difference.bbox.upper_right(), &Point::new(5, 7));
    assert_eq!(difference.xor.components().next().unwrap().holes().len(), 1);
    assert_eq!(difference.properties[0].attribute, 1);
    assert_eq!(difference.properties[0].value.as_ref(), &[0xff]);
    report.write_json(&mut evidence)?;
    evidence.push('\n');
    assert!(evidence.contains("\"bytes_hex\":\"ff\""));

    let a = layout(&[boundary(&[[0, 0], [3, 0], [0, 3], [0, 0]], &[])]);
    let b = layout(&[boundary(&[[0, 0], [3, 0], [3, 3], [0, 0]], &[])]);
    let report = compare(&a, &b)?;
    let mut fractional = String::new();
    report.write_json(&mut fractional)?;
    assert!(fractional.contains("{\"num\":\"3\",\"den\":\"2\",\"text\":\"1.5\"}"));
    evidence.push_str(&fractional);
    record_equal!("compare/geometry-boundary.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn both_fallback_classes_preserve_boundary_sequence_and_multiplicity() -> TestResult {
    let mut evidence = String::new();
    for (xy, rotated, winding_error) in [
        ([[0, 0], [1, 0], [3, 0], [2, 0], [0, 0]], [[1, 0], [3, 0], [2, 0], [0, 0], [1, 0]], false),
        ([[0, 0], [4, 4], [0, 4], [4, 0], [0, 0]], [[4, 4], [0, 4], [4, 0], [0, 0], [4, 4]], true),
    ] {
        let points: Vec<_> = xy.iter().map(|&[x, y]| Point::new(x, y)).collect();
        let mut ctx = GeomContext::new(GeomLimits::default());
        let classification = Region::from_boundaries(&mut ctx, &[&points]);
        if winding_error {
            let error = classification.unwrap_err();
            assert_eq!(error.diagnostic().unwrap().code.as_str(), "E6-1");
        } else {
            assert!(classification?.is_empty(&mut ctx)?);
        }
        let a = boundary(&xy, &[]);
        let b = boundary(&rotated, &[]);
        let c = layout(&[a.clone(), b.clone()]);
        assert!(compare(&c, &layout(&[b.clone(), a.clone()]))?.is_equivalent());
        let report = compare(&c, &layout(&[a.clone(), a]))?;
        assert!(
            matches!(&report.difference, Some(GeometryDifference::Record(d)) if d.field == Kind::Xy)
        );
        report.write_json(&mut evidence)?;
        evidence.push('\n');
    }
    record_equal!("compare/geometry-boundary-fallback.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn nonarea_elements_use_unordered_properties_and_native_reference_fields() -> TestResult {
    let props = [
        short(Kind::PropertyAttribute, 7),
        ascii(Kind::PropertyValue, b"marked"),
        short(Kind::PropertyAttribute, 2),
        ascii(Kind::PropertyValue, &[0xff]),
    ];
    let mut evidence = String::new();
    for (kind, mut fields, changed_field) in [
        (
            Kind::Path,
            vec![
                short(Kind::Layer, 2),
                short(Kind::DataType, 3),
                long(Kind::Width, -4),
                xy(&[[0, 0], [4, 0]]),
            ],
            long(Kind::Width, 4),
        ),
        (
            Kind::Text,
            vec![
                short(Kind::Layer, 2),
                short(Kind::TextType, 3),
                xy(&[[0, 0]]),
                ascii(Kind::String, &[0xff]),
            ],
            ascii(Kind::String, &[0x80]),
        ),
        (
            Kind::Box,
            vec![short(Kind::Layer, 2), short(Kind::BoxType, 3), xy(RECT)],
            short(Kind::BoxType, 4),
        ),
        (
            Kind::Node,
            vec![short(Kind::Layer, 2), short(Kind::NodeType, 3), xy(&[[0, 0]])],
            short(Kind::NodeType, 4),
        ),
        (Kind::SRef, vec![ascii(Kind::ReferenceName, b"LEAF"), xy(&[[0, 0]])], xy(&[[1, 0]])),
        (
            Kind::ARef,
            vec![
                ascii(Kind::ReferenceName, b"LEAF"),
                bytes(Kind::ColumnsRows, &[0, 2, 0, 1]),
                xy(&[[0, 0], [5, 0], [0, 1]]),
            ],
            bytes(Kind::ColumnsRows, &[0, 1, 0, 2]),
        ),
    ] {
        let prefix = fields.len();
        fields.extend(props.clone());
        let a = single(&element(kind, &fields));
        fields[prefix..].rotate_left(2);
        let b = single(&element(kind, &fields));
        assert!(compare(&a, &b)?.is_equivalent(), "{kind:?}");
        assert_eq!(library_report(&a, &b).status(), RecordStatus::Different);
        let expected = changed_field.0;
        let c = single(&element(kind, &changed(&fields, changed_field)));
        let report = compare(&a, &c)?;
        assert!(
            matches!(&report.difference, Some(GeometryDifference::Record(d)) if d.field == expected),
            "{kind:?}"
        );
        report.write_json(&mut evidence)?;
        evidence.push('\n');
    }
    record_equal!("compare/geometry-record-fallback.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn structure_names_remain_raw_and_geometry_limits_propagate() -> TestResult {
    let x = cell(&[0xff], Some(3), &[boundary(RECT, &[])]);
    let a = library(&header(), &[x, cell(b"B", None, &[])]).0;
    let b = library(
        &changed(&header(), ascii(Kind::LibraryName, b"RIGHT")),
        &[cell(b"B", Some(9), &[]), cell(&[0xff], None, &[boundary(RECT, &[])])],
    )
    .0;
    let mut ctx = GeomContext::new(GeomLimits::default());
    assert!(
        compare_geometry(Input::Slice(&a), Input::Slice(&b), None, LIMITS, &mut ctx)?
            .is_equivalent()
    );
    let work = ctx.usage().work;
    assert!(work > 0);
    for max_work in [work, work - 1] {
        let mut ctx = GeomContext::new(GeomLimits { work: max_work, ..GeomLimits::default() });
        let result = compare_geometry(Input::Slice(&a), Input::Slice(&b), None, LIMITS, &mut ctx);
        if max_work == work {
            assert!(result?.is_equivalent());
        } else {
            assert_eq!(result.unwrap_err().exit_code(), ExitCode::ResourceAbort);
        }
    }
    let mut ctx = GeomContext::new(GeomLimits { scratch_bytes: 0, ..GeomLimits::default() });
    let error =
        compare_geometry(Input::Slice(&a), Input::Slice(&b), None, LIMITS, &mut ctx).unwrap_err();
    assert_eq!(error.exit_code(), ExitCode::ResourceAbort);
    assert!(matches!(
        error,
        CompareError::Geometry { input: Some((laylark_compare::Side::Left, _)), .. }
    ));
    let renamed =
        library(&header(), &[cell(b"B", None, &[]), cell(&[0xfe], None, &[boundary(RECT, &[])])]).0;
    let report = compare(&a, &renamed)?;
    assert!(
        matches!(report.difference, Some(GeometryDifference::Record(d)) if d.field == Kind::StructureName)
    );
    Ok(())
}
