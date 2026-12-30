//! Low-level record framing and strict GDS validation, independent of the writer.

use std::{io, sync::Arc};

use crate::{
    ByteRange, CompatWarnings, ReadPolicy, Result, error::invalid, record::Record, units::Units,
    validate::Grammar,
};

mod external;
mod frame;
mod index;
mod segment;

use frame::Frames;

pub use crate::record::{ElementPosition, Scope};
pub use crate::{CompatWarnings as ReaderCompatWarnings, ReadPolicy as ReaderPolicy};
pub use external::{
    ExternalComplexElem, ExternalLayerStats, ExternalLibraryIndex, ExternalRefSummary,
    ExternalStructureSummary, KIND_BOUNDARY, KIND_BOX, KIND_NODE, KIND_PATH, KIND_TEXT,
    index_external_library, index_external_library_with_charge, validate_external_references,
};
pub use index::{
    index_library, index_library_with_options, index_library_with_policy,
    index_library_with_window, validate_references,
};
pub use segment::{ImportedSegment, read_segment, read_segment_with_policy};

/// Default sequential framing window (64 KiB).
pub const DEFAULT_WINDOW_BYTES: usize = frame::DEFAULT_WINDOW;
/// Recommended sequential framing window for large-file library indexing (4 MiB).
pub const LARGE_WINDOW_BYTES: usize = 4 << 20;
/// Default minimum structure size (16 MiB) before Pass-1 records deterministic post-`ENDEL`
/// split offsets for parallel intra-structure Pass-2 page encoding.
pub const DEFAULT_SPLIT_THRESHOLD_BYTES: u64 = 16 << 20;
/// Default target slice stride (4 MiB) between intra-structure split offsets.
pub const DEFAULT_SPLIT_STRIDE_BYTES: u64 = 4 << 20;
/// Cap on pre-collected distinct `SNAME` targets per giant structure before falling back
/// to single-worker scanning.
pub const MAX_PRECOLLECTED_NAMES: usize = 4096;
/// Cap on pre-collected distinct `TEXT` strings per giant structure before falling back
/// to single-worker scanning.
pub const MAX_PRECOLLECTED_STRINGS: usize = 4096;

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

pub(super) enum SkimEvent<'a> {
    SRef { at: u64, end_offset: u64, name: &'a [u8] },
    Element { end_offset: u64, layer: (u16, u16), text: Option<&'a [u8]> },
}

pub(super) enum ExternalSkimEvent<'a> {
    Boundary {
        opener_offset: u64,
        dtype_offset: u64,
        end_offset: u64,
        layer: (u16, u16),
        xy_payload: &'a [u8],
    },
    Box {
        opener_offset: u64,
        dtype_offset: u64,
        layer: (u16, u16),
        xy_payload: &'a [u8],
    },
    Text {
        opener_offset: u64,
        dtype_offset: u64,
        layer: (u16, u16),
    },
    Path {
        opener_offset: u64,
        dtype_offset: u64,
        end_offset: u64,
        layer: (u16, u16),
        pathtype: Option<i16>,
        width: Option<i32>,
        xy_payload: &'a [u8],
    },
    SRef {
        opener_offset: u64,
        sname_offset: u64,
        end_offset: u64,
        name: &'a [u8],
        strans: u16,
        origin: [i32; 2],
    },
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

    /// Fast Pass-1 burst skim over canonical elements inside `State::StructureBody`.
    ///
    /// Directly validates framing, record limits, data types, payload sizes, point bounds,
    /// closure (`BOUNDARY`), rectangle geometry (`BOX`), `PATHTYPE 0..=2`, and `STRANS`
    /// reserved bits on the resident window slice, invoking `on_sref(offset, name)` for
    /// canonical `SREF` elements without `MAG`/`ANGLE` and `on_element(end_offset, layer, text)`
    /// after every canonical element so callers can record deterministic post-`ENDEL` split
    /// boundaries and first-occurrence dictionaries with zero extra I/O. Any non-canonical
    /// element, property, `MAG`/`ANGLE` (`ReadPolicy` sensitive), `ENDSTR`, limit boundary, or
    /// window-edge record stops the burst immediately so the exact full `Grammar` validates it
    /// and produces bit-identical diagnostics, byte offsets, and `CompatWarnings`.
    pub(super) fn skim_structure_elements<F>(&mut self, mut on_event: F) -> Result<()>
    where
        F: FnMut(SkimEvent<'_>) -> Result<()>,
    {
        if self.failed || !self.grammar.in_structure_body() {
            return Ok(());
        }
        // Keep enough lookahead for the maximum single GDS record (65_534B) plus header/trailer,
        // without exceeding half the active window (avoids redundant shifts on 64 KiB windows).
        const MIN_LOOKAHEAD: usize = 65_568;
        let lookahead = MIN_LOOKAHEAD.min(self.frames.window_size() / 2).max(128);
        loop {
            if self.frames.remaining_slice().len() < lookahead {
                self.frames.ensure_buffered(lookahead)?;
            }
            let buf = self.frames.remaining_slice();
            let (mut byte_credit, mut rec_credit, max_rec) = self.frames.remaining_limits();
            if buf.len() < 4 || max_rec < 12 {
                return Ok(());
            }
            let base_offset = self.frames.offset;
            let mut pos = 0usize;
            let mut recs = 0u64;
            let mut elems = 0u64;
            let mut sref_err: Option<crate::GdsError> = None;

            while pos + 4 <= buf.len() {
                let b = &buf[pos..];
                let head = [b[0], b[1], b[2], b[3]];
                match head {
                    // Canonical BOUNDARY: BOUNDARY(4) + LAYER(6) + DATATYPE(6) + XY(4+8N) + ENDEL(4)
                    [0x00, 0x04, 0x08, 0x00] => {
                        if b.len() < 24
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x0e, 0x02]
                            || b[18] != 0x10
                            || b[19] != 0x03
                        {
                            break;
                        }
                        let xy_len = usize::from(u16::from_be_bytes([b[16], b[17]]));
                        if xy_len < 36 || xy_len > max_rec || !(xy_len - 4).is_multiple_of(8) {
                            break;
                        }
                        let total = 16 + xy_len + 4;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < 5
                            || b[16 + xy_len..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        // Closed boundary check: first point (8B) == last point (8B).
                        if b[20..28] != b[16 + xy_len - 8..16 + xy_len] {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= 5;
                        recs += 5;
                        elems += 1;
                        on_event(SkimEvent::Element {
                            end_offset: base_offset + pos as u64,
                            layer,
                            text: None,
                        })?;
                    }
                    // Canonical PATH: PATH(4) + LAYER(6) + DATATYPE(6) + [PATHTYPE 0..=2 (6)]
                    //                 + [WIDTH (8)] + XY(4+8N, N>=2) + ENDEL(4)
                    [0x00, 0x04, 0x09, 0x00] => {
                        if b.len() < 24
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x0e, 0x02]
                        {
                            break;
                        }
                        let mut cur = 16usize;
                        let mut elem_recs = 5u64;
                        // Optional PATHTYPE (0, 1, or 2; PATHTYPE 4 has extensions -> slow path).
                        if cur + 6 <= b.len() && b[cur..cur + 4] == [0x00, 0x06, 0x21, 0x02] {
                            let pt = i16::from_be_bytes([b[cur + 4], b[cur + 5]]);
                            if !(0..=2).contains(&pt) {
                                break;
                            }
                            cur += 6;
                            elem_recs += 1;
                        }
                        // Optional WIDTH (8B).
                        if cur + 8 <= b.len() && b[cur..cur + 4] == [0x00, 0x08, 0x0f, 0x03] {
                            cur += 8;
                            elem_recs += 1;
                        }
                        if cur + 4 > b.len() || b[cur + 2] != 0x10 || b[cur + 3] != 0x03 {
                            break;
                        }
                        let xy_len = usize::from(u16::from_be_bytes([b[cur], b[cur + 1]]));
                        if xy_len < 20 || xy_len > max_rec || !(xy_len - 4).is_multiple_of(8) {
                            break;
                        }
                        let total = cur + xy_len + 4;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < elem_recs
                            || b[cur + xy_len..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= elem_recs;
                        recs += elem_recs;
                        elems += 1;
                        on_event(SkimEvent::Element {
                            end_offset: base_offset + pos as u64,
                            layer,
                            text: None,
                        })?;
                    }
                    // Canonical SREF (no MAG/ANGLE):
                    // SREF(4) + SNAME(4+2K) + [STRANS(6, valid bits)] + XY(12) + ENDEL(4)
                    [0x00, 0x04, 0x0a, 0x00] => {
                        if b.len() < 8 || b[6] != 0x12 || b[7] != 0x06 {
                            break;
                        }
                        let sname_len = usize::from(u16::from_be_bytes([b[4], b[5]]));
                        if sname_len < 4 || !sname_len.is_multiple_of(2) || sname_len > max_rec {
                            break;
                        }
                        let mut cur = 4 + sname_len;
                        let mut elem_recs = 4u64;
                        if cur + 6 <= b.len() && b[cur..cur + 4] == [0x00, 0x06, 0x1a, 0x01] {
                            let flags = u16::from_be_bytes([b[cur + 4], b[cur + 5]]);
                            if flags & !0x8006 != 0 {
                                break;
                            }
                            cur += 6;
                            elem_recs += 1;
                        }
                        // Next record MUST be 1-point XY(12) followed immediately by ENDEL(4).
                        // Any MAG (0x1b), ANGLE (0x1c), or PROPATTR falls back to Grammar.
                        let total = cur + 16;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < elem_recs
                            || b[cur..cur + 4] != [0x00, 0x0c, 0x10, 0x03]
                            || b[cur + 12..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let raw_name = &b[8..4 + sname_len];
                        let logical_name = raw_name.strip_suffix(&[0]).unwrap_or(raw_name);
                        let sname_offset = base_offset + pos as u64 + 4;
                        let end_offset = base_offset + (pos + total) as u64;
                        if let Err(err) = on_event(SkimEvent::SRef {
                            at: sname_offset,
                            end_offset,
                            name: logical_name,
                        }) {
                            sref_err = Some(err);
                            break;
                        }
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= elem_recs;
                        recs += elem_recs;
                        elems += 1;
                    }
                    // Canonical plain TEXT (no PRESENTATION/PATHTYPE/WIDTH/STRANS/MAG/ANGLE):
                    // TEXT(4) + LAYER(6) + TEXTTYPE(6) + XY(12) + STRING(4+2K) + ENDEL(4)
                    [0x00, 0x04, 0x0c, 0x00] => {
                        if b.len() < 32
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x16, 0x02]
                            || b[16..20] != [0x00, 0x0c, 0x10, 0x03]
                            || b[30] != 0x19
                            || b[31] != 0x06
                        {
                            break;
                        }
                        let str_len = usize::from(u16::from_be_bytes([b[28], b[29]]));
                        if str_len < 4 || !str_len.is_multiple_of(2) || str_len > max_rec {
                            break;
                        }
                        let total = 28 + str_len + 4;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < 6
                            || b[28 + str_len..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        let raw_str = &b[32..28 + str_len];
                        let logical_str = raw_str.strip_suffix(&[0]).unwrap_or(raw_str);
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= 6;
                        recs += 6;
                        elems += 1;
                        on_event(SkimEvent::Element {
                            end_offset: base_offset + pos as u64,
                            layer,
                            text: Some(logical_str),
                        })?;
                    }
                    // Canonical BOX: BOX(4) + LAYER(6) + BOXTYPE(6) + XY(44, closed rect) + ENDEL(4)
                    [0x00, 0x04, 0x2d, 0x00] => {
                        let total = 64usize;
                        if b.len() < total
                            || max_rec < 44
                            || (total as u64) > byte_credit
                            || rec_credit < 5
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x2e, 0x02]
                            || b[16..20] != [0x00, 0x2c, 0x10, 0x03]
                            || b[60..64] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let pts = b[20..60].as_chunks::<8>().0;
                        if !is_raw_box_rect(pts) {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= 5;
                        recs += 5;
                        elems += 1;
                        on_event(SkimEvent::Element {
                            end_offset: base_offset + pos as u64,
                            layer,
                            text: None,
                        })?;
                    }
                    _ => break,
                }
            }

            if pos > 0 {
                self.frames.advance_skimmed(pos, recs)?;
                self.grammar.bump_skimmed_elements(elems);
            }
            if let Some(err) = sref_err {
                self.failed = true;
                return Err(err);
            }
            // If we stopped near the window boundary (not on a non-fast record), refill once
            // and continue skimming directly without falling back per window edge.
            if pos == 0 || self.frames.remaining_slice().len() >= lookahead {
                return Ok(());
            }
        }
    }

    /// Fast Pass-1 burst skim for Chapter 12 external library indexing.
    ///
    /// Identical strict validation guarantees as [`Self::skim_structure_elements`], while
    /// delivering raw `XY` payloads, `PATHTYPE`/`WIDTH`, and `SREF` transforms directly from
    /// the 4 MiB resident window so the external indexer collects counts, integer bounds,
    /// and reference metadata in one pass at memory bandwidth speed.
    pub(super) fn skim_external_elements<F>(&mut self, mut on_event: F) -> Result<()>
    where
        F: FnMut(ExternalSkimEvent<'_>) -> Result<()>,
    {
        if self.failed || !self.grammar.in_structure_body() {
            return Ok(());
        }
        const MIN_LOOKAHEAD: usize = 65_568;
        let lookahead = MIN_LOOKAHEAD.min(self.frames.window_size() / 2).max(128);
        loop {
            if self.frames.remaining_slice().len() < lookahead {
                self.frames.ensure_buffered(lookahead)?;
            }
            let buf = self.frames.remaining_slice();
            let (mut byte_credit, mut rec_credit, max_rec) = self.frames.remaining_limits();
            if buf.len() < 4 || max_rec < 12 {
                return Ok(());
            }
            let base_offset = self.frames.offset;
            let mut pos = 0usize;
            let mut recs = 0u64;
            let mut elems = 0u64;
            let mut cb_err: Option<crate::GdsError> = None;

            while pos + 4 <= buf.len() {
                let b = &buf[pos..];
                let head = [b[0], b[1], b[2], b[3]];
                let opener_offset = base_offset + pos as u64;
                match head {
                    // Canonical BOUNDARY: BOUNDARY(4) + LAYER(6) + DATATYPE(6) + XY(4+8N) + ENDEL(4)
                    [0x00, 0x04, 0x08, 0x00] => {
                        if b.len() < 24
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x0e, 0x02]
                            || b[18] != 0x10
                            || b[19] != 0x03
                        {
                            break;
                        }
                        let xy_len = usize::from(u16::from_be_bytes([b[16], b[17]]));
                        if xy_len < 36 || xy_len > max_rec || !(xy_len - 4).is_multiple_of(8) {
                            break;
                        }
                        let total = 16 + xy_len + 4;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < 5
                            || b[16 + xy_len..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        if b[20..28] != b[16 + xy_len - 8..16 + xy_len] {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        let end_offset = opener_offset + total as u64;
                        if let Err(err) = on_event(ExternalSkimEvent::Boundary {
                            opener_offset,
                            dtype_offset: opener_offset + 10,
                            end_offset,
                            layer,
                            xy_payload: &b[20..16 + xy_len],
                        }) {
                            cb_err = Some(err);
                            break;
                        }
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= 5;
                        recs += 5;
                        elems += 1;
                    }
                    // Canonical PATH: PATH(4) + LAYER(6) + DATATYPE(6) + [PATHTYPE 0..=2]
                    //                 + [WIDTH] + XY(4+8N, N>=2) + ENDEL(4)
                    [0x00, 0x04, 0x09, 0x00] => {
                        if b.len() < 24
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x0e, 0x02]
                        {
                            break;
                        }
                        let mut cur = 16usize;
                        let mut elem_recs = 5u64;
                        let mut pathtype = None;
                        if cur + 6 <= b.len() && b[cur..cur + 4] == [0x00, 0x06, 0x21, 0x02] {
                            let pt = i16::from_be_bytes([b[cur + 4], b[cur + 5]]);
                            if !(0..=2).contains(&pt) {
                                break;
                            }
                            pathtype = Some(pt);
                            cur += 6;
                            elem_recs += 1;
                        }
                        let mut width = None;
                        if cur + 8 <= b.len() && b[cur..cur + 4] == [0x00, 0x08, 0x0f, 0x03] {
                            width = Some(i32::from_be_bytes([
                                b[cur + 4],
                                b[cur + 5],
                                b[cur + 6],
                                b[cur + 7],
                            ]));
                            cur += 8;
                            elem_recs += 1;
                        }
                        if cur + 4 > b.len() || b[cur + 2] != 0x10 || b[cur + 3] != 0x03 {
                            break;
                        }
                        let xy_len = usize::from(u16::from_be_bytes([b[cur], b[cur + 1]]));
                        if xy_len < 20 || xy_len > max_rec || !(xy_len - 4).is_multiple_of(8) {
                            break;
                        }
                        let total = cur + xy_len + 4;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < elem_recs
                            || b[cur + xy_len..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        let end_offset = opener_offset + total as u64;
                        if let Err(err) = on_event(ExternalSkimEvent::Path {
                            opener_offset,
                            dtype_offset: opener_offset + 10,
                            end_offset,
                            layer,
                            pathtype,
                            width,
                            xy_payload: &b[cur + 4..cur + xy_len],
                        }) {
                            cb_err = Some(err);
                            break;
                        }
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= elem_recs;
                        recs += elem_recs;
                        elems += 1;
                    }
                    // Canonical SREF (no MAG/ANGLE/PROPATTR):
                    // SREF(4) + SNAME(4+2K) + [STRANS(6)] + XY(12) + ENDEL(4)
                    [0x00, 0x04, 0x0a, 0x00] => {
                        if b.len() < 8 || b[6] != 0x12 || b[7] != 0x06 {
                            break;
                        }
                        let sname_len = usize::from(u16::from_be_bytes([b[4], b[5]]));
                        if sname_len < 4 || !sname_len.is_multiple_of(2) || sname_len > max_rec {
                            break;
                        }
                        let mut cur = 4 + sname_len;
                        let mut elem_recs = 4u64;
                        let mut strans = 0u16;
                        if cur + 6 <= b.len() && b[cur..cur + 4] == [0x00, 0x06, 0x1a, 0x01] {
                            let flags = u16::from_be_bytes([b[cur + 4], b[cur + 5]]);
                            if flags & !0x8006 != 0 {
                                break;
                            }
                            strans = flags;
                            cur += 6;
                            elem_recs += 1;
                        }
                        let total = cur + 16;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < elem_recs
                            || b[cur..cur + 4] != [0x00, 0x0c, 0x10, 0x03]
                            || b[cur + 12..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let raw_name = &b[8..4 + sname_len];
                        let logical_name = raw_name.strip_suffix(&[0]).unwrap_or(raw_name);
                        let origin = [
                            i32::from_be_bytes([b[cur + 4], b[cur + 5], b[cur + 6], b[cur + 7]]),
                            i32::from_be_bytes([b[cur + 8], b[cur + 9], b[cur + 10], b[cur + 11]]),
                        ];
                        let end_offset = opener_offset + total as u64;
                        if let Err(err) = on_event(ExternalSkimEvent::SRef {
                            opener_offset,
                            sname_offset: opener_offset + 4,
                            end_offset,
                            name: logical_name,
                            strans,
                            origin,
                        }) {
                            cb_err = Some(err);
                            break;
                        }
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= elem_recs;
                        recs += elem_recs;
                        elems += 1;
                    }
                    // Canonical plain TEXT: TEXT(4) + LAYER(6) + TEXTTYPE(6) + XY(12) + STRING(4+2K) + ENDEL(4)
                    [0x00, 0x04, 0x0c, 0x00] => {
                        if b.len() < 32
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x16, 0x02]
                            || b[16..20] != [0x00, 0x0c, 0x10, 0x03]
                            || b[30] != 0x19
                            || b[31] != 0x06
                        {
                            break;
                        }
                        let str_len = usize::from(u16::from_be_bytes([b[28], b[29]]));
                        if str_len < 4 || !str_len.is_multiple_of(2) || str_len > max_rec {
                            break;
                        }
                        let total = 28 + str_len + 4;
                        if b.len() < total
                            || (total as u64) > byte_credit
                            || rec_credit < 6
                            || b[28 + str_len..total] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        if let Err(err) = on_event(ExternalSkimEvent::Text {
                            opener_offset,
                            dtype_offset: opener_offset + 10,
                            layer,
                        }) {
                            cb_err = Some(err);
                            break;
                        }
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= 6;
                        recs += 6;
                        elems += 1;
                    }
                    // Canonical BOX: BOX(4) + LAYER(6) + BOXTYPE(6) + XY(44, closed rect) + ENDEL(4)
                    [0x00, 0x04, 0x2d, 0x00] => {
                        let total = 64usize;
                        if b.len() < total
                            || max_rec < 44
                            || (total as u64) > byte_credit
                            || rec_credit < 5
                            || b[4..8] != [0x00, 0x06, 0x0d, 0x02]
                            || b[10..14] != [0x00, 0x06, 0x2e, 0x02]
                            || b[16..20] != [0x00, 0x2c, 0x10, 0x03]
                            || b[60..64] != [0x00, 0x04, 0x11, 0x00]
                        {
                            break;
                        }
                        let pts = b[20..60].as_chunks::<8>().0;
                        if !is_raw_box_rect(pts) {
                            break;
                        }
                        let layer =
                            (u16::from_be_bytes([b[8], b[9]]), u16::from_be_bytes([b[14], b[15]]));
                        if let Err(err) = on_event(ExternalSkimEvent::Box {
                            opener_offset,
                            dtype_offset: opener_offset + 10,
                            layer,
                            xy_payload: &b[20..60],
                        }) {
                            cb_err = Some(err);
                            break;
                        }
                        pos += total;
                        byte_credit -= total as u64;
                        rec_credit -= 5;
                        recs += 5;
                        elems += 1;
                    }
                    _ => break,
                }
            }

            if pos > 0 {
                self.frames.advance_skimmed(pos, recs)?;
                self.grammar.bump_skimmed_elements(elems);
            }
            if let Some(err) = cb_err {
                self.failed = true;
                return Err(err);
            }
            if pos == 0 || self.frames.remaining_slice().len() >= lookahead {
                return Ok(());
            }
        }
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
    /// Deterministic post-`ENDEL` byte offsets strictly inside `range` for parallel
    /// intra-structure Pass-2 encoding of giant structures (`>= split_threshold`).
    /// Empty for structures below threshold or exceeding name/string pre-collection caps.
    pub split_offsets: Vec<u64>,
    /// Pre-collected `(layer, datatype/type)` pairs in first-occurrence order when
    /// `split_offsets` is non-empty, allowing slices to encode global W16 layer indices directly.
    pub split_layers: Vec<(u16, u16)>,
    /// Pre-collected distinct `SNAME` payloads in first-occurrence order when
    /// `split_offsets` is non-empty, allowing slices with `SREF`/`AREF` elements to encode
    /// global W16 name dictionary indices directly.
    pub split_names: Vec<Arc<[u8]>>,
    /// Pre-collected distinct `TEXT` `STRING` payloads in first-occurrence order when
    /// `split_offsets` is non-empty.
    pub split_strings: Vec<Arc<[u8]>>,
}

/// A validated library's units and structures in stream order, without element payloads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LibraryIndex {
    pub units: Units,
    pub structures: Vec<StructureInfo>,
}

#[inline]
fn is_raw_box_rect(points: &[[u8; 8]]) -> bool {
    let [a, b, c, d, end] = points else { return false };
    if a != end || a == c || b == d {
        return false;
    }
    let horizontal = |p: &[u8; 8], q: &[u8; 8]| p[4..] == q[4..] && p[..4] != q[..4];
    let vertical = |p: &[u8; 8], q: &[u8; 8]| p[..4] == q[..4] && p[4..] != q[4..];
    (horizontal(a, b) && vertical(b, c) && horizontal(c, d) && vertical(d, a))
        || (vertical(a, b) && horizontal(b, c) && vertical(c, d) && horizontal(d, a))
}
