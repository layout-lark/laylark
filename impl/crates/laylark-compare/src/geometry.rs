pub(crate) mod boundary;
pub(crate) mod report;
pub(crate) mod units;

use laylark_gds::reader::Input;
use laylark_geom::GeomContext;

use crate::{
    CompareError, RecordLimits, Side,
    reader::{self, Budget, IndexScope},
    record::difference,
};
use report::{GeometryDifference, GeometryReport};
pub use units::PhysicalUnits;

/// Compare two complete GDS libraries under spec 19.2.1. Names and references use
/// their original logical bytes. The caller supplies a job-wide geometry context.
///
/// If supplied, an exact target gives both unit fields under §10.2.6 mode 2.
/// Otherwise each library identifies both fields independently under mode 3.
pub fn compare_geometry(
    left: Input<'_>,
    right: Input<'_>,
    target: Option<&PhysicalUnits>,
    limits: RecordLimits,
    ctx: &mut GeomContext,
) -> Result<GeometryReport, CompareError> {
    if target.is_some_and(|u| !u.user_units_per_dbu.is_positive() || !u.dbu_um.is_positive()) {
        return Err(CompareError::InvalidUnitTarget);
    }
    let mut budget = Budget::new(limits.max_model_bytes);
    let a = reader::index(left, IndexScope::Geometry, limits.read, Side::Left, None, &mut budget)?;
    let b =
        reader::index(right, IndexScope::Geometry, limits.read, Side::Right, None, &mut budget)?;
    let first = units::difference(&a.header, &b.header, target)?
        .map(|difference| GeometryDifference::Units(Box::new(difference)))
        .or_else(|| {
            difference::names(&a.structures, &b.structures).map(GeometryDifference::Record)
        });
    if first.is_some() {
        return Ok(GeometryReport { difference: first });
    }

    for ((name, a), (_, b)) in a.structures.into_iter().zip(b.structures) {
        let mut pair_budget = budget;
        let x = reader::structure(left, a.range, limits.read, Side::Left, None, &mut pair_budget)?;
        let y =
            reader::structure(right, b.range, limits.read, Side::Right, None, &mut pair_budget)?;
        let mut groups = boundary::Groups::default();
        let x = groups.classify(name.as_ref(), x, Side::Left, ctx, &mut pair_budget)?;
        let y = groups.classify(name.as_ref(), y, Side::Right, ctx, &mut pair_budget)?;
        if let Some(field) = difference::structure(name.as_ref(), x, y) {
            return Ok(GeometryReport { difference: Some(GeometryDifference::Record(field)) });
        }
        if let Some(area) = groups.difference(name, ctx)? {
            return Ok(GeometryReport {
                difference: Some(GeometryDifference::Boundary(Box::new(area))),
            });
        }
    }
    Ok(GeometryReport { difference: None })
}
