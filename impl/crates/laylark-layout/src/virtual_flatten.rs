//! Lightweight virtual flatten spans and integer DBU orthogonal helpers.
use std::{collections::BTreeSet, ops::Range, sync::Arc};

use laylark_geom::{Box2, GeomContext, Orient, Point, RecordFields, Transform};
use laylark_num::Num;
use laylark_record::{Bounds, Layer as PhysicalLayer, graph::Extent};

use crate::{
    CopyOrigin, EventKind, FrozenCell, Grid, Instance, Layer, LayoutError, Pose, Result, Shape,
};

/// One sub-reference (SREF/AREF) inherited from a virtually flattened donor.
#[derive(Clone, Debug)]
pub struct VirtualFlattenInstance {
    pub flatten_copy: u64,
    pub donor_origin: CopyOrigin,
    pub parent_ordinal: u64,
    pub instance: Instance,
}

/// One special-layer shape inherited from a virtually flattened donor.
#[derive(Clone, Debug)]
pub struct VirtualFlattenSpecial {
    pub flatten_copy: u64,
    pub donor_origin: CopyOrigin,
    pub parent_offset: u64,
    pub kind: EventKind,
    pub layer: Layer,
    pub shape: Shape,
    pub fields: RecordFields,
}

/// Ordered reference to a virtually flattened donor within a parent cell.
pub struct VirtualFlattenSpan {
    pub place_seq: u64,
    pub donor: Arc<FrozenCell>,
    pub pose: Pose,
    pub orient: Orient,
    pub offset_dbu: [i64; 2],
    /// Half-open ordinal range in the parent cell's GDS element stream.
    pub virtual_ordinal_range: Range<u64>,
    /// Total virtual elements emitted by strictly earlier spans in the parent.
    pub preceding_virtual_elements: u64,
    pub copy_count: u64,
    pub shape_count: u64,
    pub instances: Vec<VirtualFlattenInstance>,
    pub specials: Vec<VirtualFlattenSpecial>,
    /// Sorted `flatten_copy` indices of special shapes within this span.
    pub special_copy_positions: Vec<u64>,
}

impl std::fmt::Debug for VirtualFlattenSpan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualFlattenSpan")
            .field("place_seq", &self.place_seq)
            .field("donor", &self.donor.info().name)
            .field("orient", &self.orient)
            .field("offset_dbu", &self.offset_dbu)
            .field("virtual_ordinal_range", &self.virtual_ordinal_range)
            .field("copy_count", &self.copy_count)
            .finish()
    }
}

/// Donor-local sub-reference metadata recorded at freeze time.
#[derive(Clone, Debug)]
pub(crate) struct DonorFlatInstance {
    pub(crate) flat_ordinal: u64,
    pub(crate) flat_copy: u64,
    pub(crate) donor_origin: CopyOrigin,
    pub(crate) instance: Instance,
}

/// Donor-local special-layer shape metadata recorded at freeze time.
#[derive(Clone, Debug)]
pub(crate) struct DonorFlatSpecial {
    pub(crate) flat_ordinal: u64,
    pub(crate) flat_copy: u64,
    pub(crate) donor_origin: CopyOrigin,
    pub(crate) kind: EventKind,
    pub(crate) layer: Layer,
    pub(crate) shape: Shape,
}

/// Metadata collected at `FrozenCell` freeze time to support O(1) virtual flatten
/// eligibility checks, E8-1/E8-2 guards, bbox/envelope updates, and streaming expansion.
#[derive(Default, Debug)]
pub(crate) struct DonorMeta {
    /// Sorted GDS ordinals in this cell that are pin-rendered labels (skipped on flatten).
    pub(crate) pin_label_ordinals: Vec<u64>,
    /// Sorted disjoint RLE ranges of GDS ordinals that are uncut `Shape::Box` elements.
    pub(crate) box_ordinals: Vec<Range<u64>>,
    /// Exact DBU min/max across all surviving non-pin-label physical elements.
    pub(crate) dbu_bounds: Option<[[i32; 2]; 2]>,
    /// Exact unrounded implicit bbox of this cell (independent of `set_bbox`).
    pub(crate) implicit_bbox: Option<Box2>,
    pub(crate) implicit_dbu_bbox: Option<[i64; 4]>,
    pub(crate) implicit_unavailable: bool,
    /// Layers containing non-pin text labels (including from sub-references).
    pub(crate) non_pin_text_layers: BTreeSet<Layer>,
    /// Ordinary layers with surviving non-pin-label geometry or text.
    pub(crate) ordinary_layers: BTreeSet<Layer>,
    /// True if any surviving element or instance carries GDS properties (`PROPATTR`).
    pub(crate) has_props: bool,
    /// True if any surviving ordinary element is non-area opaque (for `opaque_shapes`).
    pub(crate) has_opaque: bool,
    /// True if any surviving ordinary element is a `text_rec` (needs `TextFields::oriented()`).
    pub(crate) has_text_rec: bool,
    /// True if a special shape would fail splitting on flatten (`E10-2`).
    pub(crate) has_special_error: bool,
    /// Number of surviving physical GDS elements when this cell is flattened.
    pub(crate) flat_elements: u64,
    /// Total XY points of surviving physical elements when this cell is flattened.
    pub(crate) flat_points: u64,
    /// Number of non-reference shapes emitted when this cell is flattened.
    pub(crate) flat_shape_count: u64,
    /// Total copy count (physical elements + split special shapes) when flattened.
    pub(crate) flat_copy_count: u64,
    /// GDS element kind counts `[BOUNDARY, PATH, TEXT, BOX, NODE, SREF, AREF]` when flattened.
    pub(crate) flat_counts: [u64; 7],
    /// Physical GDS layers present when flattened (excluding pin-only label layers).
    pub(crate) physical_layers: BTreeSet<PhysicalLayer>,
    /// DBU extent of surviving physical geometry when flattened (excluding pin labels).
    pub(crate) flat_local_extent: Extent,
    /// Sub-references inherited when this cell is flattened.
    pub(crate) flat_instances: Vec<DonorFlatInstance>,
    /// Split special shapes inherited when this cell is flattened.
    pub(crate) flat_specials: Vec<DonorFlatSpecial>,
}

impl DonorMeta {
    pub(crate) fn push_box_range(&mut self, range: Range<u64>) {
        if range.is_empty() {
            return;
        }
        if let Some(last) = self.box_ordinals.last_mut()
            && last.end == range.start
        {
            last.end = range.end;
        } else {
            self.box_ordinals.push(range);
        }
    }

    pub(crate) fn is_uncut_box(&self, gds_ordinal: u64) -> bool {
        let idx = self.box_ordinals.partition_point(|r| r.end <= gds_ordinal);
        self.box_ordinals.get(idx).is_some_and(|r| r.contains(&gds_ordinal))
    }

    pub(crate) fn is_pin_label(&self, gds_ordinal: u64) -> bool {
        self.pin_label_ordinals.binary_search(&gds_ordinal).is_ok()
    }

    pub(crate) fn extend_dbu_point(&mut self, p: [i32; 2]) {
        match &mut self.dbu_bounds {
            None => self.dbu_bounds = Some([p, p]),
            Some([lo, hi]) => {
                lo[0] = lo[0].min(p[0]);
                lo[1] = lo[1].min(p[1]);
                hi[0] = hi[0].max(p[0]);
                hi[1] = hi[1].max(p[1]);
            }
        }
    }

    pub(crate) fn extend_dbu_bounds(&mut self, bounds: [[i32; 2]; 2]) {
        self.extend_dbu_point(bounds[0]);
        self.extend_dbu_point(bounds[1]);
    }
}

/// D4 2x2 row-major matrix matching `Orient::map` and `laylark_view::traverse::Orientation`.
pub(crate) fn orient_matrix(orient: Orient) -> [i8; 4] {
    match orient {
        Orient::R0 => [1, 0, 0, 1],
        Orient::R90 => [0, -1, 1, 0],
        Orient::R180 => [-1, 0, 0, -1],
        Orient::R270 => [0, 1, -1, 0],
        Orient::MX => [1, 0, 0, -1],
        Orient::MXR90 => [0, 1, 1, 0],
        Orient::MY => [-1, 0, 0, 1],
        Orient::MYR90 => [0, -1, -1, 0],
    }
}

pub(crate) fn orient_from_matrix(m: [i8; 4]) -> Orient {
    match m {
        [1, 0, 0, 1] => Orient::R0,
        [0, -1, 1, 0] => Orient::R90,
        [-1, 0, 0, -1] => Orient::R180,
        [0, 1, -1, 0] => Orient::R270,
        [1, 0, 0, -1] => Orient::MX,
        [0, 1, 1, 0] => Orient::MXR90,
        [-1, 0, 0, 1] => Orient::MY,
        [0, -1, -1, 0] => Orient::MYR90,
        _ => unreachable!("non-D4 matrix"),
    }
}

pub(crate) fn apply_orient_i64(orient: Orient, offset: [i64; 2], p: [i64; 2]) -> Option<[i64; 2]> {
    let [a, b, c, d] = orient_matrix(orient);
    let x = i64::from(a).checked_mul(p[0])?.checked_add(i64::from(b).checked_mul(p[1])?)?;
    let y = i64::from(c).checked_mul(p[0])?.checked_add(i64::from(d).checked_mul(p[1])?)?;
    Some([x.checked_add(offset[0])?, y.checked_add(offset[1])?])
}

pub(crate) fn apply_orient_i32(orient: Orient, offset: [i64; 2], p: [i32; 2]) -> Result<[i32; 2]> {
    let q = apply_orient_i64(orient, offset, [i64::from(p[0]), i64::from(p[1])])
        .ok_or_else(|| LayoutError::invalid(laylark_diag::codes::E8_2, "DBU coordinate overflow"))?;
    let x = i32::try_from(q[0])
        .map_err(|_| LayoutError::invalid(laylark_diag::codes::E8_2, "DBU coordinate overflow"))?;
    let y = i32::try_from(q[1])
        .map_err(|_| LayoutError::invalid(laylark_diag::codes::E8_2, "DBU coordinate overflow"))?;
    Ok([x, y])
}

pub(crate) fn compose_dbu(
    outer: (Orient, [i64; 2]),
    inner: (Orient, [i64; 2]),
) -> Option<(Orient, [i64; 2])> {
    let [a, b, c, d] = orient_matrix(outer.0);
    let [e, f, g, h] = orient_matrix(inner.0);
    let m = [a * e + b * g, a * f + b * h, c * e + d * g, c * f + d * h];
    let offset = apply_orient_i64(outer.0, outer.1, inner.1)?;
    Some((orient_from_matrix(m), offset))
}

pub(crate) fn transform_dbu_bounds(
    orient: Orient,
    offset: [i64; 2],
    bounds: [[i32; 2]; 2],
) -> Option<[[i32; 2]; 2]> {
    let a = apply_orient_i64(orient, offset, [i64::from(bounds[0][0]), i64::from(bounds[0][1])])?;
    let b = apply_orient_i64(orient, offset, [i64::from(bounds[1][0]), i64::from(bounds[1][1])])?;
    let lo = [i32::try_from(a[0].min(b[0])).ok()?, i32::try_from(a[1].min(b[1])).ok()?];
    let hi = [i32::try_from(a[0].max(b[0])).ok()?, i32::try_from(a[1].max(b[1])).ok()?];
    Some([lo, hi])
}

pub(crate) fn transform_extent(orient: Orient, offset: [i64; 2], extent: Extent) -> Extent {
    match extent {
        Extent::Empty => Extent::Empty,
        Extent::Unknown => Extent::Unknown,
        Extent::Known(b) => {
            let Some(a) = apply_orient_i64(orient, offset, b.min) else {
                return Extent::Unknown;
            };
            let Some(c) = apply_orient_i64(orient, offset, b.max) else {
                return Extent::Unknown;
            };
            Extent::Known(Bounds {
                min: [a[0].min(c[0]), a[1].min(c[1])],
                max: [a[0].max(c[0]), a[1].max(c[1])],
            })
        }
    }
}

pub(crate) fn union_extent(a: Extent, b: Extent) -> Extent {
    match (a, b) {
        (Extent::Unknown, _) | (_, Extent::Unknown) => Extent::Unknown,
        (Extent::Empty, x) | (x, Extent::Empty) => x,
        (Extent::Known(x), Extent::Known(y)) => Extent::Known(x.union(y)),
    }
}

pub(crate) fn map_dbu_box_i64(
    orient: Orient,
    origin: [i64; 2],
    array: Option<(u16, u16, [i64; 2], [i64; 2])>,
    b: [i64; 4],
) -> Option<[i64; 4]> {
    let p0 = apply_orient_i64(orient, origin, [b[0], b[1]])?;
    let p1 = apply_orient_i64(orient, origin, [b[2], b[3]])?;
    let base = [p0[0].min(p1[0]), p0[1].min(p1[1]), p0[0].max(p1[0]), p0[1].max(p1[1])];
    let Some((cols, rows, col_step, row_step)) = array else {
        return Some(base);
    };
    let mut out = base;
    for (i, j) in [(cols - 1, 0), (0, rows - 1), (cols - 1, rows - 1)] {
        let dx = i64::from(i)
            .checked_mul(col_step[0])?
            .checked_add(i64::from(j).checked_mul(row_step[0])?)?;
        let dy = i64::from(i)
            .checked_mul(col_step[1])?
            .checked_add(i64::from(j).checked_mul(row_step[1])?)?;
        let lo_x = base[0].checked_add(dx)?;
        let lo_y = base[1].checked_add(dy)?;
        let hi_x = base[2].checked_add(dx)?;
        let hi_y = base[3].checked_add(dy)?;
        out[0] = out[0].min(lo_x);
        out[1] = out[1].min(lo_y);
        out[2] = out[2].max(hi_x);
        out[3] = out[3].max(hi_y);
    }
    Some(out)
}

pub(crate) fn offset_to_dbu(grid: &Grid, p: &Point) -> Option<[i64; 2]> {
    grid.xy_i64(p)
}

pub(crate) fn dbu_to_transform(grid: &Grid, orient: Orient, offset: [i64; 2]) -> Transform {
    Transform::new(orient, grid.dbu() * &Num::from(offset[0]), grid.dbu() * &Num::from(offset[1]))
}

pub(crate) fn transform_box(ctx: &mut GeomContext, pose: &Pose, b: &Box2) -> Result<Box2> {
    let t = pose.orthogonal()?;
    Ok(b.transformed(ctx, &t)?)
}
