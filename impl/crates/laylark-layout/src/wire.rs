//! Decode the geometric fields of a validated element. Imported records are
//! rewritten independently, so even explicit defaults survive a round trip.
use laylark_gds::{
    ByteRange,
    reader::{Input, RawReader, ReadLimits},
    real8::Real8,
    record::RecordKind as K,
};
use laylark_geom::{
    GeomContext, PathEnd, PathFields, Point, RecordFields, RecordShape, RecordString, TextFields,
    XyKind,
};
use laylark_num::Num;
use laylark_record::RecordError;

use crate::{Array, Grid, Pose, Reference, Result, Shape, reserve};

fn bad() -> RecordError {
    RecordError::Format("invalid layout element field")
}
pub(crate) fn word(bytes: &[u8]) -> Result<u16> {
    Ok(u16::from_be_bytes(bytes.try_into().map_err(|_| bad())?))
}
fn size(bytes: &[u8], grid: &Grid) -> Result<Num> {
    Ok(grid.dbu() * &Num::from(i32::from_be_bytes(bytes.try_into().map_err(|_| bad())?)))
}

#[derive(Default)]
pub(crate) struct Geometry {
    kind: Option<K>,
    pub(crate) points: Vec<Point>,
    path: PathFields,
    text: TextFields,
    string: Option<RecordString>,
    counts: Option<(u16, u16)>,
}

impl Geometry {
    pub(crate) fn new(kind: K) -> Self {
        Self { kind: Some(kind), ..Default::default() }
    }
    pub(crate) fn accept(
        &mut self,
        ctx: &mut GeomContext,
        g: &Grid,
        kind: K,
        b: &[u8],
    ) -> Result<()> {
        match kind {
            K::Boundary | K::Box | K::Node | K::Path | K::Text | K::SRef | K::ARef => {
                self.kind = Some(kind)
            }
            K::Xy => {
                reserve(&mut self.points, b.len() / 8)?;
                for p in b.chunks_exact(8) {
                    self.points.push(Point::new(size(&p[..4], g)?, size(&p[4..], g)?));
                }
            }
            K::PathType => self.path.pathtype = Some(PathEnd::from_record(i64::from(word(b)?))?),
            K::Width => self.path.width = Some(size(b, g)?),
            K::BeginExtension => self.path.bgnext = Some(size(b, g)?),
            K::EndExtension => self.path.endext = Some(size(b, g)?),
            K::Presentation => self.text.presentation = Some(word(b)?),
            K::Transform => {
                let flags = word(b)?;
                self.text.reflect = flags & 0x8000 != 0;
                self.text.abs_mag = flags & 4 != 0;
                self.text.abs_angle = flags & 2 != 0;
            }
            K::Magnification | K::Angle => {
                let value = Real8::from_bytes(b.try_into().map_err(|_| bad())?)?.to_num()?;
                if kind == K::Angle {
                    self.text.angle = Some(value);
                } else {
                    self.text.mag = Some(value);
                }
            }
            K::String => {
                self.string = Some(RecordString::bytes(ctx, b.strip_suffix(&[0]).unwrap_or(b))?)
            }
            K::ColumnsRows if b.len() == 4 => self.counts = Some((word(&b[..2])?, word(&b[2..])?)),
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn shape(mut self, ctx: &mut GeomContext, common: RecordFields) -> Result<Shape> {
        let kind = match self.kind {
            Some(K::Boundary) => XyKind::Boundary,
            Some(K::Box) => XyKind::Box,
            Some(K::Node) => XyKind::Node,
            Some(K::Path) => XyKind::Path(self.path),
            Some(K::Text) => {
                self.text.width = self.path.width;
                self.text.pathtype = self.path.pathtype;
                return Ok(Shape::Record(Box::new(RecordShape::from_text(
                    ctx,
                    self.points.pop().ok_or_else(bad)?,
                    self.string.ok_or_else(bad)?,
                    self.text,
                    common,
                )?)));
            }
            _ => return Err(bad().into()),
        };
        Ok(Shape::Record(Box::new(RecordShape::from_xy(ctx, kind, &self.points, common)?)))
    }

    pub(crate) fn reference(self, fields: RecordFields) -> Result<Reference> {
        let origin = self.points.first().ok_or_else(bad)?.clone();
        let array = if let Some((cols, rows)) = self.counts {
            let step = |p: &Point, n: u16| -> Result<Point> {
                let n = Num::from(i32::from(n));
                Ok(Point::new(
                    (&p.x - &origin.x).div(&n).map_err(|_| bad())?,
                    (&p.y - &origin.y).div(&n).map_err(|_| bad())?,
                ))
            };
            let [_, col, row] = self.points.as_slice() else { return Err(bad().into()) };
            Some(Array { cols, rows, col_step: step(col, cols)?, row_step: step(row, rows)? })
        } else {
            None
        };
        Ok(Reference {
            pose: Pose {
                origin,
                reflect: self.text.reflect,
                abs_mag: self.text.abs_mag,
                abs_angle: self.text.abs_angle,
                mag: self.text.mag,
                angle: self.text.angle,
                angle_from_orient: false,
            },
            array,
            fields,
            ..Reference::default()
        })
    }
}

pub(crate) fn decode_record(
    ctx: &mut GeomContext,
    g: &Grid,
    bytes: &[u8],
    fields: &RecordFields,
) -> Result<Shape> {
    let end = bytes.len() as u64;
    let limits = ReadLimits {
        max_bytes: end,
        max_records: end / 4,
        max_structures: 0,
        max_record_bytes: 65534,
        max_reference_depth: 0,
    };
    let mut reader = RawReader::new(Input::Slice(bytes), ByteRange { start: 0, end }, limits);
    let mut geo = Geometry::default();
    while let Some(r) = reader.next_record()? {
        geo.accept(ctx, g, r.kind().ok_or_else(bad)?, r.payload())?;
    }
    geo.shape(ctx, fields.clone())
}
