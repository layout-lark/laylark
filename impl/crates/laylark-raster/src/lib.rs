//! W26. Device-space coverage for a single physical layer and filter group.
//! Completed tiles and outgoing frames retain their W16 budget leases.
#![forbid(unsafe_code)]

mod bits;
mod changes;
pub use changes::ChangedBlocks;
mod encode;
pub mod engine;
mod grid;
pub mod planner;
mod polygon;
pub mod rgba;
pub mod rgba_direct;
pub mod spatial;
pub mod stamp;
mod stroke;
mod transfer;
pub mod viewport_texts;

pub use encode::{Frame, runs as encode_runs};
pub use grid::{Spec, project, snap};
pub use laylark_record::{
    Layer,
    display::{Encoding, Plane},
};
use laylark_view::budget::{Class, Lease};
pub use laylark_view::{
    Error, Result,
    budget::Budget,
    session::{ALL_PLANES, BASE_PLANES},
};
pub use spatial::{SPATIAL_MIN_RECTS, SpatialPage};
pub use stamp::{
    CellStamp, SharedStamps, StampAcquire, StampGuard, StampKey, StampLayer, StampLookup,
    StampTopology,
};
pub use transfer::Zoom;

/// Global y-up coordinates. Polygons require exact inputs, other shapes use snapped pixels.
pub type Point = [i64; 2];

/// A complete primitive or a W16 fill/outline contribution. All rings of a
/// polygon are supplied together and directed with the filled side on the left.
#[derive(Clone, Copy)]
pub enum Shape<'a> {
    Rect(Point, Point),
    FillRect(Point, Point),
    Triangle([Point; 3]),
    Edge(Point, Point),
    /// One diagonal of a whole rectangle after a general transform.
    Cross(Point, Point),
    /// Exact integer device coordinates only. Use SubpixelPolygon for fractional vertices.
    Polygon(&'a [&'a [Point]]),
    /// Exact device numerators with one positive denominator for the entire shape.
    SubpixelPolygon {
        rings: &'a [&'a [Point]],
        units_per_pixel: u32,
    },
    Text(Point),
    Vertex(Point),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Exact,
    Preview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ElementFilter {
    pub shapes: bool,
    pub text: bool,
    pub pins: bool,
}

impl Default for ElementFilter {
    fn default() -> Self {
        Self { shapes: true, text: true, pins: true }
    }
}

impl ElementFilter {
    pub fn is_all(self) -> bool {
        self.shapes && self.text && self.pins
    }
    pub fn needs_provenance(self) -> bool {
        self.shapes != self.pins || (self.text && !self.pins)
    }
    pub fn allows(self, is_text: bool, is_pin: bool) -> bool {
        if is_text {
            self.text && (!is_pin || self.pins)
        } else if is_pin {
            self.pins
        } else {
            self.shapes
        }
    }
}

pub struct Tile<'a> {
    changes: Option<ChangedBlocks<'a>>,
    spec: Spec,
    quality: Quality,
    bytes: Vec<u8>,
    micro: Vec<u8>,
    micro_lease: Option<Lease<'a>>,
    subpixel_limit: u64,
    element_filter: ElementFilter,
    stride: u64,
    budget: &'a Budget<'a>,
    _lease: Lease<'a>,
    work: u64,
}

/// A failed attempt cannot publish a prefix, even if a producer ignores an error.
#[must_use]
pub struct Raster<'a> {
    tile: Tile<'a>,
    failed: bool,
}

impl<'a> Raster<'a> {
    /// The first fitting factor wins. Each factor is relative to the requested
    /// step and must preserve the covered box exactly, including its far edge.
    pub fn admit(budget: &'a Budget<'a>, spec: Spec, work: u64, factors: &[u16]) -> Result<Self> {
        spec.validate()?;
        let mut left = work;
        charge(&mut left, size(factors.len())?)?;
        if factors.is_empty() || factors[0] == 0 || factors.windows(2).any(|p| p[0] >= p[1]) {
            return Err(Error::Protocol("invalid sampling plan"));
        }
        for &factor in factors {
            charge(&mut left, 1)?;
            let Some(grid) = spec.coarser(factor) else {
                continue;
            };
            match Self::new(budget, grid, left) {
                Err(Error::Reduce | Error::Capacity) => continue,
                result => return result,
            }
        }
        Err(Error::Reduce)
    }

    pub fn new(budget: &'a Budget<'a>, spec: Spec, work: u64) -> Result<Self> {
        Self::allocate(budget, spec, work, false)
    }
    fn allocate(budget: &'a Budget<'a>, spec: Spec, mut work: u64, sparse: bool) -> Result<Self> {
        spec.validate()?;
        let stride = spec.samples().div_ceil(8);
        let count = stride.checked_mul(u64::from(spec.planes.count_ones())).ok_or(Error::Reduce)?;
        // Restrict the contiguous allocation to the portable wasm32 Vec limit.
        if count > u64::from(i32::MAX.unsigned_abs()) {
            return Err(Error::Reduce);
        }
        charge(&mut work, count)?;
        let count = if sparse { 0 } else { count };
        let lease = budget.reserve(Class::Scratch, count)?;
        let n = index(count)?;
        let mut bytes = buffer(n)?;
        bytes.resize(n, 0);
        let quality = if spec.step == 1 { Quality::Exact } else { Quality::Preview };
        Ok(Self {
            tile: Tile {
                changes: None,
                spec,
                quality,
                bytes,
                micro: Vec::new(),
                micro_lease: None,
                subpixel_limit: 0,
                element_filter: ElementFilter::default(),
                stride,
                budget,
                _lease: lease,
                work,
            },
            failed: false,
        })
    }

    pub fn spec(&self) -> Spec {
        self.tile.spec
    }

    /// Enable RGBA micro/subpixel classification for whole primitives whose projected width and
    /// height are both `<= limit` device pixels (typically `2 * ks`). `0` disables micro routing.
    pub fn set_subpixel_limit(&mut self, limit: u64) {
        self.tile.subpixel_limit = limit;
    }

    pub fn subpixel_limit(&self) -> u64 {
        self.tile.subpixel_limit
    }

    pub fn set_element_filter(&mut self, filter: ElementFilter) {
        self.tile.element_filter = filter;
    }

    pub fn element_filter(&self) -> ElementFilter {
        self.tile.element_filter
    }

    pub fn paint_micro(&mut self, a: Point, b: Point) -> Result<()> {
        self.apply(|tile| tile.cover_micro(a, b))
    }

    /// Paint a micro-qualified rectangle directly into the micro coverage plane while preserving
    /// `ChangedBlocks::last` deduplication and identical work accounting to `paint(Shape::Rect)`.
    #[inline]
    pub fn paint_micro_cached(&mut self, a: Point, b: Point) -> Result<()> {
        self.apply(|tile| tile.cover_micro_cached(a, b))
    }

    /// Bitwise-OR a pre-rasterized [`StampLayer`] at `stamp_origin` (device pixels) into this
    /// raster, clipping accurately against the raster bounds on both dense and sparse tiles.
    pub fn blit_stamp_layer(
        &mut self,
        stamp_origin: Point,
        width: u16,
        row_words: u16,
        layer: &StampLayer,
    ) -> Result<()> {
        self.apply(|tile| tile.blit_stamp_layer(stamp_origin, width, row_words, layer))
    }

    pub fn paint(&mut self, shape: Shape<'_>) -> Result<()> {
        self.apply(|tile| match shape {
            Shape::Rect(a, b) => tile.rectangle(a, b, true),
            Shape::FillRect(a, b) => tile.rectangle(a, b, false),
            Shape::Triangle(p) => tile.triangle(p),
            Shape::Edge(a, b) => tile.outline(a, b),
            Shape::Cross(a, b) => tile.band(a, b, true),
            Shape::Polygon(rings) => tile.polygon(rings, 1),
            Shape::SubpixelPolygon { rings, units_per_pixel } => {
                tile.polygon(rings, units_per_pixel)
            }
            Shape::Text(p) => tile.mark(Plane::TextOrigin, p),
            Shape::Vertex(p) => tile.mark(Plane::Vertex, p),
        })
    }

    fn apply(&mut self, op: impl FnOnce(&mut Tile<'a>) -> Result<()>) -> Result<()> {
        if self.failed {
            return Err(Error::Reduce);
        }
        self.failed = true;
        charge(&mut self.tile.work, 1)?;
        op(&mut self.tile)?;
        self.failed = false;
        Ok(())
    }

    /// Reset a dense (`changes.is_none()`) raster for reuse on a new stamp tile,
    /// reusing existing `bytes` / `micro` backing capacity whenever it suffices.
    pub fn reset_dense(&mut self, spec: Spec, mut work: u64) -> Result<()> {
        self.failed = true;
        if self.tile.changes.is_some() {
            return Err(Error::Protocol("tracked raster cannot reset_dense"));
        }
        spec.validate()?;
        let stride = spec.samples().div_ceil(8);
        let count = stride.checked_mul(u64::from(spec.planes.count_ones())).ok_or(Error::Reduce)?;
        if count > u64::from(i32::MAX.unsigned_abs()) {
            return Err(Error::Reduce);
        }
        charge(&mut work, count)?;
        let n = index(count)?;
        if count > self.tile._lease.bytes() || n > self.tile.bytes.capacity() {
            let lease = self.tile.budget.reserve(Class::Scratch, count)?;
            let mut bytes = buffer(n)?;
            bytes.resize(n, 0);
            self.tile.bytes = bytes;
            self.tile._lease = lease;
        } else {
            self.tile.bytes.clear();
            self.tile.bytes.resize(n, 0);
        }
        self.tile.micro.clear();
        if self.tile.micro_lease.as_ref().is_some_and(|l| l.bytes() < stride) {
            self.tile.micro = Vec::new();
            self.tile.micro_lease = None;
        }
        self.tile.subpixel_limit = 0;
        self.tile.element_filter = ElementFilter::default();
        self.tile.spec = spec;
        self.tile.quality = if spec.step == 1 { Quality::Exact } else { Quality::Preview };
        self.tile.stride = stride;
        self.tile.work = work;
        self.failed = false;
        Ok(())
    }

    /// Borrow the completed dense [`Tile`] in place without consuming the [`Raster`] buffer.
    pub fn tile_ref(&self) -> Result<&Tile<'a>> {
        if self.failed {
            return Err(Error::Reduce);
        }
        if self.tile.changes.as_ref().is_some_and(ChangedBlocks::sparse) {
            return Err(Error::Protocol("sparse raster cannot borrow tile"));
        }
        Ok(&self.tile)
    }

    pub fn finish(self) -> Result<Tile<'a>> {
        if self.failed {
            return Err(Error::Reduce);
        }
        if self.tile.changes.as_ref().is_some_and(ChangedBlocks::sparse) {
            return Err(Error::Protocol("sparse raster cannot finish"));
        }
        Ok(self.tile)
    }
}

impl<'a> Tile<'a> {
    pub fn spec(&self) -> Spec {
        self.spec
    }
    pub fn quality(&self) -> Quality {
        self.quality
    }
    pub fn remaining_work(&self) -> u64 {
        self.work
    }
    /// Optional RGBA micro/subpixel coverage plane (top row first, low bit first).
    pub fn micro(&self) -> Option<&[u8]> {
        (!self.micro.is_empty()).then_some(self.micro.as_slice())
    }

    pub(crate) fn union_from(&mut self, other: Tile<'a>) {
        debug_assert_eq!(self.bytes.len(), other.bytes.len());
        for (dst, src) in self.bytes.iter_mut().zip(&other.bytes) {
            *dst |= *src;
        }
        if !other.micro.is_empty() {
            if self.micro.is_empty() {
                self.micro = other.micro;
                self.micro_lease = other.micro_lease;
            } else {
                debug_assert_eq!(self.micro.len(), other.micro.len());
                for (dst, src) in self.micro.iter_mut().zip(&other.micro) {
                    *dst |= *src;
                }
            }
        }
    }
}

fn charge(left: &mut u64, n: u64) -> Result<()> {
    *left = left.checked_sub(n).ok_or(Error::Reduce)?;
    Ok(())
}
fn index(n: u64) -> Result<usize> {
    usize::try_from(n).map_err(|_| Error::Reduce)
}
fn size(n: usize) -> Result<u64> {
    u64::try_from(n).map_err(|_| Error::Reduce)
}
fn buffer<T>(n: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::Reduce)?;
    Ok(v)
}
