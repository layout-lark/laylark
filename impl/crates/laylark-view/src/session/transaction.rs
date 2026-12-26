use super::{Begin, End, Grid, Negotiated, Scope, Target, Viewport, positive};
use crate::{
    Error, Result,
    budget::{Budget, Class, Lease},
    size,
};
use laylark_record::display::{DisplayBlock, Payload};

// Local admission policy, not a wire limit. Covers 4096 disjoint tiles
// and bounds repeated rejected attempts within the same transaction.
const TILE_COMPARISONS: u64 = 1 << 23;

pub struct Frame<'a> {
    bytes: Vec<u8>,
    charge: Lease<'a>,
    tile: Option<Tile>,
}

#[derive(Clone, Copy)]
struct Tile {
    origin: [i32; 2],
    size: [u16; 2],
    plane: laylark_record::display::Plane,
}
impl Tile {
    fn overlaps(self, other: Self, step: u32) -> bool {
        let end =
            |t: Tile, i: usize| i64::from(t.origin[i]) + i64::from(t.size[i]) * i64::from(step);
        self.plane == other.plane
            && (0..2).all(|i| {
                i64::from(self.origin[i]) < end(other, i)
                    && i64::from(other.origin[i]) < end(self, i)
            })
    }
}

impl Frame<'_> {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Hand this whole batch to the compositor. Keep it charged until the host releases it.
pub struct Batch<'a> {
    pub begin: Begin,
    /// Received preview flag. A step of one can still be a temporary zoom preview.
    pub preview: bool,
    pub grid: Grid,
    frames: Vec<Frame<'a>>,
    retained: Retained<'a>,
}

#[derive(Default)]
struct Retained<'a> {
    pages: Vec<super::RetainedPage>,
    lease: Option<Lease<'a>>,
}

impl<'a> Batch<'a> {
    pub fn retained_pages(&self) -> &[super::RetainedPage] {
        &self.retained.pages
    }
    pub fn frames(&self) -> &[Frame<'a>] {
        &self.frames
    }
}

pub struct Transaction<'a> {
    pub(super) begin: Begin,
    pub(super) preview: bool,
    pub(super) private: bool,
    pub(super) credit: u64,
    budget: &'a Budget<'a>,
    grid: Grid,
    frames: Vec<Frame<'a>>,
    used: u64,
    failed: bool,
    comparisons_left: u64,
    retained: Retained<'a>,
}

impl<'a> Transaction<'a> {
    pub(super) fn new(
        budget: &'a Budget<'a>,
        support: Negotiated,
        view: Viewport,
        begin: Begin,
    ) -> Result<Self> {
        let Scope { target, step, covered_box, .. } = begin.scope;
        let accepted = match target {
            Target::Page { kinds, .. } => step == 1 && kinds != 0 && kinds & !support.vectors == 0,
            Target::Vectors => step == 1 && support.vectors == super::VECTOR_KINDS,
            Target::Tiles { plane_mask } => {
                step != 0 && plane_mask != 0 && plane_mask & !support.planes == 0
            }
        };
        if !accepted || !positive(covered_box) || (begin.scope.group != 0 && !support.filter_groups)
        {
            return Err(Error::Protocol("unsupported replacement scope"));
        }
        Ok(Self {
            begin,
            preview: false,
            private: false,
            credit: view.credit,
            budget,
            grid: view.grid,
            frames: Vec::new(),
            used: 0,
            failed: false,
            comparisons_left: TILE_COMPARISONS,
            retained: Retained::default(),
        })
    }

    pub fn scope(&self) -> Scope {
        self.begin.scope
    }

    /// Declare complete, validated GPU-resident pages before the first frame.
    pub fn retain_pages(&mut self, pages: &[super::RetainedPage]) -> Result<()> {
        self.admit(|tx| tx.try_retain_pages(pages))
    }

    fn try_retain_pages(&mut self, pages: &[super::RetainedPage]) -> Result<()> {
        if self.scope().target != Target::Vectors
            || self.count() != 0
            || self.retained.lease.is_some()
            || pages.windows(2).any(|p| (p[0].node, p[0].page) >= (p[1].node, p[1].page))
        {
            return Err(Error::Protocol("invalid retained set"));
        }
        let lease = self
            .budget
            .reserve(Class::Transfer, size(pages.len())?.checked_mul(40).ok_or(Error::Reduce)?)?;
        let mut owned = crate::buffer(pages.len())?;
        owned.extend_from_slice(pages);
        self.retained = Retained { pages: owned, lease: Some(lease) };
        Ok(())
    }
    pub(crate) fn fail(&mut self) {
        self.failed = true;
    }
    pub fn grid(&self) -> Grid {
        self.grid
    }
    pub fn budget(&self) -> &'a Budget<'a> {
        self.budget
    }
    pub fn key(&self) -> super::Key {
        self.begin.key
    }
    pub fn count(&self) -> u64 {
        self.frames.len() as u64
    }

    fn check(&self, frame: DisplayBlock<'_>) -> Result<u64> {
        let stamp = self.begin.key.stamp;
        if (frame.revision, frame.view) != (stamp.revision, stamp.view) {
            return Err(Error::Stale);
        }
        let scope = self.begin.scope;
        if (frame.layer, frame.group) != (scope.layer, scope.group) {
            return Err(Error::Protocol("wrong layer or filter group"));
        }
        let data = match (scope.target, frame.payload) {
            (Target::Vectors, Payload::Vectors { node, page, data, .. }) => {
                if self
                    .retained
                    .pages
                    .binary_search_by_key(&(node, page), |p| (p.node, p.page))
                    .is_ok()
                {
                    return Err(Error::Protocol("retained page retransmitted"));
                }
                data
            }
            (
                Target::Page { node, page, kinds },
                Payload::Vectors { node: owner, page: part, kind, data, .. },
            ) if (node, page) == (owner, part) && kinds & (1 << kind as u8) != 0 => data,
            (
                Target::Tiles { plane_mask },
                Payload::Tile { origin, width, height, step, plane, data, .. },
            ) if step == scope.step && plane_mask & (1 << plane as u8) != 0 => {
                for (axis, samples) in [width, height].into_iter().enumerate() {
                    let lo = i64::from(origin[axis]);
                    let hi = lo + i64::from(samples) * i64::from(step);
                    if lo < scope.covered_box.min[axis] || hi > scope.covered_box.max[axis] {
                        return Err(Error::Protocol("tile exceeds replacement box"));
                    }
                }
                data
            }
            _ => return Err(Error::Protocol("wrong frame family, key, kind or step")),
        };
        size(data.len())?.checked_add(56).ok_or(Error::Capacity)
    }

    /// Only a successful stage consumes this sequence number and transfer credit.
    pub fn stage(&mut self, sequence: u64, frame: DisplayBlock<'_>) -> Result<()> {
        self.admit(|tx| tx.try_stage(sequence, frame))
    }

    fn admit(&mut self, operation: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let result = operation(self);
        if matches!(result, Err(Error::Reduce)) {
            self.fail();
        }
        result
    }

    fn try_stage(&mut self, sequence: u64, frame: DisplayBlock<'_>) -> Result<()> {
        if sequence != self.count() || self.begin.expected.is_some_and(|n| sequence >= n) {
            return Err(Error::Protocol("unexpected frame sequence"));
        }
        let len = self.check(frame)?;
        let used = self.used.checked_add(len).ok_or(Error::Backpressure)?;
        if used > self.credit {
            return Err(Error::Backpressure);
        }
        let tile = if let Payload::Tile { origin, width, height, plane, step, .. } = frame.payload {
            let tile = Tile { origin, size: [width, height], plane };
            for other in self.frames.iter().filter_map(|f| f.tile) {
                self.comparisons_left =
                    self.comparisons_left.checked_sub(1).ok_or(Error::Reduce)?;
                if tile.overlaps(other, step) {
                    return Err(Error::Protocol("overlapping coverage tiles"));
                }
            }
            Some(tile)
        } else {
            None
        };
        // Fixed logical descriptor charge covers the staging vector slot on both targets.
        let charge =
            self.budget.reserve(Class::Transfer, len.checked_add(64).ok_or(Error::Capacity)?)?;
        let bytes = frame.encode(len)?;
        // A growing descriptor array can temporarily coexist with the previous one.
        let _overlap = self
            .budget
            .reserve(Class::Scratch, self.count().checked_mul(64).ok_or(Error::Reduce)?)?;
        self.frames.try_reserve_exact(1).map_err(|_| Error::Capacity)?;
        self.frames.push(Frame { bytes, charge, tile });
        self.used = used;
        Ok(())
    }

    /// A producer may still retry while the staged set is private.
    pub fn check_credit(&self) -> Result<()> {
        if self.used > self.credit { Err(Error::Backpressure) } else { Ok(()) }
    }

    pub(super) fn finish(mut self, end: End) -> Result<Batch<'a>> {
        if self.failed
            || !end.complete
            || self.count() != end.count
            || self.begin.expected.is_some_and(|n| n != end.count)
        {
            return Err(Error::Protocol("incomplete replacement"));
        }
        self.check_credit()?;
        let _check = self.budget.reserve(Class::Transfer, 0)?;
        for frame in &mut self.frames {
            frame.charge.present();
        }
        if let Some(lease) = &mut self.retained.lease {
            lease.present();
        }
        Ok(Batch {
            begin: self.begin,
            preview: self.preview,
            grid: self.grid,
            frames: self.frames,
            retained: self.retained,
        })
    }
}
