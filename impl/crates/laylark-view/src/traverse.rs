//! Conservative local queries and bounded traversal of the physical reference graph.
mod orientation;
use crate::{
    Error, Result,
    budget::{Budget, Class},
    buffer, size,
};
use laylark_record::{
    Bounds, Hash, Layer, PageEntry, Segment,
    graph::{Extent, Graph, NodeId, Placement, PlacementElements, PlacementTransform},
};
pub use orientation::Orientation;

/// Borrow verified snapshots. A missing companion is a recoverable miss, never an empty page.
pub trait Inventory {
    fn segment(&self, owner: NodeId, hash: Hash) -> Option<&Segment>;
    fn has_page(&self, hash: Hash) -> bool;
    fn companion(&self, owner: NodeId, page: u32) -> Option<&[Placement]>;
    /// True only for a complete subtree whose transformed extent is safe for this query.
    /// Unknown absolute widths or unbounded descendants require false.
    fn cull_safe(&self, _node: NodeId) -> bool {
        false
    }
    /// The owner also verified descendant placement transforms and segment
    /// availability. A conservative culling box alone cannot certify a pick.
    fn certified_subtree(&self, _node: NodeId) -> bool {
        false
    }
}

#[derive(Debug)]
pub enum Visit<'a> {
    Node { node: NodeId, segment_hash: Option<Hash> },
    Page { node: NodeId, page: u32, hash: Hash },
    Reference { owner: NodeId, placement: &'a Placement },
    MissingSegment { node: NodeId, hash: Option<Hash> },
    MissingPage { node: NodeId, page: u32, hash: Hash },
    MissingCompanion { node: NodeId, page: u32 },
}

fn intersects(a: Bounds, b: Bounds) -> bool {
    (0..2).all(|i| a.min[i] <= b.max[i] && b.min[i] <= a.max[i])
}

pub fn page_candidate(page: &PageEntry, window: Option<Bounds>, layer: Option<Layer>) -> bool {
    page.uncullable
        || page.layer_bounds.iter().any(|entry| {
            layer.is_none_or(|l| l == entry.layer)
                && (entry.has_absolute_width || window.is_none_or(|w| intersects(w, entry.bounds)))
        })
}

fn outside(extent: Extent, window: Option<Bounds>) -> bool {
    matches!((extent, window), (Extent::Known(b), Some(w)) if !intersects(w, b))
}

// Inverse translation is exact. For every other transform visit the child without a local
// window. An array is one edge, even if a billion instances contribute to the viewport.
fn child_window(edge: &Placement, window: Option<Bounds>) -> Option<Bounds> {
    let PlacementTransform::Gds { origin, transform, array: None } = edge.transform else {
        return None;
    };
    if transform != Default::default() {
        return None;
    }
    let mut local = window?;
    for (i, v) in origin.into_iter().enumerate() {
        local.min[i] = local.min[i].checked_sub(i64::from(v))?;
        local.max[i] = local.max[i].checked_sub(i64::from(v))?;
    }
    Some(local)
}

pub(crate) struct Cursor {
    node: NodeId,
    window: Option<Bounds>,
    resident: usize,
    page: usize,
    row: usize,
}

impl Cursor {
    pub(crate) fn new(node: NodeId, window: Option<Bounds>) -> Self {
        Self { node, window, resident: 0, page: 0, row: 0 }
    }

    pub(crate) fn next<'a>(
        &mut self,
        graph: &'a Graph,
        source: &'a dyn Inventory,
        mut charge: impl FnMut() -> Result<()>,
        emit: &mut impl FnMut(Visit<'a>) -> Result<()>,
    ) -> Result<Option<&'a Placement>> {
        let node = self.node;
        let resident = graph.placements(node).ok_or(Error::Protocol("missing graph node"))?;
        while let Some(edge) = resident.get(self.resident) {
            charge()?;
            self.resident += 1;
            if matches!(edge.elements, PlacementElements::Reference { .. }) {
                return Ok(Some(edge));
            }
        }
        let pages = graph.reference_pages(node).ok_or(Error::Protocol("missing graph node"))?;
        while let Some(page) = pages.get(self.page) {
            if self.row == 0 {
                charge()?;
            }
            if !(source.cull_safe(node) && outside(page.extent, self.window)) {
                if let Some(rows) = source.companion(node, page.page) {
                    if size(rows.len())? != page.count {
                        return Err(Error::Protocol("incomplete companion"));
                    }
                    if let Some(row) = rows.get(self.row) {
                        charge()?;
                        if !matches!(row.elements, PlacementElements::Reference { page: id, .. } if id == page.page)
                        {
                            return Err(Error::Protocol("invalid companion row"));
                        }
                        self.row += 1;
                        return Ok(Some(row));
                    }
                } else {
                    emit(Visit::MissingCompanion { node, page: page.page })?;
                }
            }
            self.page += 1;
            self.row = 0;
        }
        Ok(None)
    }
}

fn pages<'a>(
    graph: &'a Graph,
    source: &'a dyn Inventory,
    cursor: &Cursor,
    layer: Option<Layer>,
    emit: &mut impl FnMut(Visit<'a>) -> Result<()>,
) -> Result<()> {
    let node = cursor.node;
    let value = graph.node(node).ok_or(Error::Protocol("missing graph node"))?;
    emit(Visit::Node { node, segment_hash: value.segment })?;
    let Some(segment) = value.segment.and_then(|hash| source.segment(node, hash)) else {
        return emit(Visit::MissingSegment { node, hash: value.segment });
    };
    if Some(segment.hash()) != value.segment {
        return Err(Error::Protocol("stale segment"));
    }
    for (i, entry) in segment.directory().iter().enumerate() {
        if !page_candidate(entry, cursor.window, layer) {
            continue;
        }
        let page = u32::try_from(i).map_err(|_| Error::Capacity)?;
        let hash = entry.hash;
        emit(if source.has_page(hash) {
            Visit::Page { node, page, hash }
        } else {
            Visit::MissingPage { node, page, hash }
        })?;
    }
    Ok(())
}

/// Window is in root dbu, already enlarged for glyphs. The callback can stop at any event.
pub fn walk<'a>(
    budget: &Budget<'_>,
    graph: &'a Graph,
    source: &'a dyn Inventory,
    root: NodeId,
    window: Bounds,
    layer: Option<Layer>,
    mut emit: impl FnMut(Visit<'a>) -> Result<()>,
) -> Result<()> {
    if (0..2).any(|i| window.min[i] > window.max[i]) {
        return Err(Error::Protocol("inverted viewport"));
    }
    let root_view = graph.node(root).ok_or(Error::Protocol("unknown root"))?;
    if source.cull_safe(root) && outside(root_view.extent, Some(window)) {
        return Ok(());
    }
    let _stack = budget
        .reserve(Class::Scratch, size(graph.node_count())?.checked_mul(96).ok_or(Error::Reduce)?)?;
    let mut stack = buffer(graph.node_count())?;
    let first = Cursor::new(root, Some(window));
    pages(graph, source, &first, layer, &mut emit)?;
    stack.push(first);
    while let Some(parent) = stack.last_mut() {
        let Some(edge) = parent.next(graph, source, || Ok(()), &mut emit)? else {
            stack.pop();
            continue;
        };
        if source.cull_safe(edge.child) && outside(edge.extent, parent.window) {
            continue;
        }
        let child = Cursor::new(edge.child, child_window(edge, parent.window));
        emit(Visit::Reference { owner: parent.node, placement: edge })?;
        if stack.iter().any(|frame| frame.node == child.node) {
            return Err(Error::Protocol("cyclic companion references"));
        }
        pages(graph, source, &child, layer, &mut emit)?;
        stack.push(child);
    }
    Ok(())
}
