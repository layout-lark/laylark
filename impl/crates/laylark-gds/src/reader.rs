//! Low-level record framing and strict GDS validation, independent of the writer.

use std::{io, sync::Arc};

use crate::{
    ByteRange, CompatWarnings, ReadPolicy, Result, error::invalid, record::Record, units::Units,
    validate::Grammar,
};

mod frame;
mod index;
mod segment;

use frame::Frames;

pub use crate::record::{ElementPosition, Scope};
pub use crate::{CompatWarnings as ReaderCompatWarnings, ReadPolicy as ReaderPolicy};
pub use index::{
    index_library, index_library_with_policy, index_library_with_window, validate_references,
};
pub use segment::{ImportedSegment, read_segment, read_segment_with_policy};

/// Default sequential framing window (64 KiB).
pub const DEFAULT_WINDOW_BYTES: usize = frame::DEFAULT_WINDOW;
/// Recommended sequential framing window for large-file library indexing (4 MiB).
pub const LARGE_WINDOW_BYTES: usize = 4 << 20;

/// A stable byte snapshot supplied by the caller. Independent readers can share it.
pub trait ByteSource: Sync {
    /// Read up to `buffer.len()` bytes from the absolute offset. Zero means EOF.
    /// A short read with nonzero length can be followed by another read.
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize>;
}

/// Both input forms address the original stream from byte zero.
#[derive(Clone, Copy)]
pub enum Input<'a> {
    Slice(&'a [u8]),
    Source(&'a dyn ByteSource),
}

/// Counters applied before accepting bytes, records, or structures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadLimits {
    pub max_bytes: u64,
    pub max_records: u64,
    pub max_structures: u64,
    pub max_record_bytes: u16,
    pub max_reference_depth: u64,
}

/// Records retain their position in the input and in the enclosing structure or element.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Event<'a> {
    Record {
        record: Record<'a>,
        structure_offset: Option<u64>,
        element: Option<ElementPosition>,
    },
    /// Zero padding following a complete `ENDLIB`, delivered in bounded chunks.
    Padding {
        offset: u64,
        bytes: &'a [u8],
    },
}

/// Frames exactly a caller-supplied range of records, including unknown codes and types.
/// The caller supplies the range without any GDS block padding.
pub struct RawReader<'a> {
    frames: Frames<'a>,
    failed: bool,
}

impl<'a> RawReader<'a> {
    pub fn new(input: Input<'a>, range: ByteRange, limits: ReadLimits) -> Self {
        Self { frames: Frames::new(input, Some(range), limits), failed: false }
    }

    /// Construct a `RawReader` reusing an existing framing buffer and custom window cap.
    pub fn with_buffer(
        input: Input<'a>,
        range: ByteRange,
        limits: ReadLimits,
        buffer: Vec<u8>,
        window_bytes: usize,
    ) -> Self {
        Self {
            frames: Frames::with_window(input, Some(range), limits, buffer, window_bytes),
            failed: false,
        }
    }

    /// Reclaim the internal framing buffer so a persistent worker can reuse it across structures.
    pub fn into_buffer(self) -> Vec<u8> {
        self.frames.into_window()
    }

    /// Lends one record at a time. Framing does not validate its type or semantics.
    pub fn next_record(&mut self) -> Result<Option<Record<'_>>> {
        if self.failed {
            return Ok(None);
        }
        let result = self.frames.next();
        self.failed = result.is_err();
        result
    }
}

/// Checks library, structure, and element grammar as it lends records in stream order.
pub struct Reader<'a> {
    frames: Frames<'a>,
    grammar: Grammar,
    failed: bool,
}

impl<'a> Reader<'a> {
    pub fn new(input: Input<'a>, scope: Scope, limits: ReadLimits) -> Self {
        Self::new_with_policy(input, scope, limits, ReadPolicy::Strict)
    }

    pub fn new_with_policy(
        input: Input<'a>,
        scope: Scope,
        limits: ReadLimits,
        policy: ReadPolicy,
    ) -> Self {
        Self::new_with_window(input, scope, limits, policy, DEFAULT_WINDOW_BYTES)
    }

    /// Construct a validating reader with a caller-tuned sequential read window (clamped to >= 64 KiB).
    pub fn new_with_window(
        input: Input<'a>,
        scope: Scope,
        limits: ReadLimits,
        policy: ReadPolicy,
        window_bytes: usize,
    ) -> Self {
        let range = match scope {
            Scope::Library => None,
            Scope::Structure(range) => Some(range),
        };
        Self {
            frames: Frames::with_window(input, range, limits, Vec::new(), window_bytes),
            grammar: Grammar::new_with_policy(scope, limits.max_structures, policy),
            failed: false,
        }
    }

    /// Counts of non-strict constructs accepted under [`ReadPolicy::TapeoutCompat`].
    pub fn warnings(&self) -> CompatWarnings {
        self.grammar.warnings()
    }

    /// Returns `None` after validating the complete scope. Failure ends the scan.
    pub fn next_event(&mut self) -> Result<Option<Event<'_>>> {
        if self.failed || self.grammar.is_done() {
            return Ok(None);
        }
        let result = if self.grammar.is_padding() {
            self.frames
                .padding()
                .map(|item| item.map(|(offset, bytes)| Event::Padding { offset, bytes }))
        } else {
            let offset = self.frames.offset;
            self.frames.next().and_then(|item| {
                let record = item.ok_or_else(|| invalid(offset, "unexpected end of GDS stream"))?;
                let position = self.grammar.read(record)?;
                Ok(Some(Event::Record {
                    record,
                    structure_offset: position.structure_offset,
                    element: position.element,
                }))
            })
        };
        self.failed = result.is_err();
        result
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferenceTarget {
    pub name: Arc<[u8]>,
    pub first_offset: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StructureInfo {
    pub name: Arc<[u8]>,
    pub range: ByteRange,
    /// Distinct `SNAME` targets in first occurrence order.
    pub references: Vec<ReferenceTarget>,
}

/// A validated library's units and structures in stream order, without element payloads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LibraryIndex {
    pub units: Units,
    pub structures: Vec<StructureInfo>,
}
