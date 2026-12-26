use std::{cmp::Ordering, collections::BTreeMap};

use laylark_gds::record::RecordKind as Kind;
use laylark_geom::{Box2, CanonicalRegion, GeomContext, GeomError, Point, Region};

use super::report::{AreaDifference, AreaProperty};
use crate::{
    CompareError, FieldValue, Side,
    model::{Element, Field, Structure, compare_properties},
    reader::Budget,
};

struct Key {
    layer: u16,
    datatype: u16,
    properties: Vec<[Field; 2]>,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Key {}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.layer, self.datatype)
            .cmp(&(other.layer, other.datatype))
            .then_with(|| compare_properties(&self.properties, &other.properties))
    }
}

#[derive(Default)]
pub(super) struct Groups(BTreeMap<Key, [Vec<Region>; 2]>);

impl Groups {
    pub(super) fn classify(
        &mut self,
        name: &[u8],
        structure: Structure,
        side: Side,
        ctx: &mut GeomContext,
        budget: &mut Budget,
    ) -> Result<Structure, CompareError> {
        let mut fallback = Structure::default();
        let slot = match side {
            Side::Left => 0,
            Side::Right => 1,
        };
        for mut element in structure.elements {
            let offset = element.position.offset;
            let at = |source| failure(name, Some((side, offset)), source);
            let count = element.properties.len() as u64;
            ctx.work(1 + count * (1 + u64::from(count.max(1).ilog2()))).map_err(at)?;
            element.properties.sort_unstable_by_key(|[attr, _]| unsigned(attr));
            if element.kind == Kind::Boundary
                && let Some(region) = classify_boundary(&element, ctx).map_err(at)?
            {
                budget.charge(96, side, offset)?;
                let key = Key {
                    layer: unsigned(field(&element, Kind::Layer)),
                    datatype: unsigned(field(&element, Kind::DataType)),
                    properties: element.properties,
                };
                self.0.entry(key).or_default()[slot].push(region);
            } else {
                fallback.elements.push(element);
            }
        }
        Ok(fallback)
    }

    pub(super) fn difference(
        self,
        name: Box<[u8]>,
        ctx: &mut GeomContext,
    ) -> Result<Option<AreaDifference>, CompareError> {
        for (key, regions) in self.0 {
            let at = |source| failure(name.as_ref(), None, source);
            if let Some((bbox, xor)) = compare_regions(ctx, &regions).map_err(at)? {
                return Ok(Some(AreaDifference {
                    structure: name,
                    layer: key.layer,
                    datatype: key.datatype,
                    properties: key
                        .properties
                        .into_iter()
                        .map(|[attr, value]| {
                            let FieldValue::Bytes(value) = value.value else {
                                unreachable!("PROPVALUE bytes")
                            };
                            AreaProperty { attribute: unsigned(&attr), value }
                        })
                        .collect(),
                    bbox,
                    xor,
                }));
            }
        }
        Ok(None)
    }
}

fn classify_boundary(
    element: &Element,
    ctx: &mut GeomContext,
) -> Result<Option<Region>, GeomError> {
    let FieldValue::Points(xy) = &field(element, Kind::Xy).value else { unreachable!("GDS XY") };
    ctx.with_scratch(xy.len() as u64 * 64, |ctx| {
        let points: Vec<_> = xy.iter().map(|&[x, y]| Point::new(x, y)).collect();
        classify_points(ctx, &points)
    })
}

pub(crate) fn classify_points(
    ctx: &mut GeomContext,
    points: &[Point],
) -> Result<Option<Region>, GeomError> {
    match Region::from_boundaries(ctx, &[points]) {
        Ok(region) => Ok((!region.is_empty(ctx)?).then_some(region)),
        // Only the winding rejection of this particular input routes to record comparison.
        Err(error) if error.diagnostic().is_some_and(|diag| diag.code.as_str() == "E6-1") => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn compare_regions(
    ctx: &mut GeomContext,
    [left, right]: &[Vec<Region>; 2],
) -> Result<Option<(Box2, CanonicalRegion)>, GeomError> {
    let a = Region::union_regions(ctx, left)?;
    let b = Region::union_regions(ctx, right)?;
    let xor = a.xor(ctx, &b)?;
    if xor.is_empty(ctx)? {
        return Ok(None);
    }
    let bbox = xor.bbox(ctx)?.expect("nonempty XOR has an outer contour");
    Ok(Some((bbox, xor.contours(ctx)?)))
}

fn field(element: &Element, kind: Kind) -> &Field {
    element.fields.iter().find(|field| field.kind == kind).expect("validated BOUNDARY field")
}

fn unsigned(field: &Field) -> u16 {
    let FieldValue::Integer(value) = field.value else { unreachable!("unsigned INT2 field") };
    u16::try_from(value).expect("decoded unsigned INT2")
}

fn failure(name: &[u8], input: Option<(Side, u64)>, source: GeomError) -> CompareError {
    CompareError::Geometry { structure: name.into(), input, source }
}
