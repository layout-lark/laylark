//! Decode one layer over sealed pages, preserving u64 ordinals across frame splits.
mod mesh;
mod path;
pub mod raw;
pub use raw::{Raw, TextAttrs};
mod triangles;

use crate::{
    Error, Result,
    budget::{Budget, Class, InputBytes, Lease},
    session::{Target, Transaction},
    size,
};
use laylark_record::{
    CompactElement, ElementData, Hash, Layer, Point, Segment,
    prov::{DefaultProvenance, OriginKind},
};
pub use mesh::Contours;
use mesh::{Mesh, MeshMode};

#[derive(Clone, Copy)]
pub struct PageInput<'a> {
    pub index: u32,
    pub bytes: InputBytes<'a>,
}

pub struct Input<'a> {
    pub node: u32,
    pub segment: &'a Segment,
    /// Include adjoining pages of a split placement as seam context, in sealed order.
    pub pages: &'a [PageInput<'a>],
    pub provenance: Option<&'a DefaultProvenance>,
    /// Optional mapper from own-segment element ordinal to physical GDS ordinal for provenance lookup.
    pub map_ordinal: Option<&'a dyn Fn(u64) -> u64>,
    /// Verified immutable raw bytes supplied by the host. The decoder checks each address.
    pub external: &'a dyn Fn(Hash) -> Option<InputBytes<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// True only when all consuming instances preserve absolute widths.
    pub unit_scale: bool,
    pub frame_bytes: u32,
    pub path_scratch: u64,
    pub work: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DecodeStats {
    pub round_caps_approximated: u64,
    pub removed_edges: u64,
    pub missing_seam_context: bool,
}

#[derive(Clone, Copy)]
struct Source {
    layer: Layer,
    ordinal: u64,
    page: u32,
    placement: Option<u64>,
    is_pin: bool,
}

/// Account growable scratch at a fixed logical stride, including old/new overlap on growth.
struct Rows<'a, T> {
    budget: &'a Budget<'a>,
    data: Vec<T>,
    stride: u64,
    slots: u64,
    lease: Option<Lease<'a>>,
}

impl<'a, T> Rows<'a, T> {
    fn new(budget: &'a Budget<'a>, stride: u64) -> Self {
        Self { budget, data: Vec::new(), stride, slots: 0, lease: None }
    }

    fn room(&mut self, more: usize) -> Result<()> {
        let needed = size(self.data.len())?.checked_add(size(more)?).ok_or(Error::Reduce)?;
        if needed <= self.slots {
            return Ok(());
        }
        let slots = needed.max(self.slots.saturating_mul(2)).max(4);
        let charge = self
            .budget
            .reserve(Class::Scratch, slots.checked_mul(self.stride).ok_or(Error::Reduce)?)?;
        let add = usize::try_from(slots).map_err(|_| Error::Capacity)? - self.data.len();
        self.data.try_reserve_exact(add).map_err(|_| Error::Capacity)?;
        self.slots = slots;
        self.lease = Some(charge);
        Ok(())
    }

    fn push(&mut self, value: T) -> Result<()> {
        self.room(1)?;
        self.data.push(value);
        Ok(())
    }
}

fn covers(input: &Input<'_>, range: &std::ops::Range<u64>) -> bool {
    let find =
        |ordinal| input.segment.page_for_element(ordinal).and_then(|id| u32::try_from(id).ok());
    let (Some(lo), Some(hi)) = (find(range.start), find(range.end - 1)) else { return false };
    let start = input.pages.partition_point(|p| p.index < lo);
    let end = input.pages.partition_point(|p| p.index <= hi);
    u64::try_from(end - start).ok() == Some(u64::from(hi - lo) + 1)
}

pub fn decode(tx: &mut Transaction<'_>, input: Input<'_>, limits: Limits) -> Result<DecodeStats> {
    decode_with_contours(tx, input, limits).map(|(stats, _)| stats)
}

/// Decode as usual, retaining original polygon and path sides for coverage.
/// The contours borrow only the budget and never change the LLDB payload.
pub fn decode_with_contours<'a>(
    tx: &mut Transaction<'a>,
    input: Input<'_>,
    limits: Limits,
) -> Result<(DecodeStats, Contours<'a>)> {
    decode_inner(tx, input, limits).inspect_err(|_| tx.fail())
}

fn decode_inner<'a>(
    tx: &mut Transaction<'a>,
    input: Input<'_>,
    limits: Limits,
) -> Result<(DecodeStats, Contours<'a>)> {
    let scope = tx.scope();
    if matches!(scope.target, Target::Tiles { .. }) {
        return Err(Error::Protocol("a tile transaction cannot receive vectors"));
    }
    if input.pages.windows(2).any(|p| p[0].index >= p[1].index) {
        return Err(Error::Protocol("unordered page input"));
    }
    if let Target::Page { node, page, .. } = scope.target
        && (node != input.node || !input.pages.iter().any(|p| p.index == page))
    {
        return Err(Error::Protocol("missing requested page"));
    }
    let mut mesh = build_mesh(
        tx.budget(),
        &input,
        limits,
        MeshMode::VectorTriangles,
        Some(scope.layer),
        None,
    )?;
    mesh.emit(tx, input.node)?;
    Ok((mesh.stats, mesh.contours()))
}

/// Decode without a transport transaction. A caller may select one layer or
/// route the complete page to layer-specific masks in one traversal.
pub fn decode_mask<'a>(
    budget: &'a Budget<'a>,
    input: Input<'_>,
    limits: Limits,
    layer: Option<Layer>,
    visit: impl FnMut(Layer, laylark_record::display::Primitive, [Point; 3], bool) -> Result<()>,
) -> Result<Contours<'a>> {
    let mut mesh = build_mesh(budget, &input, limits, MeshMode::BitmapCoverage, layer, None)?;
    mesh.visit(visit)?;
    Ok(mesh.contours())
}

/// Same as `decode_mask`, also supplying the originating element ordinal so callers can
/// group multi-edge primitives per element.
pub fn decode_mask_ordinals<'a>(
    budget: &'a Budget<'a>,
    input: Input<'_>,
    limits: Limits,
    layer: Option<Layer>,
    visit: impl FnMut(Layer, u64, laylark_record::display::Primitive, [Point; 3], bool) -> Result<()>,
) -> Result<Contours<'a>> {
    let mut mesh = build_mesh(budget, &input, limits, MeshMode::BitmapCoverage, layer, None)?;
    mesh.visit_ordinals(visit)?;
    Ok(mesh.contours())
}

/// A sealed stream of independent element groups. With placement provenance
/// the whole mesh remains together so adjoining sides can cancel.
pub struct MaskChunk<'a>(Mesh<'a>);

impl<'a> MaskChunk<'a> {
    pub fn filter(&mut self, keep: impl FnMut(Point, Point) -> Result<bool>) -> Result<()> {
        self.0.filter(keep)
    }
    pub fn filter_shapes(
        &mut self,
        keep: impl FnMut(bool, Point, Point) -> Result<bool>,
    ) -> Result<()> {
        self.0.filter_shapes(keep)
    }
    pub fn filter_elements(
        &mut self,
        keep: impl FnMut(bool, bool, Point, Point) -> Result<bool>,
    ) -> Result<()> {
        self.0.filter_elements(keep)
    }
    pub fn visit(
        mut self,
        visit: impl FnMut(Layer, laylark_record::display::Primitive, [Point; 3], bool) -> Result<()>,
    ) -> Result<Contours<'a>> {
        self.0.visit(visit)?;
        Ok(self.0.contours())
    }
}

/// Return unused work credit. A large mixed page need not pin every
/// primitive and every contour alongside a full-size raster.
pub fn stream_mask<'a>(
    budget: &'a Budget<'a>,
    input: Input<'_>,
    limits: Limits,
    layer: Layer,
    mut emit: impl FnMut(MaskChunk<'a>) -> Result<()>,
) -> Result<u64> {
    let mesh = build_mesh(
        budget,
        &input,
        limits,
        MeshMode::BitmapCoverage,
        Some(layer),
        Some(&mut |m| emit(MaskChunk(m))),
    )?;
    let unused = mesh.limits.work;
    emit(MaskChunk(mesh))?;
    Ok(unused)
}

fn build_mesh<'a>(
    budget: &'a Budget<'a>,
    input: &Input<'_>,
    limits: Limits,
    mode: MeshMode,
    layer: Option<Layer>,
    mut flush: Option<&mut dyn FnMut(Mesh<'a>) -> Result<()>>,
) -> Result<Mesh<'a>> {
    let mut mesh = Mesh::new_with_mode(budget, limits, mode);
    for item in input.pages {
        let bytes = item.bytes.read(budget)?;
        let _decoded = budget.reserve(Class::Decoded, size(bytes.len())?)?;
        let page = input
            .segment
            .open_page(usize::try_from(item.index).map_err(|_| Error::Capacity)?, bytes)?;
        // Keep external payloads atomic: a missing blob must be reported
        // before publishing any prefix to the raster.
        let split = flush.is_some()
            && input.provenance.is_none()
            && input.pages.len() == 1
            && input.segment.directory()[item.index as usize].element_count > 512
            && page
                .elements()
                .all(|e| e.is_ok_and(|e| !matches!(e.data, ElementData::External { .. })));
        let mut group = 0;
        for element in page.elements() {
            let element = element?;
            let Some(layer) = element.layer.filter(|l| layer.is_none_or(|want| want == *l)) else {
                continue;
            };
            if split && group == 512 {
                let next = Mesh::new_with_mode(budget, mesh.limits, mode);
                flush.as_mut().unwrap()(std::mem::replace(&mut mesh, next))?;
                group = 0;
            }
            group += 1;
            let ordinal = element.ordinal;
            let prov_ordinal = input.map_ordinal.map_or(ordinal, |f| f(ordinal));
            let origin = input.provenance.and_then(|p| p.origins(prov_ordinal));
            // A flatten or import can span unrelated shapes even with one place_seq.
            let placement = origin.as_ref().and_then(|o| match o.kind {
                OriginKind::Place | OriginKind::RenderPin { .. } => o.origin.place_seq,
                _ => None,
            });
            mesh.stats.missing_seam_context |= origin.as_ref().is_none_or(|o| {
                o.elements.end - o.elements.start > 1
                    && !matches!(o.kind, OriginKind::External { .. })
                    && (placement.is_none() || !covers(input, &o.elements))
            });
            let is_pin = matches!(origin.as_ref().map(|o| &o.kind), Some(OriginKind::RenderPin { .. }));
            let source = Source { layer, ordinal, page: item.index, placement, is_pin };
            mesh.consume(1)?;
            let shape = match element.data {
                ElementData::Rectangle { min, max, .. } => {
                    mesh.rectangle(source, min, max)?;
                    continue;
                }
                ElementData::Polygon(points) => {
                    mesh.polygon(source, points)?;
                    continue;
                }
                ElementData::Compact(shape) => shape,
                ElementData::Raw(bytes) => {
                    raw::decode(&mut mesh, source, bytes)?;
                    continue;
                }
                ElementData::External { hash, length } => {
                    let bytes =
                        (input.external)(hash).ok_or(Error::MissingBlob(hash))?.read(budget)?;
                    if size(bytes.len())? != length || Hash::of(bytes) != hash {
                        return Err(Error::Protocol("invalid external element"));
                    }
                    raw::decode(&mut mesh, source, bytes)?;
                    continue;
                }
            };
            match shape {
                CompactElement::Path { points, width, ends, .. } => {
                    path::decode(&mut mesh, source, points, width, ends)?
                }
                CompactElement::Text { origin, text, .. } => mesh.text(source, origin, text)?,
                CompactElement::Boundary { points, .. } => mesh.polygon(source, points)?,
                CompactElement::SRef { .. } | CompactElement::ARef { .. } => {}
            }
        }
    }
    Ok(mesh)
}
