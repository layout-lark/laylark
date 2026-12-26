//! The one comparator of GDS streams: record, geometry and flat equivalence, shared by `compare`,
//! the conformance runner and `import --verify` (toolchain.md 2.2; spec chapter 19).
//!
//! Geometry and record comparison implement spec 19.2 with independently decoded fields.

#![forbid(unsafe_code)]

mod error;
mod flat;
mod geometry;
mod model;
mod reader;
mod record;
mod rename;
mod report;

pub use error::{CompareError, ExitCode, Side};
pub use flat::report::{
    CoordinateUnit, FlatDifference, FlatReport, FlatStatus, Uncompared, UncomparedReason,
};
pub use flat::{FlatLimits, RootPair, compare_flat};
pub use geometry::report::{
    AreaDifference, AreaProperty, GeometryDifference, GeometryReport, UnitDifference,
};
pub use geometry::{PhysicalUnits, compare_geometry};
pub use model::FieldValue;
pub use record::{RecordLimits, RecordScope, compare_record};
pub use rename::{RenameError, RenameMap};
pub use report::{Difference, Observation, RecordReport, RecordStatus, TextOrientationSource};
