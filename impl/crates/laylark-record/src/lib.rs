//! Evaluation record segments, generation graph, and source provenance (I-06).

#![forbid(unsafe_code)]

pub mod blob;
mod bounds;
pub mod cache;
pub mod chunks;
pub mod display;
mod gds;
pub mod graph;
mod page;
pub mod prov;
mod segment;
pub mod sidecar;
pub mod spill;
mod wire;

use std::{fmt, io};

pub use bounds::{Bounds, LayerBounds};
pub use gds::{CompactElement, Layer, PathEnds, Point, Transform};

/// Inspect raw GDS element bytes and classify shape-only bounds (excluding `TEXT` and references):
/// - `Ok(None)`: `TEXT`, `SREF`, or `AREF` (not a drawable shape),
/// - `Ok(Some(Some(lb)))`: shape with exact [`LayerBounds`],
/// - `Ok(Some(None))`: uncullable shape whose bounds could not be computed (`Extent::Unknown`).
pub fn gds_element_shape_bounds(bytes: &[u8]) -> Result<Option<Option<LayerBounds>>> {
    let elem = gds::GdsElement::read(bytes)?;
    if elem.reference() || elem.is_text() {
        return Ok(None);
    }
    Ok(Some(elem.bounds()))
}
pub use page::{
    ElementData, ElementView, PAGE_SIZE, Page, PageLayerStats, PageSummary, SimpleElement,
    VerifiedElement, VerifiedElementData, VerifiedPage,
};
pub use segment::{
    ElementAppender, PageEntry, SealedSlice, Segment, SegmentBuilder, SegmentScratch, SegmentTables,
};

/// A BLAKE3 address of encoded bytes, independent of the host's word size.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Errors at the record boundary. W04 supplies GDS validation and language diagnostics.
#[derive(Debug)]
pub enum RecordError {
    Gds(&'static str),
    Format(&'static str),
    Limit,
    /// A contiguous buffer cannot be represented or reserved on this platform.
    Capacity,
    HashMismatch {
        expected: Hash,
        actual: Hash,
    },
    MissingBlob(Hash),
    RerunMismatch,
    FailedBuilder,
    Io(io::Error),
}

impl fmt::Display for RecordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gds(detail) => write!(formatter, "invalid GDS element: {detail}"),
            Self::Format(detail) => write!(formatter, "invalid record: {detail}"),
            Self::Limit => {
                formatter.write_str("record size exceeds the configured or format limit")
            }
            Self::Capacity => formatter.write_str("record buffer exceeds available capacity"),
            Self::HashMismatch { expected, actual } => {
                write!(
                    formatter,
                    "segment content hash mismatch: expected {expected}, got {actual}"
                )
            }
            Self::MissingBlob(hash) => write!(formatter, "missing segment blob {hash}"),
            Self::RerunMismatch => formatter.write_str("rerun differs from the original record"),
            Self::FailedBuilder => {
                formatter.write_str("segment builder stopped after a sink error")
            }
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for RecordError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for RecordError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T> = std::result::Result<T, RecordError>;

fn verify_hash(expected: Hash, bytes: &[u8]) -> Result<()> {
    let actual = Hash::of(bytes);
    if actual != expected {
        return Err(RecordError::HashMismatch { expected, actual });
    }
    Ok(())
}
