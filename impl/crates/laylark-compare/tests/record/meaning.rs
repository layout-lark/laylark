use laylark_compare::{ExitCode, FieldValue};
use laylark_testkit::record_equal;

use super::{fixture::*, *};

fn equivalent(a: &[u8], b: &[u8], evidence: &mut String) -> TestResult {
    for (left, right) in [(a, b), (b, a)] {
        let report = library_report(left, right);
        assert_eq!(report.exit_code(), ExitCode::Success, "{:?}", report.difference);
        report.write_json(evidence)?;
        evidence.push('\n');
    }
    Ok(())
}

#[test]
fn chapter_10_defaults_and_ignored_order_are_equivalent_both_ways() -> TestResult {
    let mut evidence = String::new();
    let node =
        element(Kind::Node, &[short(Kind::Layer, 1), short(Kind::NodeType, 2), xy(&[[0, 1]])]);
    let with_flags = element(
        Kind::Node,
        &[
            short(Kind::ElementFlags, 0),
            short(Kind::Layer, 1),
            short(Kind::NodeType, 2),
            xy(&[[0, 1]]),
        ],
    );
    equivalent(&single(&node), &single(&with_flags), &mut evidence)?;

    let mut path_fields = vec![
        short(Kind::Layer, 1),
        short(Kind::DataType, 2),
        short(Kind::PathType, 0),
        long(Kind::Width, 0),
        xy(&[[1, 2], [3, 4]]),
    ];
    for kind in [Kind::PathType, Kind::Width] {
        equivalent(
            &single(&element(Kind::Path, &path_fields)),
            &single(&element(Kind::Path, &without(&path_fields, kind))),
            &mut evidence,
        )?;
    }
    path_fields[2] = short(Kind::PathType, 4);
    path_fields.splice(4..4, [long(Kind::BeginExtension, 0), long(Kind::EndExtension, 0)]);
    for kind in [Kind::BeginExtension, Kind::EndExtension] {
        equivalent(
            &single(&element(Kind::Path, &path_fields)),
            &single(&element(Kind::Path, &without(&path_fields, kind))),
            &mut evidence,
        )?;
    }

    let text_fields = vec![
        short(Kind::Layer, 1),
        short(Kind::TextType, 2),
        short(Kind::Presentation, 0),
        short(Kind::PathType, 0),
        long(Kind::Width, 0),
        short(Kind::Transform, 0),
        small_real(Kind::Magnification, 1),
        small_real(Kind::Angle, 0),
        xy(&[[1, 2]]),
        ascii(Kind::String, b"X"),
    ];
    for kind in [Kind::Presentation, Kind::PathType, Kind::Width, Kind::Magnification, Kind::Angle]
    {
        equivalent(
            &single(&element(Kind::Text, &text_fields)),
            &single(&element(Kind::Text, &without(&text_fields, kind))),
            &mut evidence,
        )?;
    }
    let transform_only = without(&without(&text_fields, Kind::Magnification), Kind::Angle);
    equivalent(
        &single(&element(Kind::Text, &transform_only)),
        &single(&element(Kind::Text, &without(&transform_only, Kind::Transform))),
        &mut evidence,
    )?;

    let a = cell(b"AA", None, &[node.clone(), element(Kind::Path, &path_fields)]);
    let mut b = cell(b"AA", None, &[element(Kind::Path, &path_fields), node.clone()]);
    b[0] = timestamp(Kind::BeginStructure, 2025);
    let other = cell(b"ZZ", None, &[]);
    let base_header = header();
    let original = library(&base_header, &[a, other.clone()]).0;
    let reordered =
        library(&changed(&base_header, timestamp(Kind::BeginLibrary, 2025)), &[other, b]).0;
    equivalent(&original, &reordered, &mut evidence)?;
    let minimal = library(&base_header, &[]).0;
    for explicit in [short(Kind::Generations, 3), short(Kind::Format, 0)] {
        let mut header = base_header.clone();
        header.insert(3, explicit);
        equivalent(&minimal, &library(&header, &[]).0, &mut evidence)?;
    }
    let mut padded = minimal.clone();
    padded.extend([0; 12]);
    equivalent(&minimal, &padded, &mut evidence)?;
    record_equal!("compare/record-equivalent.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn local_scope_ignores_library_fields_and_reports_absolute_offset() -> TestResult {
    let a = cell(b"LOCAL", Some(0), &[]);
    let prefix = cell(b"X", None, &[]);
    let (left, lr) = library(&header(), &[prefix, a.clone()]);
    let other_header = changed(&header(), ascii(Kind::LibraryName, b"OTHER LIBRARY"));
    let (right, rr) = library(&other_header, &[a]);
    assert_eq!(library_report(&left, &right).status(), RecordStatus::Different);
    for (a, x, b, y) in [(&left, lr[1], &right, rr[0]), (&right, rr[0], &left, lr[1])] {
        let report = compare_record(
            Input::Slice(a),
            Input::Slice(b),
            RecordScope::Structure { left: x, right: y },
            None,
            LIMITS,
        )?;
        assert_eq!(report.status(), RecordStatus::Equivalent);
    }
    let (right, rr) = library(&other_header, &[cell(b"LOCAL", None, &[])]);
    let report = compare_record(
        Input::Slice(&left),
        Input::Slice(&right),
        RecordScope::Structure { left: lr[1], right: rr[0] },
        None,
        LIMITS,
    )?;
    let difference = report.difference.as_ref().unwrap();
    assert_eq!(difference.field, Kind::StructureClass);
    let class = difference.left.as_ref().unwrap();
    assert_eq!(class.value, FieldValue::Integer(0));
    assert!(class.offset > lr[1].start);
    assert_eq!(left[usize::try_from(class.offset)? + 2], Kind::StructureClass as u8);
    assert!(difference.right.is_none());
    let mut evidence = String::new();
    report.write_json(&mut evidence)?;
    record_equal!("compare/record-local.json", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn multiset_cancellation_preserves_multiplicity_and_locates_the_changed_field() -> TestResult {
    let a = element(Kind::Node, &[short(Kind::Layer, 1), short(Kind::NodeType, 2), xy(&[[0, 1]])]);
    let b = changed(&a, xy(&[[1, 1]]));
    let left = library(&header(), &[cell(b"TOP", None, &[a.clone(), b.clone(), a.clone()])]).0;
    let right = library(&header(), &[cell(b"TOP", None, &[b.clone(), a.clone(), b.clone()])]).0;
    let missing = library(&header(), &[cell(b"TOP", None, &[b, a])]).0;
    let mut evidence = String::new();
    assert_change("one occurrence changes", &left, &right, Kind::Xy, &mut evidence)?;
    assert_change("one occurrence missing", &left, &missing, Kind::Node, &mut evidence)?;
    record_equal!("compare/record-multiplicity.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn a_library_with_no_top_structure_still_has_record_equivalence() -> TestResult {
    let sref =
        |target: &[u8]| element(Kind::SRef, &[ascii(Kind::ReferenceName, target), xy(&[[0, 0]])]);
    let x = cell(b"X", None, &[sref(b"Y")]);
    let y = cell(b"Y", None, &[sref(b"X")]);
    let a = library(&header(), &[x.clone(), y.clone()]).0;
    let b = library(&header(), &[y, x]).0;
    assert_eq!(library_report(&a, &b).status(), RecordStatus::Equivalent);
    Ok(())
}
