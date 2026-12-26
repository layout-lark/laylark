use laylark_gds::units::Units;
use laylark_num::Num;

use super::report::UnitDifference;
use crate::{CompareError, FieldValue, Side, model::Field};

/// Exact physical unit fields for geometry comparison.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PhysicalUnits {
    pub user_units_per_dbu: Num,
    pub dbu_um: Num,
}

impl PhysicalUnits {
    fn accepts(&self, measured: &Self) -> bool {
        let factor = Num::from(1_i64 << 50);
        let within =
            |target: &Num, measured: &Num| (&(target - measured).abs() * &factor) <= *target;
        within(&self.user_units_per_dbu, &measured.user_units_per_dbu)
            && within(&self.dbu_um, &measured.dbu_um)
    }
}

pub(super) fn difference(
    left: &[Field],
    right: &[Field],
    target: Option<&PhysicalUnits>,
) -> Result<Option<UnitDifference>, CompareError> {
    let (left, left_offset) = read(left, Side::Left, target.is_some())?;
    let (right, right_offset) = read(right, Side::Right, target.is_some())?;
    let matches = match target {
        Some(target) => target.accepts(&left) && target.accepts(&right),
        None => left == right,
    };
    Ok((!matches).then(|| UnitDifference {
        left,
        left_offset,
        right,
        right_offset,
        target: target.cloned(),
    }))
}

pub(crate) fn read(
    header: &[Field],
    side: Side,
    measured: bool,
) -> Result<(PhysicalUnits, u64), CompareError> {
    let [field] = header else { unreachable!("the strict geometry index retains exactly UNITS") };
    let FieldValue::Bytes(bytes) = &field.value else { unreachable!("UNITS retain wire bytes") };
    let units = Units::from_bytes(bytes.as_ref().try_into().expect("strict UNITS length"))
        .map_err(|source| CompareError::Input { side, source })?;
    let (user_units_per_dbu, dbu_um) = if measured {
        units.values().map(|(user, metres)| (user, &metres * &Num::from(1_000_000)))
    } else {
        units.identified_values()
    }
    .map_err(|source| CompareError::Input { side, source })?;
    Ok((PhysicalUnits { user_units_per_dbu, dbu_um }, field.offset))
}
