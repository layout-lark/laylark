use std::io::Write;

use super::{Element, ElementBody, Kind, PathFields, Payload, Result, Transform, Writer};

impl<W: Write> Writer<W> {
    /// Write an element in chapter 10 record order and return its opening record offset.
    pub fn write_element(&mut self, element: Element<'_>) -> Result<u64> {
        let kind = match element.body {
            ElementBody::Boundary { .. } => Kind::Boundary,
            ElementBody::Box { .. } => Kind::Box,
            ElementBody::Node { .. } => Kind::Node,
            ElementBody::Path { .. } => Kind::Path,
            ElementBody::Text { .. } => Kind::Text,
            ElementBody::SRef { .. } => Kind::SRef,
            ElementBody::ARef { .. } => Kind::ARef,
        };
        let offset = self.write_record(kind, Payload::NoData)?;
        self.optional(Kind::ElementFlags, element.flags, Payload::Bits)?;
        self.optional(Kind::Plex, element.plex, Payload::I32)?;
        match element.body {
            ElementBody::Boundary { layer, points } => {
                self.layer(layer, Kind::DataType)?;
                self.xy(points)?;
            }
            ElementBody::Box { layer, points } => {
                self.layer(layer, Kind::BoxType)?;
                self.xy(points)?;
            }
            ElementBody::Node { layer, points } => {
                self.layer(layer, Kind::NodeType)?;
                self.xy(points)?;
            }
            ElementBody::Path { layer, points, fields, begin_extension, end_extension } => {
                self.layer(layer, Kind::DataType)?;
                self.path_fields(fields)?;
                self.optional(Kind::BeginExtension, begin_extension, Payload::I32)?;
                self.optional(Kind::EndExtension, end_extension, Payload::I32)?;
                self.xy(points)?;
            }
            ElementBody::Text { layer, origin, text, presentation, fields, transform } => {
                self.layer(layer, Kind::TextType)?;
                self.optional(Kind::Presentation, presentation, Payload::Bits)?;
                self.path_fields(fields)?;
                self.transform(transform)?;
                self.xy(&[origin])?;
                self.write_record(Kind::String, Payload::Bytes(text))?;
            }
            ElementBody::SRef { target, origin, transform } => {
                self.reference(target, transform)?;
                self.xy(&[origin])?;
            }
            ElementBody::ARef { target, points, columns, rows, transform } => {
                self.reference(target, transform)?;
                self.write_record(Kind::ColumnsRows, Payload::ColumnsRows { columns, rows })?;
                self.xy(&points)?;
            }
        }
        for &(attr, value) in element.properties {
            self.write_record(Kind::PropertyAttribute, Payload::U16(attr))?;
            self.write_record(Kind::PropertyValue, Payload::Bytes(value))?;
        }
        self.write_record(Kind::EndElement, Payload::NoData)?;
        Ok(offset)
    }

    fn layer(&mut self, (layer, ty): (u16, u16), kind: Kind) -> Result<()> {
        self.write_record(Kind::Layer, Payload::U16(layer))?;
        self.write_record(kind, Payload::U16(ty))?;
        Ok(())
    }

    fn path_fields(&mut self, fields: PathFields) -> Result<()> {
        self.optional(Kind::PathType, fields.path_type, Payload::I16)?;
        self.optional(Kind::Width, fields.width, Payload::I32)
    }

    fn transform(&mut self, transform: Option<Transform>) -> Result<()> {
        if let Some(transform) = transform {
            self.write_record(Kind::Transform, Payload::Bits(transform.flags))?;
            self.optional(Kind::Magnification, transform.magnification, Payload::Real8)?;
            self.optional(Kind::Angle, transform.angle, Payload::Real8)?;
        }
        Ok(())
    }

    fn reference(&mut self, target: &[u8], transform: Option<Transform>) -> Result<()> {
        self.write_record(Kind::ReferenceName, Payload::Bytes(target))?;
        self.transform(transform)
    }

    fn xy(&mut self, points: &[[i32; 2]]) -> Result<()> {
        self.write_record(Kind::Xy, Payload::Points(points)).map(|_| ())
    }
}
