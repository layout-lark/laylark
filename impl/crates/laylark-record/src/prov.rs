//! Resident statement sets, default placement origins and results of on-demand reruns.

mod complete;
mod runs;
mod source;

pub use complete::{CompleteEntry, CompleteProvenance, LoopIteration, RerunIdentity};
pub use runs::{
    DefaultBuilder, DefaultProvenance, ElementOrigins, FlattenTrace, NegativeCut, Origin,
    OriginKind, OriginRun, PlaceEvent, SourceHit, follow_flatten,
};
pub use source::{ResidentProvenance, SourcePosition, SourceTables, StatementRange};

pub type FileId = u32;
pub type PositionId = u32;
pub type StackId = u32;
pub type StatementSetId = u32;
