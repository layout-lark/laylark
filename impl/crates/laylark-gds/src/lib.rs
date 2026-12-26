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

/// A half-open byte interval in the original GDS stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}
