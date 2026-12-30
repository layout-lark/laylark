//! Native references and exact placement handles (8.1.4–7).
use std::{borrow::Cow, num::NonZeroU64, sync::Arc};

use crate::{FrozenCell, Grid, LayoutError, Pin, Result, Shape, reserve};
use laylark_diag::codes;
use laylark_gds::real8::Real8;
use laylark_geom::{Box2, GeomContext, Orient, Point, RecordFields, Transform};
use laylark_num::Num;

#[derive(Clone, Debug)]
pub enum Anchor {
    Point(Point),
    Shape(Shape),
}

/// A generation-local identity. None and Some(0) are distinct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PlacementId {
    pub place_seq: u64,
    pub flatten_copy: Option<u64>,
    pub member: Option<(u16, u16)>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Array {
    pub cols: u16,
    pub rows: u16,
    pub col_step: Point,
    pub row_step: Point,
}
impl Array {
    fn validate(&self) -> Result<()> {
        if !(1..=32767).contains(&self.cols) || !(1..=32767).contains(&self.rows) {
            return Err(LayoutError::invalid(codes::E10_5, "AREF counts must be in 1..32767"));
        }
        Ok(())
    }
    fn offset(&self, p: &Point, i: u16, j: u16) -> Point {
        let coord = |x: &Num, c: &Num, r: &Num| {
            &(x + &(c * &Num::from(i32::from(i)))) + &(r * &Num::from(i32::from(j)))
        };
        Point::new(
            coord(&p.x, &self.col_step.x, &self.row_step.x),
            coord(&p.y, &self.col_step.y, &self.row_step.y),
        )
    }
    pub fn native_points(&self, origin: &Point) -> [Point; 3] {
        [origin.clone(), self.offset(origin, self.cols, 0), self.offset(origin, 0, self.rows)]
    }
}

/// Native GDS order is reflection across X, magnification, rotation, translation.
/// Retain field presence for export. Equality keys use the effective fields.
#[derive(Clone, Debug)]
pub struct Pose {
    pub origin: Point,
    pub reflect: bool,
    pub abs_mag: bool,
    pub abs_angle: bool,
    pub mag: Option<Num>,
    pub angle: Option<Num>,
    /// True for the orientation shorthand. Its derived zero angle is omitted.
    pub angle_from_orient: bool,
}
impl Default for Pose {
    fn default() -> Self {
        Self {
            origin: Point::new(0, 0),
            reflect: false,
            abs_mag: false,
            abs_angle: false,
            mag: None,
            angle: None,
            angle_from_orient: false,
        }
    }
}
impl Pose {
    pub fn new(orient: Orient, origin: Point) -> Self {
        let angle = match orient {
            Orient::R0 | Orient::MX => None,
            Orient::R90 | Orient::MXR90 => Some(90.into()),
            Orient::R180 | Orient::MY => Some(180.into()),
            Orient::R270 | Orient::MYR90 => Some(270.into()),
        };
        Self {
            origin,
            reflect: orient.mirrored(),
            angle,
            angle_from_orient: true,
            ..Self::default()
        }
    }
    pub fn flags(&self) -> u16 {
        (u16::from(self.reflect) << 15)
            | (u16::from(self.abs_mag) << 2)
            | (u16::from(self.abs_angle) << 1)
    }
    pub(crate) fn scale(&self) -> Num {
        self.mag.clone().unwrap_or(Num::ONE)
    }
    pub(crate) fn degrees(&self) -> Num {
        self.angle.clone().unwrap_or(Num::ZERO)
    }
    pub(crate) fn validate(&self) -> Result<()> {
        if !self.scale().is_positive()
            || [&self.mag, &self.angle]
                .into_iter()
                .flatten()
                .any(|v| Real8::encode_exact(v).is_err())
        {
            return Err(LayoutError::invalid(
                codes::E10_3,
                "expected positive MAG and exact REAL8 transform",
            ));
        }
        Ok(())
    }
    pub fn orient(&self) -> Option<Orient> {
        use Orient::*;
        match (self.reflect, self.degrees().rem(&Num::from(360)).ok()?.to_i64()?) {
            (false, 0) => Some(R0),
            (false, 90) => Some(R90),
            (false, 180) => Some(R180),
            (false, 270) => Some(R270),
            (true, 0) => Some(MX),
            (true, 90) => Some(MXR90),
            (true, 180) => Some(MY),
            (true, 270) => Some(MYR90),
            _ => None,
        }
    }
    pub(crate) fn orthogonal(&self) -> Result<Transform> {
        Ok(Transform::new(
            self.orient()
                .ok_or_else(|| LayoutError::invalid(codes::E9_1, "non-rational rotation"))?,
            self.origin.x.clone(),
            self.origin.y.clone(),
        ))
    }
    pub(crate) fn point(&self, ctx: &mut GeomContext, p: &Point) -> Result<Point> {
        if p.x.is_zero() && p.y.is_zero() {
            return Ok(self.origin.clone());
        }
        let m = self.scale();
        Ok(self.orthogonal()?.apply(ctx, &Point::new(&p.x * &m, &p.y * &m))?)
    }
    pub(crate) fn then(&self, ctx: &mut GeomContext, parent: &Self) -> Result<Self> {
        let angle = if self.abs_angle {
            self.degrees()
        } else if parent.reflect {
            &parent.degrees() - &self.degrees()
        } else {
            &parent.degrees() + &self.degrees()
        };
        let mag = if self.abs_mag { self.scale() } else { &self.scale() * &parent.scale() };
        let degrees = angle.rem(&Num::from(360)).expect("nonzero modulus");
        Ok(Self {
            origin: parent.point(ctx, &self.origin)?,
            reflect: self.reflect ^ parent.reflect,
            abs_mag: self.abs_mag || parent.abs_mag,
            abs_angle: self.abs_angle || parent.abs_angle,
            mag: (self.mag.is_some() || mag != Num::ONE).then_some(mag),
            angle: (!degrees.is_zero() || (self.angle.is_some() && !self.angle_from_orient))
                .then_some(degrees),
            angle_from_orient: self.angle_from_orient,
        })
    }
}

/// W15 supplies normalized correspondence bytes and the occurrence slot separately.
/// The latter is provenance only and never participates in equivalence.
#[derive(Clone, Debug, Default)]
pub struct Reference {
    pub pose: Pose,
    pub array: Option<Array>,
    pub fields: RecordFields,
    pub correspondence: Option<Arc<[u8]>>,
    pub occurrence: Option<u64>,
}

impl Reference {
    pub(crate) fn validate(&self, grid: &Grid) -> Result<()> {
        self.pose.validate()?;
        if let Some(a) = &self.array {
            a.validate()?;
        }
        grid.reference(&self.pose.origin, self.array.as_ref())
    }
}

#[derive(Clone)]
pub struct Instance {
    pub(crate) token: Arc<()>,
    pub(crate) id: PlacementId,
    pub(crate) target: Arc<FrozenCell>,
    pub(crate) spec: Reference,
}

impl std::fmt::Debug for Instance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance")
            .field("id", &self.id)
            .field("target", &self.target.info().name)
            .field("spec", &self.spec)
            .finish()
    }
}

impl Instance {
    pub fn id(&self) -> PlacementId {
        self.id
    }
    pub fn target(&self) -> &FrozenCell {
        &self.target
    }
    pub fn target_arc(&self) -> &Arc<FrozenCell> {
        &self.target
    }
    pub fn reference(&self) -> &Reference {
        &self.spec
    }
    pub fn pos(&self) -> &Point {
        &self.spec.pose.origin
    }
    /// Spec 16.5.1. This changes only the checking depth charged for this edge.
    pub fn check_depth_cost(&self) -> u64 {
        u64::from(!self.target.info().check_flatten)
    }
    pub fn member(&self, col: u16, row: u16) -> Result<Self> {
        let Some(a) = &self.spec.array else {
            return Err(LayoutError::invalid(codes::E2_2, "not an array"));
        };
        if col >= a.cols || row >= a.rows {
            return Err(LayoutError::invalid(codes::E2_7, "array index out of range"));
        }
        let mut element = self.clone();
        element.id.member = Some((col, row));
        element.spec.array = None;
        element.spec.pose.origin = a.offset(self.pos(), col, row);
        Ok(element)
    }
    pub(crate) fn copied(
        &self,
        ctx: &mut GeomContext,
        parent: &Pose,
        id: PlacementId,
    ) -> Result<Self> {
        let mut spec = self.spec.clone();
        spec.pose = self.spec.pose.then(ctx, parent)?;
        spec.pose.validate()?;
        spec.correspondence = None;
        spec.fields = RecordFields::new(spec.fields.elflags(), spec.fields.plex(), None)?;
        if let Some(a) = &mut spec.array {
            let linear = Transform::new(parent.orthogonal()?.orient, 0, 0);
            a.col_step = linear.apply(ctx, &a.col_step)?;
            a.row_step = linear.apply(ctx, &a.row_step)?;
        }
        Ok(Self { token: Arc::new(()), id, target: self.target.clone(), spec })
    }
    /// Exact extent before the single final outward rounding in the parent frame.
    pub(crate) fn extent(&self, ctx: &mut GeomContext) -> Result<Option<Box2>> {
        if self.spec.pose.orient().is_none() {
            return Err(LayoutError::invalid(codes::E8_9, "nonorthogonal instance bbox"));
        }
        let Some(b) = self.target.bbox()? else { return Ok(None) };
        Ok(Some(self.map_bounds(ctx, b)?))
    }
    pub(crate) fn map_bounds(&self, ctx: &mut GeomContext, b: &Box2) -> Result<Box2> {
        let pose = &self.spec.pose;
        let map_box = |ctx: &mut GeomContext, p: &Pose| {
            let lo = p.point(ctx, b.lower_left())?;
            let hi = p.point(ctx, b.upper_right())?;
            Ok::<_, LayoutError>(Box2::new(ctx, lo, hi)?)
        };
        let mut bounds = map_box(ctx, pose)?;
        if let Some(a) = &self.spec.array {
            for (i, j) in [(a.cols - 1, 0), (0, a.rows - 1), (a.cols - 1, a.rows - 1)] {
                let p = a.offset(self.pos(), i, j);
                let mut corner = pose.clone();
                corner.origin = p;
                let next = map_box(ctx, &corner)?;
                bounds = union_box(ctx, &bounds, &next)?;
            }
        }
        Ok(bounds)
    }
    pub fn bbox(&self, ctx: &mut GeomContext) -> Result<Option<Box2>> {
        self.extent(ctx)?.map(|b| self.target.grid().outward(ctx, &b)).transpose()
    }
    fn single(&self) -> Result<()> {
        if self.spec.array.is_some() {
            return Err(LayoutError::invalid(
                codes::E13_5,
                "index the array before querying pins or anchors",
            ));
        }
        Ok(())
    }
    pub fn anchor(&self, ctx: &mut GeomContext, name: &str) -> Result<Anchor> {
        self.single()?;
        let pose = &self.spec.pose;
        match self
            .target
            .anchor(name)
            .ok_or_else(|| LayoutError::invalid(codes::E2_7, "unknown anchor"))?
        {
            Anchor::Point(p) => Ok(Anchor::Point(pose.point(ctx, p)?)),
            Anchor::Shape(s) => Ok(Anchor::Shape(s.placed(ctx, pose)?)),
        }
    }
    pub fn pins(&self, ctx: &mut GeomContext, name: &str) -> Result<Vec<Pin>> {
        self.single()?;
        let pins = self
            .target
            .pins(name)
            .ok_or_else(|| LayoutError::invalid(codes::E2_7, "unknown pin"))?;
        let mut result = Vec::new();
        reserve(&mut result, pins.len())?;
        for p in pins {
            result.push(p.placed(ctx, &self.spec.pose)?);
        }
        Ok(result)
    }
}

/// Zero-allocation view over either a full [`Instance`] or a compact orthogonal SREF stored
/// inline inside [`crate::EventRun::PlainRef`].
#[derive(Clone, Copy)]
pub enum InstanceRef<'a> {
    Borrowed(&'a Instance),
    PlainRef {
        grid: &'a Grid,
        place_seq: u32,
        target: &'a Arc<FrozenCell>,
        occurrence_plus_one: Option<NonZeroU64>,
        origin_dbu: [i32; 2],
        orient: Orient,
        angle_from_orient: bool,
    },
}

impl std::fmt::Debug for InstanceRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Borrowed(inst) => inst.fmt(f),
            Self::PlainRef { .. } => self.to_instance().fmt(f),
        }
    }
}

pub(crate) fn expected_orient_angle(orient: Orient) -> Option<i64> {
    match orient {
        Orient::R0 | Orient::MX => None,
        Orient::R90 | Orient::MXR90 => Some(90),
        Orient::R180 | Orient::MY => Some(180),
        Orient::R270 | Orient::MYR90 => Some(270),
    }
}

pub(crate) fn plain_ref_pose(
    grid: &Grid,
    origin_dbu: [i32; 2],
    orient: Orient,
    angle_from_orient: bool,
) -> Pose {
    let origin =
        Point::new(grid.dbu() * &Num::from(origin_dbu[0]), grid.dbu() * &Num::from(origin_dbu[1]));
    let mut pose = Pose::new(orient, origin);
    pose.angle_from_orient = angle_from_orient;
    pose
}

pub(crate) fn plain_ref_reference(
    grid: &Grid,
    occurrence_plus_one: Option<NonZeroU64>,
    origin_dbu: [i32; 2],
    orient: Orient,
    angle_from_orient: bool,
) -> Reference {
    Reference {
        pose: plain_ref_pose(grid, origin_dbu, orient, angle_from_orient),
        array: None,
        fields: RecordFields::default(),
        correspondence: None,
        occurrence: occurrence_plus_one.map(|v| v.get() - 1),
    }
}

pub(crate) fn plain_ref_to_instance(
    grid: &Grid,
    place_seq: u32,
    target: &Arc<FrozenCell>,
    occurrence_plus_one: Option<NonZeroU64>,
    origin_dbu: [i32; 2],
    orient: Orient,
    angle_from_orient: bool,
) -> Instance {
    Instance {
        token: Arc::new(()),
        id: PlacementId { place_seq: u64::from(place_seq), flatten_copy: None, member: None },
        target: target.clone(),
        spec: plain_ref_reference(grid, occurrence_plus_one, origin_dbu, orient, angle_from_orient),
    }
}

impl<'a> InstanceRef<'a> {
    pub fn id(&self) -> PlacementId {
        match self {
            Self::Borrowed(inst) => inst.id(),
            Self::PlainRef { place_seq, .. } => {
                PlacementId { place_seq: u64::from(*place_seq), flatten_copy: None, member: None }
            }
        }
    }
    pub fn target(&self) -> &'a FrozenCell {
        match self {
            Self::Borrowed(inst) => inst.target(),
            Self::PlainRef { target, .. } => target,
        }
    }
    pub fn target_arc(&self) -> &'a Arc<FrozenCell> {
        match self {
            Self::Borrowed(inst) => inst.target_arc(),
            Self::PlainRef { target, .. } => target,
        }
    }
    pub fn occurrence(&self) -> Option<u64> {
        match self {
            Self::Borrowed(inst) => inst.spec.occurrence,
            Self::PlainRef { occurrence_plus_one, .. } => occurrence_plus_one.map(|v| v.get() - 1),
        }
    }
    pub fn correspondence(&self) -> Option<&'a [u8]> {
        match self {
            Self::Borrowed(inst) => inst.spec.correspondence.as_deref(),
            Self::PlainRef { .. } => None,
        }
    }
    pub fn is_absolute(&self) -> bool {
        match self {
            Self::Borrowed(inst) => inst.spec.pose.abs_mag || inst.spec.pose.abs_angle,
            Self::PlainRef { .. } => false,
        }
    }
    pub fn reference(&self) -> Cow<'a, Reference> {
        match self {
            Self::Borrowed(inst) => Cow::Borrowed(inst.reference()),
            Self::PlainRef {
                grid,
                occurrence_plus_one,
                origin_dbu,
                orient,
                angle_from_orient,
                ..
            } => Cow::Owned(plain_ref_reference(
                grid,
                *occurrence_plus_one,
                *origin_dbu,
                *orient,
                *angle_from_orient,
            )),
        }
    }
    pub fn pos(&self) -> Cow<'a, Point> {
        match self {
            Self::Borrowed(inst) => Cow::Borrowed(inst.pos()),
            Self::PlainRef { grid, origin_dbu, .. } => Cow::Owned(Point::new(
                grid.dbu() * &Num::from(origin_dbu[0]),
                grid.dbu() * &Num::from(origin_dbu[1]),
            )),
        }
    }
    pub fn check_depth_cost(&self) -> u64 {
        u64::from(!self.target().info().check_flatten)
    }
    pub fn to_instance(&self) -> Instance {
        match self {
            Self::Borrowed(inst) => (*inst).clone(),
            Self::PlainRef {
                grid,
                place_seq,
                target,
                occurrence_plus_one,
                origin_dbu,
                orient,
                angle_from_orient,
            } => plain_ref_to_instance(
                grid,
                *place_seq,
                target,
                *occurrence_plus_one,
                *origin_dbu,
                *orient,
                *angle_from_orient,
            ),
        }
    }
}

pub(crate) fn union_box(ctx: &mut GeomContext, a: &Box2, b: &Box2) -> Result<Box2> {
    Ok(Box2::new(
        ctx,
        Point::new(a.x0().min(b.x0()).clone(), a.y0().min(b.y0()).clone()),
        Point::new(a.x1().max(b.x1()).clone(), a.y1().max(b.y1()).clone()),
    )?)
}
