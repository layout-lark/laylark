//! Re-export shared OS-free physical planner from `laylark-raster`, keeping serve-only
//! HTTP inventory/node_refs helpers local.
pub use laylark_raster::planner::*;

mod inventory;
pub(crate) use inventory::LayoutInventoryExt;
