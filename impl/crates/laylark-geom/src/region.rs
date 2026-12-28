//! Immutable unions (6.3). A bin of rank i holds a perfect binary tree of 2^i input batches
//! or normalized regions. Merging bins shares the leaves and bounds traversal/drop depth.

use laylark_num::Num;
use std::sync::Arc;

use crate::{Box2, CanonicalRegion, GeomContext, GeomResult, overlay, rect_sweep};
use crate::{buffer, meter::count};

#[derive(Debug)]
enum Node {
    One(Box2),
    Batch(Vec<Box2>),
    Canonical(CanonicalRegion),
    Pair(Arc<Node>, Arc<Node>),
}

/// A regular closed set. Its construction history is private; observe its canonical contours.
#[derive(Clone, Debug, Default)]
pub struct Region {
    bins: Vec<Option<Arc<Node>>>,
    len: u64,
}

impl Region {
    pub(crate) fn from_canonical(value: CanonicalRegion) -> Self {
        if value.components().len() == 0 {
            Self::default()
        } else {
            Self { bins: vec![Some(Arc::new(Node::Canonical(value)))], len: 1 }
        }
    }

    /// Every retained operand has a nonempty interior (spec 6.3.1).
    pub fn is_empty(&self, ctx: &mut GeomContext) -> GeomResult<bool> {
        ctx.work(1)?;
        Ok(self.len == 0)
    }

    pub fn from_box(ctx: &mut GeomContext, b: Box2) -> GeomResult<Self> {
        ctx.work(1)?;
        ctx.point(b.lower_left())?;
        ctx.point(b.upper_right())?;
        if b.is_degenerate() {
            return Ok(Self::default());
        }
        ctx.vertices(2)?;
        Ok(Self { bins: vec![Some(Arc::new(Node::One(b)))], len: 1 })
    }

    /// Minkowski dilation distributes over union. Keep a retained rectangular batch on
    /// the rank sweep; erosion cannot use this shortcut across a shared interior side.
    pub(crate) fn grow_batch(
        &self,
        ctx: &mut GeomContext,
        dx: &Num,
        dy: &Num,
    ) -> GeomResult<Option<Self>> {
        let [Some(node)] = self.bins.as_slice() else {
            return Ok(None);
        };
        let boxes = match node.as_ref() {
            Node::One(b) => std::slice::from_ref(b),
            Node::Batch(boxes) => boxes.as_slice(),
            _ => return Ok(None),
        };
        ctx.work(count(boxes.len()))?;
        ctx.vertices(count(boxes.len()) * 2)?;
        let mut values = Vec::new();
        values.try_reserve_exact(boxes.len()).map_err(|_| GeomContext::capacity_error())?;
        for b in boxes {
            values.push(b.grow(ctx, dx, Some(dy))?);
        }
        Ok(Some(Self { bins: vec![Some(Arc::new(Node::Batch(values)))], len: self.len }))
    }

    /// Batch construction. Zero-area boxes disappear under regularization (6.3.1).
    pub fn union_all(ctx: &mut GeomContext, boxes: &[Box2]) -> GeomResult<Self> {
        ctx.work(count(boxes.len()))?;
        let mut len = 0;
        for b in boxes {
            ctx.point(b.lower_left())?;
            ctx.point(b.upper_right())?;
            if !b.is_degenerate() {
                len += 1;
            }
        }
        if len == 0 {
            return Ok(Self::default());
        }
        ctx.vertices(count(len) * 2)?;
        let mut input = buffer::with_capacity(len)?;
        input.extend(boxes.iter().filter(|b| !b.is_degenerate()).cloned());
        Ok(Self { bins: vec![Some(Arc::new(Node::Batch(input)))], len: count(len) })
    }

    /// O(1) structural identity check: true when both regions share the exact same Arc roots.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self.bins.len() == other.bins.len()
            && self.bins.iter().zip(&other.bins).all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            })
    }

    /// Collect all leaf boxes and canonical regions if every canonical leaf is purely orthogonal.
    /// Returns `Ok(None)` if any canonical leaf contains a diagonal edge.
    pub(crate) fn collect_orthogonal(
        &self,
        ctx: &mut GeomContext,
    ) -> GeomResult<Option<rect_sweep::OrthogonalInputs<'_>>> {
        if self.len == 0 {
            return Ok(Some(rect_sweep::OrthogonalInputs::default()));
        }
        ctx.work(self.len)?;
        ctx.scratch_count(self.len, 8)?;
        let stack_slots = self.bins.len() * 2;
        ctx.scratch_items(stack_slots, 8)?;
        let len = usize::try_from(self.len).map_err(|_| GeomContext::capacity_error())?;
        let mut boxes = buffer::with_capacity(len)?;
        let mut regions = Vec::new();
        let mut stack = buffer::with_capacity(stack_slots)?;
        stack.extend(self.bins.iter().flatten().map(Arc::as_ref));
        while let Some(node) = stack.pop() {
            match node {
                Node::One(b) => boxes.push(b),
                Node::Batch(batch) => boxes.extend(batch),
                Node::Canonical(value) => {
                    ctx.scratch_items(1, 16)?;
                    let mut scanned = 0_u64;
                    let mut orthogonal = true;
                    for (a, b) in value.edges() {
                        scanned += 1;
                        if a.x != b.x && a.y != b.y {
                            orthogonal = false;
                            break;
                        }
                    }
                    ctx.work(scanned)?;
                    if !orthogonal {
                        return Ok(None);
                    }
                    buffer::push(&mut regions, value)?;
                }
                Node::Pair(left, right) => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
        Ok(Some(rect_sweep::OrthogonalInputs { boxes, regions }))
    }

    /// Ordinary binary union, including repeated r = r.union(box_region). Shared snapshots
    /// stay usable. Insertions into occupied bins carry a pair up one rank.
    pub fn union(&self, ctx: &mut GeomContext, rhs: &Self) -> GeomResult<Self> {
        let ranks = self.bins.len().max(rhs.bins.len());
        ctx.work(count(ranks) + 1)?;
        // A cloned snapshot shares every occupied root, including in a multi-bin forest.
        // Recognize it before adding the logical leaf counts or creating any pair nodes.
        if self.ptr_eq(rhs) {
            let mut bins = buffer::with_capacity(ranks)?;
            bins.extend_from_slice(&self.bins);
            return Ok(Self { bins, len: self.len });
        }
        let len = self.len.checked_add(rhs.len).ok_or_else(GeomContext::capacity_error)?;
        let mut bins = buffer::with_capacity(ranks + 1)?;
        let mut carry = None;
        for i in 0..ranks {
            let a = self.bins.get(i).and_then(Option::as_ref);
            let b = rhs.bins.get(i).and_then(Option::as_ref);
            let mut trees = [a.cloned(), b.cloned(), carry.take()].into_iter().flatten();
            let first = trees.next();
            let slot = match (first, trees.next()) {
                (Some(x), Some(y)) => {
                    carry = Some(Arc::new(Node::Pair(x, y)));
                    trees.next()
                }
                (one, None) => one,
                _ => unreachable!("a second tree requires a first"),
            };
            bins.push(slot);
        }
        if carry.is_some() {
            bins.push(carry);
        }
        Ok(Self { bins, len })
    }

    pub fn contours(&self, ctx: &mut GeomContext) -> GeomResult<CanonicalRegion> {
        if self.len == 0 {
            return Ok(CanonicalRegion::default());
        }
        if let [Some(node)] = self.bins.as_slice()
            && let Node::Canonical(value) = node.as_ref()
        {
            value.check(ctx)?;
            return Ok(value.clone());
        }
        ctx.with_scratch(0, |ctx| {
            ctx.work(self.len)?;
            ctx.scratch_count(self.len, 8)?;
            let stack_slots = self.bins.len() * 2;
            ctx.scratch_items(stack_slots, 8)?;
            let len = usize::try_from(self.len).map_err(|_| GeomContext::capacity_error())?;
            let mut boxes = buffer::with_capacity(len)?;
            let mut regions = Vec::new();
            // At most one pending sibling per rank in addition to the initial roots.
            let mut stack = buffer::with_capacity(stack_slots)?;
            stack.extend(self.bins.iter().flatten().map(Arc::as_ref));
            while let Some(node) = stack.pop() {
                match node {
                    Node::One(b) => boxes.push(b),
                    Node::Batch(batch) => boxes.extend(batch),
                    Node::Canonical(value) => {
                        ctx.scratch_items(1, 16)?;
                        buffer::push(&mut regions, value)?;
                    }
                    Node::Pair(left, right) => {
                        stack.push(right);
                        stack.push(left);
                    }
                }
            }
            if regions.is_empty() {
                return rect_sweep::run(ctx, &boxes);
            }
            if regions.iter().all(|c| c.edges().all(|(a, b)| a.x == b.x || a.y == b.y)) {
                return rect_sweep::run_orthogonal(
                    ctx,
                    &rect_sweep::OrthogonalInputs { boxes, regions },
                );
            }
            let rectangular = if boxes.is_empty() {
                CanonicalRegion::default()
            } else {
                rect_sweep::run(ctx, &boxes)?
            };
            let rings = regions
                .into_iter()
                .chain(std::iter::once(&rectangular))
                .flat_map(|c| c.rings().map(|r| (r, 0)));
            overlay::build(ctx, rings, overlay::Rule::Union)
        })
    }
}
