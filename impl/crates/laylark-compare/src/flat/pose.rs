use laylark_gds::record::RecordKind as Kind;
use laylark_geom::{GeomContext, GeomResult, Orient, Point, Transform};
use laylark_num::Num;

use crate::{
    FieldValue, TextOrientationSource,
    model::{Element, Field},
};

use super::report::UncomparedReason;

#[derive(Clone, Copy, Default)]
struct Orientation {
    turns: u8,
    angle_offset: Option<u64>,
    reflection_offset: Option<u64>,
}

impl Orientation {
    fn from_reference(element: &Element) -> Result<Self, UncomparedReason> {
        let flags = element.integer(Kind::Transform);
        if flags & 6 != 0 {
            return Err(UncomparedReason::AbsoluteTransform);
        }
        if real(element, Kind::Magnification).is_some_and(|value| value != &Num::ONE) {
            return Err(UncomparedReason::NonUnitScale);
        }
        let angle = real(element, Kind::Angle).unwrap_or(&Num::ZERO);
        let turns = match normalize_angle(angle).to_i64() {
            Some(0) => 0,
            Some(90) => 1,
            Some(180) => 2,
            Some(270) => 3,
            _ => return Err(UncomparedReason::NonOrthogonalRotation),
        };
        Ok(Self {
            turns,
            angle_offset: (turns != 0).then(|| offset(element, Kind::Angle).unwrap()),
            reflection_offset: (flags & 0x8000 != 0)
                .then(|| offset(element, Kind::Transform).unwrap()),
        })
    }

    fn compose(self, child: Self) -> Self {
        let turns = if self.reflection_offset.is_some() {
            self.turns + 4 - child.turns
        } else {
            self.turns + child.turns
        } % 4;
        Self {
            turns,
            // Keep one source for the net rotation without copying the path
            // into every placed label. A cancelled rotation has no source.
            angle_offset: if turns == 0 { None } else { child.angle_offset.or(self.angle_offset) },
            reflection_offset: self.reflection_offset.xor(child.reflection_offset),
        }
    }

    fn apply(self, origin: Point) -> Transform {
        use Orient::*;
        let orient = [R0, R90, R180, R270, MX, MXR90, MY, MYR90]
            [usize::from(self.turns) + usize::from(self.reflection_offset.is_some()) * 4];
        Transform { orient, offset: origin }
    }
}

pub(super) struct Scale(pub(super) Option<Num>);

impl Scale {
    pub(super) fn length(&self, native: i32) -> Num {
        let value = Num::from(native);
        self.0.as_ref().map_or_else(|| value.clone(), |scale| &value * scale)
    }
}

pub(super) struct Pose {
    orient: Orientation,
    transform: Transform,
}

impl Default for Pose {
    fn default() -> Self {
        let orient = Orientation::default();
        Self { orient, transform: orient.apply(Point::new(0, 0)) }
    }
}

impl Pose {
    pub(super) fn map(
        &self,
        ctx: &mut GeomContext,
        point: &Point,
        scale: &Scale,
    ) -> GeomResult<Point> {
        if let Some(scale) = &scale.0 {
            self.transform.apply(ctx, &Point::new(&point.x * scale, &point.y * scale))
        } else {
            self.transform.apply(ctx, point)
        }
    }

    pub(super) fn text_orientation(&self, element: &Element) -> [Option<Field>; 2] {
        let flags = element.integer(Kind::Transform);
        let local_reflection =
            (flags & 0x8000 != 0).then(|| offset(element, Kind::Transform).unwrap());
        let reflection_offset = local_reflection.xor(self.orient.reflection_offset);
        let reflection = reflection_offset.map(|at| {
            let mut field = Field::new(Kind::Transform, FieldValue::Integer(0x8000), at);
            if local_reflection.is_none() {
                field.text_orientation = Some(Box::new(TextOrientationSource {
                    local_offset: None,
                    reference_angle_offset: None,
                    reference_reflection_offset: Some(at),
                }));
            }
            field
        });

        let angle = normalize_angle(real(element, Kind::Angle).unwrap_or(&Num::ZERO));
        let local_offset = if angle.is_zero() { None } else { offset(element, Kind::Angle) };
        let (angle, reference_angle_offset, reference_reflection_offset) = if flags & 2 != 0 {
            (angle, None, None)
        } else {
            let reference_reflection_offset = self
                .orient
                .reflection_offset
                .filter(|_| local_offset.is_some() && angle != Num::from(180));
            let angle = if reference_reflection_offset.is_some() { -&angle } else { angle };
            let combined = &Num::from(i32::from(self.orient.turns) * 90) + &angle;
            (normalize_angle(&combined), self.orient.angle_offset, reference_reflection_offset)
        };
        let angle = (!angle.is_zero()).then(|| {
            let at = local_offset.or(reference_angle_offset).expect("nonzero angle has a source");
            let mut field = Field::new(Kind::Angle, FieldValue::Real(angle), at);
            if reference_angle_offset.is_some() || reference_reflection_offset.is_some() {
                field.text_orientation = Some(Box::new(TextOrientationSource {
                    local_offset,
                    reference_angle_offset,
                    reference_reflection_offset,
                }));
            }
            field
        });
        [reflection, angle]
    }
}

fn offset(element: &Element, kind: Kind) -> Option<u64> {
    element.field(kind).map(|field| field.offset)
}

fn normalize_angle(angle: &Num) -> Num {
    angle.rem(&Num::from(360)).expect("constant angle modulus")
}

pub(super) fn unsupported(element: &Element) -> Option<UncomparedReason> {
    Orientation::from_reference(element).err()
}

pub(super) fn real(element: &Element, kind: Kind) -> Option<&Num> {
    element.field(kind).map(|field| {
        let FieldValue::Real(value) = &field.value else { unreachable!("decoded REAL8") };
        value
    })
}

pub(super) struct Array {
    orient: Orientation,
    origin: Point,
    steps: [Point; 2],
    columns: u64,
    total: u64,
    next: u64,
}

impl Array {
    pub(super) fn from_reference(element: &Element) -> Result<Self, UncomparedReason> {
        let orient = Orientation::from_reference(element)?;
        let xy = element.points();
        let origin = Point::new(xy[0][0], xy[0][1]);
        let (columns, rows, steps) = if let Some(field) = element.field(Kind::ColumnsRows) {
            let FieldValue::Words(counts) = &field.value else { unreachable!("decoded COLROW") };
            let count = [u64::try_from(counts[0]).unwrap(), u64::try_from(counts[1]).unwrap()];
            let steps = [0, 1].map(|axis| {
                let point = xy[axis + 1];
                let coordinate = |c: usize| {
                    Num::ratio(
                        i64::from(point[c]) - i64::from(xy[0][c]),
                        i64::try_from(count[axis]).expect("bounded COLROW"),
                    )
                    .expect("positive COLROW")
                };
                Point::new(coordinate(0), coordinate(1))
            });
            (count[0], count[1], steps)
        } else {
            (1, 1, [Point::new(0, 0), Point::new(0, 0)])
        };
        Ok(Self { orient, origin, steps, columns, total: columns * rows, next: 0 })
    }

    pub(super) fn count(&self) -> u64 {
        self.total
    }

    pub(super) fn next_pose(
        &mut self,
        parent: &Pose,
        scale: &Scale,
        ctx: &mut GeomContext,
    ) -> GeomResult<Option<Pose>> {
        if self.next == self.total {
            return Ok(None);
        }
        // AREF steps are in the parent's coordinates. The child's rotation and
        // reflection transform the child's shapes, independently of the step vectors.
        let col = Num::from(self.next % self.columns);
        let row = Num::from(self.next / self.columns);
        let position = Point::new(
            &(&self.origin.x + &(&self.steps[0].x * &col)) + &(&self.steps[1].x * &row),
            &(&self.origin.y + &(&self.steps[0].y * &col)) + &(&self.steps[1].y * &row),
        );
        let offset = parent.map(ctx, &position, scale)?;
        let orient = parent.orient.compose(self.orient);
        self.next += 1;
        Ok(Some(Pose { orient, transform: orient.apply(offset) }))
    }
}
