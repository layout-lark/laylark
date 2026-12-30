//! Chapter 12 external GDSII mounting, compact `ExternalBody`, and streaming export/readback.
//!
//! All passes share one immutable [`ExternalSnapshot`]. Normal `build` / `deliver` never
//! materializes `Segment` pages into `job.pages` and allocates zero per-element `Box<Event>`
//! records for ordinary physical shapes (`EventRun::ExternalSpan`).
use super::{
    Bounds, CellBody, CellInfo, ColdCell, Event, EventKind, EventLog, EventRun, FLAG_HAS_DBU_BBOX,
    FLAG_UNAVAILABLE, FinishedBounds, FrozenCell, Interface, Usage,
};
use crate::{
    Array, Grid, Instance, Layer, LayerKind, LayoutError, Pose, ReadContext, Reference, Result,
    reserve,
    wire::{Geometry, word},
};
use laylark_diag::{Diagnostic, Loc, VPath, codes};
use laylark_gds::{
    ByteRange, GdsError,
    reader::{
        ByteSource, ExternalComplexElem, ExternalLayerStats, ExternalLibraryIndex,
        ExternalRefSummary, ExternalStructureSummary, Input, KIND_TEXT, RawReader, ReadLimits,
        index_external_library_with_charge, validate_external_references,
    },
    real8::Real8,
    record::RecordKind as K,
    units::convert_dbu,
    writer::Writer,
};
use laylark_geom::{Box2, GeomContext, Point, Properties, RecordFields, RecordString};
use laylark_num::Num;
use laylark_record::{Hash, RecordError, Segment, SegmentBuilder, blob::BlobStore};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    sync::{Arc, OnceLock},
};

type Pair = (u16, u16);

const STREAM_WINDOW_BYTES: usize = 256 * 1024;
const SMALL_WINDOW_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Default)]
pub struct MountOptions {
    pub root: Option<Vec<u8>>,
    pub rename: BTreeMap<Vec<u8>, Vec<u8>>,
    pub prefix: Vec<u8>,
    /// Missing keys are errors. None explicitly discards an element.
    pub layers: BTreeMap<Pair, Option<Layer>>,
    pub declared_dbu: Option<Num>,
}

pub struct ExternalSource<'a> {
    pub path: VPath,
    pub input: Input<'a>,
    pub limits: ReadLimits,
}

#[derive(Clone, Debug)]
pub struct ExternalIdentity {
    pub source: VPath,
    pub range: ByteRange,
    pub original_name: Arc<[u8]>,
    pub final_name: Arc<[u8]>,
}

pub struct Mounted {
    pub root: Arc<FrozenCell>,
    pub source_dbu: Num,
    /// Counts by source pair in reachable definitions, independent of instantiation.
    pub used: BTreeMap<Pair, u64>,
    pub dropped: BTreeMap<Pair, u64>,
}

enum ExternalBytes {
    Slice(Arc<[u8]>),
    Source(Arc<dyn ByteSource + Send + Sync>),
}

/// Immutable external GDSII input with a lazily cached single-pass 4 MiB index.
///
/// Reusing one `Arc<ExternalSnapshot>` across repeated `gds_file()` mounts of the same
/// file reuses the validated [`ExternalLibraryIndex`] in O(1) without rescanning.
pub struct ExternalSnapshot {
    path: VPath,
    bytes: ExternalBytes,
    index: OnceLock<Arc<ExternalLibraryIndex>>,
}

impl ExternalSnapshot {
    pub fn from_bytes(path: VPath, bytes: Arc<[u8]>) -> Self {
        Self { path, bytes: ExternalBytes::Slice(bytes), index: OnceLock::new() }
    }

    pub fn from_source(path: VPath, source: Arc<dyn ByteSource + Send + Sync>) -> Self {
        Self { path, bytes: ExternalBytes::Source(source), index: OnceLock::new() }
    }

    pub fn path(&self) -> &VPath {
        &self.path
    }

    pub fn input(&self) -> Input<'_> {
        match &self.bytes {
            ExternalBytes::Slice(b) => Input::Slice(b),
            ExternalBytes::Source(s) => Input::Source(s.as_ref()),
        }
    }

    pub fn is_resident(&self) -> bool {
        matches!(self.bytes, ExternalBytes::Slice(_))
    }

    /// Return the cached single-pass strict index, building it once on first request.
    pub fn index(&self, limits: ReadLimits) -> Result<&Arc<ExternalLibraryIndex>> {
        self.index_with_charge(limits, |_| Ok(()))
    }

    /// Return the cached single-pass strict index, incrementally charging memory via `charge`
    /// while building the index on a cold snapshot.
    pub fn index_with_charge(
        &self,
        limits: ReadLimits,
        charge: impl FnMut(u64) -> laylark_gds::Result<()>,
    ) -> Result<&Arc<ExternalLibraryIndex>> {
        if let Some(idx) = self.index.get() {
            return Ok(idx);
        }
        let built = Arc::new(
            index_external_library_with_charge(self.input(), limits, charge)
                .map_err(|e| at_path(&self.path, e, 0))?,
        );
        let _ = self.index.set(built);
        Ok(self.index.get().expect("external index initialized"))
    }
}

/// Zero-expansion body for an external GDSII structure inside [`FrozenCell`].
///
/// Retains only a handle to the shared [`ExternalSnapshot`], its cached structure summary,
/// layer/reference mapping context, and an on-demand [`Segment`] populated strictly when
/// `--record` (or [`FrozenCell::materialize_segment`]) requests I-06 pages.
pub(crate) struct ExternalBody {
    pub(crate) snapshot: Arc<ExternalSnapshot>,
    pub(crate) index: Arc<ExternalLibraryIndex>,
    pub(crate) structure_idx: usize,
    pub(crate) elem_range: ByteRange,
    pub(crate) limits: ReadLimits,
    pub(crate) ratio: Num,
    pub(crate) layers: Arc<BTreeMap<Pair, Option<Layer>>>,
    pub(crate) ref_renames: BTreeMap<Arc<[u8]>, Arc<[u8]>>,
    pub(crate) can_passthrough: bool,
    pub(crate) physical_elements: u64,
    pub(crate) materialized: OnceLock<Segment>,
}

impl ExternalBody {
    pub(crate) fn summary(&self) -> &ExternalStructureSummary {
        &self.index.structures[self.structure_idx]
    }

    pub(crate) fn layer_stats(&self) -> &BTreeMap<Pair, ExternalLayerStats> {
        &self.summary().layer_stats
    }

    pub(crate) fn input(&self) -> Input<'_> {
        self.snapshot.input()
    }

    pub(crate) fn materialized_segment(&self) -> Option<&Segment> {
        self.materialized.get()
    }

    /// Sound O(1) structural equivalence check for `Assembly::new` (`E11-1`).
    ///
    /// Never equates by MD5 alone: requires the exact same immutable [`ExternalSnapshot`]
    /// pointer, identical element byte range, identical coordinate scaling, identical
    /// mapping for every source `(L, D)` present in this structure, and identical child
    /// `SNAME` rewrites.
    pub(crate) fn fast_equal(&self, other: &Self, a_grid: &Grid, b_grid: &Grid) -> bool {
        if !Arc::ptr_eq(&self.snapshot, &other.snapshot)
            || self.elem_range != other.elem_range
            || self.ratio != other.ratio
            || a_grid.dbu() != b_grid.dbu()
            || self.ref_renames != other.ref_renames
        {
            return false;
        }
        if Arc::ptr_eq(&self.layers, &other.layers) {
            return true;
        }
        for pair in self.layer_stats().keys() {
            if self.layers.get(pair) != other.layers.get(pair) {
                return false;
            }
        }
        true
    }

    /// Write physical elements to `writer`: verbatim chunked passthrough when unmodified,
    /// otherwise bounded-buffer record-by-record streaming re-encode.
    pub(crate) fn write_elements<W: Write>(
        &self,
        writer: &mut Writer<W>,
        passthrough_buf: &mut Vec<u8>,
        reencode_buf: &mut Vec<u8>,
    ) -> Result<()> {
        if self.physical_elements == 0 || self.elem_range.start == self.elem_range.end {
            return Ok(());
        }
        if self.can_passthrough {
            writer.write_validated_elements(
                self.input(),
                self.elem_range,
                self.physical_elements,
                passthrough_buf,
            )?;
            return Ok(());
        }
        self.write_streaming_reencode(writer, reencode_buf)
    }

    fn write_streaming_reencode<W: Write>(
        &self,
        writer: &mut Writer<W>,
        reencode_buf: &mut Vec<u8>,
    ) -> Result<()> {
        let window =
            if self.snapshot.is_resident() { SMALL_WINDOW_BYTES } else { STREAM_WINDOW_BYTES };
        let mut reader = RawReader::with_buffer(
            self.input(),
            self.elem_range,
            self.limits,
            std::mem::take(reencode_buf),
            window,
        );
        let result = (|| -> Result<()> {
            let mut prefix_buf = Vec::<u8>::with_capacity(64);
            let mut prefix_bounds = [(0usize, 0usize); 4];
            let mut edited = Vec::<u8>::new();
            while let Some(r) = reader.next_record()? {
                let kind = r.kind().ok_or_else(changed)?;
                if !opener(kind) {
                    continue;
                }
                if matches!(kind, K::SRef | K::ARef) {
                    writer.write_raw_record(r.bytes())?;
                    loop {
                        let rec = reader.next_record()?.ok_or_else(changed)?;
                        let k = rec.kind().ok_or_else(changed)?;
                        let raw = rec.bytes();
                        edited.clear();
                        match k {
                            K::ReferenceName => {
                                let original = rec.logical_bytes().ok_or_else(changed)?;
                                if let Some(name) = self.ref_renames.get(original) {
                                    encode_sname(&mut edited, raw, name)?;
                                }
                            }
                            k if dimension(k) && self.ratio != Num::ONE => {
                                encode_scaled_dim(&mut edited, raw, rec.payload(), &self.ratio)?;
                            }
                            _ => {}
                        }
                        let bytes = if edited.is_empty() { raw } else { &edited };
                        writer.write_raw_record(bytes)?;
                        if k == K::EndElement {
                            break;
                        }
                    }
                    continue;
                }
                // Geometry element: buffer opener + optional ELFLAGS/PLEX + LAYER until type record.
                prefix_buf.clear();
                let mut prefix_count = 0usize;
                let mut layer_val_offset = 0usize;
                let mut src_layer = 0u16;
                push_prefix(&mut prefix_buf, &mut prefix_bounds, &mut prefix_count, r.bytes())?;
                let target_phys = loop {
                    let rec = reader.next_record()?.ok_or_else(changed)?;
                    let k = rec.kind().ok_or_else(changed)?;
                    match k {
                        K::ElementFlags | K::Plex => {
                            push_prefix(
                                &mut prefix_buf,
                                &mut prefix_bounds,
                                &mut prefix_count,
                                rec.bytes(),
                            )?;
                        }
                        K::Layer => {
                            src_layer = word(rec.payload())?;
                            let start = prefix_buf.len();
                            push_prefix(
                                &mut prefix_buf,
                                &mut prefix_bounds,
                                &mut prefix_count,
                                rec.bytes(),
                            )?;
                            layer_val_offset = start + 4;
                        }
                        K::DataType | K::TextType | K::BoxType | K::NodeType => {
                            let src_dtype = word(rec.payload())?;
                            let dest =
                                self.layers.get(&(src_layer, src_dtype)).ok_or_else(changed)?;
                            let phys = dest.as_ref().and_then(Layer::physical);
                            if let Some((out_l, out_d)) = phys {
                                prefix_buf[layer_val_offset..layer_val_offset + 2]
                                    .copy_from_slice(&out_l.to_be_bytes());
                                for &(s, e) in &prefix_bounds[..prefix_count] {
                                    writer.write_raw_record(&prefix_buf[s..e])?;
                                }
                                let mut dtype_rec = [0u8; 6];
                                dtype_rec[..4].copy_from_slice(&rec.bytes()[..4]);
                                dtype_rec[4..6].copy_from_slice(&out_d.to_be_bytes());
                                writer.write_raw_record(&dtype_rec)?;
                            }
                            break phys;
                        }
                        _ => return Err(changed()),
                    }
                };
                if target_phys.is_none() {
                    // Dropped (None) or L < 0 special layer: discard through ENDEL including props.
                    while reader.next_record()?.ok_or_else(changed)?.kind() != Some(K::EndElement) {
                    }
                    continue;
                }
                loop {
                    let rec = reader.next_record()?.ok_or_else(changed)?;
                    let k = rec.kind().ok_or_else(changed)?;
                    let raw = rec.bytes();
                    edited.clear();
                    if dimension(k) && self.ratio != Num::ONE {
                        encode_scaled_dim(&mut edited, raw, rec.payload(), &self.ratio)?;
                    }
                    let bytes = if edited.is_empty() { raw } else { &edited };
                    writer.write_raw_record(bytes)?;
                    if k == K::EndElement {
                        break;
                    }
                }
            }
            Ok(())
        })();
        *reencode_buf = reader.into_buffer();
        result
    }

    /// Lazily materialize I-06 `Segment` pages into `blobs`/`save` (strictly for `--record`).
    pub(crate) fn materialize_segment(
        &self,
        blobs: &dyn BlobStore,
        mut save: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
    ) -> Result<&Segment> {
        if let Some(seg) = self.materialized.get() {
            return Ok(seg);
        }
        let mut builder = SegmentBuilder::new(&mut save);
        if self.physical_elements > 0 && self.elem_range.start < self.elem_range.end {
            let window =
                if self.snapshot.is_resident() { SMALL_WINDOW_BYTES } else { STREAM_WINDOW_BYTES };
            let mut reader = RawReader::with_buffer(
                self.input(),
                self.elem_range,
                self.limits,
                Vec::new(),
                window,
            );
            let mut prefix_buf = Vec::<u8>::with_capacity(64);
            let mut edited = Vec::<u8>::new();
            while let Some(r) = reader.next_record()? {
                let kind = r.kind().ok_or_else(changed)?;
                if !opener(kind) {
                    continue;
                }
                if matches!(kind, K::SRef | K::ARef) {
                    let mut row = builder.begin_gds_element(blobs)?;
                    row.push_chunk(r.bytes())?;
                    loop {
                        let rec = reader.next_record()?.ok_or_else(changed)?;
                        let k = rec.kind().ok_or_else(changed)?;
                        let raw = rec.bytes();
                        edited.clear();
                        match k {
                            K::ReferenceName => {
                                let original = rec.logical_bytes().ok_or_else(changed)?;
                                if let Some(name) = self.ref_renames.get(original) {
                                    encode_sname(&mut edited, raw, name)?;
                                }
                            }
                            k if dimension(k) && self.ratio != Num::ONE => {
                                encode_scaled_dim(&mut edited, raw, rec.payload(), &self.ratio)?;
                            }
                            _ => {}
                        }
                        row.push_chunk(if edited.is_empty() { raw } else { &edited })?;
                        if k == K::EndElement {
                            break;
                        }
                    }
                    row.finish()?;
                    continue;
                }
                prefix_buf.clear();
                let mut layer_val_offset = 0usize;
                let mut src_layer = 0u16;
                prefix_buf.extend_from_slice(r.bytes());
                let mut appender = loop {
                    let rec = reader.next_record()?.ok_or_else(changed)?;
                    let k = rec.kind().ok_or_else(changed)?;
                    match k {
                        K::ElementFlags | K::Plex => prefix_buf.extend_from_slice(rec.bytes()),
                        K::Layer => {
                            src_layer = word(rec.payload())?;
                            layer_val_offset = prefix_buf.len() + 4;
                            prefix_buf.extend_from_slice(rec.bytes());
                        }
                        K::DataType | K::TextType | K::BoxType | K::NodeType => {
                            let src_dtype = word(rec.payload())?;
                            let dest =
                                self.layers.get(&(src_layer, src_dtype)).ok_or_else(changed)?;
                            if let Some((out_l, out_d)) = dest.as_ref().and_then(Layer::physical) {
                                prefix_buf[layer_val_offset..layer_val_offset + 2]
                                    .copy_from_slice(&out_l.to_be_bytes());
                                let mut row = builder.begin_gds_element(blobs)?;
                                row.push_chunk(&prefix_buf)?;
                                let mut dtype_rec = [0u8; 6];
                                dtype_rec[..4].copy_from_slice(&rec.bytes()[..4]);
                                dtype_rec[4..6].copy_from_slice(&out_d.to_be_bytes());
                                row.push_chunk(&dtype_rec)?;
                                break Some(row);
                            }
                            break None;
                        }
                        _ => return Err(changed()),
                    }
                };
                if appender.is_none() {
                    while reader.next_record()?.ok_or_else(changed)?.kind() != Some(K::EndElement) {
                    }
                    continue;
                }
                let row = appender.as_mut().expect("active appender");
                loop {
                    let rec = reader.next_record()?.ok_or_else(changed)?;
                    let k = rec.kind().ok_or_else(changed)?;
                    let raw = rec.bytes();
                    edited.clear();
                    if dimension(k) && self.ratio != Num::ONE {
                        encode_scaled_dim(&mut edited, raw, rec.payload(), &self.ratio)?;
                    }
                    row.push_chunk(if edited.is_empty() { raw } else { &edited })?;
                    if k == K::EndElement {
                        break;
                    }
                }
                appender.expect("active appender").finish()?;
            }
        }
        let seg = builder.finish()?;
        let _ = self.materialized.set(seg);
        Ok(self.materialized.get().expect("materialized external segment"))
    }

    /// On-demand streaming visit for readback (`region`/`texts`) and exact `Assembly::new`
    /// equivalence comparison (`difference`).
    pub(crate) fn visit(
        &self,
        cell: &FrozenCell,
        read: &mut ReadContext<'_>,
        visit: &mut crate::store::VisitFn<'_>,
    ) -> Result<()> {
        if self.elem_range.start == self.elem_range.end {
            return Ok(());
        }
        let mut full_iter = cell.event_runs().iter().filter_map(EventRun::as_full);
        let window =
            if self.snapshot.is_resident() { SMALL_WINDOW_BYTES } else { STREAM_WINDOW_BYTES };
        let mut reader =
            RawReader::with_buffer(self.input(), self.elem_range, self.limits, Vec::new(), window);
        let mut seq = 0u64;
        let mut phys = 0u64;
        let mut edited = Vec::<u8>::new();
        while let Some(r) = reader.next_record()? {
            let kind = r.kind().ok_or_else(changed)?;
            if !opener(kind) {
                continue;
            }
            let cur_seq = seq;
            seq += 1;
            let opener_offset = r.offset();
            if matches!(kind, K::SRef | K::ARef) {
                while reader.next_record()?.ok_or_else(changed)?.kind() != Some(K::EndElement) {}
                let evt = full_iter
                    .next()
                    .filter(|e| e.place_seq == cur_seq && e.instance.is_some())
                    .ok_or_else(changed)?;
                read.geom.work(1)?;
                visit(read.geom, evt, None)?;
                phys += 1;
                continue;
            }
            let mut flags = None;
            let mut plex = None;
            let mut src_layer = 0u16;
            let target = loop {
                let rec = reader.next_record()?.ok_or_else(changed)?;
                let k = rec.kind().ok_or_else(changed)?;
                match k {
                    K::ElementFlags => flags = Some(word(rec.payload())?),
                    K::Plex => {
                        plex = Some(i32::from_be_bytes(
                            rec.payload().try_into().map_err(|_| changed())?,
                        ))
                    }
                    K::Layer => src_layer = word(rec.payload())?,
                    K::DataType | K::TextType | K::BoxType | K::NodeType => {
                        let src_dtype = word(rec.payload())?;
                        break self.layers.get(&(src_layer, src_dtype)).ok_or_else(changed)?;
                    }
                    _ => return Err(changed()),
                }
            };
            let Some(target) = target else {
                while reader.next_record()?.ok_or_else(changed)?.kind() != Some(K::EndElement) {}
                continue;
            };
            if target.kind() == LayerKind::Special {
                while reader.next_record()?.ok_or_else(changed)?.kind() != Some(K::EndElement) {}
                let evt = full_iter
                    .next()
                    .filter(|e| e.place_seq == cur_seq && e.special.is_some())
                    .ok_or_else(changed)?;
                let shape = (**evt.special.as_ref().expect("special shape")).clone();
                read.geom.work(1)?;
                visit(read.geom, evt, Some(shape))?;
                continue;
            }
            let mut geo = Geometry::new(kind);
            let mut properties = Vec::new();
            let mut attr = 0u16;
            loop {
                let rec = reader.next_record()?.ok_or_else(changed)?;
                let k = rec.kind().ok_or_else(changed)?;
                let raw = rec.bytes();
                let payload = rec.payload();
                edited.clear();
                match k {
                    k if dimension(k) && self.ratio != Num::ONE => {
                        encode_scaled_dim(&mut edited, raw, payload, &self.ratio)?;
                    }
                    K::PropertyAttribute => attr = word(payload)?,
                    K::PropertyValue => {
                        let logical = rec.logical_bytes().ok_or_else(changed)?;
                        reserve(&mut properties, 1)?;
                        properties.push((attr, RecordString::bytes(read.geom, logical)?));
                    }
                    _ => {}
                }
                let bytes = if edited.is_empty() { raw } else { &edited };
                geo.accept(read.geom, cell.grid(), k, &bytes[4..])?;
                if k == K::EndElement {
                    break;
                }
            }
            let props = if properties.is_empty() {
                None
            } else {
                Some(Properties::new(read.geom, &properties)?)
            };
            let fields = RecordFields::new(flags, plex, props)?;
            read.geom.work(1)?;
            let mut tmp = Event::new(cur_seq, EventKind::Record, None);
            tmp.layer = Some(target.clone());
            tmp.physical = phys..phys + 1;
            tmp.source_offset = Some(opener_offset);
            tmp.fields = fields.clone();
            let shape = geo.shape(read.geom, fields)?;
            visit(read.geom, &tmp, Some(shape))?;
            phys += 1;
        }
        Ok(())
    }

    /// Lazily materialize full `Vec<Event>` when a caller invokes `FrozenCell::events()`.
    /// Normal `build`/`deliver`/`check` paths use `event_runs()` and never call this.
    pub(crate) fn expand_events(&self, runs: &[EventRun]) -> Vec<Event> {
        let mut out = Vec::new();
        if self.elem_range.start == self.elem_range.end {
            return out;
        }
        let mut full_iter = runs.iter().filter_map(EventRun::as_full);
        let mut reader = RawReader::new(self.input(), self.elem_range, self.limits);
        let mut ctx = GeomContext::default();
        let mut seq = 0u64;
        let mut phys = 0u64;
        while let Ok(Some(r)) = reader.next_record() {
            let Some(kind) = r.kind() else { break };
            if !opener(kind) {
                continue;
            }
            let cur_seq = seq;
            seq += 1;
            let opener_offset = r.offset();
            if matches!(kind, K::SRef | K::ARef) {
                while let Ok(Some(rec)) = reader.next_record() {
                    if rec.kind() == Some(K::EndElement) {
                        break;
                    }
                }
                if let Some(evt) = full_iter.next() {
                    out.push(evt.clone());
                }
                phys += 1;
                continue;
            }
            let mut flags = None;
            let mut plex = None;
            let mut src_layer = 0u16;
            let mut dest = None;
            while let Ok(Some(rec)) = reader.next_record() {
                let Some(k) = rec.kind() else { break };
                match k {
                    K::ElementFlags => flags = word(rec.payload()).ok(),
                    K::Plex => {
                        plex = rec.payload().try_into().ok().map(i32::from_be_bytes);
                    }
                    K::Layer => src_layer = word(rec.payload()).unwrap_or(0),
                    K::DataType | K::TextType | K::BoxType | K::NodeType => {
                        let src_dtype = word(rec.payload()).unwrap_or(0);
                        dest = self.layers.get(&(src_layer, src_dtype)).cloned();
                        break;
                    }
                    _ => break,
                }
            }
            let Some(Some(target)) = dest else {
                while let Ok(Some(rec)) = reader.next_record() {
                    if rec.kind() == Some(K::EndElement) {
                        break;
                    }
                }
                continue;
            };
            if target.kind() == LayerKind::Special {
                while let Ok(Some(rec)) = reader.next_record() {
                    if rec.kind() == Some(K::EndElement) {
                        break;
                    }
                }
                if let Some(evt) = full_iter.next() {
                    out.push(evt.clone());
                }
                continue;
            }
            let mut properties = Vec::new();
            let mut attr = 0u16;
            while let Ok(Some(rec)) = reader.next_record() {
                let Some(k) = rec.kind() else { break };
                match k {
                    K::PropertyAttribute => attr = word(rec.payload()).unwrap_or(0),
                    K::PropertyValue => {
                        if let Some(logical) = rec.logical_bytes()
                            && let Ok(s) = RecordString::bytes(&mut ctx, logical)
                        {
                            properties.push((attr, s));
                        }
                    }
                    K::EndElement => break,
                    _ => {}
                }
            }
            let props = if properties.is_empty() {
                None
            } else {
                Properties::new(&mut ctx, &properties).ok()
            };
            let mut e = Event::new(cur_seq, EventKind::Record, None);
            e.layer = Some(target);
            e.physical = phys..phys + 1;
            e.source_offset = Some(opener_offset);
            if let Ok(fields) = RecordFields::new(flags, plex, props) {
                e.fields = fields;
            }
            out.push(e);
            phys += 1;
        }
        out
    }
}

fn push_prefix(
    buf: &mut Vec<u8>,
    bounds: &mut [(usize, usize); 4],
    count: &mut usize,
    raw: &[u8],
) -> Result<()> {
    if *count >= bounds.len() {
        return Err(changed());
    }
    let start = buf.len();
    reserve(buf, raw.len())?;
    buf.extend_from_slice(raw);
    bounds[*count] = (start, buf.len());
    *count += 1;
    Ok(())
}

fn encode_sname(edited: &mut Vec<u8>, raw: &[u8], name: &[u8]) -> Result<()> {
    let len = 4 + name.len() + name.len() % 2;
    reserve(edited, len)?;
    edited.extend_from_slice(&u16::try_from(len).map_err(|_| changed())?.to_be_bytes());
    edited.extend_from_slice(&raw[2..4]);
    edited.extend_from_slice(name);
    edited.resize(len, 0);
    Ok(())
}

fn encode_scaled_dim(edited: &mut Vec<u8>, raw: &[u8], payload: &[u8], ratio: &Num) -> Result<()> {
    reserve(edited, raw.len())?;
    edited.extend_from_slice(&raw[..4]);
    for b in payload.as_chunks::<4>().0 {
        edited.extend_from_slice(&convert_dbu(i32::from_be_bytes(*b), ratio)?.to_be_bytes());
    }
    Ok(())
}

fn changed() -> LayoutError {
    RecordError::Format("inconsistent external snapshot").into()
}

fn at_path(path: &VPath, err: GdsError, fallback: u64) -> LayoutError {
    match err {
        GdsError::Invalid { code, offset, related_offset, message } => {
            let mut d = Diagnostic::error(code, message)
                .at(Loc::binary(path.clone(), offset.unwrap_or(fallback)));
            if let Some(at) = related_offset {
                d = d.with_related(Loc::binary(path.clone(), at), "related external record");
            }
            d.into()
        }
        GdsError::Limit { limit, .. } => LayoutError::limit("external GDS", limit),
        other => other.into(),
    }
}

fn postorder_external(defs: &[ExternalStructureSummary], root: &[u8]) -> Result<Vec<usize>> {
    let by_name: BTreeMap<_, _> =
        defs.iter().enumerate().map(|(i, s)| (s.name.as_ref(), i)).collect();
    let mut stack = vec![(by_name[root], false)];
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    while let Some((idx, exit)) = stack.pop() {
        let s = &defs[idx];
        if exit {
            reserve(&mut order, 1)?;
            order.push(idx);
        } else if seen.insert(s.name.as_ref()) {
            reserve(&mut stack, 1 + s.unique_references.len())?;
            stack.push((idx, true));
            for r in s.unique_references.iter().rev() {
                stack.push((by_name[r.name.as_ref()], false));
            }
        }
    }
    Ok(order)
}

fn opener(k: K) -> bool {
    matches!(k, K::SRef | K::ARef | K::Boundary | K::Box | K::Node | K::Path | K::Text)
}

fn dimension(k: K) -> bool {
    matches!(k, K::Xy | K::Width | K::BeginExtension | K::EndExtension)
}

fn push_external_span(
    runs: &mut Vec<EventRun>,
    first_seq: u64,
    first_phys: u64,
    count: u64,
    charge: &mut dyn FnMut(u64) -> Result<()>,
) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    if let Some(EventRun::ExternalSpan { first_seq: ps, first_phys: pp, count: pc }) =
        runs.last_mut()
        && *ps + *pc == first_seq
        && *pp + *pc == first_phys
    {
        *pc += count;
        return Ok(());
    }
    charge(32)?;
    reserve(runs, 1)?;
    runs.push(EventRun::ExternalSpan { first_seq, first_phys, count });
    Ok(())
}

impl MountOptions {
    /// Call before host lookup. Mount also checks these typed invariants.
    pub fn validate(&self) -> Result<()> {
        if self.declared_dbu.as_ref().is_some_and(|n| !n.is_positive()) {
            return Err(LayoutError::invalid(codes::E12_9, "source dbu must be positive"));
        }
        if self.layers.values().flatten().any(|l| l.kind() == LayerKind::Negative) {
            return Err(LayoutError::invalid(codes::E12_5, "negative import layer"));
        }
        Ok(())
    }

    fn final_name(&self, name_bytes: &[u8], original_arc: &Arc<[u8]>) -> Result<Arc<[u8]>> {
        let rename = self.rename.get(name_bytes);
        if rename.is_none() && self.prefix.is_empty() {
            return Ok(original_arc.clone());
        }
        let base = rename.map_or(name_bytes, Vec::as_slice);
        let len = self.prefix.len().saturating_add(base.len());
        if !(1..=32).contains(&len)
            || !self.prefix.iter().chain(base).all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return Err(LayoutError::invalid(
                codes::E11_3,
                format!("invalid rewritten name for {}", name_bytes.escape_ascii()),
            ));
        }
        let mut name = Vec::new();
        reserve(&mut name, len)?;
        name.extend_from_slice(&self.prefix);
        name.extend_from_slice(base);
        Ok(name.into())
    }

    /// Mount an external GDS library from a reusable [`ExternalSnapshot`] using single-pass
    /// indexing and zero-expansion [`ExternalBody`] cells.
    pub fn mount_snapshot(
        &self,
        ctx: &mut GeomContext,
        grid: &Grid,
        snapshot: Arc<ExternalSnapshot>,
        limits: ReadLimits,
    ) -> Result<Mounted> {
        self.mount_snapshot_budgeted(ctx, grid, snapshot, limits, |_| Ok(()))
    }

    /// Mount an external GDS library with an incremental memory-charge callback covering
    /// both single-pass indexing and bottom-up `FrozenCell` / reference / special-shape sealing.
    pub fn mount_snapshot_budgeted(
        &self,
        ctx: &mut GeomContext,
        grid: &Grid,
        snapshot: Arc<ExternalSnapshot>,
        limits: ReadLimits,
        mut charge: impl FnMut(u64) -> Result<()>,
    ) -> Result<Mounted> {
        self.validate()?;
        let mut charge_err: Option<LayoutError> = None;
        let index = snapshot
            .index_with_charge(limits, |bytes| {
                if let Err(err) = charge(bytes) {
                    charge_err = Some(err);
                    Err(GdsError::Limit {
                        kind: laylark_gds::LimitKind::Bytes,
                        limit: 0,
                        offset: None,
                    })
                } else {
                    Ok(())
                }
            })
            .map_err(|err| charge_err.take().unwrap_or(err))?
            .clone();
        let path = snapshot.path();
        let source_dbu = index
            .units
            .identify_source_dbu_um(self.declared_dbu.as_ref(), grid.dbu())
            .map_err(|e| at_path(path, e, 0))?;
        let ratio = source_dbu.div(grid.dbu()).map_err(|_| changed())?;
        let defs = &index.structures;
        let root: &[u8] = if let Some(root) = &self.root {
            root.as_slice()
        } else {
            let targets: BTreeSet<_> = defs
                .iter()
                .flat_map(|s| s.unique_references.iter().map(|r| r.name.as_ref()))
                .collect();
            let mut tops = defs.iter().filter(|s| !targets.contains(s.name.as_ref()));
            let (Some(top), None) = (tops.next(), tops.next()) else {
                return Err(Diagnostic::error(
                    codes::E12_3,
                    "expected one unreferenced external top",
                )
                .at(Loc::binary(path.clone(), 0))
                .into());
            };
            &top.name
        };
        validate_external_references(&index, root, limits).map_err(|e| at_path(path, e, 0))?;
        let order = postorder_external(defs, root)?;

        // Step 1: Validate all reachable layers (`E12-4`, earliest byte offset per structure)
        // and aggregate `used`/`dropped` counts in O(structures * layers).
        let mut used = BTreeMap::<Pair, u64>::new();
        let mut dropped = BTreeMap::<Pair, u64>::new();
        for &idx in &order {
            let s = &defs[idx];
            let mut earliest_unmapped: Option<(u64, Pair, K)> = None;
            for (&pair, stats) in &s.layer_stats {
                if let Some(dest) = self.layers.get(&pair) {
                    let counts = if dest.is_some() { &mut used } else { &mut dropped };
                    *counts.entry(pair).or_default() += stats.total_count();
                } else {
                    match earliest_unmapped {
                        None => {
                            earliest_unmapped = Some((stats.first_offset, pair, stats.first_kind))
                        }
                        Some((off, _, _)) if stats.first_offset < off => {
                            earliest_unmapped = Some((stats.first_offset, pair, stats.first_kind));
                        }
                        _ => {}
                    }
                }
            }
            if let Some((offset, pair, element)) = earliest_unmapped {
                return Err(Diagnostic::error(
                    codes::E12_4,
                    format!(
                        "{} {element:?} has unmapped source layer {pair:?}",
                        s.name.escape_ascii()
                    ),
                )
                .at(Loc::binary(path.clone(), offset))
                .into());
            }
        }

        // Step 2: When ratio != 1, stream-validate every kept dimension record across reachable
        // structures with E10-7 (fractional) strictly preceding E10-1 (i32 overflow).
        if ratio != Num::ONE {
            self.validate_ratio_scaling(ctx, &snapshot, &index, &order, &ratio, limits)?;
        }

        // Step 3: Validate unused rename keys (`E12-9`) and rewritten structure names (`E11-3`).
        let reachable: BTreeSet<_> = order.iter().map(|&idx| defs[idx].name.as_ref()).collect();
        if let Some(key) = self.rename.keys().find(|k| !reachable.contains(k.as_slice())) {
            return Err(LayoutError::invalid(
                codes::E12_9,
                format!("unused rename key {}", key.escape_ascii()),
            ));
        }
        let mut names = Vec::new();
        reserve(&mut names, order.len())?;
        for &idx in &order {
            names.push(self.final_name(&defs[idx].name, &defs[idx].name)?);
        }

        // Step 4: Seal zero-expansion `FrozenCell`s bottom-up.
        let shared_layers = Arc::new(self.layers.clone());
        let shared_grid = Arc::new(grid.clone());
        let mut build = Build {
            snapshot: &snapshot,
            index: &index,
            grid: &shared_grid,
            ratio: &ratio,
            limits,
            layers: &shared_layers,
            built: BTreeMap::new(),
            stream_buf: Vec::new(),
        };
        for (idx, final_name) in order.into_iter().zip(names) {
            let cell = build.seal(ctx, idx, final_name, &mut charge)?;
            build.built.insert(defs[idx].name.clone(), Arc::new(cell));
        }
        Ok(Mounted {
            root: build.built.remove(root).ok_or_else(changed)?,
            source_dbu,
            used,
            dropped,
        })
    }

    /// Legacy slice/input entry point (used by unit tests); wraps bytes in an [`ExternalSnapshot`]
    /// and delegates to [`Self::mount_snapshot`].
    pub fn mount(
        &self,
        ctx: &mut GeomContext,
        grid: &Grid,
        src: ExternalSource<'_>,
        _blobs: &dyn BlobStore,
        _save: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
    ) -> Result<Mounted> {
        let bytes: Arc<[u8]> = match src.input {
            Input::Slice(b) => Arc::from(b),
            Input::Source(source) => {
                let mut out = Vec::new();
                let mut offset = 0u64;
                let mut chunk = vec![0u8; SMALL_WINDOW_BYTES];
                loop {
                    let n = source.read_at(offset, &mut chunk).map_err(|e| {
                        at_path(&src.path, GdsError::Io { offset, source: e }, offset)
                    })?;
                    if n == 0 {
                        break;
                    }
                    offset = offset.saturating_add(n as u64);
                    if offset > src.limits.max_bytes {
                        return Err(LayoutError::limit("external GDS", src.limits.max_bytes));
                    }
                    reserve(&mut out, n)?;
                    out.extend_from_slice(&chunk[..n]);
                }
                out.into()
            }
        };
        let snapshot = Arc::new(ExternalSnapshot::from_bytes(src.path, bytes));
        self.mount_snapshot(ctx, grid, snapshot, src.limits)
    }

    fn validate_ratio_scaling(
        &self,
        ctx: &mut GeomContext,
        snapshot: &ExternalSnapshot,
        index: &ExternalLibraryIndex,
        order: &[usize],
        ratio: &Num,
        limits: ReadLimits,
    ) -> Result<()> {
        let path = snapshot.path();
        let window = if snapshot.is_resident() { SMALL_WINDOW_BYTES } else { STREAM_WINDOW_BYTES };
        let mut buf = Vec::new();
        let mut overflow: Option<LayoutError> = None;
        let mut fractional: Option<LayoutError> = None;
        for &idx in order {
            let s = &index.structures[idx];
            if s.elem_range.start == s.elem_range.end {
                continue;
            }
            let mut reader = RawReader::with_buffer(
                snapshot.input(),
                s.elem_range,
                limits,
                std::mem::take(&mut buf),
                window,
            );
            let res = (|| -> Result<()> {
                let mut layer = 0u16;
                let mut keep = false;
                while let Some(r) = reader.next_record()? {
                    ctx.work(1)?;
                    let k = r.kind().ok_or_else(changed)?;
                    match k {
                        k if opener(k) => keep = matches!(k, K::SRef | K::ARef),
                        K::Layer => layer = word(r.payload())?,
                        K::DataType | K::TextType | K::BoxType | K::NodeType => {
                            let pair = (layer, word(r.payload())?);
                            keep = self.layers.get(&pair).ok_or_else(changed)?.is_some();
                        }
                        k if keep && dimension(k) => {
                            ctx.work((r.payload().len() / 4) as u64)?;
                            for b in r.payload().as_chunks::<4>().0 {
                                if let Err(err) = convert_dbu(i32::from_be_bytes(*b), ratio) {
                                    let err = at_path(path, err, r.offset());
                                    if err.is(codes::E10_1) {
                                        overflow.get_or_insert(err);
                                    } else if err.is(codes::E10_7) {
                                        fractional.get_or_insert(err);
                                    } else {
                                        return Err(err);
                                    }
                                    if fractional.is_some() {
                                        return Ok(());
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Ok(())
            })();
            buf = reader.into_buffer();
            res?;
            if fractional.is_some() {
                break;
            }
        }
        if let Some(e) = fractional.or(overflow) {
            return Err(e);
        }
        Ok(())
    }
}

struct Build<'a> {
    snapshot: &'a Arc<ExternalSnapshot>,
    index: &'a Arc<ExternalLibraryIndex>,
    grid: &'a Arc<Grid>,
    ratio: &'a Num,
    limits: ReadLimits,
    layers: &'a Arc<BTreeMap<Pair, Option<Layer>>>,
    built: BTreeMap<Arc<[u8]>, Arc<FrozenCell>>,
    stream_buf: Vec<u8>,
}

impl Build<'_> {
    fn build_instance(
        &mut self,
        ctx: &mut GeomContext,
        r: &ExternalRefSummary,
    ) -> Result<Instance> {
        let child = self.built.get(r.target.as_ref()).ok_or_else(changed)?.clone();
        let decode_pt = |p: [i32; 2]| -> Result<Point> {
            let [x, y] = if *self.ratio == Num::ONE {
                p
            } else {
                [convert_dbu(p[0], self.ratio)?, convert_dbu(p[1], self.ratio)?]
            };
            Ok(Point::new(self.grid.dbu() * &Num::from(x), self.grid.dbu() * &Num::from(y)))
        };
        let origin = decode_pt(r.points[0])?;
        let array = if let Some((cols, rows)) = r.colrow {
            let col_pt = decode_pt(r.points[1])?;
            let row_pt = decode_pt(r.points[2])?;
            let step = |p: &Point, n: u16| -> Result<Point> {
                let n = Num::from(i32::from(n));
                Ok(Point::new(
                    (&p.x - &origin.x).div(&n).map_err(|_| changed())?,
                    (&p.y - &origin.y).div(&n).map_err(|_| changed())?,
                ))
            };
            Some(Array {
                cols,
                rows,
                col_step: step(&col_pt, cols)?,
                row_step: step(&row_pt, rows)?,
            })
        } else {
            None
        };
        let mag = r.mag.map(|b| Real8::from_bytes(b)?.to_num()).transpose()?;
        let angle = r.angle.map(|b| Real8::from_bytes(b)?.to_num()).transpose()?;
        let props = if r.has_props { self.read_ref_properties(ctx, r.range)? } else { None };
        let fields = RecordFields::new(r.elflags, r.plex, props)?;
        let spec = Reference {
            pose: Pose {
                origin,
                reflect: r.strans & 0x8000 != 0,
                abs_mag: r.strans & 4 != 0,
                abs_angle: r.strans & 2 != 0,
                mag,
                angle,
                angle_from_orient: false,
            },
            array,
            fields,
            ..Reference::default()
        };
        Ok(Instance {
            token: Arc::new(()),
            id: crate::PlacementId { place_seq: r.seq, flatten_copy: None, member: None },
            target: child,
            spec,
        })
    }

    fn read_ref_properties(
        &mut self,
        ctx: &mut GeomContext,
        range: ByteRange,
    ) -> Result<Option<Properties>> {
        let mut reader = RawReader::with_buffer(
            self.snapshot.input(),
            range,
            self.limits,
            std::mem::take(&mut self.stream_buf),
            SMALL_WINDOW_BYTES,
        );
        let mut properties = Vec::new();
        let mut attr = 0u16;
        let res = (|| -> Result<()> {
            while let Some(rec) = reader.next_record()? {
                match rec.kind() {
                    Some(K::PropertyAttribute) => attr = word(rec.payload())?,
                    Some(K::PropertyValue) => {
                        let logical = rec.logical_bytes().ok_or_else(changed)?;
                        reserve(&mut properties, 1)?;
                        properties.push((attr, RecordString::bytes(ctx, logical)?));
                    }
                    _ => {}
                }
            }
            Ok(())
        })();
        self.stream_buf = reader.into_buffer();
        res?;
        if properties.is_empty() { Ok(None) } else { Ok(Some(Properties::new(ctx, &properties)?)) }
    }

    fn eval_complex_elements(
        &mut self,
        ctx: &mut GeomContext,
        complex: &[ExternalComplexElem],
        bounds: &mut Bounds,
    ) -> Result<()> {
        let mut edited = Vec::<u8>::new();
        for item in complex {
            let Some(target) = self.layers.get(&item.layer).and_then(Option::as_ref) else {
                continue;
            };
            // Special layers are decoded and included during the special-layer pass below.
            if target.kind() != LayerKind::Ordinary {
                continue;
            }
            let mut reader = RawReader::with_buffer(
                self.snapshot.input(),
                item.range,
                self.limits,
                std::mem::take(&mut self.stream_buf),
                SMALL_WINDOW_BYTES,
            );
            let res = (|| -> Result<()> {
                let first = reader.next_record()?.ok_or_else(changed)?;
                let kind = first.kind().ok_or_else(changed)?;
                let mut geo = Geometry::new(kind);
                loop {
                    let rec = reader.next_record()?.ok_or_else(changed)?;
                    let k = rec.kind().ok_or_else(changed)?;
                    let raw = rec.bytes();
                    edited.clear();
                    if dimension(k) && *self.ratio != Num::ONE {
                        encode_scaled_dim(&mut edited, raw, rec.payload(), self.ratio)?;
                    }
                    let bytes = if edited.is_empty() { raw } else { &edited };
                    geo.accept(ctx, self.grid, k, &bytes[4..])?;
                    if k == K::EndElement {
                        break;
                    }
                }
                let shape = geo.shape(ctx, RecordFields::default())?;
                let area = shape.area(ctx)?;
                bounds.include(ctx, self.grid, target, &shape, area.as_ref(), None)?;
                Ok(())
            })();
            self.stream_buf = reader.into_buffer();
            res?;
        }
        Ok(())
    }

    fn seal(
        &mut self,
        ctx: &mut GeomContext,
        structure_idx: usize,
        final_name: Arc<[u8]>,
        charge: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<FrozenCell> {
        const SEAL_CHARGE_BATCH: u64 = 8 * 1024;
        charge(512)?;
        let s = &self.index.structures[structure_idx];
        let mut bounds = Bounds::default();

        // Check per-structure layer characteristics and compute usage in O(layers).
        let mut has_dropped = false;
        let mut has_special = false;
        let mut dropped_count = 0u64;
        let mut ordinary_count = 0u64;
        let mut ordinary_points = 0u64;
        let mut all_identity_phys = true;

        for (&pair, stats) in &s.layer_stats {
            let dest = self.layers.get(&pair).ok_or_else(changed)?;
            match dest {
                None => {
                    has_dropped = true;
                    all_identity_phys = false;
                    dropped_count += stats.total_count();
                }
                Some(target) if target.kind() == LayerKind::Special => {
                    has_special = true;
                    all_identity_phys = false;
                }
                Some(target) => {
                    if target.physical() != Some(pair) {
                        all_identity_phys = false;
                    }
                    ordinary_count += stats.total_count();
                    ordinary_points += stats.total_points;
                    if stats.kind_counts[KIND_TEXT] > 0 && !bounds.text_layers.contains(target) {
                        bounds.text_layers.insert(target.clone());
                    }
                    if let Some(b) = stats.box_bbox {
                        if *self.ratio == Num::ONE {
                            bounds.add_dbu(
                                ctx,
                                self.grid,
                                [
                                    i64::from(b[0]),
                                    i64::from(b[1]),
                                    i64::from(b[2]),
                                    i64::from(b[3]),
                                ],
                            )?;
                        } else {
                            let scaled = scale_box_i64(
                                ctx,
                                self.grid,
                                self.ratio,
                                [
                                    i64::from(b[0]),
                                    i64::from(b[1]),
                                    i64::from(b[2]),
                                    i64::from(b[3]),
                                ],
                            )?;
                            bounds.add(ctx, self.grid, scaled)?;
                        }
                    }
                    if let Some(b) = stats.simple_area_bbox {
                        if *self.ratio == Num::ONE {
                            bounds.add_dbu(ctx, self.grid, b)?;
                            bounds.include_dbu(ctx, self.grid, target, b)?;
                        } else {
                            let scaled = scale_box_i64(ctx, self.grid, self.ratio, b)?;
                            bounds.add(ctx, self.grid, scaled.clone())?;
                            bounds.include_exact(ctx, self.grid, target, scaled)?;
                        }
                    }
                    if stats.has_neg_width_path {
                        bounds.unavailable = true;
                        bounds.include_unknown(target);
                    }
                }
            }
        }

        // Evaluate only rare non-simple ordinary elements (0 bytes read on typical macros).
        if !s.complex_elems.is_empty() {
            self.eval_complex_elements(ctx, &s.complex_elems, &mut bounds)?;
        }

        // Collect child SNAME rewrites needed by this structure.
        let mut ref_renames = BTreeMap::<Arc<[u8]>, Arc<[u8]>>::new();
        for target_ref in &s.unique_references {
            let child = self.built.get(target_ref.name.as_ref()).ok_or_else(changed)?;
            if child.name_bytes() != target_ref.name.as_ref() {
                ref_renames.insert(target_ref.name.clone(), Arc::from(child.name_bytes()));
            }
        }
        let can_passthrough = *self.ratio == Num::ONE
            && ref_renames.is_empty()
            && !has_dropped
            && !has_special
            && all_identity_phys;

        let ref_count = s.refs.len() as u64;
        let ref_points: u64 = s.refs.iter().map(|r| if r.is_aref { 3 } else { 1 }).sum();
        let physical_elements = ref_count + ordinary_count;
        let total_events = s.element_count - dropped_count;
        let usage = Usage {
            placements: total_events,
            elements: physical_elements,
            points: ref_points + ordinary_points,
        };

        // Build compact EventLog: zero per-element heap allocation for ordinary physical shapes.
        let mut runs = Vec::<EventRun>::new();
        let mut pending_charge = 0u64;
        if !has_dropped && !has_special {
            // Fast path (99% of macros): zero file reads needed to construct EventLog!
            let mut next_seq = 0u64;
            let mut next_phys = 0u64;
            for r in &s.refs {
                if r.seq > next_seq {
                    let span = r.seq - next_seq;
                    push_external_span(&mut runs, next_seq, next_phys, span, charge)?;
                    next_phys += span;
                    next_seq = r.seq;
                }
                pending_charge = pending_charge.saturating_add(384);
                if pending_charge >= SEAL_CHARGE_BATCH {
                    charge(pending_charge)?;
                    pending_charge = 0;
                }
                let instance = self.build_instance(ctx, r)?;
                bounds.reference(ctx, self.grid, &instance)?;
                let mut e = Event::new(r.seq, EventKind::Reference, None);
                e.source_offset = Some(r.offset);
                e.physical = next_phys..next_phys + 1;
                e.fields = instance.spec.fields.clone();
                e.instance = Some(Box::new(instance));
                reserve(&mut runs, 1)?;
                runs.push(EventRun::Full(Box::new(e)));
                next_phys += 1;
                next_seq += 1;
            }
            if s.element_count > next_seq {
                let tail = s.element_count - next_seq;
                push_external_span(&mut runs, next_seq, next_phys, tail, charge)?;
            }
        } else {
            // Structure contains dropped (None) or special (L < 0) elements:
            // stream `elem_range` once to record exact ExternalSpan boundaries around drops
            // and materialize only sparse SREF/AREF and L < 0 special-layer Events.
            let window =
                if self.snapshot.is_resident() { SMALL_WINDOW_BYTES } else { STREAM_WINDOW_BYTES };
            let mut reader = RawReader::with_buffer(
                self.snapshot.input(),
                s.elem_range,
                self.limits,
                std::mem::take(&mut self.stream_buf),
                window,
            );
            let res = (|| -> Result<()> {
                let mut seq = 0u64;
                let mut phys = 0u64;
                let mut ref_idx = 0usize;
                let mut edited = Vec::<u8>::new();
                while let Some(r) = reader.next_record()? {
                    let kind = r.kind().ok_or_else(changed)?;
                    if !opener(kind) {
                        continue;
                    }
                    let cur_seq = seq;
                    seq += 1;
                    let opener_offset = r.offset();
                    if matches!(kind, K::SRef | K::ARef) {
                        while reader.next_record()?.ok_or_else(changed)?.kind()
                            != Some(K::EndElement)
                        {}
                        pending_charge = pending_charge.saturating_add(384);
                        if pending_charge >= SEAL_CHARGE_BATCH {
                            charge(pending_charge)?;
                            pending_charge = 0;
                        }
                        let rsum = s.refs.get(ref_idx).ok_or_else(changed)?;
                        ref_idx += 1;
                        let instance = self.build_instance_no_stream(ctx, rsum)?;
                        bounds.reference(ctx, self.grid, &instance)?;
                        let mut e = Event::new(cur_seq, EventKind::Reference, None);
                        e.source_offset = Some(opener_offset);
                        e.physical = phys..phys + 1;
                        e.fields = instance.spec.fields.clone();
                        e.instance = Some(Box::new(instance));
                        reserve(&mut runs, 1)?;
                        runs.push(EventRun::Full(Box::new(e)));
                        phys += 1;
                        continue;
                    }
                    let mut flags = None;
                    let mut plex = None;
                    let mut src_layer = 0u16;
                    let (pair, dest) = loop {
                        let rec = reader.next_record()?.ok_or_else(changed)?;
                        let k = rec.kind().ok_or_else(changed)?;
                        match k {
                            K::ElementFlags => flags = Some(word(rec.payload())?),
                            K::Plex => {
                                plex = Some(i32::from_be_bytes(
                                    rec.payload().try_into().map_err(|_| changed())?,
                                ))
                            }
                            K::Layer => src_layer = word(rec.payload())?,
                            K::DataType | K::TextType | K::BoxType | K::NodeType => {
                                let pair = (src_layer, word(rec.payload())?);
                                break (pair, self.layers.get(&pair).ok_or_else(changed)?);
                            }
                            _ => return Err(changed()),
                        }
                    };
                    let Some(target) = dest else {
                        while reader.next_record()?.ok_or_else(changed)?.kind()
                            != Some(K::EndElement)
                        {}
                        continue;
                    };
                    if target.kind() == LayerKind::Ordinary {
                        while reader.next_record()?.ok_or_else(changed)?.kind()
                            != Some(K::EndElement)
                        {}
                        push_external_span(&mut runs, cur_seq, phys, 1, &mut *charge)?;
                        phys += 1;
                        continue;
                    }
                    // L < 0 special layer: decode full Shape and retain EventRun::Full.
                    pending_charge = pending_charge.saturating_add(384);
                    if pending_charge >= SEAL_CHARGE_BATCH {
                        charge(pending_charge)?;
                        pending_charge = 0;
                    }
                    let mut geo = Geometry::new(kind);
                    let mut properties = Vec::new();
                    let mut attr = 0u16;
                    loop {
                        let rec = reader.next_record()?.ok_or_else(changed)?;
                        let k = rec.kind().ok_or_else(changed)?;
                        let raw = rec.bytes();
                        let payload = rec.payload();
                        edited.clear();
                        match k {
                            k if dimension(k) && *self.ratio != Num::ONE => {
                                encode_scaled_dim(&mut edited, raw, payload, self.ratio)?;
                            }
                            K::PropertyAttribute => attr = word(payload)?,
                            K::PropertyValue => {
                                let logical = rec.logical_bytes().ok_or_else(changed)?;
                                reserve(&mut properties, 1)?;
                                properties.push((attr, RecordString::bytes(ctx, logical)?));
                            }
                            _ => {}
                        }
                        let bytes = if edited.is_empty() { raw } else { &edited };
                        geo.accept(ctx, self.grid, k, &bytes[4..])?;
                        if k == K::EndElement {
                            break;
                        }
                    }
                    let props = if properties.is_empty() {
                        None
                    } else {
                        Some(Properties::new(ctx, &properties)?)
                    };
                    let fields = RecordFields::new(flags, plex, props)?;
                    let shape = geo.shape(ctx, fields.clone())?;
                    let area = shape.area(ctx)?;
                    bounds.include(ctx, self.grid, target, &shape, area.as_ref(), None)?;
                    let mut e = Event::new(cur_seq, EventKind::Record, None);
                    e.source_offset = Some(opener_offset);
                    e.source_layer = Some(pair);
                    e.layer = Some(target.clone());
                    e.physical = phys..phys;
                    e.fields = fields;
                    e.special = Some(Box::new(shape));
                    reserve(&mut runs, 1)?;
                    runs.push(EventRun::Full(Box::new(e)));
                }
                Ok(())
            })();
            self.stream_buf = reader.into_buffer();
            res?;
        }
        if pending_charge > 0 {
            charge(pending_charge)?;
        }

        let FinishedBounds {
            text_layers,
            eager_envelope,
            dbu_envelope,
            implicit_exact,
            implicit_dbu,
            unavailable,
        } = bounds.finish(ctx, self.grid)?;
        let mut flags = 0u8;
        if unavailable {
            flags |= FLAG_UNAVAILABLE;
        }
        let mut dbu_bbox = [0i64; 4];
        let bbox_cache = OnceLock::new();
        match (implicit_exact, implicit_dbu) {
            (None, Some(db)) => {
                if self.grid.dbu_fast_fits(ctx)
                    && let Some(out_db) = self.grid.outward_dbu(db)
                {
                    ctx.work(2)?;
                    dbu_bbox = out_db;
                    flags |= FLAG_HAS_DBU_BBOX;
                } else {
                    let imp = self.grid.dbu_to_box2(ctx, db)?;
                    let b = self.grid.outward(ctx, &imp)?;
                    if let Some(out_db) = self.grid.box2_to_dbu(&b) {
                        dbu_bbox = out_db;
                        flags |= FLAG_HAS_DBU_BBOX;
                    }
                    let _ = bbox_cache.set(Box::new(b));
                }
            }
            (Some(imp), _) => {
                let b = self.grid.outward(ctx, &imp)?;
                if let Some(out_db) = self.grid.box2_to_dbu(&b) {
                    dbu_bbox = out_db;
                    flags |= FLAG_HAS_DBU_BBOX;
                }
                let _ = bbox_cache.set(Box::new(b));
            }
            (None, None) => {}
        }
        let envelope_cache = OnceLock::new();
        if let Some(env) = eager_envelope {
            let _ = envelope_cache.set(env);
        }
        let name = std::str::from_utf8(&final_name)
            .map_or_else(|_| final_name.escape_ascii().to_string(), str::to_owned);
        let body = Arc::new(ExternalBody {
            snapshot: self.snapshot.clone(),
            index: self.index.clone(),
            structure_idx,
            elem_range: s.elem_range,
            limits: self.limits,
            ratio: self.ratio.clone(),
            layers: self.layers.clone(),
            ref_renames,
            can_passthrough,
            physical_elements,
            materialized: OnceLock::new(),
        });
        let cold = Some(Box::new(ColdCell {
            interface: Interface {
                strclass: s.strclass,
                site: Some(Loc::binary(self.snapshot.path().clone(), s.range.start)),
                external: Some(ExternalIdentity {
                    source: self.snapshot.path().clone(),
                    range: s.range,
                    original_name: s.name.clone(),
                    final_name,
                }),
                ..Default::default()
            },
            ..Default::default()
        }));
        Ok(FrozenCell {
            body: CellBody::External(body),
            grid: self.grid.clone(),
            info: CellInfo { name, cell_source: None, check_flatten: false },
            usage,
            dbu_bbox,
            dbu_envelope,
            text_layers,
            pins: None,
            events: EventLog::from_runs(runs, total_events),
            bbox_cache,
            envelope_cache,
            donor_meta: OnceLock::new(),
            cold,
            assembly_token_plus_one: None,
            flags,
        })
    }

    fn build_instance_no_stream(
        &self,
        ctx: &mut GeomContext,
        r: &ExternalRefSummary,
    ) -> Result<Instance> {
        let child = self.built.get(r.target.as_ref()).ok_or_else(changed)?.clone();
        let decode_pt = |p: [i32; 2]| -> Result<Point> {
            let [x, y] = if *self.ratio == Num::ONE {
                p
            } else {
                [convert_dbu(p[0], self.ratio)?, convert_dbu(p[1], self.ratio)?]
            };
            Ok(Point::new(self.grid.dbu() * &Num::from(x), self.grid.dbu() * &Num::from(y)))
        };
        let origin = decode_pt(r.points[0])?;
        let array = if let Some((cols, rows)) = r.colrow {
            let col_pt = decode_pt(r.points[1])?;
            let row_pt = decode_pt(r.points[2])?;
            let step = |p: &Point, n: u16| -> Result<Point> {
                let n = Num::from(i32::from(n));
                Ok(Point::new(
                    (&p.x - &origin.x).div(&n).map_err(|_| changed())?,
                    (&p.y - &origin.y).div(&n).map_err(|_| changed())?,
                ))
            };
            Some(Array {
                cols,
                rows,
                col_step: step(&col_pt, cols)?,
                row_step: step(&row_pt, rows)?,
            })
        } else {
            None
        };
        let mag = r.mag.map(|b| Real8::from_bytes(b)?.to_num()).transpose()?;
        let angle = r.angle.map(|b| Real8::from_bytes(b)?.to_num()).transpose()?;
        let props = if r.has_props {
            let mut reader = RawReader::new(self.snapshot.input(), r.range, self.limits);
            let mut properties = Vec::new();
            let mut attr = 0u16;
            while let Some(rec) = reader.next_record()? {
                match rec.kind() {
                    Some(K::PropertyAttribute) => attr = word(rec.payload())?,
                    Some(K::PropertyValue) => {
                        let logical = rec.logical_bytes().ok_or_else(changed)?;
                        reserve(&mut properties, 1)?;
                        properties.push((attr, RecordString::bytes(ctx, logical)?));
                    }
                    _ => {}
                }
            }
            if properties.is_empty() { None } else { Some(Properties::new(ctx, &properties)?) }
        } else {
            None
        };
        let fields = RecordFields::new(r.elflags, r.plex, props)?;
        let spec = Reference {
            pose: Pose {
                origin,
                reflect: r.strans & 0x8000 != 0,
                abs_mag: r.strans & 4 != 0,
                abs_angle: r.strans & 2 != 0,
                mag,
                angle,
                angle_from_orient: false,
            },
            array,
            fields,
            ..Reference::default()
        };
        Ok(Instance {
            token: Arc::new(()),
            id: crate::PlacementId { place_seq: r.seq, flatten_copy: None, member: None },
            target: child,
            spec,
        })
    }
}

fn scale_box_i64(ctx: &mut GeomContext, grid: &Grid, ratio: &Num, b: [i64; 4]) -> Result<Box2> {
    let scale = grid.dbu() * ratio;
    let p0 = Point::new(&scale * &Num::from(b[0]), &scale * &Num::from(b[1]));
    let p1 = Point::new(&scale * &Num::from(b[2]), &scale * &Num::from(b[3]));
    Ok(Box2::new(ctx, p0, p1)?)
}
