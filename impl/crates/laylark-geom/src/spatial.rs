//! One immutable local snapshot, indexed only when requested (F.2.1).
//! The caller owns layer, structure and generation identity as well as the source table.
mod pack;
mod query;

use crate::meter::count;
use crate::{Box2, GeomContext, GeomResult, buffer};
use pack::{Leaf, Node};

/// A known point or line is a closed box, distinct from Empty.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContentEnvelope {
    Empty,
    Known(Box2),
    Unknown,
}

/// Stable source ordinals may repeat across fragments of one logical item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayerItem {
    pub ordinal: u64,
    pub content_envelope: ContentEnvelope,
}

/// Lazy slot for exactly one immutable structure version and layer, including special layers.
/// Creating a slot does not scan its source. Replacing a snapshot requires a new slot.
pub struct LayerIndex<'a> {
    source: &'a [LayerItem],
    packed: Option<PackedLayer<'a>>,
}

/// Share this read-only tree across placements or jobs, each with its own GeomContext.
/// All arbitrary-precision coordinates are borrowed from the original snapshot.
pub struct PackedLayer<'a> {
    known: Vec<Leaf<'a>>,
    unknown: Vec<u64>,
    nodes: Vec<Node<'a>>,
    leaf_nodes: u64,
    bytes: u64,
    bits: u64,
}

impl<'a> LayerIndex<'a> {
    pub fn new(source: &'a [LayerItem]) -> Self {
        Self { source, packed: None }
    }

    /// Zero until a complete tree has been published.
    pub fn resident_bytes(&self) -> u64 {
        self.packed.as_ref().map_or(0, PackedLayer::resident_bytes)
    }

    /// Build on first access. A failed build leaves the slot cold and retryable.
    pub fn prepare(&mut self, ctx: &mut GeomContext) -> GeomResult<&PackedLayer<'a>> {
        if self.packed.is_none() {
            self.packed = Some(PackedLayer::build(ctx, self.source)?);
        }
        Ok(self.packed.as_ref().expect("successful build"))
    }

    /// None queries the entire plane. Closed candidates are unique and in source order.
    pub fn query(&mut self, ctx: &mut GeomContext, window: Option<&Box2>) -> GeomResult<Vec<u64>> {
        if let Some(b) = window {
            ctx.bits(box_bits(b))?;
        }
        self.prepare(ctx)?.query(ctx, window)
    }
}

fn box_bits(b: &Box2) -> u64 {
    b.x0().bit_size().max(b.x1().bit_size()).max(b.y0().bit_size()).max(b.y1().bit_size())
}

impl<'a> PackedLayer<'a> {
    /// Logical index storage only. Charge the source snapshot independently.
    pub fn resident_bytes(&self) -> u64 {
        self.bytes
    }

    fn build(ctx: &mut GeomContext, source: &'a [LayerItem]) -> GeomResult<Self> {
        ctx.work(1)?;
        ctx.work(count(source.len()))?;
        let (mut known, mut unknown, mut bits) = (0u64, 0u64, 0u64);
        for item in source {
            match &item.content_envelope {
                ContentEnvelope::Empty => {}
                ContentEnvelope::Unknown => unknown += 1,
                ContentEnvelope::Known(b) => {
                    known += 1;
                    bits = bits.max(box_bits(b));
                }
            }
        }
        ctx.bits(bits)?;
        let (leaf_nodes, nodes) = pack::node_counts(known);
        // Fixed logical slots on both targets. Check the complete build before allocation.
        let bytes =
            96u128 + 16 * u128::from(known) + 8 * u128::from(unknown) + 48 * u128::from(nodes);
        let bytes = u64::try_from(bytes).map_err(|_| GeomContext::capacity_error())?;
        ctx.with_scratch(bytes, |ctx| {
            ctx.work(count(source.len()))?;
            ctx.index_build(bytes)?;
            let mut tree = Self {
                known: buffer::with_capacity(slot(known)?)?,
                unknown: buffer::with_capacity(slot(unknown)?)?,
                nodes: buffer::with_capacity(slot(nodes)?)?,
                leaf_nodes,
                bytes,
                bits,
            };
            for item in source {
                match &item.content_envelope {
                    ContentEnvelope::Known(bounds) => {
                        tree.known.push(Leaf { bounds, ordinal: item.ordinal })
                    }
                    ContentEnvelope::Unknown => tree.unknown.push(item.ordinal),
                    ContentEnvelope::Empty => {}
                }
            }
            tree.pack(ctx)?;
            debug_assert_eq!(count(tree.nodes.len()), nodes);
            Ok(tree)
        })
    }
}

// Convert only admitted table offsets or lengths for actual slice access.
fn slot(n: u64) -> GeomResult<usize> {
    usize::try_from(n).map_err(|_| GeomContext::capacity_error())
}
