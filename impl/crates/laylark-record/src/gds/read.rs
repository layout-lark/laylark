use super::*;

#[derive(Clone, Copy)]
struct Record<'a> {
    code: u8,
    ty: u8,
    data: &'a [u8],
}

fn next_record<'a>(bytes: &mut &'a [u8]) -> Result<Record<'a>> {
    let &[_, _, code, ty, ..] = *bytes else {
        return Err(RecordError::Gds("truncated record header"));
    };
    let size = record_length(bytes)?;
    let (head, tail) = bytes.split_at_checked(size).ok_or(RecordError::Gds("truncated record"))?;
    *bytes = tail;
    Ok(Record { code, ty, data: &head[4..] })
}

pub(crate) struct GdsElement<'a> {
    kind: u8,
    fields: [Option<Record<'a>>; 0x32],
    extra: bool,
}

impl<'a> GdsElement<'a> {
    pub(crate) fn read(mut bytes: &'a [u8]) -> Result<Self> {
        let first = next_record(&mut bytes)?;
        if !is_opener(first.code) || first.ty != NO_DATA || !first.data.is_empty() {
            return Err(RecordError::Gds("expected an element opener"));
        }
        let mut element = Self { kind: first.code, fields: [None; 0x32], extra: false };
        loop {
            let rec = next_record(&mut bytes)?;
            match rec.code {
                ENDEL if rec.ty == NO_DATA && rec.data.is_empty() && bytes.is_empty() => {
                    return Ok(element);
                }
                code if !is_element_field(code) => {
                    return Err(RecordError::Gds("invalid element framing"));
                }
                _ => {}
            }
            if let Some(slot) = element.fields.get_mut(usize::from(rec.code)) {
                if slot.is_none() {
                    *slot = Some(rec);
                } else {
                    element.extra = true;
                    // Duplicate geometry fields prevent a reliable bound, even for a raw row.
                    if is_geometry_field(rec.code) {
                        return Err(RecordError::Gds("duplicate geometry field"));
                    }
                }
            } else {
                element.extra = true;
            }
        }
    }

    fn field(&self, code: u8, ty: u8) -> Option<&'a [u8]> {
        self.fields[usize::from(code)].filter(|field| field.ty == ty).map(|field| field.data)
    }

    fn fixed<const N: usize>(&self, code: u8, ty: u8) -> Option<[u8; N]> {
        self.field(code, ty)?.try_into().ok()
    }

    fn defaulted<const N: usize>(&self, code: u8, ty: u8) -> Option<[u8; N]> {
        match self.fields[usize::from(code)] {
            None => Some([0; N]),
            Some(_) => self.fixed(code, ty),
        }
    }

    fn logical_string(&self, code: u8) -> Option<&'a [u8]> {
        let bytes = self.field(code, ASCII)?;
        Some(bytes.strip_suffix(&[0]).unwrap_or(bytes))
    }

    fn points(&self) -> Option<impl ExactSizeIterator<Item = Point> + 'a> {
        let bytes = self.field(XY, INT4)?;
        if bytes.is_empty() || !bytes.len().is_multiple_of(8) {
            return None;
        }
        Some(bytes.as_chunks::<8>().0.iter().map(|&[a, b, c, d, e, f, g, h]| {
            [i32::from_be_bytes([a, b, c, d]), i32::from_be_bytes([e, f, g, h])]
        }))
    }

    fn path_fields(&self) -> Option<(i32, PathEnds)> {
        let width = i32::from_be_bytes(self.defaulted(WIDTH, INT4)?);
        let code = u16::from_be_bytes(self.defaulted(PATHTYPE, INT2)?);
        let start = i32::from_be_bytes(self.defaulted(BGNEXTN, INT4)?);
        let end = i32::from_be_bytes(self.defaulted(ENDEXTN, INT4)?);
        Some((width, PathEnds::parse(code, start, end)?))
    }

    pub(crate) fn layer(&self) -> Option<Layer> {
        let ty = match self.kind {
            BOUNDARY | PATH => DATATYPE,
            TEXT => TEXTTYPE,
            NODE => NODETYPE,
            BOX => BOXTYPE,
            _ => return None,
        };
        Some(Layer(
            u16::from_be_bytes(self.fixed(LAYER, INT2)?),
            u16::from_be_bytes(self.fixed(ty, INT2)?),
        ))
    }

    pub(crate) fn reference(&self) -> bool {
        matches!(self.kind, SREF | AREF)
    }

    pub(crate) fn is_text(&self) -> bool {
        self.kind == TEXT
    }

    pub(crate) fn bounds(&self) -> Option<LayerBounds> {
        let mut bounds = Bounds::from_points(self.points()?)?;
        let mut has_absolute_width = false;
        if self.kind == PATH {
            let (width, ends) = self.path_fields()?;
            bounds = bounds.expanded_path(width, ends);
            has_absolute_width = width < 0;
        }
        Some(LayerBounds { layer: self.layer()?, bounds, has_absolute_width })
    }

    pub(crate) fn compact_points_into(&self, out: &mut Vec<Point>) -> bool {
        if self.extra || matches!(self.kind, BOX | NODE) {
            return false;
        }
        let Some(points) = self.points() else {
            return false;
        };
        // With properties or other fields, the raw form avoids copying the XY pool.
        // Keep TEXT lossless: any attribute beyond LAYER/TEXTTYPE/XY/STRING (e.g. STRANS,
        // MAG, ANGLE, PRESENTATION, WIDTH, PATHTYPE) falls through to ElementData::Raw.
        for field in self.fields.iter().flatten() {
            if self.kind == TEXT {
                if !matches!(field.code, LAYER | TEXTTYPE | XY | STRING) {
                    return false;
                }
            } else if !matches!(
                field.code,
                LAYER
                    | DATATYPE
                    | TEXTTYPE
                    | WIDTH
                    | XY
                    | SNAME
                    | COLROW
                    | STRING
                    | STRANS
                    | MAG
                    | ANGLE
                    | PATHTYPE
                    | BGNEXTN
                    | ENDEXTN
            ) {
                return false;
            }
        }
        out.clear();
        out.extend(points);
        true
    }

    pub(crate) fn compact<'b>(&self, points: &'b [Point]) -> Option<CompactElement<'b>>
    where
        'a: 'b,
    {
        match self.kind {
            BOUNDARY => Some(CompactElement::Boundary { layer: self.layer()?, points }),
            PATH => {
                let (width, ends) = self.path_fields()?;
                Some(CompactElement::Path { layer: self.layer()?, points, width, ends })
            }
            TEXT => Some(CompactElement::Text {
                layer: self.layer()?,
                origin: *points.first()?,
                text: self.logical_string(STRING)?,
            }),
            SREF | AREF => {
                let name = self.logical_string(SNAME)?;
                let transform = Transform {
                    flags: u16::from_be_bytes(self.defaulted(STRANS, BIT_ARRAY)?),
                    mag: self.fixed(MAG, REAL8),
                    angle: self.fixed(ANGLE, REAL8),
                };
                if self.kind == SREF {
                    Some(CompactElement::SRef { name, origin: *points.first()?, transform })
                } else {
                    let [a, b, c, d] = self.fixed(COLROW, INT2)?;
                    Some(CompactElement::ARef {
                        name,
                        points: points.try_into().ok()?,
                        columns: u16::from_be_bytes([a, b]),
                        rows: u16::from_be_bytes([c, d]),
                        transform,
                    })
                }
            }
            _ => None,
        }
    }
}
