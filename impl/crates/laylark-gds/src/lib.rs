//! Lossless GDS record views, a streaming reader, a per-structure writer, and exact units.
//! See interface I-03 and spec chapters 10 and 12.

#![forbid(unsafe_code)]

mod error;
pub mod reader;
pub mod real8;
pub mod record;
pub mod units;
mod validate;
pub mod writer;

pub use error::{GdsError, LimitKind, Result};

/// Validation strictness for GDS streams.
///
/// [`ReadPolicy::Strict`] enforces the full normalized GDS specification and remains the default
/// for validators, writers, and `gds_file` imports. [`ReadPolicy::TapeoutCompat`] adds a narrow,
/// lossless whitelist for commercial tapeout GDS files opened for read-only viewing and rendering.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ReadPolicy {
    #[default]
    Strict,
    TapeoutCompat,
}

/// Counts of non-strict constructs accepted under [`ReadPolicy::TapeoutCompat`].
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct CompatWarnings {
    pub non_normalized_zero_real8: u64,
    pub zero_text_mag: u64,
}

/// A half-open byte interval in the original GDS stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}
