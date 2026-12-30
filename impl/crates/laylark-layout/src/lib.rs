//! Exact layout placement, hierarchy and assembly (I-08, spec chapters 7–13).
//! W15 supplies bound values, the generation context and a page sink.

#![forbid(unsafe_code)]

mod assembly;
mod budget;
mod cell;
mod error;
mod grid;
mod instance;
mod layer;
mod output;
mod pending;
mod pin;
mod read;
mod store;
mod virtual_flatten;
mod wire;

pub use assembly::{Assembly, Root};
pub use budget::Charge;
use budget::{Budget, reserve};
pub use instance::{Anchor, Array, Instance, InstanceRef, PlacementId, Pose, Reference};
pub use read::{Label, Readback, Window};
pub use store::ReadContext;

pub use cell::external::{
    ExternalIdentity, ExternalSnapshot, ExternalSource, MountOptions, Mounted,
};
pub use cell::{
    CellBuilder, CellInfo, CellSource, ContentEnvelope, CopyOrigin, Coverage, Cut, CutDetail,
    DefinitionRoot, Event, EventKind, EventRun, FrozenCell, Limits, Usage,
};
pub use error::{LayoutError, Result};
pub use grid::{Grid, UnitSpec};
pub use layer::{Layer, LayerKind};
pub use output::write_leaves;
pub use pin::{Direction, Pin, PinUse, Shape};
pub use virtual_flatten::{VirtualFlattenInstance, VirtualFlattenSpan, VirtualFlattenSpecial};
