use crate::{Error, Result};
use laylark_record::{
    Bounds, Hash, Layer,
    display::{Capabilities, VerifiedInputs},
};

pub const VECTOR_KINDS: u16 = 0b1111;
pub const BASE_PLANES: u16 = 0b11_1111;
pub const ALL_PLANES: u16 = 0x1ff;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offer {
    pub lldb_version: u32,
    pub filter_groups: bool,
    pub vectors: u16,
    pub planes: u16,
    pub electrical: Capabilities,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Negotiated {
    pub filter_groups: bool,
    pub vectors: u16,
    pub planes: u16,
    pub electrical: Capabilities,
    pub(super) available: Capabilities,
}

impl Offer {
    pub(super) fn negotiate(self, peer: Self, inputs: VerifiedInputs) -> Result<Negotiated> {
        if self.lldb_version != 1 || peer.lldb_version != 1 {
            return Err(Error::Protocol("no common LLDB version"));
        }
        let available = Capabilities {
            connectivity: self.electrical.connectivity && peer.electrical.connectivity,
            assertions: self.electrical.assertions && peer.electrical.assertions,
            check_full: self.electrical.check_full && peer.electrical.check_full,
        };
        Ok(Negotiated {
            filter_groups: self.filter_groups && peer.filter_groups,
            vectors: self.vectors & peer.vectors & VECTOR_KINDS,
            planes: self.planes & peer.planes & ALL_PLANES,
            electrical: inputs.capabilities(available),
            available,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stamp {
    pub revision: u64,
    pub view: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Key {
    pub stamp: Stamp,
    pub request: u64,
    pub tx_id: u64,
}

/// Exact view controls. A denominator of zero is invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ratio {
    pub num: i64,
    pub den: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Grid {
    pub center: [Ratio; 2],
    pub dbu_per_pixel: Ratio,
    pub dpr: Ratio,
    pub offset: [i32; 2],
    pub cross_width: u32,
    pub halo: bool,
}

impl Grid {
    pub fn check_k(self, transmitted: Option<u32>) -> Result<u32> {
        let actual = self.style_pixel()?;
        if transmitted.is_some_and(|k| k != actual) {
            return Err(Error::Protocol("grid k disagrees with DPR"));
        }
        Ok(actual)
    }

    pub fn style_pixel(self) -> Result<u32> {
        let den = u64::from(self.dpr.den);
        if den == 0 || self.dpr.num <= 0 {
            return Err(Error::Protocol("invalid DPR"));
        }
        let num = u64::try_from(self.dpr.num).map_err(|_| Error::Capacity)?;
        u32::try_from(((num + den / 2) / den).max(1)).map_err(|_| Error::Protocol("DPR too large"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Viewport {
    pub grid: Grid,
    pub device_box: Bounds,
    pub credit: u64,
}

pub(super) fn positive(bounds: Bounds) -> bool {
    bounds.min[0] < bounds.max[0] && bounds.min[1] < bounds.max[1]
}

impl Viewport {
    pub(super) fn validate(self) -> Result<()> {
        self.grid.style_pixel()?;
        if !positive(self.device_box)
            || self.grid.center.iter().any(|r| r.den == 0)
            || self.grid.dbu_per_pixel.num <= 0
            || self.grid.dbu_per_pixel.den == 0
            || self.grid.cross_width == 0
        {
            return Err(Error::Protocol("invalid viewport"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Page {
        node: u32,
        page: u32,
        kinds: u16,
    },
    /// Full vector coverage for this layer/group in the box, across all contributing pages.
    Vectors,
    Tiles {
        plane_mask: u16,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scope {
    pub covered_box: Bounds,
    pub layer: Layer,
    pub group: u32,
    pub target: Target,
    pub step: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Begin {
    pub key: Key,
    pub scope: Scope,
    pub expected: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct End {
    pub count: u64,
    pub complete: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cancelled {
    pub key: Key,
}

impl Cancelled {
    pub const NAME: &'static str = "run:cancelled";
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Change {
    pub node: u32,
    pub segment_hash: Option<Hash>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Invalidation<'a> {
    pub stamp: Stamp,
    pub electrical: Capabilities,
    pub changes: &'a [Change],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetainedPage {
    pub node: u32,
    pub page: u32,
    pub segment_hash: Hash,
}

impl Begin {
    /// Planes retired at commit within the box and layer/group. Keep compatible
    /// supplemental planes on a same-grid baseline refresh.
    pub fn retire_mask(self, old: Stamp, old_step: u32) -> u16 {
        match self.scope.target {
            Target::Vectors => ALL_PLANES,
            Target::Page { .. } => 0,
            Target::Tiles { plane_mask } => {
                if self.key.stamp != old || self.scope.step != old_step {
                    plane_mask | (ALL_PLANES & !BASE_PLANES)
                } else {
                    plane_mask
                }
            }
        }
    }
}
