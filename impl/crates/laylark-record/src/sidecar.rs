//! The laylark-record/1 container and its static segment index.

mod companion;
mod container;
mod header;
mod identity;
mod index;
mod json;
mod routes;

pub use companion::{CompanionIndex, CompanionLocation, StoredGraph};
pub use container::{Block, BlockDescriptor, BlockKind, Sidecar, write};
pub use header::{Header, SourceDigest};
pub use identity::{ExportId, IdentityMap, LogicalValue};
pub use index::{ContentIndex, GdsStructure, PackedBlob};
pub use json::Json;
pub use routes::{EventKey, EventRoute, RouteTable, VirtualFlattenRoute};
