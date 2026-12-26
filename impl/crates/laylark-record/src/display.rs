//! I-06 display payloads. W16 produces the geometry and W26 produces coverage.
use crate::{
    Layer, RecordError, Result,
    graph::NodeId,
    wire::{Reader, index, size},
};

const MAGIC: &[u8; 4] = b"LLDB";
const VERSION: u32 = 1;
const INVALID: RecordError = RecordError::Format("invalid display block");

/// Trusted results of checking the inputs, never copied from arbitrary header extensions.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VerifiedInputs {
    pub identity_map: bool,
    pub complete_evidence: bool,
    pub connectivity_rules: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Capabilities {
    pub connectivity: bool,
    pub assertions: bool,
    pub check_full: bool,
}

impl VerifiedInputs {
    /// Intersect available implementation features with the bound evidence profile.
    pub fn capabilities(self, available: Capabilities) -> Capabilities {
        if !self.identity_map || !self.complete_evidence || !self.connectivity_rules {
            return Capabilities::default();
        }
        Capabilities { check_full: available.assertions && available.check_full, ..available }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Primitive {
    Rect,
    Triangle,
    Edge,
    Text,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Plane {
    Interior,
    Top,
    Bottom,
    Left,
    Right,
    TextOrigin,
    CrossHorizontal,
    CrossVertical,
    Vertex,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Encoding {
    Full,
    Raw,
    Runs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Payload<'a> {
    /// Parallel ordinal and coordinate columns, followed by logical text bytes for text rows.
    Vectors { node: NodeId, page: u32, kind: Primitive, count: u32, data: &'a [u8] },
    /// One nonempty, style-independent plane. Tile coordinates are signed device pixels.
    Tile {
        origin: [i32; 2],
        width: u16,
        height: u16,
        step: u32,
        plane: Plane,
        encoding: Encoding,
        data: &'a [u8],
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplayBlock<'a> {
    pub revision: u64,
    pub view: u64,
    pub layer: Layer,
    pub group: u32,
    pub payload: Payload<'a>,
}

impl<'a> DisplayBlock<'a> {
    pub fn encode(&self, limit: u64) -> Result<Vec<u8>> {
        let data = match self.payload {
            Payload::Vectors { data, .. } | Payload::Tile { data, .. } => data,
        };
        let payload_len = crate::wire::u32_size(data.len())?;
        let len = u64::from(payload_len) + 56;
        if len > limit {
            return Err(RecordError::Limit);
        }
        self.validate()?;
        let mut out = Vec::new();
        out.try_reserve_exact(index(len)?).map_err(|_| RecordError::Capacity)?;
        out.extend(MAGIC);
        out.extend(VERSION.to_le_bytes());
        out.extend(self.revision.to_le_bytes());
        out.extend(self.view.to_le_bytes());
        out.extend(self.layer.0.to_le_bytes());
        out.extend(self.layer.1.to_le_bytes());
        out.extend(self.group.to_le_bytes());
        out.extend(payload_len.to_le_bytes());
        match self.payload {
            Payload::Vectors { node, page, kind, count, .. } => {
                out.extend([0, kind as u8, 0, 0]);
                out.extend(node.to_le_bytes());
                out.extend(page.to_le_bytes());
                out.extend(count.to_le_bytes());
                out.extend(0u32.to_le_bytes());
            }
            Payload::Tile { origin, width, height, step, plane, encoding, .. } => {
                out.extend([1, plane as u8, encoding as u8, 0]);
                for coord in origin {
                    out.extend(coord.to_le_bytes());
                }
                out.extend(width.to_le_bytes());
                out.extend(height.to_le_bytes());
                out.extend(step.to_le_bytes());
            }
        }
        out.extend(data);
        Ok(out)
    }

    pub fn decode(bytes: &'a [u8], limit: u64) -> Result<Self> {
        if size(bytes.len())? > limit {
            return Err(RecordError::Limit);
        }
        let mut input = Reader::new(bytes);
        if input.take(4)? != MAGIC || input.u32()? != VERSION {
            return Err(INVALID);
        }
        let revision = input.u64()?;
        let view = input.u64()?;
        let layer = Layer(input.u16()?, input.u16()?);
        let group = input.u32()?;
        if u64::from(input.u32()?) + 20 != size(input.len())? {
            return Err(INVALID);
        }
        let payload = match input.array()? {
            [0, kind, 0, 0] => {
                let kind = match kind {
                    0 => Primitive::Rect,
                    1 => Primitive::Triangle,
                    2 => Primitive::Edge,
                    3 => Primitive::Text,
                    _ => return Err(INVALID),
                };
                let node = input.u32()?;
                let page = input.u32()?;
                let count = input.u32()?;
                if input.u32()? != 0 {
                    return Err(INVALID);
                }
                Payload::Vectors { node, page, count, kind, data: input.take(input.len())? }
            }
            [1, plane, encoding, 0] => {
                let plane = match plane {
                    0 => Plane::Interior,
                    1 => Plane::Top,
                    2 => Plane::Bottom,
                    3 => Plane::Left,
                    4 => Plane::Right,
                    5 => Plane::TextOrigin,
                    6 => Plane::CrossHorizontal,
                    7 => Plane::CrossVertical,
                    8 => Plane::Vertex,
                    _ => return Err(INVALID),
                };
                let encoding = match encoding {
                    0 => Encoding::Full,
                    1 => Encoding::Raw,
                    2 => Encoding::Runs,
                    _ => return Err(INVALID),
                };
                Payload::Tile {
                    origin: [
                        i32::from_le_bytes(input.array()?),
                        i32::from_le_bytes(input.array()?),
                    ],
                    width: input.u16()?,
                    height: input.u16()?,
                    step: input.u32()?,
                    plane,
                    encoding,
                    data: input.take(input.len())?,
                }
            }
            _ => return Err(INVALID),
        };
        let block = Self { revision, view, layer, group, payload };
        block.validate()?;
        Ok(block)
    }

    fn validate(&self) -> Result<()> {
        match self.payload {
            Payload::Vectors { kind, count, data, .. } => {
                let stride = match kind {
                    Primitive::Rect | Primitive::Edge => 24,
                    Primitive::Triangle => 32,
                    Primitive::Text => 16,
                };
                if count == 0 {
                    return Err(INVALID);
                }
                let mut r = Reader::new(data);
                r.take_wire(u64::from(count) * stride)?;
                if kind == Primitive::Text {
                    for _ in 0..count {
                        r.bytes()?;
                    }
                    if r.len() > 0 {
                        if r.take(4)? != b"TXA1" {
                            return Err(INVALID);
                        }
                        r.take_wire(u64::from(count) * 20)?;
                    }
                }
                r.finish()
            }
            Payload::Tile { width, height, step, encoding, data, .. } => {
                let pixels = u64::from(width) * u64::from(height);
                if pixels == 0 || step == 0 {
                    return Err(INVALID);
                }
                let raw = pixels.div_ceil(8);
                match encoding {
                    Encoding::Full if data.is_empty() => Ok(()),
                    Encoding::Raw if size(data.len())? == raw => {
                        if data.iter().all(|&byte| byte == 0) {
                            return Err(INVALID);
                        }
                        let tail = pixels % 8;
                        if tail != 0 && data.last().is_some_and(|b| b >> tail != 0) {
                            return Err(INVALID);
                        }
                        Ok(())
                    }
                    Encoding::Runs if size(data.len())? <= raw => {
                        let mut r = Reader::new(data);
                        let mut end = 0;
                        while r.len() > 0 {
                            let gap = r.var()?;
                            let length = r.var()?;
                            if length == 0 || (end != 0 && gap == 0) {
                                return Err(INVALID);
                            }
                            end = gap
                                .checked_add(end)
                                .and_then(|n| n.checked_add(length))
                                .ok_or(INVALID)?;
                            if end > pixels {
                                return Err(INVALID);
                            }
                        }
                        if end == 0 {
                            return Err(INVALID);
                        }
                        Ok(())
                    }
                    _ => Err(INVALID),
                }
            }
        }
    }
}
