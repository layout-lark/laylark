use laylark_compare::{FlatDifference, FlatLimits, FlatReport, FlatStatus, compare_flat};
use laylark_gds::real8::Real8;
use laylark_geom::{GeomContext, GeomLimits};
use laylark_num::Num;
use laylark_testkit::record_equal;

use super::{fixture::*, *};

const FLAT: FlatLimits = FlatLimits { record: LIMITS, max_instances: 16, max_depth: 4 };

fn angle(degrees: i32) -> Wire {
    bytes(Kind::Angle, &Real8::encode_exact(&Num::from(degrees)).unwrap().bytes())
}

fn text(plex: Option<i32>, flags: u16, degrees: Option<i32>) -> Vec<Wire> {
    let mut fields = Vec::new();
    if let Some(plex) = plex {
        fields.push(long(Kind::Plex, plex));
    }
    fields.extend([short(Kind::Layer, 7), short(Kind::TextType, 2)]);
    fields.push(short(Kind::Transform, flags));
    fields.extend(degrees.map(angle));
    fields.extend([xy(&[[0, 0]]), ascii(Kind::String, b"label")]);
    element(Kind::Text, &fields)
}

fn compare(left: &[u8], right: &[u8]) -> Result<FlatReport, laylark_compare::CompareError> {
    compare_flat(
        Input::Slice(left),
        Input::Slice(right),
        None,
        FLAT,
        &mut GeomContext::new(GeomLimits::default()),
    )
}

#[test]
fn flat_text_compares_effective_orientation_and_ignores_record_metadata() -> TestResult {
    let base = single(&text(Some(1), 0, Some(45)));
    let mut marked = text(Some(1), 0, Some(45));
    marked.insert(1, short(Kind::ElementFlags, 1));
    let mut record_evidence = String::new();
    let mut flat_evidence = String::new();
    for (wire, field) in [
        (single(&marked), Kind::ElementFlags),
        (single(&text(Some(2), 0, Some(45))), Kind::Plex),
        (single(&text(None, 0, Some(45))), Kind::Plex),
        (single(&text(Some(1), 2, Some(45))), Kind::Transform),
        (single(&text(Some(1), 4, Some(45))), Kind::Transform),
    ] {
        assert_change("flat TEXT metadata", &base, &wire, field, &mut record_evidence)?;
        let report = compare(&base, &wire)?;
        assert_eq!(report.status(), FlatStatus::Equivalent);
        report.write_json(&mut flat_evidence)?;
        flat_evidence.push('\n');
    }
    for (label, field) in [
        (text(Some(1), 0x8000, Some(45)), Kind::Transform),
        (text(Some(1), 0, Some(90)), Kind::Angle),
    ] {
        let report = compare(&base, &single(&label))?;
        assert!(matches!(report.difference, Some(FlatDifference::Record(d)) if d.field == field));
    }
    record_equal!("compare/flat-text-metadata.jsonl", flat_evidence.as_bytes())?;
    Ok(())
}

fn reference(target: &[u8], flags: u16, degrees: Option<i32>) -> Vec<Wire> {
    let mut fields = vec![ascii(Kind::ReferenceName, target), short(Kind::Transform, flags)];
    fields.extend(degrees.map(angle));
    fields.push(xy(&[[0, 0]]));
    element(Kind::SRef, &fields)
}

#[test]
fn absolute_text_angle_is_resolved_before_the_flag_is_discarded() -> TestResult {
    let local = |flags| {
        library(
            &header(),
            &[
                cell(b"TOP", None, &[reference(b"LEAF", 0x8000, Some(90))]),
                cell(b"LEAF", None, &[text(None, flags, Some(10))]),
            ],
        )
        .0
    };
    let direct = single(&text(None, 0x8000, Some(10)));
    assert_eq!(compare(&local(2), &direct)?.status(), FlatStatus::Equivalent);
    assert_eq!(compare(&local(0), &direct)?.status(), FlatStatus::Different);
    Ok(())
}

#[test]
fn flat_text_angle_reports_inherited_and_local_wire_offsets() -> TestResult {
    let mut evidence = String::new();
    for (reference_flags, local_angle, effective) in [(0, None, 90), (0x8000, Some(45), 45)] {
        let (nested, ranges) = library(
            &header(),
            &[
                cell(b"TOP", None, &[reference(b"MID", reference_flags, Some(90))]),
                cell(b"MID", None, &[reference(b"LEAF", 0, None)]),
                cell(b"LEAF", None, &[text(None, 0, local_angle)]),
            ],
        );
        let plain = single(&text(None, reference_flags, Some(180)));
        let equivalent = single(&text(None, reference_flags, Some(effective)));
        assert_eq!(compare(&nested, &equivalent)?.status(), FlatStatus::Equivalent);
        for reverse in [false, true] {
            let report =
                if reverse { compare(&plain, &nested)? } else { compare(&nested, &plain)? };
            let Some(FlatDifference::Record(difference)) = &report.difference else {
                panic!("expected a flat TEXT difference");
            };
            assert_eq!(difference.field, Kind::Angle);
            let (placed, direct) = if reverse {
                (difference.right.as_ref().unwrap(), difference.left.as_ref().unwrap())
            } else {
                (difference.left.as_ref().unwrap(), difference.right.as_ref().unwrap())
            };
            let source = placed.text_orientation.as_ref().expect("inherited ANGLE provenance");
            let inherited = source.reference_angle_offset.expect("reference ANGLE");
            assert!((ranges[0].start..ranges[0].end).contains(&inherited));
            assert_eq!(nested[usize::try_from(inherited)? + 2], Kind::Angle as u8);
            let text_start = placed.element.expect("placed TEXT").offset;
            assert!((ranges[2].start..ranges[2].end).contains(&text_start));
            assert_eq!(nested[usize::try_from(text_start)? + 2], Kind::Text as u8);
            assert_eq!(placed.offset, source.local_offset.unwrap_or(inherited));
            assert_eq!(nested[usize::try_from(placed.offset)? + 2], Kind::Angle as u8);
            assert_eq!(source.local_offset.is_some(), local_angle.is_some());
            assert_eq!(source.reference_reflection_offset.is_some(), reference_flags != 0);
            if let Some(reflection) = source.reference_reflection_offset {
                assert!((ranges[0].start..ranges[0].end).contains(&reflection));
                assert_eq!(nested[usize::try_from(reflection)? + 2], Kind::Transform as u8);
            }
            assert!(direct.text_orientation.is_none());
            assert_eq!(plain[usize::try_from(direct.offset)? + 2], Kind::Angle as u8);
            report.write_json(&mut evidence)?;
            evidence.push('\n');
        }
    }
    assert!(evidence.contains("\"reference_angle_offset\""));
    record_equal!("compare/flat-text-angle-source.jsonl", evidence.as_bytes())?;
    Ok(())
}
