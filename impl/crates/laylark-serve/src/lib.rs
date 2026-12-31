//! Offline loopback transport for one native viewer session.
#![deny(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]

mod auth;
mod check;
mod config;
mod design;
mod entropy;
pub mod envelope;
mod files;
mod gds_design;
mod http;
mod planner;
pub use planner::PhysicalScene;
mod queries;
mod server;
mod session;
mod snapshot;

pub use check::{CheckInput, CheckLevel, OfflineChecker};
pub use config::{DesignOptions, NetlistConstraint};
pub use design::{Design, PreparedDesign, Response};
pub use entropy::secret;
pub use envelope::sha256::{sha256, sha256_hex};
pub use files::{resolve_grant, ui_root};
pub use gds_design::parallel::rgba_reference::*;
pub use gds_design::parallel::viewport_texts::{
    TextSnapshot, ViewportTextItem, ViewportTextReply, ViewportTextRequest, ViewportTextStep,
};
pub use gds_design::parallel::{
    LayerDiagnostics, LayerEvent, LayerJob, LayerOutcome, LayerResult, PartialTile,
};
pub use gds_design::{
    CacheStats, GdsCacheConfig, GdsDesign, GdsOptions, OpenProgress, OpenStage, PreparedGds,
    gds_cache_clear, gds_cache_stats, wait_pending_gds_cache_writes,
};
pub use laylark_eval::{SpillConfig, SpillDiskLimit};
pub use laylark_record::sidecar::Json as ArgumentJson;
pub use laylark_view::query::{CellAction, CellDisplay, ObjectFilter, resolve_cell_action};
pub use queries::{Input as QueryInput, QueryFeed, QuerySource, Recorded, run_source as run_query};
pub use snapshot::EvaluationFailure;

pub use server::{Config, Server};
pub use session::{EntryError, Feed, Scene};
