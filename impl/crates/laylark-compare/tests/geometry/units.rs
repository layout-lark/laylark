use laylark_compare::{
    CompareError, ExitCode, GeometryDifference, PhysicalUnits, compare_geometry,
};
use laylark_gds::units::Units;
use laylark_geom::{GeomContext, GeomLimits};
use laylark_num::Num;
use laylark_testkit::record_equal;

use super::{fixture::*, *};

fn library_with_units(bytes: [u8; 16]) -> Vec<u8> {
    library(&changed(&header(), fixture::bytes(Kind::Units, &bytes)), &[]).0
}

#[test]
fn tool_rounding_variants_identify_the_same_nanometre() -> TestResult {
    let variants: Vec<_> = [0x52, 0x53, 0x54]
        .into_iter()
        .map(|low| {
            let mut raw = UNITS;
            raw[7] = raw[7].wrapping_add(low - 0x52);
            raw[15] = low;
            raw
        })
        .collect();
    let target =
        PhysicalUnits { user_units_per_dbu: Num::ratio(1, 1000)?, dbu_um: Num::ratio(1, 1000)? };
    let mut evidence = String::new();
    for &a in &variants {
        assert_eq!(
            Units::from_bytes(a)?.identified_values()?,
            (target.user_units_per_dbu.clone(), target.dbu_um.clone())
        );
        for &b in &variants {
            let (left, right) = (library_with_units(a), library_with_units(b));
            for explicit in [None, Some(&target)] {
                let report = compare_geometry(
                    Input::Slice(&left),
                    Input::Slice(&right),
                    explicit,
                    LIMITS,
                    &mut GeomContext::new(GeomLimits::default()),
                )?;
                assert!(report.is_equivalent(), "{:?}", report.difference);
                report.write_json(&mut evidence)?;
                evidence.push('\n');
            }
            assert_eq!(library_report(&left, &right).status() == RecordStatus::Equivalent, a == b);
        }
    }
    record_equal!("compare/geometry-units-variants.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn differences_in_either_physical_field_are_reported() -> TestResult {
    let mut evidence = String::new();
    for index in [1, 9] {
        let mut other = UNITS;
        other[index] *= 2;
        for (a, b) in [(UNITS, other), (other, UNITS)] {
            let (left, right) = (library_with_units(a), library_with_units(b));
            let report = compare_geometry(
                Input::Slice(&left),
                Input::Slice(&right),
                None,
                LIMITS,
                &mut GeomContext::new(GeomLimits::default()),
            )?;
            assert_eq!(report.exit_code(), ExitCode::VerificationFailed);
            assert!(matches!(&report.difference, Some(GeometryDifference::Units(units))
                if (units.left.user_units_per_dbu != units.right.user_units_per_dbu) == (index == 1)
                    && (units.left.dbu_um != units.right.dbu_um) == (index == 9)));
            report.write_json(&mut evidence)?;
            evidence.push('\n');
        }
    }
    record_equal!("compare/geometry-units-differences.jsonl", evidence.as_bytes())?;
    Ok(())
}

#[test]
fn supplied_exact_target_has_an_inclusive_relative_bound_on_both_sides() -> TestResult {
    let mut unit = [0; 16];
    let one = [0x41, 0x10, 0, 0, 0, 0, 0, 0];
    unit[..8].copy_from_slice(&one);
    unit[8..].copy_from_slice(&one);
    let a = library_with_units(unit);
    let target = PhysicalUnits { user_units_per_dbu: Num::ONE, dbu_um: Num::from(1_000_000) };
    let mut ctx = GeomContext::new(GeomLimits::default());
    for index in [7, 15] {
        for low in [4, 5] {
            let mut other = unit;
            other[index] = low;
            let b = library_with_units(other);
            for (left, right) in [(&a, &b), (&b, &a)] {
                let report = compare_geometry(
                    Input::Slice(left),
                    Input::Slice(right),
                    Some(&target),
                    LIMITS,
                    &mut ctx,
                )?;
                assert_eq!(report.is_equivalent(), low == 4, "{index}, {low}");
            }
        }
    }
    let bad = PhysicalUnits { user_units_per_dbu: Num::ZERO, ..target };
    assert!(matches!(
        compare_geometry(Input::Slice(&a), Input::Slice(&a), Some(&bad), LIMITS, &mut ctx),
        Err(CompareError::InvalidUnitTarget)
    ));
    Ok(())
}
