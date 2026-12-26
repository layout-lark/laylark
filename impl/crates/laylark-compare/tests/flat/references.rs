use laylark_compare::{
    CompareError, ExitCode, FlatLimits, FlatStatus, RootPair, UncomparedReason, compare_flat,
};
use laylark_geom::{GeomContext, GeomLimits};
use laylark_testkit::record_equal;

use super::{fixture::*, *};

const FLAT: FlatLimits = FlatLimits { record: LIMITS, max_instances: 16, max_depth: 4 };

fn sref(target: &[u8], extra: &[Wire]) -> Vec<Wire> {
    let mut fields = vec![ascii(Kind::ReferenceName, target)];
    fields.extend_from_slice(extra);
    fields.push(xy(&[[0, 0]]));
    element(Kind::SRef, &fields)
}

#[test]
fn selects_only_unique_or_explicit_roots_and_checks_reachable_graph() -> TestResult {
    let empty = library(&header(), &[]).0;
    let one = library(&header(), &[cell(b"A", None, &[])]).0;
    let many = library(&header(), &[cell(b"A", None, &[]), cell(b"B", None, &[])]).0;
    let cycle = library(
        &header(),
        &[cell(b"A", None, &[sref(b"B", &[])]), cell(b"B", None, &[sref(b"A", &[])])],
    )
    .0;
    let dangling = library(&header(), &[cell(b"A", None, &[sref(b"MISSING", &[])])]).0;
    let compare = |left, right, roots| {
        compare_flat(
            Input::Slice(left),
            Input::Slice(right),
            roots,
            FLAT,
            &mut GeomContext::new(GeomLimits::default()),
        )
    };
    for input in [&empty, &many, &cycle] {
        assert_eq!(compare(input, &one, None).unwrap_err().exit_code(), ExitCode::UsageOrHost);
    }
    let roots = Some(RootPair { left: b"A", right: b"A" });
    assert_eq!(compare(&many, &one, roots)?.status(), FlatStatus::Equivalent);
    let missing = Some(RootPair { left: b"Z", right: b"A" });
    assert!(matches!(compare(&many, &one, missing), Err(CompareError::FlatRoot { .. })));
    for input in [&cycle, &dangling] {
        let error = compare(input, &one, roots).unwrap_err();
        assert!(matches!(error, CompareError::FlatReference { .. }));
        assert_eq!(error.exit_code(), ExitCode::Invalid);
    }
    Ok(())
}

#[test]
fn unsupported_placements_report_uncompared_even_for_equal_files() -> TestResult {
    let mut evidence = String::new();
    for (flags, fields, expected) in [
        (4, vec![], UncomparedReason::AbsoluteTransform),
        (2, vec![], UncomparedReason::AbsoluteTransform),
        (0, vec![small_real(Kind::Magnification, 2)], UncomparedReason::NonUnitScale),
        (0, vec![small_real(Kind::Angle, 1)], UncomparedReason::NonOrthogonalRotation),
    ] {
        let mut extra = vec![short(Kind::Transform, flags)];
        extra.extend(fields);
        let cells = [
            cell(b"TOP", None, &[sref(b"CHILD", &[]), sref(b"CHILD", &[])]),
            cell(b"CHILD", None, &[sref(b"OPAQUE", &extra)]),
            cell(b"OPAQUE", None, &[]),
        ];
        let wire = library(&header(), &cells).0;
        let report = compare_flat(
            Input::Slice(&wire),
            Input::Slice(&wire),
            None,
            FLAT,
            &mut GeomContext::new(GeomLimits::default()),
        )?;
        assert_eq!(report.status(), FlatStatus::Uncompared);
        assert_eq!(report.exit_code(), ExitCode::VerificationFailed);
        assert_eq!(report.uncompared.len(), 2);
        assert!(
            report
                .uncompared
                .iter()
                .all(|item| item.reason == expected && item.target.as_ref() == b"OPAQUE")
        );
        report.write_json(&mut evidence)?;
        evidence.push('\n');
    }
    record_equal!("compare/flat-uncompared.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn expansion_and_model_limits_abort_without_materializing_the_array() -> TestResult {
    let aref = |count: [u8; 4]| {
        element(
            Kind::ARef,
            &[
                ascii(Kind::ReferenceName, b"MID"),
                bytes(Kind::ColumnsRows, &count),
                xy(&[[0, 0], [3, 0], [0, 7]]),
            ],
        )
    };
    let make = |array| {
        library(
            &header(),
            &[
                cell(b"A", None, &[array]),
                cell(b"MID", None, &[sref(b"LEAF", &[])]),
                cell(b"LEAF", None, &[]),
            ],
        )
        .0
    };
    let small = make(aref([0, 3, 0, 1]));
    let huge = make(aref([0x7f, 0xff, 0x7f, 0xff]));
    let compare = |input, limits, geom_limits| {
        compare_flat(
            Input::Slice(input),
            Input::Slice(input),
            None,
            limits,
            &mut GeomContext::new(geom_limits),
        )
    };
    let exact = FlatLimits { max_instances: 6, max_depth: 2, ..FLAT };
    assert_eq!(compare(&small, exact, GeomLimits::default())?.status(), FlatStatus::Equivalent);
    for limits in [
        FlatLimits { max_depth: 1, ..exact },
        FlatLimits { max_instances: 5, ..exact },
        FlatLimits { record: RecordLimits { max_model_bytes: 512, ..LIMITS }, ..exact },
    ] {
        assert_eq!(
            compare(&small, limits, GeomLimits::default()).unwrap_err().exit_code(),
            ExitCode::ResourceAbort
        );
    }
    let error = compare(&huge, exact, GeomLimits { work: 3, ..GeomLimits::default() }).unwrap_err();
    assert!(matches!(error, CompareError::ExpansionLimit { resource: "instances", .. }));
    assert_eq!(
        compare(&small, exact, GeomLimits { work: 0, ..GeomLimits::default() })
            .unwrap_err()
            .exit_code(),
        ExitCode::ResourceAbort
    );
    Ok(())
}

#[test]
fn a_deep_reference_chain_uses_the_explicit_depth_budget() -> TestResult {
    let depth = 2048;
    let mut cells = Vec::new();
    for level in 0..depth {
        let target = format!("S{}", level + 1);
        cells.push(cell(format!("S{level}").as_bytes(), None, &[sref(target.as_bytes(), &[])]));
    }
    cells.push(cell(format!("S{depth}").as_bytes(), None, &[]));
    let wire = library(&header(), &cells).0;
    let record =
        RecordLimits { read: ReadLimits { max_structures: depth + 1, ..LIMITS.read }, ..LIMITS };
    let run = |max_depth| {
        compare_flat(
            Input::Slice(&wire),
            Input::Slice(&wire),
            None,
            FlatLimits { record, max_depth, max_instances: depth },
            &mut GeomContext::new(GeomLimits::default()),
        )
    };
    assert_eq!(run(depth)?.status(), FlatStatus::Equivalent);
    assert!(matches!(run(depth - 1), Err(CompareError::ExpansionLimit { resource: "depth", .. })));
    Ok(())
}
