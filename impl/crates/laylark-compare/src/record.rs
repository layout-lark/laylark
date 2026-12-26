pub(crate) mod difference;

use laylark_gds::{
    ByteRange,
    reader::{Input, ReadLimits, Scope},
};

use crate::{
    CompareError, RecordReport, RenameMap, Side,
    reader::{self, Budget, IndexScope},
};

/// Spec 19.2.2's whole-library and final external-structure comparisons.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RecordScope {
    Library,
    /// Absolute ranges from BGNSTR through ENDSTR. The caller supplies structures
    /// after layer mapping, filtering, dbu conversion and any import-time rewriting.
    Structure {
        left: ByteRange,
        right: ByteRange,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordLimits {
    /// Applied independently to the selected scope on each side.
    pub read: ReadLimits,
    /// Inclusive logical byte budget for both indexes and the live structure pair.
    /// Based on payload sizes and fixed charges, independent of host pointer size.
    pub max_model_bytes: u64,
}

/// Compare two immutable GDS snapshots. A completed report is returned only after both
/// selected scopes pass strict validation. Record comparison does not resolve references.
///
/// Rename collisions are checked across the selected left-side definitions. Use the library
/// scope when checking for collisions across a full source library.
pub fn compare_record(
    left: Input<'_>,
    right: Input<'_>,
    scope: RecordScope,
    rename_map: Option<&RenameMap>,
    limits: RecordLimits,
) -> Result<RecordReport, CompareError> {
    let (left_scope, right_scope) = match scope {
        RecordScope::Library => (Scope::Library, Scope::Library),
        RecordScope::Structure { left, right } => (Scope::Structure(left), Scope::Structure(right)),
    };
    let mut budget = Budget::new(limits.max_model_bytes);
    let a = reader::index(
        left,
        IndexScope::Record(left_scope),
        limits.read,
        Side::Left,
        rename_map,
        &mut budget,
    )?;
    let b = reader::index(
        right,
        IndexScope::Record(right_scope),
        limits.read,
        Side::Right,
        None,
        &mut budget,
    )?;
    let first = difference::fields(a.header, b.header, difference::Location::default())
        .or_else(|| difference::names(&a.structures, &b.structures));

    let difference = match first {
        Some(difference) => Some(difference),
        None => {
            let mut found = None;
            for ((name, a), (_, b)) in a.structures.into_iter().zip(b.structures) {
                let mut pair_budget = budget;
                let x = reader::structure(
                    left,
                    a.range,
                    limits.read,
                    Side::Left,
                    rename_map,
                    &mut pair_budget,
                )?;
                let y = reader::structure(
                    right,
                    b.range,
                    limits.read,
                    Side::Right,
                    None,
                    &mut pair_budget,
                )?;
                found = difference::structure(name.as_ref(), x, y);
                if found.is_some() {
                    break;
                }
            }
            found
        }
    };
    Ok(RecordReport {
        scope,
        rename_map_applied: rename_map.is_some(),
        applied_count: a.applied_count,
        difference,
    })
}
