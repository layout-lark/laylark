use laylark_compare::{CompareError, ExitCode, RenameError, RenameMap};
use laylark_testkit::record_equal;

use super::{fixture::*, *};

fn reference(name: &[u8]) -> Vec<Wire> {
    element(Kind::SRef, &[ascii(Kind::ReferenceName, name), xy(&[[0, 0]])])
}

#[test]
fn rename_is_left_only_simultaneous_and_counts_distinct_hits() -> TestResult {
    let original_name = [0xff];
    let left = library(
        &header(),
        &[
            cell(&original_name, None, &[reference(b"A"), reference(b"A")]),
            cell(b"A", None, &[reference(b"external")]),
        ],
    )
    .0;
    let right = library(
        &header(),
        &[
            cell(b"A", None, &[reference(b"B"), reference(b"B")]),
            cell(b"B", None, &[reference(b"LINK")]),
        ],
    )
    .0;
    let pairs: &[(&[u8], &[u8])] =
        &[(&original_name, b"A"), (b"A", b"B"), (b"external", b"LINK"), (b"unused", b"OTHER")];
    let map = RenameMap::new(pairs.iter().copied())?;
    let compare = |a, b, map| {
        compare_record(Input::Slice(a), Input::Slice(b), RecordScope::Library, map, LIMITS)
    };
    let report = compare(&left, &right, Some(&map))?;
    assert_eq!(report.status(), RecordStatus::Equivalent);
    assert!(report.rename_map_applied);
    assert_eq!(report.applied_count, 3);
    let inverse_inputs = compare(&right, &left, Some(&map)).unwrap_err();
    assert!(matches!(inverse_inputs, CompareError::RenameCollision { .. }));
    let unrenamed = compare(&left, &right, None)?;
    assert!(!unrenamed.rename_map_applied);
    assert_eq!(unrenamed.applied_count, 0);
    assert_eq!(unrenamed.status(), RecordStatus::Different);

    let mut evidence = String::new();
    for result in [report, unrenamed] {
        result.write_json(&mut evidence)?;
        evidence.push('\n');
    }
    assert!(evidence.contains(
        "\"rename_map_applied\":true,\"applied_count\":{\"num\":\"3\",\"den\":\"1\",\"text\":\"3\"}"
    ));
    assert!(evidence.contains("\"bytes_hex\":\"ff\""));
    record_equal!("compare/record-rename.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn local_range_accepts_full_map_and_marks_zero_hits() -> TestResult {
    let (left, ranges) = library(&header(), &[cell(b"TOP", None, &[reference(b"R")])]);
    let (right, other) = library(&header(), &[cell(b"TOP", None, &[reference(b"RENAMED")])]);
    let map = RenameMap::new([(b"R".as_slice(), b"RENAMED".as_slice()), (b"ABSENT", b"OTHER")])?;
    let compare = |input, range, map| {
        compare_record(
            Input::Slice(&left),
            Input::Slice(input),
            RecordScope::Structure { left: ranges[0], right: range },
            Some(map),
            LIMITS,
        )
    };
    let report = compare(&right, other[0], &map)?;
    assert_eq!(report.status(), RecordStatus::Equivalent);
    assert!(report.rename_map_applied);
    assert_eq!(report.applied_count, 1);
    let unused = RenameMap::new([(b"ABSENT", b"OTHER")])?;
    let report = compare(&left, ranges[0], &unused)?;
    assert_eq!(report.status(), RecordStatus::Equivalent);
    assert!(report.rename_map_applied);
    assert_eq!(report.applied_count, 0);
    Ok(())
}

#[test]
fn empty_external_name_matches_definitions_and_references_only() -> TestResult {
    let example = |name: &[u8]| {
        let array = element(
            Kind::ARef,
            &[
                ascii(Kind::ReferenceName, name),
                bytes(Kind::ColumnsRows, &[0, 2, 0, 2]),
                xy(&[[0, 0], [20, 0], [0, 20]]),
            ],
        );
        library(
            &header(),
            &[
                cell(b"TOP", None, &[reference(name), array, reference(b"KEEP")]),
                cell(name, None, &[]),
                cell(b"KEEP", None, &[]),
            ],
        )
    };
    let (left, a) = example(b"");
    let (right, b) = example(b"DEVICE");
    let map = RenameMap::new([(b"", b"DEVICE")])?;
    let compare = |scope, mapping| {
        compare_record(Input::Slice(&left), Input::Slice(&right), scope, mapping, LIMITS)
    };
    assert_eq!(compare(RecordScope::Library, None)?.status(), RecordStatus::Different);
    let mut evidence = String::new();
    for (scope, hits) in [
        (RecordScope::Library, 1),
        (RecordScope::Structure { left: a[0], right: b[0] }, 1),
        (RecordScope::Structure { left: a[1], right: b[1] }, 1),
        (RecordScope::Structure { left: a[2], right: b[2] }, 0),
    ] {
        let report = compare(scope, Some(&map))?;
        assert_eq!(report.status(), RecordStatus::Equivalent);
        assert_eq!(report.applied_count, hits);
        report.write_json(&mut evidence)?;
        evidence.push('\n');
    }
    let collision = RenameMap::new([(b"", b"KEEP")])?;
    assert!(matches!(
        compare(RecordScope::Library, Some(&collision)),
        Err(CompareError::RenameCollision { .. })
    ));
    record_equal!("compare/record-empty-source.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn rename_validation_rejects_illegal_entries_and_collisions_with_unmapped_names() -> TestResult {
    for (pairs, expected) in [
        ([].as_slice(), RenameError::EmptyMap),
        ([(b"".as_slice(), b"".as_slice())].as_slice(), RenameError::InvalidTarget),
        ([(b"".as_slice(), b"B".as_slice()), (b"", b"C")].as_slice(), RenameError::DuplicateSource),
        (
            [(b"".as_slice(), b"B".as_slice()), (b"A", b"B")].as_slice(),
            RenameError::DuplicateTarget,
        ),
        ([(b"A".as_slice(), b"".as_slice())].as_slice(), RenameError::InvalidTarget),
        ([(b"A".as_slice(), b"B.C".as_slice())].as_slice(), RenameError::InvalidTarget),
        (
            [(b"A".as_slice(), b"B".as_slice()), (b"A", b"C")].as_slice(),
            RenameError::DuplicateSource,
        ),
        (
            [(b"A".as_slice(), b"B".as_slice()), (b"C", b"B")].as_slice(),
            RenameError::DuplicateTarget,
        ),
    ] {
        let error = RenameMap::new(pairs.iter().copied()).unwrap_err();
        assert_eq!(error, expected);
        assert_eq!(error.exit_code(), ExitCode::UsageOrHost);
    }
    assert!(matches!(RenameMap::new([(b"A", &[b'_'; 33])]), Err(RenameError::InvalidTarget)));
    let left = library(&header(), &[cell(b"A", None, &[]), cell(b"B", None, &[])]).0;
    let map = RenameMap::new([(b"A", b"B")])?;
    let error = compare_record(
        Input::Slice(&left),
        Input::Slice(&left),
        RecordScope::Library,
        Some(&map),
        LIMITS,
    )
    .unwrap_err();
    assert_eq!(error.exit_code(), ExitCode::UsageOrHost);
    assert!(matches!(error, CompareError::RenameCollision { name, first_offset, offset }
        if name.as_ref() == b"B" && first_offset < offset));
    let swap = RenameMap::new([(b"A", b"B"), (b"B", b"A")])?;
    let report = compare_record(
        Input::Slice(&left),
        Input::Slice(&left),
        RecordScope::Library,
        Some(&swap),
        LIMITS,
    )?;
    assert_eq!(report.status(), RecordStatus::Equivalent);
    assert_eq!(report.applied_count, 2);
    Ok(())
}
