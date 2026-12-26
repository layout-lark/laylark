use std::collections::BTreeMap;

use laylark_gds::record::RecordKind as Kind;
use laylark_geom::{GeomContext, GeomError, Point, Region};

use crate::{
    CompareError, FieldValue, Side,
    geometry::boundary::classify_points,
    model::{Element, Field},
    reader::Budget,
};

use super::{
    path_v0::{self, Path},
    pose::{Pose, Scale},
    report::Uncompared,
};

#[derive(Default)]
pub(super) struct Collected {
    pub(super) regions: BTreeMap<(u16, u16), Vec<Region>>,
    pub(super) records: Vec<Element>,
    pub(super) uncompared: BTreeMap<u64, Uncompared>,
}

pub(super) struct Site<'a> {
    pub(super) side: Side,
    pub(super) name: &'a [u8],
    pub(super) offset: u64,
}

impl Site<'_> {
    pub(super) fn geometry(&self, source: GeomError) -> CompareError {
        CompareError::Geometry {
            structure: self.name.into(),
            input: Some((self.side, self.offset)),
            source,
        }
    }
}

impl Collected {
    pub(super) fn visit(
        &mut self,
        element: &Element,
        pose: &Pose,
        scale: &Scale,
        site: &Site<'_>,
        budget: &mut Budget,
        ctx: &mut GeomContext,
    ) -> Result<(), CompareError> {
        let count = element.points().len() as u64;
        ctx.work(1).map_err(|error| site.geometry(error))?;
        if element.kind == Kind::Path {
            let path = Path {
                xy: element.points(),
                width: element.integer(Kind::Width),
                kind: element.integer(Kind::PathType),
                extensions: [
                    element.integer(Kind::BeginExtension),
                    element.integer(Kind::EndExtension),
                ],
            };
            let (_, outline) =
                path_v0::outline(ctx, path, &mut |ctx, point| pose.map(ctx, point, scale))
                    .map_err(|error| site.geometry(error))?;
            if let Some(region) = outline {
                return self.add_area(element, region, site, budget, ctx);
            }
        }
        let (points, area) = ctx
            .with_scratch(count * 64, |ctx| {
                let points = element
                    .points()
                    .iter()
                    .map(|&[x, y]| pose.map(ctx, &Point::new(x, y), scale))
                    .collect::<Result<Vec<_>, _>>()?;
                let area = if element.kind == Kind::Boundary {
                    classify_points(ctx, &points)?
                } else {
                    None
                };
                Ok((points, area))
            })
            .map_err(|error| site.geometry(error))?;
        if let Some(region) = area {
            return self.add_area(element, region, site, budget, ctx);
        }
        let string_bytes = match element.field(Kind::String) {
            Some(Field { value: FieldValue::Bytes(value), .. }) => value.len() as u64,
            _ => 0,
        };
        // Flat TEXT can add up to two inherited fields with provenance.
        let inherited = if element.kind == Kind::Text { 2 * 128 } else { 0 };
        budget.charge(
            96 + count * 64 + element.fields.len() as u64 * 128 + string_bytes + inherited,
            site.side,
            site.offset,
        )?;
        self.records.push(transformed(element, points, pose, scale));
        Ok(())
    }

    fn add_area(
        &mut self,
        element: &Element,
        region: Region,
        site: &Site<'_>,
        budget: &mut Budget,
        ctx: &mut GeomContext,
    ) -> Result<(), CompareError> {
        if !region.is_empty(ctx).map_err(|error| site.geometry(error))? {
            let layer = u16::try_from(element.integer(Kind::Layer)).expect("valid LAYER");
            let datatype = u16::try_from(element.integer(Kind::DataType)).expect("valid DATATYPE");
            budget.charge(96 + element.points().len() as u64 * 64, site.side, site.offset)?;
            self.regions.entry((layer, datatype)).or_default().push(region);
        }
        Ok(())
    }
}

fn transformed(element: &Element, points: Vec<Point>, pose: &Pose, scale: &Scale) -> Element {
    let is_text = element.kind == Kind::Text;
    let mut fields: Vec<_> = element
        .fields
        .iter()
        .filter(|field| {
            !is_text
                || !matches!(
                    field.kind,
                    Kind::ElementFlags | Kind::Plex | Kind::Transform | Kind::Angle
                )
        })
        .map(|field| {
            let value = match field.kind {
                Kind::Xy => FieldValue::Marker,
                Kind::Width | Kind::BeginExtension | Kind::EndExtension => {
                    FieldValue::Real(scale.length(element.integer(field.kind)))
                }
                _ => field.value.clone(),
            };
            Field::new(field.kind, value, field.offset)
        })
        .collect();
    let xy = fields
        .binary_search_by_key(&(Kind::Xy as u8), |field| field.kind as u8)
        .expect("validated XY");
    fields[xy].value = FieldValue::ExactPoints(points.into());
    if is_text {
        for field in pose.text_orientation(element).into_iter().flatten() {
            let index = fields.partition_point(|entry| (entry.kind as u8) < field.kind as u8);
            fields.insert(index, field);
        }
    }
    Element { kind: element.kind, position: element.position, fields, properties: Vec::new() }
}
