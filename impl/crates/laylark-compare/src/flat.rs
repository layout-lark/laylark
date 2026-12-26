mod collect;
mod path_v0;
mod pose;
pub(crate) mod report;
mod walk;

use laylark_gds::reader::Input;
use laylark_geom::GeomContext;

use crate::{
    CompareError, RecordLimits, Side,
    geometry::{boundary::compare_regions, report::AreaDifference, units},
    model::Structure,
    reader::{self, Budget, IndexScope},
    record::difference,
};
use pose::Scale;
use report::{CoordinateUnit, FlatDifference, FlatReport};
use walk::Source;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RootPair<'a> {
    pub left: &'a [u8],
    pub right: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlatLimits {
    /// I-03 limits plus the shared logical storage budget for indexes, loaded
    /// structures, active frames, and the two flattened results.
    pub record: RecordLimits,
    /// Maximum number of placed children per side. The root is free.
    pub max_instances: u64,
    /// Maximum reference edges from either root.
    pub max_depth: u64,
}

/// Compare two selected roots under import-gds §4.2. Without explicit roots each
/// library must have a unique top. The caller owns the cumulative geometry context.
pub fn compare_flat(
    left: Input<'_>,
    right: Input<'_>,
    roots: Option<RootPair<'_>>,
    limits: FlatLimits,
    ctx: &mut GeomContext,
) -> Result<FlatReport, CompareError> {
    let mut budget = Budget::new(limits.record.max_model_bytes);
    let scope = IndexScope::Flat { infer_root: roots.is_none() };
    let a = reader::index(left, scope, limits.record.read, Side::Left, None, &mut budget)?;
    let b = reader::index(right, scope, limits.record.read, Side::Right, None, &mut budget)?;
    let left_root = walk::root(&a, roots.map(|roots| roots.left), Side::Left)?;
    let right_root = walk::root(&b, roots.map(|roots| roots.right), Side::Right)?;
    let (left_units, _) = units::read(&a.header, Side::Left, false)?;
    let (right_units, _) = units::read(&b.header, Side::Right, false)?;
    let (unit, scale_left, scale_right) = if left_units.dbu_um == right_units.dbu_um {
        (CoordinateUnit::Dbu, Scale(None), Scale(None))
    } else {
        (
            CoordinateUnit::Micrometre,
            Scale(Some(left_units.dbu_um)),
            Scale(Some(right_units.dbu_um)),
        )
    };
    let a = walk::flatten(
        Source { input: left, index: &a, scale: &scale_left, limits, side: Side::Left },
        left_root,
        &mut budget,
        ctx,
    )?;
    let b = walk::flatten(
        Source { input: right, index: &b, scale: &scale_right, limits, side: Side::Right },
        right_root,
        &mut budget,
        ctx,
    )?;
    let mut report = FlatReport {
        left_root: left_root.into(),
        right_root: right_root.into(),
        coordinate_unit: unit,
        difference: None,
        uncompared: a.uncompared.into_values().chain(b.uncompared.into_values()).collect(),
    };
    if !report.uncompared.is_empty() {
        return Ok(report);
    }
    let structure = |elements| Structure { class: None, elements };
    if let Some(field) =
        difference::structure(left_root, structure(a.records), structure(b.records))
    {
        report.difference = Some(FlatDifference::Record(field));
        return Ok(report);
    }
    let mut regions: std::collections::BTreeMap<_, _> =
        a.regions.into_iter().map(|(key, regions)| (key, [regions, Vec::new()])).collect();
    for (key, values) in b.regions {
        regions.entry(key).or_default()[1] = values;
    }
    for ((layer, datatype), group) in regions {
        if let Some((bbox, xor)) = compare_regions(ctx, &group).map_err(|source| {
            CompareError::Geometry { structure: left_root.into(), input: None, source }
        })? {
            report.difference = Some(FlatDifference::Area(Box::new(AreaDifference {
                structure: left_root.into(),
                layer,
                datatype,
                properties: Vec::new(),
                bbox,
                xor,
            })));
            break;
        }
    }
    Ok(report)
}
