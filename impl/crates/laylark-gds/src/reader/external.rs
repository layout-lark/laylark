//! Single-pass 4 MiB sliding-window indexer for external GDSII libraries (Chapter 12).
//!
//! Validates the entire library under strict GDSII grammar (`E10-4`, including unreachable
//! orphan structures and duplicate structure names) while extracting per-structure compact
//! summaries: element byte ranges, full `SREF`/`AREF` metadata, per-`(layer, datatype)`
//! kind counts & exact integer bounds, and byte offsets for the rare non-simple elements
//! that require exact `laylark-geom` evaluation.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use laylark_diag::codes;

use super::{
    Event, ExternalSkimEvent, Input, LARGE_WINDOW_BYTES, ReadLimits, Reader, ReferenceTarget, Scope,
};
use crate::{
    ByteRange, GdsError, LimitKind, ReadPolicy, Result,
    error::{invalid, limit},
    record::RecordKind,
    units::Units,
    validate::payload,
};

/// Element kind slots inside [`ExternalLayerStats::kind_counts`].
pub const KIND_BOUNDARY: usize = 0;
pub const KIND_BOX: usize = 1;
pub const KIND_NODE: usize = 2;
pub const KIND_PATH: usize = 3;
pub const KIND_TEXT: usize = 4;

/// Per-`(source_layer, source_dtype)` aggregate statistics and fast integer bounds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalLayerStats {
    /// Element counts indexed by `[BOUNDARY, BOX, NODE, PATH, TEXT]`.
    pub kind_counts: [u64; 5],
    /// Sum of XY point counts across all elements on this source pair.
    pub total_points: u64,
    /// Byte offset of the first `DATATYPE`/`TEXTTYPE`/`BOXTYPE`/`NODETYPE` record on this pair.
    pub first_offset: u64,
    /// Opener kind of the first element on this pair (preserves exact `E12-4` messages).
    pub first_kind: RecordKind,
    /// Exact source-DBU bounds of `BOX` and non-point zero-width `PATH` elements
    /// (contributes to implicit `bbox` when physical, never to `content_envelope`).
    pub box_bbox: Option<[i32; 4]>,
    /// Exact source-DBU bounds of provably simple non-degenerate `BOUNDARY` polygons and
    /// even-width axis-aligned simple `PATH`s (contributes to both `bbox` and `content_envelope`).
    pub simple_area_bbox: Option<[i64; 4]>,
    /// True if any `PATH` on this pair has `WIDTH < 0` (`PathClass::P1` -> `Unknown` / `E8-9`).
    pub has_neg_width_path: bool,
}

impl ExternalLayerStats {
    fn new(first_offset: u64, first_kind: RecordKind) -> Self {
        Self {
            kind_counts: [0; 5],
            total_points: 0,
            first_offset,
            first_kind,
            box_bbox: None,
            simple_area_bbox: None,
            has_neg_width_path: false,
        }
    }

    pub fn total_count(&self) -> u64 {
        self.kind_counts.iter().sum()
    }

    #[inline]
    fn extend_box_bbox(&mut self, b: [i32; 4]) {
        match &mut self.box_bbox {
            None => self.box_bbox = Some(b),
            Some(cur) => {
                cur[0] = cur[0].min(b[0]);
                cur[1] = cur[1].min(b[1]);
                cur[2] = cur[2].max(b[2]);
                cur[3] = cur[3].max(b[3]);
            }
        }
    }

    #[inline]
    fn extend_simple_area_bbox(&mut self, b: [i64; 4]) {
        match &mut self.simple_area_bbox {
            None => self.simple_area_bbox = Some(b),
            Some(cur) => {
                cur[0] = cur[0].min(b[0]);
                cur[1] = cur[1].min(b[1]);
                cur[2] = cur[2].max(b[2]);
                cur[3] = cur[3].max(b[3]);
            }
        }
    }
}

/// Compact metadata for one `SREF` or `AREF` element in source DBU.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalRefSummary {
    /// 0-based source element ordinal within the enclosing structure (`Event::place_seq`).
    pub seq: u64,
    /// Absolute byte offset of the `SREF`/`AREF` opener record.
    pub offset: u64,
    /// Byte range `[opener_offset .. endel_end_offset)` of this element.
    pub range: ByteRange,
    /// `true` for `AREF`, `false` for `SREF`.
    pub is_aref: bool,
    /// Interned logical target structure name (`SNAME`).
    pub target: Arc<[u8]>,
    /// Source-DBU XY points (`points[0]` for `SREF`; `points[0..3]` for `AREF`).
    pub points: [[i32; 2]; 3],
    /// `(cols, rows)` for `AREF`, or `None` for `SREF`.
    pub colrow: Option<(u16, u16)>,
    /// `STRANS` bitflags (0 if omitted).
    pub strans: u16,
    /// Raw `MAG` Real8 bytes if present.
    pub mag: Option<[u8; 8]>,
    /// Raw `ANGLE` Real8 bytes if present.
    pub angle: Option<[u8; 8]>,
    /// Optional `ELFLAGS`.
    pub elflags: Option<u16>,
    /// Optional `PLEX`.
    pub plex: Option<i32>,
    /// `true` if `PROPATTR`/`PROPVALUE` records are present (decoded lazily from `range`).
    pub has_props: bool,
}

/// Byte range of a non-simple geometry element that needs exact `laylark-geom` bounds evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExternalComplexElem {
    pub layer: (u16, u16),
    pub range: ByteRange,
}

/// Compact summary of one validated GDSII structure for Chapter 12 external mounting.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalStructureSummary {
    pub name: Arc<[u8]>,
    /// Full structure range `[BGNSTR .. ENDSTR + 4)`.
    pub range: ByteRange,
    /// Element-only range `[first_elem_offset .. endstr_offset)` (empty if 0 elements).
    pub elem_range: ByteRange,
    pub strclass: Option<u16>,
    /// Total elements in this structure (geometry + references).
    pub element_count: u64,
    /// Distinct `SNAME` targets in first-occurrence order (for graph checks & postorder).
    pub unique_references: Vec<ReferenceTarget>,
    /// All `SREF`/`AREF` elements in stream order.
    pub refs: Vec<ExternalRefSummary>,
    /// Per-`(source_layer, source_dtype)` aggregate statistics and fast bounds.
    pub layer_stats: BTreeMap<(u16, u16), ExternalLayerStats>,
    /// Rare non-simple geometry elements requiring exact geometric evaluation when kept.
    pub complex_elems: Vec<ExternalComplexElem>,
}

/// Single-pass validated external GDSII library index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalLibraryIndex {
    pub units: Units,
    pub structures: Vec<ExternalStructureSummary>,
}

struct ActiveStructure {
    name: Arc<[u8]>,
    start: u64,
    first_elem_offset: Option<u64>,
    strclass: Option<u16>,
    element_count: u64,
    unique_references: Vec<ReferenceTarget>,
    seen_targets: BTreeSet<Arc<[u8]>>,
    last_target: Option<Arc<[u8]>>,
    refs: Vec<ExternalRefSummary>,
    layer_stats: BTreeMap<(u16, u16), ExternalLayerStats>,
    complex_elems: Vec<ExternalComplexElem>,
}

impl ActiveStructure {
    fn new(name: Arc<[u8]>, start: u64) -> Self {
        Self {
            name,
            start,
            first_elem_offset: None,
            strclass: None,
            element_count: 0,
            unique_references: Vec::new(),
            seen_targets: BTreeSet::new(),
            last_target: None,
            refs: Vec::new(),
            layer_stats: BTreeMap::new(),
            complex_elems: Vec::new(),
        }
    }

    fn record_target(&mut self, names: &mut BTreeSet<Arc<[u8]>>, at: u64, raw: &[u8]) -> Arc<[u8]> {
        if let Some(last) = &self.last_target
            && last.as_ref() == raw
        {
            return Arc::clone(last);
        }
        if let Some(existing) = self.seen_targets.get(raw) {
            let arc = Arc::clone(existing);
            self.last_target = Some(Arc::clone(&arc));
            return arc;
        }
        let target = intern_name(names, raw);
        self.seen_targets.insert(Arc::clone(&target));
        self.last_target = Some(Arc::clone(&target));
        self.unique_references
            .push(ReferenceTarget { name: Arc::clone(&target), first_offset: at });
        target
    }

    fn finish(self, endstr_offset: u64) -> ExternalStructureSummary {
        let elem_range = match self.first_elem_offset {
            Some(first) => ByteRange { start: first, end: endstr_offset },
            None => ByteRange { start: endstr_offset, end: endstr_offset },
        };
        ExternalStructureSummary {
            name: self.name,
            range: ByteRange { start: self.start, end: endstr_offset + 4 },
            elem_range,
            strclass: self.strclass,
            element_count: self.element_count,
            unique_references: self.unique_references,
            refs: self.refs,
            layer_stats: self.layer_stats,
            complex_elems: self.complex_elems,
        }
    }
}

struct ActiveElement {
    kind: RecordKind,
    opener_offset: u64,
    layer: u16,
    dtype: u16,
    dtype_offset: u64,
    pathtype: Option<i16>,
    width: Option<i32>,
    bgnextn: Option<i32>,
    endextn: Option<i32>,
    points: Vec<[i32; 2]>,
    // Reference fields:
    target: Option<Arc<[u8]>>,
    colrow: Option<(u16, u16)>,
    strans: u16,
    mag: Option<[u8; 8]>,
    angle: Option<[u8; 8]>,
    elflags: Option<u16>,
    plex: Option<i32>,
    has_props: bool,
}

impl ActiveElement {
    fn new(kind: RecordKind, opener_offset: u64) -> Self {
        Self {
            kind,
            opener_offset,
            layer: 0,
            dtype: 0,
            dtype_offset: opener_offset,
            pathtype: None,
            width: None,
            bgnextn: None,
            endextn: None,
            points: Vec::new(),
            target: None,
            colrow: None,
            strans: 0,
            mag: None,
            angle: None,
            elflags: None,
            plex: None,
            has_props: false,
        }
    }
}

struct ChargeBatch {
    pending: u64,
}

impl ChargeBatch {
    const THRESHOLD: u64 = 8 * 1024;

    const fn new() -> Self {
        Self { pending: 0 }
    }

    #[inline]
    fn add(&mut self, bytes: u64, charge: &mut impl FnMut(u64) -> Result<()>) -> Result<()> {
        self.pending = self.pending.saturating_add(bytes);
        if self.pending >= Self::THRESHOLD {
            let amount = self.pending;
            self.pending = 0;
            charge(amount)?;
        }
        Ok(())
    }

    #[inline]
    fn flush(&mut self, charge: &mut impl FnMut(u64) -> Result<()>) -> Result<()> {
        if self.pending > 0 {
            let amount = self.pending;
            self.pending = 0;
            charge(amount)?;
        }
        Ok(())
    }
}

/// Validate the entire GDSII library strictly in a single 4 MiB sliding-window pass and
/// return its compact [`ExternalLibraryIndex`].
pub fn index_external_library(
    input: Input<'_>,
    limits: ReadLimits,
) -> Result<ExternalLibraryIndex> {
    index_external_library_with_charge(input, limits, |_| Ok(()))
}

/// Single-pass strict external GDSII indexer with incremental memory charging.
///
/// Charges per structure, per distinct `(layer, datatype)` entry (O(layers), never per
/// ordinary simple rectangle), and in coarse 8 KiB batches for `SREF`/`AREF` and complex
/// element records so pathological reference bombs abort immediately before exhausting RAM.
pub fn index_external_library_with_charge(
    input: Input<'_>,
    limits: ReadLimits,
    mut charge: impl FnMut(u64) -> Result<()>,
) -> Result<ExternalLibraryIndex> {
    let mut reader = Reader::new_with_window(
        input,
        Scope::Library,
        limits,
        ReadPolicy::Strict,
        LARGE_WINDOW_BYTES,
    );
    let mut units = None;
    let mut structures = Vec::new();
    let mut names = BTreeSet::<Arc<[u8]>>::new();
    let mut current = None::<ActiveStructure>;
    let mut elem = None::<ActiveElement>;
    let mut scratch_pts = Vec::<[i32; 2]>::new();
    let mut batch = ChargeBatch::new();

    loop {
        if let Some(st) = current.as_mut()
            && elem.is_none()
        {
            reader.skim_external_elements(|ev| match ev {
                ExternalSkimEvent::Boundary {
                    opener_offset,
                    dtype_offset,
                    end_offset,
                    layer,
                    xy_payload,
                } => {
                    st.first_elem_offset.get_or_insert(opener_offset);
                    st.element_count += 1;
                    let npts = (xy_payload.len() / 8) as u64;
                    let mut inserted = false;
                    let stats = st.layer_stats.entry(layer).or_insert_with(|| {
                        inserted = true;
                        ExternalLayerStats::new(dtype_offset, RecordKind::Boundary)
                    });
                    if inserted {
                        charge(96)?;
                    }
                    stats.kind_counts[KIND_BOUNDARY] += 1;
                    stats.total_points += npts;
                    if let Some(bbox) = classify_boundary_raw(xy_payload, &mut scratch_pts) {
                        stats.extend_simple_area_bbox(bbox);
                    } else {
                        batch.add(24, &mut charge)?;
                        st.complex_elems.push(ExternalComplexElem {
                            layer,
                            range: ByteRange { start: opener_offset, end: end_offset },
                        });
                    }
                    Ok(())
                }
                ExternalSkimEvent::Box { opener_offset, dtype_offset, layer, xy_payload } => {
                    st.first_elem_offset.get_or_insert(opener_offset);
                    st.element_count += 1;
                    let mut inserted = false;
                    let stats = st.layer_stats.entry(layer).or_insert_with(|| {
                        inserted = true;
                        ExternalLayerStats::new(dtype_offset, RecordKind::Box)
                    });
                    if inserted {
                        charge(96)?;
                    }
                    stats.kind_counts[KIND_BOX] += 1;
                    stats.total_points += 5;
                    if let Some(bbox) = xy_payload_bbox_i32(xy_payload) {
                        stats.extend_box_bbox(bbox);
                    }
                    Ok(())
                }
                ExternalSkimEvent::Text { opener_offset, dtype_offset, layer } => {
                    st.first_elem_offset.get_or_insert(opener_offset);
                    st.element_count += 1;
                    let mut inserted = false;
                    let stats = st.layer_stats.entry(layer).or_insert_with(|| {
                        inserted = true;
                        ExternalLayerStats::new(dtype_offset, RecordKind::Text)
                    });
                    if inserted {
                        charge(96)?;
                    }
                    stats.kind_counts[KIND_TEXT] += 1;
                    stats.total_points += 1;
                    Ok(())
                }
                ExternalSkimEvent::Path {
                    opener_offset,
                    dtype_offset,
                    end_offset,
                    layer,
                    pathtype,
                    width,
                    xy_payload,
                } => {
                    st.first_elem_offset.get_or_insert(opener_offset);
                    st.element_count += 1;
                    let npts = (xy_payload.len() / 8) as u64;
                    let mut inserted = false;
                    let stats = st.layer_stats.entry(layer).or_insert_with(|| {
                        inserted = true;
                        ExternalLayerStats::new(dtype_offset, RecordKind::Path)
                    });
                    if inserted {
                        charge(96)?;
                    }
                    stats.kind_counts[KIND_PATH] += 1;
                    stats.total_points += npts;
                    let prev_complex = st.complex_elems.len();
                    classify_path_raw(
                        stats,
                        &mut st.complex_elems,
                        layer,
                        ByteRange { start: opener_offset, end: end_offset },
                        pathtype,
                        width,
                        None,
                        None,
                        xy_payload,
                    );
                    if st.complex_elems.len() > prev_complex {
                        batch.add(24, &mut charge)?;
                    }
                    Ok(())
                }
                ExternalSkimEvent::SRef {
                    opener_offset,
                    sname_offset,
                    end_offset,
                    name,
                    strans,
                    origin,
                } => {
                    st.first_elem_offset.get_or_insert(opener_offset);
                    let seq = st.element_count;
                    st.element_count += 1;
                    let target = st.record_target(&mut names, sname_offset, name);
                    batch.add(128, &mut charge)?;
                    st.refs.push(ExternalRefSummary {
                        seq,
                        offset: opener_offset,
                        range: ByteRange { start: opener_offset, end: end_offset },
                        is_aref: false,
                        target,
                        points: [origin, [0, 0], [0, 0]],
                        colrow: None,
                        strans,
                        mag: None,
                        angle: None,
                        elflags: None,
                        plex: None,
                        has_props: false,
                    });
                    Ok(())
                }
            })?;
        }

        let Some(event) = reader.next_event()? else { break };
        let Event::Record { record, structure_offset, .. } = event else { continue };
        let at = record.offset();
        match record.kind() {
            Some(RecordKind::Units) => units = Some(payload::units(record)?),
            Some(RecordKind::StructureName) => {
                let start =
                    structure_offset.ok_or_else(|| invalid(at, "STRNAME outside a structure"))?;
                let raw_name = payload::name(record)?;
                charge(256_u64.saturating_add(raw_name.len() as u64))?;
                let name = intern_name(&mut names, raw_name);
                current = Some(ActiveStructure::new(name, start));
            }
            Some(RecordKind::StructureClass) => {
                if let Some(st) = current.as_mut()
                    && record.payload().len() == 2
                {
                    st.strclass =
                        Some(u16::from_be_bytes([record.payload()[0], record.payload()[1]]));
                }
            }
            Some(
                kind @ (RecordKind::Boundary
                | RecordKind::Box
                | RecordKind::Node
                | RecordKind::Path
                | RecordKind::Text
                | RecordKind::SRef
                | RecordKind::ARef),
            ) => {
                if let Some(st) = current.as_mut() {
                    st.first_elem_offset.get_or_insert(at);
                }
                elem = Some(ActiveElement::new(kind, at));
            }
            Some(RecordKind::Layer) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 2
                {
                    el.layer = u16::from_be_bytes([record.payload()[0], record.payload()[1]]);
                }
            }
            Some(
                RecordKind::DataType
                | RecordKind::TextType
                | RecordKind::BoxType
                | RecordKind::NodeType,
            ) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 2
                {
                    el.dtype = u16::from_be_bytes([record.payload()[0], record.payload()[1]]);
                    el.dtype_offset = at;
                }
            }
            Some(RecordKind::PathType) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 2
                {
                    el.pathtype =
                        Some(i16::from_be_bytes([record.payload()[0], record.payload()[1]]));
                }
            }
            Some(RecordKind::Width) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 4
                {
                    el.width = Some(i32::from_be_bytes(record.payload().try_into().unwrap()));
                }
            }
            Some(RecordKind::BeginExtension) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 4
                {
                    el.bgnextn = Some(i32::from_be_bytes(record.payload().try_into().unwrap()));
                }
            }
            Some(RecordKind::EndExtension) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 4
                {
                    el.endextn = Some(i32::from_be_bytes(record.payload().try_into().unwrap()));
                }
            }
            Some(RecordKind::Xy) => {
                if let Some(el) = elem.as_mut() {
                    let payload = record.payload();
                    el.points.reserve(payload.len() / 8);
                    for chunk in payload.chunks_exact(8) {
                        let x = i32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                        let y = i32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                        el.points.push([x, y]);
                    }
                }
            }
            Some(RecordKind::ReferenceName) => {
                let raw = payload::name(record)?;
                let st =
                    current.as_mut().ok_or_else(|| invalid(at, "SNAME outside a structure"))?;
                let target = st.record_target(&mut names, at, raw);
                if let Some(el) = elem.as_mut() {
                    el.target = Some(target);
                }
            }
            Some(RecordKind::ColumnsRows) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 4
                {
                    let b = record.payload();
                    el.colrow =
                        Some((u16::from_be_bytes([b[0], b[1]]), u16::from_be_bytes([b[2], b[3]])));
                }
            }
            Some(RecordKind::Transform) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 2
                {
                    let b = record.payload();
                    el.strans = u16::from_be_bytes([b[0], b[1]]);
                }
            }
            Some(RecordKind::Magnification) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 8
                {
                    el.mag = Some(record.payload().try_into().unwrap());
                }
            }
            Some(RecordKind::Angle) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 8
                {
                    el.angle = Some(record.payload().try_into().unwrap());
                }
            }
            Some(RecordKind::ElementFlags) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 2
                {
                    let b = record.payload();
                    el.elflags = Some(u16::from_be_bytes([b[0], b[1]]));
                }
            }
            Some(RecordKind::Plex) => {
                if let Some(el) = elem.as_mut()
                    && record.payload().len() == 4
                {
                    el.plex = Some(i32::from_be_bytes(record.payload().try_into().unwrap()));
                }
            }
            Some(RecordKind::PropertyAttribute | RecordKind::PropertyValue) => {
                if let Some(el) = elem.as_mut() {
                    el.has_props = true;
                }
            }
            Some(RecordKind::EndElement) => {
                if let (Some(st), Some(el)) = (current.as_mut(), elem.take()) {
                    let seq = st.element_count;
                    st.element_count += 1;
                    let end_offset = at + 4;
                    let range = ByteRange { start: el.opener_offset, end: end_offset };
                    match el.kind {
                        RecordKind::SRef | RecordKind::ARef => {
                            let target = el
                                .target
                                .ok_or_else(|| invalid(at, "reference element missing SNAME"))?;
                            let mut pts = [[0i32; 2]; 3];
                            for (dst, &src) in pts.iter_mut().zip(el.points.iter()) {
                                *dst = src;
                            }
                            batch.add(128, &mut charge)?;
                            st.refs.push(ExternalRefSummary {
                                seq,
                                offset: el.opener_offset,
                                range,
                                is_aref: el.kind == RecordKind::ARef,
                                target,
                                points: pts,
                                colrow: el.colrow,
                                strans: el.strans,
                                mag: el.mag,
                                angle: el.angle,
                                elflags: el.elflags,
                                plex: el.plex,
                                has_props: el.has_props,
                            });
                        }
                        RecordKind::Boundary => {
                            let pair = (el.layer, el.dtype);
                            let mut inserted = false;
                            let stats = st.layer_stats.entry(pair).or_insert_with(|| {
                                inserted = true;
                                ExternalLayerStats::new(el.dtype_offset, RecordKind::Boundary)
                            });
                            if inserted {
                                charge(96)?;
                            }
                            stats.kind_counts[KIND_BOUNDARY] += 1;
                            stats.total_points += el.points.len() as u64;
                            if let Some(bbox) = classify_boundary_pts(&el.points) {
                                stats.extend_simple_area_bbox(bbox);
                            } else {
                                batch.add(24, &mut charge)?;
                                st.complex_elems.push(ExternalComplexElem { layer: pair, range });
                            }
                        }
                        RecordKind::Box => {
                            let pair = (el.layer, el.dtype);
                            let mut inserted = false;
                            let stats = st.layer_stats.entry(pair).or_insert_with(|| {
                                inserted = true;
                                ExternalLayerStats::new(el.dtype_offset, RecordKind::Box)
                            });
                            if inserted {
                                charge(96)?;
                            }
                            stats.kind_counts[KIND_BOX] += 1;
                            stats.total_points += el.points.len() as u64;
                            if let Some(bbox) = points_bbox_i32(&el.points) {
                                stats.extend_box_bbox(bbox);
                            }
                        }
                        RecordKind::Node => {
                            let pair = (el.layer, el.dtype);
                            let mut inserted = false;
                            let stats = st.layer_stats.entry(pair).or_insert_with(|| {
                                inserted = true;
                                ExternalLayerStats::new(el.dtype_offset, RecordKind::Node)
                            });
                            if inserted {
                                charge(96)?;
                            }
                            stats.kind_counts[KIND_NODE] += 1;
                            stats.total_points += el.points.len() as u64;
                        }
                        RecordKind::Text => {
                            let pair = (el.layer, el.dtype);
                            let mut inserted = false;
                            let stats = st.layer_stats.entry(pair).or_insert_with(|| {
                                inserted = true;
                                ExternalLayerStats::new(el.dtype_offset, RecordKind::Text)
                            });
                            if inserted {
                                charge(96)?;
                            }
                            stats.kind_counts[KIND_TEXT] += 1;
                            stats.total_points += el.points.len() as u64;
                        }
                        RecordKind::Path => {
                            let pair = (el.layer, el.dtype);
                            let mut inserted = false;
                            let stats = st.layer_stats.entry(pair).or_insert_with(|| {
                                inserted = true;
                                ExternalLayerStats::new(el.dtype_offset, RecordKind::Path)
                            });
                            if inserted {
                                charge(96)?;
                            }
                            stats.kind_counts[KIND_PATH] += 1;
                            stats.total_points += el.points.len() as u64;
                            let prev_complex = st.complex_elems.len();
                            classify_path_pts(
                                stats,
                                &mut st.complex_elems,
                                pair,
                                range,
                                el.pathtype,
                                el.width,
                                el.bgnextn,
                                el.endextn,
                                &el.points,
                            );
                            if st.complex_elems.len() > prev_complex {
                                batch.add(24, &mut charge)?;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some(RecordKind::EndStructure) => {
                batch.flush(&mut charge)?;
                let st = current.take().ok_or_else(|| invalid(at, "ENDSTR without a structure"))?;
                structures.push(st.finish(at));
            }
            _ => {}
        }
    }
    batch.flush(&mut charge)?;
    let units = units.ok_or_else(|| invalid(0, "library has no UNITS record"))?;
    Ok(ExternalLibraryIndex { units, structures })
}

/// Validate missing targets, cycles, and depth in the subgraph reachable from `root`.
pub fn validate_external_references(
    index: &ExternalLibraryIndex,
    root: &[u8],
    limits: ReadLimits,
) -> Result<()> {
    #[derive(Clone, Copy)]
    enum Visit {
        New,
        Active,
        Done(u64),
    }
    struct Frame {
        node: usize,
        next: usize,
        height: u64,
    }
    let lookup: BTreeMap<_, _> = index
        .structures
        .iter()
        .enumerate()
        .map(|(i, structure)| (structure.name.as_ref(), i))
        .collect();
    let &root = lookup
        .get(root)
        .ok_or_else(|| GdsError::invalid(codes::E12_3, None, "root structure is absent"))?;
    let mut visits = vec![Visit::New; index.structures.len()];
    visits[root] = Visit::Active;
    let mut stack = vec![Frame { node: root, next: 0, height: 0 }];
    while !stack.is_empty() {
        let depth = u64::try_from(stack.len()).unwrap_or(u64::MAX);
        let Some(frame) = stack.last_mut() else { break };
        let Some(reference) = index.structures[frame.node].unique_references.get(frame.next) else {
            visits[frame.node] = Visit::Done(frame.height);
            stack.pop();
            continue;
        };
        let at = reference.first_offset;
        let &target = lookup.get(reference.name.as_ref()).ok_or_else(|| {
            GdsError::invalid(codes::E12_8, at, "reference target is absent from the library")
        })?;
        match visits[target] {
            Visit::Active => return Err(GdsError::invalid(codes::E12_8, at, "reference cycle")),
            Visit::Done(height) => {
                if depth.checked_add(height).is_none_or(|value| value > limits.max_reference_depth)
                {
                    return Err(limit(LimitKind::ReferenceDepth, limits.max_reference_depth, at));
                }
                frame.height = frame.height.max(1 + height);
                frame.next += 1;
            }
            Visit::New => {
                if depth > limits.max_reference_depth {
                    return Err(limit(LimitKind::ReferenceDepth, limits.max_reference_depth, at));
                }
                visits[target] = Visit::Active;
                stack.push(Frame { node: target, next: 0, height: 0 });
            }
        }
    }
    Ok(())
}

fn intern_name(names: &mut BTreeSet<Arc<[u8]>>, name: &[u8]) -> Arc<[u8]> {
    if let Some(name) = names.get(name) {
        return Arc::clone(name);
    }
    let interned: Arc<[u8]> = Arc::from(name);
    names.insert(Arc::clone(&interned));
    interned
}

#[inline]
fn xy_payload_bbox_i32(xy: &[u8]) -> Option<[i32; 4]> {
    let mut chunks = xy.chunks_exact(8);
    let first = chunks.next()?;
    let x0 = i32::from_be_bytes([first[0], first[1], first[2], first[3]]);
    let y0 = i32::from_be_bytes([first[4], first[5], first[6], first[7]]);
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (x0, y0, x0, y0);
    for c in chunks {
        let x = i32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        let y = i32::from_be_bytes([c[4], c[5], c[6], c[7]]);
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Some([min_x, min_y, max_x, max_y])
}

#[inline]
fn points_bbox_i32(pts: &[[i32; 2]]) -> Option<[i32; 4]> {
    let &[x0, y0] = pts.first()?;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (x0, y0, x0, y0);
    for &[x, y] in &pts[1..] {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Some([min_x, min_y, max_x, max_y])
}

/// Fast exact classifier for closed `BOUNDARY` XY payload bytes.
///
/// Returns `Some([min_x, min_y, max_x, max_y])` iff the polygon is provably a strictly
/// simple, non-degenerate Jordan polygon (so `Region::from_boundaries` is guaranteed to
/// succeed with exact bbox equal to the vertex bounds). Otherwise returns `None` so the
/// caller falls back to exact `laylark-geom` evaluation.
#[inline]
fn classify_boundary_raw(xy: &[u8], scratch: &mut Vec<[i32; 2]>) -> Option<[i64; 4]> {
    // Fast path: 5-point axis-aligned non-degenerate rectangle (>95% of real IC GDS polygons).
    if xy.len() == 40 {
        let p = |i: usize| -> [i32; 2] {
            let o = i * 8;
            [
                i32::from_be_bytes([xy[o], xy[o + 1], xy[o + 2], xy[o + 3]]),
                i32::from_be_bytes([xy[o + 4], xy[o + 5], xy[o + 6], xy[o + 7]]),
            ]
        };
        let a = p(0);
        let b = p(1);
        let c = p(2);
        let d = p(3);
        let e = p(4);
        if a == e {
            let h = |u: [i32; 2], v: [i32; 2]| u[1] == v[1] && u[0] != v[0];
            let v = |u: [i32; 2], v: [i32; 2]| u[0] == v[0] && u[1] != v[1];
            if (h(a, b) && v(b, c) && h(c, d) && v(d, a))
                || (v(a, b) && h(b, c) && v(c, d) && h(d, a))
            {
                let min_x = a[0].min(c[0]);
                let max_x = a[0].max(c[0]);
                let min_y = a[1].min(c[1]);
                let max_y = a[1].max(c[1]);
                if min_x < max_x && min_y < max_y {
                    return Some([
                        i64::from(min_x),
                        i64::from(min_y),
                        i64::from(max_x),
                        i64::from(max_y),
                    ]);
                }
            }
        }
    }
    let n = xy.len() / 8;
    if !(4..=17).contains(&n) {
        return None;
    }
    scratch.clear();
    for c in xy.chunks_exact(8) {
        scratch.push([
            i32::from_be_bytes([c[0], c[1], c[2], c[3]]),
            i32::from_be_bytes([c[4], c[5], c[6], c[7]]),
        ]);
    }
    classify_boundary_pts(scratch)
}

fn classify_boundary_pts(pts: &[[i32; 2]]) -> Option<[i64; 4]> {
    let n = pts.len();
    if !(4..=17).contains(&n) || pts[0] != pts[n - 1] {
        return None;
    }
    let v = &pts[..n - 1];
    let m = v.len();
    // Fast path for 4-vertex axis-aligned rectangle.
    if m == 4 {
        let [a, b, c, d] = [v[0], v[1], v[2], v[3]];
        let h = |u: [i32; 2], w: [i32; 2]| u[1] == w[1] && u[0] != w[0];
        let vert = |u: [i32; 2], w: [i32; 2]| u[0] == w[0] && u[1] != w[1];
        if (h(a, b) && vert(b, c) && h(c, d) && vert(d, a))
            || (vert(a, b) && h(b, c) && vert(c, d) && h(d, a))
        {
            let min_x = a[0].min(c[0]);
            let max_x = a[0].max(c[0]);
            let min_y = a[1].min(c[1]);
            let max_y = a[1].max(c[1]);
            if min_x < max_x && min_y < max_y {
                return Some([
                    i64::from(min_x),
                    i64::from(min_y),
                    i64::from(max_x),
                    i64::from(max_y),
                ]);
            }
        }
    }
    // Check nonzero edges, non-collinear adjacent edges, nonzero signed area, and
    // zero intersections/touches between non-adjacent edges using exact i128 arithmetic.
    let mut min_x = v[0][0];
    let mut max_x = v[0][0];
    let mut min_y = v[0][1];
    let mut max_y = v[0][1];
    let mut twice_area: i128 = 0;
    for i in 0..m {
        let p = v[i];
        let q = v[(i + 1) % m];
        let r = v[(i + 2) % m];
        if p == q {
            return None;
        }
        min_x = min_x.min(p[0]);
        max_x = max_x.max(p[0]);
        min_y = min_y.min(p[1]);
        max_y = max_y.max(p[1]);
        twice_area += i128::from(p[0]) * i128::from(q[1]) - i128::from(q[0]) * i128::from(p[1]);
        let dx1 = i128::from(q[0]) - i128::from(p[0]);
        let dy1 = i128::from(q[1]) - i128::from(p[1]);
        let dx2 = i128::from(r[0]) - i128::from(q[0]);
        let dy2 = i128::from(r[1]) - i128::from(q[1]);
        if dx1 * dy2 - dy1 * dx2 == 0 {
            return None;
        }
    }
    if twice_area == 0 {
        return None;
    }
    for i in 0..m {
        let a = v[i];
        let b = v[(i + 1) % m];
        for j in (i + 2)..m {
            if i == 0 && j == m - 1 {
                continue;
            }
            let c = v[j];
            let d = v[(j + 1) % m];
            if segments_intersect_or_touch(a, b, c, d) {
                return None;
            }
        }
    }
    Some([i64::from(min_x), i64::from(min_y), i64::from(max_x), i64::from(max_y)])
}

#[inline]
fn orient128(a: [i32; 2], b: [i32; 2], c: [i32; 2]) -> i128 {
    let abx = i128::from(b[0]) - i128::from(a[0]);
    let aby = i128::from(b[1]) - i128::from(a[1]);
    let acx = i128::from(c[0]) - i128::from(a[0]);
    let acy = i128::from(c[1]) - i128::from(a[1]);
    abx * acy - aby * acx
}

#[inline]
fn on_segment_bbox(a: [i32; 2], b: [i32; 2], p: [i32; 2]) -> bool {
    p[0] >= a[0].min(b[0])
        && p[0] <= a[0].max(b[0])
        && p[1] >= a[1].min(b[1])
        && p[1] <= a[1].max(b[1])
}

#[inline]
fn segments_intersect_or_touch(a: [i32; 2], b: [i32; 2], c: [i32; 2], d: [i32; 2]) -> bool {
    if a[0].max(b[0]) < c[0].min(d[0])
        || c[0].max(d[0]) < a[0].min(b[0])
        || a[1].max(b[1]) < c[1].min(d[1])
        || c[1].max(d[1]) < a[1].min(b[1])
    {
        return false;
    }
    let o1 = orient128(a, b, c);
    let o2 = orient128(a, b, d);
    let o3 = orient128(c, d, a);
    let o4 = orient128(c, d, b);
    if (o1 > 0 && o2 < 0 || o1 < 0 && o2 > 0) && (o3 > 0 && o4 < 0 || o3 < 0 && o4 > 0) {
        return true;
    }
    (o1 == 0 && on_segment_bbox(a, b, c))
        || (o2 == 0 && on_segment_bbox(a, b, d))
        || (o3 == 0 && on_segment_bbox(c, d, a))
        || (o4 == 0 && on_segment_bbox(c, d, b))
}

#[expect(clippy::too_many_arguments, reason = "raw path classification helper")]
fn classify_path_raw(
    stats: &mut ExternalLayerStats,
    complex: &mut Vec<ExternalComplexElem>,
    layer: (u16, u16),
    range: ByteRange,
    pathtype: Option<i16>,
    width: Option<i32>,
    bgnextn: Option<i32>,
    endextn: Option<i32>,
    xy_payload: &[u8],
) {
    let w = width.unwrap_or(0);
    if w < 0 {
        stats.has_neg_width_path = true;
        return;
    }
    let pt = pathtype.unwrap_or(0);
    if w == 0 {
        // Spec 6.2.5: only round-ended zero-width paths (P2) contribute vertex bounds to
        // implicit bbox; non-round zero-width paths are P3 (empty region, no bbox).
        if pt == 1
            && let Some(b) = xy_payload_bbox_i32(xy_payload)
            && (b[0] != b[2] || b[1] != b[3])
        {
            stats.extend_box_bbox(b);
        }
        return;
    }
    if bgnextn.is_some() || endextn.is_some() || w % 2 != 0 || !matches!(pt, 0 | 2) {
        complex.push(ExternalComplexElem { layer, range });
        return;
    }
    let h = i64::from(w / 2);
    let n = xy_payload.len() / 8;
    if n == 2 {
        let x0 = i32::from_be_bytes([xy_payload[0], xy_payload[1], xy_payload[2], xy_payload[3]]);
        let y0 = i32::from_be_bytes([xy_payload[4], xy_payload[5], xy_payload[6], xy_payload[7]]);
        let x1 = i32::from_be_bytes([xy_payload[8], xy_payload[9], xy_payload[10], xy_payload[11]]);
        let y1 =
            i32::from_be_bytes([xy_payload[12], xy_payload[13], xy_payload[14], xy_payload[15]]);
        if x0 == x1 && y0 != y1 {
            let (lo_y, hi_y) = (i64::from(y0.min(y1)), i64::from(y0.max(y1)));
            let ext = if pt == 2 { h } else { 0 };
            stats.extend_simple_area_bbox([
                i64::from(x0) - h,
                lo_y - ext,
                i64::from(x0) + h,
                hi_y + ext,
            ]);
            return;
        }
        if y0 == y1 && x0 != x1 {
            let (lo_x, hi_x) = (i64::from(x0.min(x1)), i64::from(x0.max(x1)));
            let ext = if pt == 2 { h } else { 0 };
            stats.extend_simple_area_bbox([
                lo_x - ext,
                i64::from(y0) - h,
                hi_x + ext,
                i64::from(y0) + h,
            ]);
            return;
        }
        complex.push(ExternalComplexElem { layer, range });
        return;
    }
    if pt == 2 && n >= 2 {
        let mut prev = [
            i32::from_be_bytes([xy_payload[0], xy_payload[1], xy_payload[2], xy_payload[3]]),
            i32::from_be_bytes([xy_payload[4], xy_payload[5], xy_payload[6], xy_payload[7]]),
        ];
        let mut has_seg = false;
        let mut min_x = prev[0];
        let mut max_x = prev[0];
        let mut min_y = prev[1];
        let mut max_y = prev[1];
        for c in xy_payload[8..].chunks_exact(8) {
            let cur = [
                i32::from_be_bytes([c[0], c[1], c[2], c[3]]),
                i32::from_be_bytes([c[4], c[5], c[6], c[7]]),
            ];
            if cur == prev {
                continue;
            }
            if cur[0] != prev[0] && cur[1] != prev[1] {
                complex.push(ExternalComplexElem { layer, range });
                return;
            }
            has_seg = true;
            min_x = min_x.min(cur[0]);
            max_x = max_x.max(cur[0]);
            min_y = min_y.min(cur[1]);
            max_y = max_y.max(cur[1]);
            prev = cur;
        }
        if has_seg {
            stats.extend_simple_area_bbox([
                i64::from(min_x) - h,
                i64::from(min_y) - h,
                i64::from(max_x) + h,
                i64::from(max_y) + h,
            ]);
            return;
        }
    }
    complex.push(ExternalComplexElem { layer, range });
}

#[expect(clippy::too_many_arguments, reason = "parsed path classification helper")]
fn classify_path_pts(
    stats: &mut ExternalLayerStats,
    complex: &mut Vec<ExternalComplexElem>,
    layer: (u16, u16),
    range: ByteRange,
    pathtype: Option<i16>,
    width: Option<i32>,
    bgnextn: Option<i32>,
    endextn: Option<i32>,
    pts: &[[i32; 2]],
) {
    let w = width.unwrap_or(0);
    if w < 0 {
        stats.has_neg_width_path = true;
        return;
    }
    let pt = pathtype.unwrap_or(0);
    if w == 0 {
        if pt == 1
            && let Some(b) = points_bbox_i32(pts)
            && (b[0] != b[2] || b[1] != b[3])
        {
            stats.extend_box_bbox(b);
        }
        return;
    }
    if bgnextn.is_some() || endextn.is_some() || w % 2 != 0 || !matches!(pt, 0 | 2) {
        complex.push(ExternalComplexElem { layer, range });
        return;
    }
    let h = i64::from(w / 2);
    if pts.len() == 2 {
        let [a, b] = [pts[0], pts[1]];
        if a[0] == b[0] && a[1] != b[1] {
            let (lo_y, hi_y) = (i64::from(a[1].min(b[1])), i64::from(a[1].max(b[1])));
            let ext = if pt == 2 { h } else { 0 };
            stats.extend_simple_area_bbox([
                i64::from(a[0]) - h,
                lo_y - ext,
                i64::from(a[0]) + h,
                hi_y + ext,
            ]);
            return;
        }
        if a[1] == b[1] && a[0] != b[0] {
            let (lo_x, hi_x) = (i64::from(a[0].min(b[0])), i64::from(a[0].max(b[0])));
            let ext = if pt == 2 { h } else { 0 };
            stats.extend_simple_area_bbox([
                lo_x - ext,
                i64::from(a[1]) - h,
                hi_x + ext,
                i64::from(a[1]) + h,
            ]);
            return;
        }
        complex.push(ExternalComplexElem { layer, range });
        return;
    }
    if pt == 2 && pts.len() >= 2 {
        let mut prev = pts[0];
        let mut has_seg = false;
        let mut min_x = prev[0];
        let mut max_x = prev[0];
        let mut min_y = prev[1];
        let mut max_y = prev[1];
        for &cur in &pts[1..] {
            if cur == prev {
                continue;
            }
            if cur[0] != prev[0] && cur[1] != prev[1] {
                complex.push(ExternalComplexElem { layer, range });
                return;
            }
            has_seg = true;
            min_x = min_x.min(cur[0]);
            max_x = max_x.max(cur[0]);
            min_y = min_y.min(cur[1]);
            max_y = max_y.max(cur[1]);
            prev = cur;
        }
        if has_seg {
            stats.extend_simple_area_bbox([
                i64::from(min_x) - h,
                i64::from(min_y) - h,
                i64::from(max_x) + h,
                i64::from(max_y) + h,
            ]);
            return;
        }
    }
    complex.push(ExternalComplexElem { layer, range });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_rec(out: &mut Vec<u8>, header: u16, payload: &[u8]) {
        let len = u16::try_from(4 + payload.len()).unwrap();
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&header.to_be_bytes());
        out.extend_from_slice(payload);
    }

    fn build_lib_header(out: &mut Vec<u8>) {
        push_rec(out, 0x0002, &600u16.to_be_bytes());
        push_rec(out, 0x0102, &[0; 24]);
        push_rec(out, 0x0206, b"LIB\0");
        push_rec(
            out,
            0x0305,
            &[
                0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
                0x5a, 0x53,
            ],
        );
    }

    #[test]
    fn incremental_charge_aborts_sref_bomb_and_keeps_rectangles_o_layers() {
        // 1. SREF bomb with 20_000 SREFs (~2.56 MiB index cost) aborts mid-stream under 64 KiB cap.
        let mut sref_gds = Vec::new();
        build_lib_header(&mut sref_gds);
        push_rec(&mut sref_gds, 0x0502, &[0; 24]);
        push_rec(&mut sref_gds, 0x0606, b"LEAF");
        push_rec(&mut sref_gds, 0x0700, &[]);
        push_rec(&mut sref_gds, 0x0502, &[0; 24]);
        push_rec(&mut sref_gds, 0x0606, b"TOP\0");
        for i in 0..20_000i32 {
            push_rec(&mut sref_gds, 0x0a00, &[]);
            push_rec(&mut sref_gds, 0x1206, b"LEAF");
            let mut xy = [0u8; 8];
            xy[0..4].copy_from_slice(&(i * 10).to_be_bytes());
            push_rec(&mut sref_gds, 0x1003, &xy);
            push_rec(&mut sref_gds, 0x1100, &[]);
        }
        push_rec(&mut sref_gds, 0x0700, &[]);
        push_rec(&mut sref_gds, 0x0400, &[]);

        let limits = ReadLimits {
            max_bytes: u64::MAX,
            max_records: u64::MAX,
            max_structures: u64::MAX,
            max_reference_depth: 50,
            max_record_bytes: 65534,
        };
        let cap = 64 * 1024u64;
        let mut charged = 0u64;
        let err = index_external_library_with_charge(Input::Slice(&sref_gds), limits, |bytes| {
            charged = charged.saturating_add(bytes);
            if charged > cap {
                return Err(GdsError::Limit { kind: LimitKind::Bytes, limit: cap, offset: None });
            }
            Ok(())
        })
        .unwrap_err();
        assert!(matches!(err, GdsError::Limit { kind: LimitKind::Bytes, .. }));
        assert!(charged <= cap + 16 * 1024, "charged {charged} far exceeded cap {cap}");

        // 2. Ordinary simple rectangles charge O(layers) only (never per-rectangle).
        let mut rect_gds = Vec::new();
        build_lib_header(&mut rect_gds);
        push_rec(&mut rect_gds, 0x0502, &[0; 24]);
        push_rec(&mut rect_gds, 0x0606, b"RECTS\0");
        for i in 0..5_000i32 {
            let x0 = i * 20;
            let pts = [x0, 0, x0 + 10, 0, x0 + 10, 10, x0, 10, x0, 0];
            let mut xy = [0u8; 40];
            for (slot, val) in xy.chunks_exact_mut(4).zip(pts) {
                slot.copy_from_slice(&val.to_be_bytes());
            }
            push_rec(&mut rect_gds, 0x0800, &[]);
            push_rec(&mut rect_gds, 0x0d02, &1u16.to_be_bytes());
            push_rec(&mut rect_gds, 0x0e02, &0u16.to_be_bytes());
            push_rec(&mut rect_gds, 0x1003, &xy);
            push_rec(&mut rect_gds, 0x1100, &[]);
        }
        push_rec(&mut rect_gds, 0x0700, &[]);
        push_rec(&mut rect_gds, 0x0400, &[]);

        let mut rect_charged = 0u64;
        let idx = index_external_library_with_charge(Input::Slice(&rect_gds), limits, |bytes| {
            rect_charged += bytes;
            Ok(())
        })
        .unwrap();
        assert_eq!(idx.structures[0].element_count, 5_000);
        assert!(
            rect_charged < 1024,
            "ordinary rectangles must charge O(layers), got {rect_charged}"
        );
    }
}
