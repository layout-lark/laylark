//! Closed local queries. Count before filling to admit the exact logical
//! output slots without a candidate bitmap or a dynamically growing stack.
use super::pack::Extent;
use super::{PackedLayer, box_bits, slot};
use crate::meter::count;
use crate::{Box2, GeomContext, GeomResult, buffer};

impl PackedLayer<'_> {
    /// Ordinals of all unknowns and every known closed box meeting the window.
    /// None selects all nonempty entries. Fragments of one ordinal collapse.
    pub fn query(&self, ctx: &mut GeomContext, window: Option<&Box2>) -> GeomResult<Vec<u64>> {
        ctx.work(1)?;
        ctx.bits(self.bits)?;
        if let Some(w) = window {
            ctx.bits(box_bits(w))?;
        }
        ctx.with_scratch(self.bytes, |ctx| {
            let mut n = count(self.unknown.len());
            match window {
                Some(w) => self.visit(ctx, w, &mut |_| n += 1)?,
                None => n += count(self.known.len()),
            }
            ctx.scratch_count(n, 8)?;
            ctx.work(n)?;
            let len = slot(n)?;
            ctx.sort_work(len, 1)?;
            let mut out = buffer::with_capacity(len)?;
            out.extend_from_slice(&self.unknown);
            match window {
                Some(w) if n > count(self.unknown.len()) => {
                    self.visit(ctx, w, &mut |id| out.push(id))?
                }
                Some(_) => {}
                None => out.extend(self.known.iter().map(|e| e.ordinal)),
            }
            debug_assert_eq!(out.len(), len);
            out.sort_unstable();
            out.dedup();
            Ok(out)
        })
    }

    fn visit(&self, ctx: &mut GeomContext, w: &Box2, hit: &mut impl FnMut(u64)) -> GeomResult<()> {
        if !self.nodes.is_empty() {
            self.visit_node(ctx, w, count(self.nodes.len()) - 1, hit)?;
        }
        Ok(())
    }

    // Fanout 16 bounds recursion by 16 levels even for u64::MAX input entries.
    fn visit_node(
        &self,
        ctx: &mut GeomContext,
        w: &Box2,
        at: u64,
        hit: &mut impl FnMut(u64),
    ) -> GeomResult<()> {
        ctx.index_visit()?;
        let node = &self.nodes[slot(at)?];
        if !node.bounds.hits(w) {
            return Ok(());
        }
        let end = node.first + node.len;
        if at < self.leaf_nodes {
            ctx.work(node.len)?;
            for item in &self.known[slot(node.first)?..slot(end)?] {
                if Extent::of(item.bounds).hits(w) {
                    hit(item.ordinal);
                }
            }
        } else {
            for child in node.first..end {
                self.visit_node(ctx, w, child, hit)?;
            }
        }
        Ok(())
    }
}
