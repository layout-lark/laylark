//! Physical records are the source of ordinary geometry. E.3 cannot substitute a
//! different reference, even when two logical generations share a master.
use super::*;
use laylark_gds::{
    GdsError,
    reader::{Event, Input, ReadLimits, Reader},
    real8::Real8,
    record::{RecordKind as K, Scope},
    units::Units,
};
use laylark_geom::{Path, PathClass, PathEnd};
use std::borrow::Cow;
pub(crate) fn bytes(v: &Value) -> Result<Cow<'_, [u8]>> {
    v.bytes(32 << 20).map_err(|_| Invalid("logical bytes"))
}
fn gds(e: GdsError) -> Error {
    match e {
        GdsError::Limit { .. } => Error::limit("limit:gds"),
        _ => Invalid("GDS record"),
    }
}
fn word(p: &[u8]) -> Result<u16> {
    Ok(u16::from_be_bytes(p.try_into().map_err(|_| Invalid("GDS word"))?))
}
fn coord(p: &[u8], dbu: &Num) -> Result<Num> {
    Ok(Num::from(i32::from_be_bytes(p.try_into().map_err(|_| Invalid("GDS coordinate"))?)).mul(dbu))
}
fn real(p: &[u8]) -> Result<Num> {
    Real8::from_bytes(p.try_into().map_err(|_| Invalid("GDS real"))?)
        .and_then(Real8::to_num)
        .map_err(gds)
}
pub(crate) fn angle(n: &Num) -> Result<Num> {
    n.rem(&360.into()).map_err(|_| Invalid("angle"))
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Reference {
    pub target: Vec<u8>,
    pub points: Vec<Point>,
    pub array: Option<(u64, u64)>,
    pub flags: u16,
    pub mag: Num,
    pub angle: Num,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    pub layer: Layer,
    pub points: Vec<Point>,
    pub path: Option<PathData>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PathData {
    pub width: Option<Num>,
    pub end: Option<u16>,
    pub begin: Option<Num>,
    pub finish: Option<Num>,
}
// Ordinals within an unmerged master survive occurrence transforms.
// A bounding box cannot distinguish coincident records.
#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
pub(crate) enum Slot {
    Area(usize),
    Unknown(usize),
}
pub(crate) struct Master {
    pub name: Vec<u8>,
    pub refs: Vec<Reference>,
    pub opaque: Vec<(Shape, Slot)>,
    pub areas: Vec<Area>,
    pub outlines: Vec<(Layer, Box2)>,
    pub unknown: Vec<Layer>,
}
pub(crate) fn copy(b: &[u8]) -> Result<Vec<u8>> {
    let mut v = vec_for(b.len())?;
    v.extend_from_slice(b);
    Ok(v)
}
pub(crate) fn envelope(c: &mut GeomContext, points: &[Point]) -> Result<Box2> {
    let p = points.first().ok_or(Invalid("empty XY"))?;
    let mut b = Box2::new(c, p.clone(), p.clone())?;
    for p in points {
        let t = Box2::new(c, p.clone(), p.clone())?;
        b = graph::hull(c, &b, &t)?
    }
    Ok(b)
}
pub(crate) enum Geometry {
    Exact(Region),
    Opaque(Box2),
    Unknown,
    Empty,
}
impl PathData {
    pub(crate) fn zero_round(&self) -> bool {
        self.end == Some(1) && self.width.as_ref().is_none_or(Num::is_zero)
    }
}
impl Shape {
    // PLEX is record metadata, not an E.3 shape field. Only high-level
    // non-custom paths serialize implicit zero extensions in evidence.
    pub(crate) fn matches_record(&self, evidence: &Self) -> bool {
        if self.layer != evidence.layer || self.points != evidence.points {
            return false;
        }
        match (&self.path, &evidence.path) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                let same = |x: &Option<Num>, y: &Option<Num>| {
                    x == y
                        || (a.end != Some(4) && x.is_none() && y.as_ref().is_some_and(Num::is_zero))
                };
                a.end == b.end
                    && a.width == b.width
                    && same(&a.begin, &b.begin)
                    && same(&a.finish, &b.finish)
            }
            _ => false,
        }
    }

    pub(crate) fn geometry(&self, c: &mut GeomContext, grid: &Num) -> Result<Geometry> {
        let Some(data) = &self.path else {
            return match Region::from_boundaries(c, &[&self.points]) {
                Ok(r) => Ok(Geometry::Exact(r)),
                Err(e)
                    if e.diagnostic()
                        .is_some_and(|d| d.code == laylark_diag::codes::E6_1.into()) =>
                {
                    Ok(Geometry::Opaque(envelope(c, &self.points)?))
                }
                Err(e) => Err(e.into()),
            };
        };
        if data.width.as_ref().is_some_and(Num::is_negative) {
            return Ok(Geometry::Unknown);
        }
        if data.zero_round() {
            return Ok(Geometry::Empty);
        }
        let path = Path::new(
            c,
            &self.points,
            data.width.clone().unwrap_or_else(|| 0.into()),
            PathEnd::try_from(i64::from(data.end.unwrap_or(0)))?,
            data.begin.clone().unwrap_or_else(|| 0.into()),
            data.finish.clone().unwrap_or_else(|| 0.into()),
        )?;
        Ok(match path.classify(c)? {
            PathClass::P3 | PathClass::P4 => Geometry::Empty,
            PathClass::P5 => Geometry::Exact(Region::from_path(c, &path)?),
            PathClass::P2 | PathClass::P6 => match path.bbox(c, Some(grid))? {
                Some(b) => Geometry::Opaque(b),
                None => Geometry::Empty,
            },
            PathClass::P1 | PathClass::P7 => Geometry::Unknown,
        })
    }
}
struct Element {
    kind: K,
    layer: u16,
    datatype: u16,
    reference: Reference,
    path: PathData,
}
impl Element {
    fn new(kind: K) -> Self {
        Self {
            kind,
            layer: 0,
            datatype: 0,
            reference: Reference {
                target: Vec::new(),
                points: Vec::new(),
                array: None,
                flags: 0,
                mag: 1.into(),
                angle: 0.into(),
            },
            path: PathData { width: None, end: None, begin: None, finish: None },
        }
    }
    fn finish(self, c: &mut GeomContext, m: &mut Master, grid: &Num, offset: u64) -> Result<()> {
        match self.kind {
            K::SRef | K::ARef => return push(&mut m.refs, self.reference),
            K::Text | K::Node => return Ok(()),
            _ => {}
        }
        let layer = Layer::new(self.layer.into(), self.datatype);
        // These records contribute only to physical envelope validation.
        if self.kind == K::Box || self.kind == K::Path && self.path.zero_round() {
            let b = envelope(c, &self.reference.points)?;
            let has_extent = if self.kind == K::Box {
                !b.is_degenerate()
            } else {
                b.lower_left() != b.upper_right()
            };
            if has_extent {
                push(&mut m.outlines, (layer, b))?
            }
            return Ok(());
        }
        let shape = Shape {
            layer: layer.clone(),
            points: self.reference.points,
            path: (self.kind == K::Path).then_some(self.path),
        };
        match shape.geometry(c, grid)? {
            Geometry::Exact(geometry) => push(&mut m.areas, Area { layer, geometry, source: None }),
            Geometry::Empty => Ok(()),
            Geometry::Opaque(b) => {
                c.work(1)?;
                push(&mut m.opaque, (shape, Slot::Area(m.areas.len())))?;
                push(
                    &mut m.areas,
                    Area { layer, geometry: Region::from_box(c, b)?, source: Some(offset) },
                )
            }
            Geometry::Unknown => {
                c.work(1)?;
                push(&mut m.opaque, (shape, Slot::Unknown(m.unknown.len())))?;
                push(&mut m.unknown, layer)
            }
        }
    }
}
pub(crate) fn read(
    c: &mut GeomContext,
    req: &Request<'_>,
    dbu: &Num,
    grid: &Num,
) -> Result<Vec<Master>> {
    let limits = req.limits;
    if req.gds.len() as u64 > limits.gds_bytes {
        return Err(Error::limit_exceeded(
            "limit:gds-bytes",
            req.gds.len() as u128,
            limits.gds_bytes,
        ));
    }
    let mut hash = laylark_evidence::Md5State::new().map_err(|_| Error::limit("limit:digest"))?;
    hash.update(req.gds).map_err(|_| Error::limit("limit:digest"))?;
    req.evidence
        .verify_gds(hash.finish().map_err(|_| Error::limit("limit:digest"))?)
        .map_err(|_| Invalid("GDS MD5"))?;
    let budget = ReadLimits {
        max_bytes: limits.gds_bytes,
        max_records: limits.gds_records,
        max_structures: limits.gds_records,
        max_record_bytes: u16::MAX,
        max_reference_depth: limits.gds_records,
    };
    let mut reader = Reader::new(Input::Slice(req.gds), Scope::Library, budget);
    let mut masters = Vec::new();
    let mut el = Element::new(K::Text);
    while let Some(event) = reader.next_event().map_err(gds)? {
        c.work(1)?;
        let Event::Record { record, .. } = event else { continue };
        let p = record.payload();
        let Some(k) = record.kind() else { continue };
        match k {
            K::Units => {
                if p != Units::from_dbu_um(dbu).map_err(gds)?.bytes() {
                    return Err(Invalid("GDS units"));
                }
            }
            K::StructureName => {
                let name = copy(record.logical_bytes().ok_or(Invalid("STRNAME"))?)?;
                push(
                    &mut masters,
                    Master {
                        name,
                        refs: Vec::new(),
                        areas: Vec::new(),
                        outlines: Vec::new(),
                        opaque: Vec::new(),
                        unknown: Vec::new(),
                    },
                )?;
            }
            K::SRef | K::ARef | K::Boundary | K::Box | K::Path | K::Text | K::Node => {
                el = Element::new(k)
            }
            K::ReferenceName => {
                el.reference.target = copy(record.logical_bytes().ok_or(Invalid("SNAME"))?)?
            }
            K::ColumnsRows => {
                let [a, b, d, e] = p else { return Err(Invalid("COLROW")) };
                el.reference.array =
                    Some((u16::from_be_bytes([*a, *b]).into(), u16::from_be_bytes([*d, *e]).into()))
            }
            K::Transform => el.reference.flags = word(p)? & 0x8006,
            K::Magnification => el.reference.mag = real(p)?,
            K::Angle => el.reference.angle = angle(&real(p)?)?,
            K::Layer => el.layer = word(p)?,
            K::DataType | K::BoxType => el.datatype = word(p)?,
            K::Width => el.path.width = Some(coord(p, dbu)?),
            K::PathType => el.path.end = Some(word(p)?),
            K::BeginExtension => el.path.begin = Some(coord(p, dbu)?),
            K::EndExtension => el.path.finish = Some(coord(p, dbu)?),
            K::Xy => {
                for xy in p.chunks_exact(8) {
                    push(
                        &mut el.reference.points,
                        Point::new(coord(&xy[..4], dbu)?, coord(&xy[4..], dbu)?),
                    )?
                }
            }
            K::EndElement => {
                el.finish(c, masters.last_mut().ok_or(Invalid("master"))?, grid, record.offset())?;
                el = Element::new(K::Text);
            }
            _ => {}
        }
    }
    masters.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    if masters.windows(2).any(|p| p[0].name == p[1].name) {
        return Err(Invalid("duplicate master"));
    }
    Ok(masters)
}
