use laylark_compare::{
    CompareError, ExitCode, FlatLimits, FlatReport, FlatStatus, RootPair, Side, UncomparedReason,
    compare_flat,
};
use laylark_geom::{GeomContext, GeomLimits};
use laylark_testkit::record_equal;

use super::{fixture::*, *};

const FLAT: FlatLimits = FlatLimits { record: LIMITS, max_instances: 16, max_depth: 4 };

fn reference(target: &[u8], unsupported: Option<Wire>) -> Vec<Wire> {
    let mut fields = vec![ascii(Kind::ReferenceName, target), short(Kind::Transform, 0)];
    if let Some(field) = unsupported {
        if field.0 == Kind::Transform {
            fields[1] = field;
        } else {
            fields.push(field);
        }
    }
    fields.push(xy(&[[0, 0]]));
    element(Kind::SRef, &fields)
}

fn compare(
    left: &[u8],
    right: &[u8],
    limits: FlatLimits,
    geom: GeomLimits,
) -> Result<FlatReport, CompareError> {
    compare_flat(
        Input::Slice(left),
        Input::Slice(right),
        Some(RootPair { left: b"TOP", right: b"TOP" }),
        limits,
        &mut GeomContext::new(geom),
    )
}

#[test]
fn dangling_and_cyclic_references_below_opaque_placements_are_invalid() -> TestResult {
    let valid = library(&header(), &[cell(b"TOP", None, &[])]).0;
    for (target, expected) in
        [(&b"MISSING"[..], "target is absent"), (&b"TOP"[..], "cycle on the active placement path")]
    {
        let (wire, ranges) = library(
            &header(),
            &[
                cell(b"TOP", None, &[reference(b"MID", Some(small_real(Kind::Angle, 1)))]),
                cell(b"MID", None, &[reference(target, None)]),
            ],
        );
        for side in [Side::Left, Side::Right] {
            let (left, right) = if side == Side::Left { (&wire, &valid) } else { (&valid, &wire) };
            let error = compare(left, right, FLAT, GeomLimits::default()).unwrap_err();
            assert_eq!(error.exit_code(), ExitCode::Invalid);
            let CompareError::FlatReference { side: actual_side, offset, target: name, reason } =
                error
            else {
                panic!("expected a reference diagnostic");
            };
            assert_eq!(side, actual_side);
            assert_eq!(reason, expected);
            assert_eq!(name.as_ref(), target);
            assert!((ranges[1].start..ranges[1].end).contains(&offset));
            assert_eq!(wire[usize::try_from(offset)? + 2], Kind::ReferenceName as u8);
        }
    }
    Ok(())
}

#[test]
fn reachable_unsupported_sites_are_reported_once_and_graph_work_is_bounded() -> TestResult {
    let opaque = reference(b"MID", Some(small_real(Kind::Angle, 1)));
    let wire = library(
        &header(),
        &[
            cell(b"TOP", None, &[opaque.clone(), opaque]),
            cell(b"MID", None, &[reference(b"LEAF", Some(short(Kind::Transform, 2)))]),
            cell(b"LEAF", None, &[]),
            cell(b"UNREACHABLE", None, &[reference(b"MISSING", None)]),
        ],
    )
    .0;
    let limits = FlatLimits { max_instances: 0, ..FLAT };
    let report = compare(&wire, &wire, limits, GeomLimits::default())?;
    assert_eq!(report.status(), FlatStatus::Uncompared);
    assert_eq!(report.exit_code(), ExitCode::VerificationFailed);
    assert_eq!(report.uncompared.len(), 6);
    for (sites, side) in report.uncompared.chunks_exact(3).zip([Side::Left, Side::Right]) {
        assert!(sites.iter().all(|site| site.side == side));
        assert!(sites.windows(2).all(|pair| pair[0].offset < pair[1].offset));
        assert_eq!(sites[0].reason, UncomparedReason::NonOrthogonalRotation);
        assert_eq!(sites[1].reason, UncomparedReason::NonOrthogonalRotation);
        assert_eq!(sites[2].reason, UncomparedReason::AbsoluteTransform);
        assert_eq!(sites[2].structure.as_ref(), b"MID");
    }
    let mut evidence = String::new();
    report.write_json(&mut evidence)?;
    record_equal!("compare/flat-opaque-graph.json", evidence.as_bytes())?;

    let error =
        compare(&wire, &wire, limits, GeomLimits { work: 1, ..GeomLimits::default() }).unwrap_err();
    assert_eq!(error.exit_code(), ExitCode::ResourceAbort);
    assert!(
        matches!(error, CompareError::Geometry { structure, .. } if structure.as_ref() == b"MID")
    );
    Ok(())
}

#[test]
fn reusing_a_completed_subtree_charges_its_depth_on_the_longer_path() -> TestResult {
    let wire = library(
        &header(),
        &[
            cell(
                b"TOP",
                None,
                &[
                    reference(b"SHARED", None),
                    reference(b"BRANCH", Some(small_real(Kind::Angle, 1))),
                ],
            ),
            cell(b"SHARED", None, &[reference(b"LEAF", None)]),
            cell(b"BRANCH", None, &[reference(b"SHARED", None)]),
            cell(b"LEAF", None, &[]),
        ],
    )
    .0;
    let geom = GeomLimits::default();
    assert_eq!(
        compare(&wire, &wire, FlatLimits { max_depth: 3, ..FLAT }, geom)?.status(),
        FlatStatus::Uncompared
    );
    let error = compare(&wire, &wire, FlatLimits { max_depth: 2, ..FLAT }, geom).unwrap_err();
    assert_eq!(error.exit_code(), ExitCode::ResourceAbort);
    assert!(matches!(error, CompareError::ExpansionLimit { resource: "depth", .. }));
    Ok(())
}
