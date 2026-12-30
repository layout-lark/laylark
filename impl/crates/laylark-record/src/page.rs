//! Version 1 page columns and element views.

mod pack;
mod read;

pub(crate) use pack::{PageBuffer, Row, detect_rectangle};
pub use read::{
    ElementData, ElementView, Page, PageLayerStats, PageSummary, SimpleElement, VerifiedElement,
    VerifiedElementData, VerifiedPage,
};

use crate::Point;

/// Maximum encoded page size, including column headers.
pub const PAGE_SIZE: usize = 256 * 1024;

const HEADER_SIZE: usize = 4 * 4 + 1;
const WIDE_LAYER: u8 = 1;
const RECT: u8 = 0;
const POLYGON: u8 = 1;
const PATH: u8 = 2;
const SREF: u8 = 3;
const AREF: u8 = 4;
const TEXT: u8 = 5;
const RAW: u8 = 6;
const EXTERNAL: u8 = 7;
const KIND_MASK: u8 = 7;
const RAW_HAS_LAYER: u8 = 8;

fn rectangle_points(min: Point, max: Point, orientation: u8) -> [Point; 5] {
    let corners = [min, [max[0], min[1]], max, [min[0], max[1]]];
    let start = usize::from(orientation & 3);
    let step = if orientation & 4 == 0 { 1 } else { 3 };
    std::array::from_fn(|i| corners[(start + step * i) % 4])
}
