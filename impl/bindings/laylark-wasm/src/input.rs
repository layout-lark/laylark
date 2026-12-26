//! Demand-fed working set for one W26 page visit. No resident page index.
use super::*;
use buffers::Input;
use laylark_raster::Budget;
use laylark_record::{Hash, Segment, graph::Placement, prov::DefaultProvenance};
use laylark_view::{
    budget::{Class, InputBytes, Lease},
    query::{Need, Store},
    traverse::Inventory,
};
use std::fmt::{self, Display};

#[derive(Clone, Copy)]
pub(crate) enum Object {
    Segment(u32, Hash),
    Origins(u32, Hash),
    Page(u32, u32, Hash),
}
impl Object {
    fn identity(self) -> (&'static str, u32, Hash) {
        match self {
            Self::Segment(n, h) => ("segment", n, h),
            Self::Origins(n, h) => ("origins", n, h),
            Self::Page(n, _, h) => ("page", n, h),
        }
    }
}
impl TryFrom<Need> for Object {
    type Error = Failure;
    fn try_from(n: Need) -> Result<Self> {
        match n {
            Need::Segment(n, Some(h)) => Ok(Self::Segment(n, h)),
            Need::Page(n, p, h) => Ok(Self::Page(n, p, h)),
            _ => Err(Failure::Unsupported),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Pull {
    pub(crate) ticket: u32,
    pub(crate) object: Object,
}
impl Pull {
    pub(crate) fn new(ticket: &mut u32, object: Object) -> Result<Self> {
        *ticket = ticket.checked_add(1).ok_or(Failure::Stale)?;
        Ok(Self { ticket: *ticket, object })
    }
}
impl Display for Pull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, node, hash) = self.object.identity();
        write!(
            f,
            r#"{{"op":"need","ticket":{},"kind":"{kind}","node":{node},"hash":"{hash}""#,
            self.ticket
        )?;
        if let Object::Page(_, p, _) = self.object {
            write!(f, r#","page":{p}"#)?;
        }
        f.write_str("}")
    }
}

#[derive(Default)]
pub(crate) struct BlobCache<'a> {
    entries: std::collections::BTreeMap<Hash, (Vec<u8>, Lease<'a>)>,
}

impl<'a> BlobCache<'a> {
    pub(crate) fn pin(
        &mut self,
        budget: &'a Budget<'a>,
        expected: Hash,
        bytes: Vec<u8>,
    ) -> Result<()> {
        if self.entries.contains_key(&expected) {
            return Ok(());
        }
        if bytes.is_empty() || Hash::of(&bytes) != expected {
            return Err(Failure::Record);
        }
        let lease = budget.reserve(Class::Pinned, bytes.len() as u64)?;
        self.entries.insert(expected, (bytes, lease));
        Ok(())
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        let (buf, pin) = self.entries.get(&h)?;
        InputBytes::pinned(pin, buf).ok()
    }
}

#[derive(Default)]
pub(crate) struct Window<'a> {
    segment: Option<(u32, Segment, Lease<'a>)>,
    origins: Option<(DefaultProvenance, Hash, Lease<'a>)>,
    page: Option<(Hash, Vec<u8>, Lease<'a>)>,
}

pub(crate) fn decoded_bytes(len: u32) -> u64 {
    // Include small records, per-string ownership and directory growth.
    256 + 64 * u64::from(len)
}
impl<'a> Window<'a> {
    pub(crate) fn feed(
        &mut self,
        budget: &'a Budget<'a>,
        object: Object,
        input: Input,
    ) -> Result<()> {
        let (_, node, expected) = object.identity();
        input.read(|bytes| {
            if bytes.is_empty() || Hash::of(bytes) != expected {
                return Err(Failure::Record);
            }
            match object {
                Object::Segment(..) => {
                    let lease = budget.reserve(Class::Decoded, decoded_bytes(input.len))?;
                    let segment =
                        Segment::decode_header(expected, bytes).map_err(|_| Failure::Record)?;
                    *self = Self { segment: Some((node, segment, lease)), ..Self::default() };
                }
                Object::Page(_, p, _) => {
                    let (owner, seg, _) = self.segment.as_ref().ok_or(Failure::Stale)?;
                    let i = usize::try_from(p).map_err(|_| Failure::Record)?;
                    let e = seg.directory().get(i).ok_or(Failure::Record)?;
                    if node != *owner || e.hash != expected || e.byte_length != input.len {
                        return Err(Failure::Record);
                    }
                    let lease = budget.reserve(Class::Pinned, u64::from(input.len))?;
                    let mut buf = Vec::new();
                    buf.try_reserve_exact(bytes.len()).map_err(|_| Failure::Reduce)?;
                    buf.extend_from_slice(bytes);
                    self.page = Some((expected, buf, lease));
                }
                Object::Origins(..) => {
                    let (owner, seg, _) = self.segment.as_ref().ok_or(Failure::Stale)?;
                    if *owner != node {
                        return Err(Failure::Stale);
                    }
                    let lease = budget.reserve(Class::Decoded, decoded_bytes(input.len))?;
                    let table = DefaultProvenance::decode(bytes, seg.element_count())
                        .map_err(|_| Failure::Record)?;
                    self.origins = Some((table, expected, lease));
                }
            }
            Ok(())
        })
    }
}

pub(crate) struct RenderStore<'a, 'b> {
    pub(crate) window: &'b Window<'a>,
    pub(crate) blobs: &'b BlobCache<'a>,
}

impl Inventory for RenderStore<'_, '_> {
    fn segment(&self, node: u32, h: Hash) -> Option<&Segment> {
        self.window
            .segment
            .as_ref()
            .filter(|(n, s, _)| *n == node && s.hash() == h)
            .map(|(_, s, _)| s)
    }
    fn has_page(&self, h: Hash) -> bool {
        self.window.page.as_ref().is_some_and(|(hash, _, _)| *hash == h)
    }
    fn companion(&self, _: u32, _: u32) -> Option<&[Placement]> {
        None
    }
}
impl Store for RenderStore<'_, '_> {
    fn bytes(&self, h: Hash) -> Option<InputBytes<'_>> {
        if let Some((hash, buf, pin)) = self.window.page.as_ref()
            && *hash == h
        {
            return InputBytes::pinned(pin, buf).ok();
        }
        self.blobs.bytes(h)
    }
    fn origins(&self, node: u32) -> Option<(&DefaultProvenance, Hash)> {
        if self.window.segment.as_ref()?.0 != node {
            return None;
        }
        self.window.origins.as_ref().map(|(t, h, _)| (t, *h))
    }
}
