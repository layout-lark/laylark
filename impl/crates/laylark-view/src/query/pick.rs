//! Pick on original dbu geometry. Bounded DFS and exact lattice inversion.
mod array;
mod certify;
mod geometry;
mod stroke;
mod walk;

use super::*;
use crate::budget::Lease;
use laylark_num::Num;
use laylark_record::{
    Bounds, Layer,
    graph::{Extent, PlacementElements, PlacementOrigin, PlacementTransform},
};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CellDisplay {
    #[default]
    Full,
    Frame,
    Hide,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CellAction {
    Expand,
    Frame,
    Hide,
}

/// Single authoritative hierarchy decision shared by vector, RGBA (Direct/Cached/Reference),
/// and pick traversals:
/// - `level > 0`: child filter (`Hide` / `Frame`) applies first;
/// - `max_depth`: any cell at `level >= max_depth` renders as a `Frame` (never descending deeper).
pub fn resolve_cell_action(
    level: u32,
    max_depth: Option<u32>,
    child_mode: CellDisplay,
) -> CellAction {
    if level > 0 {
        match child_mode {
            CellDisplay::Hide => return CellAction::Hide,
            CellDisplay::Frame => return CellAction::Frame,
            CellDisplay::Full => {}
        }
    }
    if max_depth.is_some_and(|m| level >= m) {
        return CellAction::Frame;
    }
    CellAction::Expand
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ObjectFilter {
    pub shapes: bool,
    pub text: bool,
    pub pins: bool,
    pub cells: CellDisplay,
    pub external_gds: CellDisplay,
}

impl Default for ObjectFilter {
    fn default() -> Self {
        Self {
            shapes: true,
            text: true,
            pins: true,
            cells: CellDisplay::Full,
            external_gds: CellDisplay::Full,
        }
    }
}

impl ObjectFilter {
    pub fn is_all(self) -> bool {
        self == Self::default()
    }
    pub fn normalize_for_standalone_gds(self, standalone_gds: bool) -> Self {
        if standalone_gds {
            Self { pins: self.shapes, external_gds: CellDisplay::Full, ..self }
        } else {
            self
        }
    }
    pub fn allows_element(self, is_text: bool, is_pin: bool) -> bool {
        if is_text {
            self.text && (!is_pin || self.pins)
        } else if is_pin {
            self.pins
        } else {
            self.shapes
        }
    }
    pub fn child_mode(self, is_external_macro: bool) -> CellDisplay {
        if is_external_macro { self.external_gds } else { self.cells }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Level,
    Through,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Coarse,
    Exact,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Kind {
    Text,
    El,
    Box,
    Inst,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Step {
    pub owner: NodeId,
    pub element: u64,
    pub child: NodeId,
    pub place_seq: Option<u64>,
    pub flatten_copy: Option<u64>,
    /// None for SREF, zero-based [column, row] for AREF.
    pub array: Option<[u16; 2]>,
}

#[derive(Clone, Copy, Debug)]
pub struct Pick<'a> {
    pub root: NodeId,
    /// Closed root dbu box. Equal endpoints select a point.
    pub window: Bounds,
    pub layers: &'a [Layer],
    pub mode: Mode,
    pub limit: u32,
    pub max_depth: u32,
    /// Display instances at this path length as boxes instead of opening them.
    pub stop_depth: Option<u32>,
    pub work: u64,
    pub path_scratch: u64,
}

impl Pick<'_> {
    fn depth_limit(&self) -> u32 {
        let depth = self.max_depth.min(self.stop_depth.unwrap_or(u32::MAX));
        if self.mode == Mode::Level { depth.min(1) } else { depth }
    }
    fn stopped(&self, depth: usize) -> bool {
        (self.mode == Mode::Level && depth > 0)
            || self.stop_depth.is_some_and(|d| depth >= d as usize)
    }
}

#[derive(Debug)]
pub struct Hit {
    pub node: NodeId,
    pub path: Vec<Step>,
    pub layer: Layer,
    pub ordinal: Option<u64>,
    pub kind: Kind,
    pub pending: Option<Need>,
    pub area: Num,
}

pub struct Picks<'a> {
    pub ticket: Ticket,
    pub stage: Stage,
    pub truncated: bool,
    pub first_missing: Option<Need>,
    hits: Vec<Hit>,
    _lease: Lease<'a>,
}
impl Picks<'_> {
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }
}

type P = [Num; 2];
#[derive(Clone)]
struct Window {
    lo: P,
    hi: P,
}
impl From<Bounds> for Window {
    fn from(b: Bounds) -> Self {
        Self { lo: b.min.map(Num::from), hi: b.max.map(Num::from) }
    }
}
impl Window {
    fn overlaps(&self, other: &Self) -> bool {
        (0..2).all(|i| self.lo[i] <= other.hi[i] && self.hi[i] >= other.lo[i])
    }
    fn area(&self) -> Num {
        &(&self.hi[0] - &self.lo[0]) * &(&self.hi[1] - &self.lo[1])
    }
    fn include(&mut self, p: &P) {
        for (i, x) in p.iter().enumerate() {
            if x < &self.lo[i] {
                self.lo[i] = x.clone();
            }
            if x > &self.hi[i] {
                self.hi[i] = x.clone();
            }
        }
    }
    fn corners(&self) -> [P; 4] {
        let [a, b] = &self.lo;
        let [c, d] = &self.hi;
        [self.lo.clone(), [c.clone(), b.clone()], self.hi.clone(), [a.clone(), d.clone()]]
    }
}
fn div(a: &Num, b: &Num) -> Result<Num> {
    a.div(b).map_err(|_| Error::Unavailable("singular transform"))
}
fn point([x, y]: laylark_record::Point) -> P {
    [Num::from(x), Num::from(y)]
}

impl<'a> Query<'a> {
    pub fn pick(&self, request: Pick<'_>) -> Result<Picks<'a>> {
        self.pick_inner(request, false, ObjectFilter::default())
    }

    pub fn pick_layers(&self, request: Pick<'_>) -> Result<Picks<'a>> {
        self.pick_inner(request, true, ObjectFilter::default())
    }

    pub fn pick_filtered(&self, request: Pick<'_>, filter: ObjectFilter) -> Result<Picks<'a>> {
        self.pick_inner(request, false, filter)
    }

    pub fn pick_layers_filtered(
        &self,
        request: Pick<'_>,
        filter: ObjectFilter,
    ) -> Result<Picks<'a>> {
        self.pick_inner(request, true, filter)
    }

    fn pick_inner(
        &self,
        mut request: Pick<'_>,
        dedup_layers: bool,
        filter: ObjectFilter,
    ) -> Result<Picks<'a>> {
        if request.limit == 0
            || request.layers.is_empty()
            || request.layers.windows(2).any(|w| w[0] >= w[1])
            || (0..2).any(|i| request.window.min[i] > request.window.max[i])
        {
            return Err(Error::Protocol("invalid pick window, layers or limit"));
        }
        if dedup_layers {
            request.limit = request.limit.min(u32::try_from(request.layers.len()).unwrap_or(u32::MAX));
        }
        consume(&mut request.work, 1)?; // root node, before allocating traversal state
        let depth = size(self.record.graph.node_count())?.min(u64::from(request.depth_limit()) + 1);
        let path_bytes = if dedup_layers {
            64
        } else {
            depth.checked_mul(64).ok_or(Error::Reduce)?
        };
        let bytes =
            (path_bytes + 512).checked_mul(u64::from(request.limit) + 1).ok_or(Error::Reduce)?;
        let lease = self.budget.reserve(Class::Decoded, bytes)?;
        let mut result = Picks {
            ticket: self.ticket,
            stage: Stage::Exact,
            truncated: false,
            first_missing: None,
            hits: crate::buffer(index(request.limit)?)?,
            _lease: lease,
        };
        walk::run(self, request, &mut result, dedup_layers, filter)?;
        Ok(result)
    }
}

fn rank(hit: &Hit) -> (bool, &Num, &[Step], NodeId, Option<u64>, Layer, Kind) {
    (hit.kind != Kind::Text, &hit.area, &hit.path, hit.node, hit.ordinal, hit.layer, hit.kind)
}
impl Picks<'_> {
    fn missing(&mut self, need: Need) {
        self.stage = Stage::Coarse;
        self.first_missing.get_or_insert(need);
    }

    fn insert(&mut self, mut hit: Hit, path: &[Step], limit: u32) -> Result<()> {
        if let Some(need) = hit.pending {
            self.missing(need);
        }
        hit.path.try_reserve_exact(path.len()).map_err(|_| Error::Capacity)?;
        hit.path.extend_from_slice(path);
        let i = self.hits.partition_point(|h| rank(h) <= rank(&hit));
        if self.hits.len() == index(limit)? {
            self.truncated = true;
            if i == self.hits.len() {
                return Ok(());
            }
            self.hits.pop();
        }
        self.hits.insert(i, hit);
        Ok(())
    }
}
