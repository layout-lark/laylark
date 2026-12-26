//! Horizontal ray ownership without a hole × outer containment search.

use super::Ring;
use crate::{GeomContext, GeomResult, buffer};

struct Event {
    x: usize,
    lo: usize,
    hi: usize,
    ring: usize,
}

impl Event {
    // A zero-length range denotes a query on the open y slab just above lo.
    fn query(&self) -> bool {
        self.lo == self.hi
    }
}

/// For every open y slab remember the last wall with filled area on its right.
/// Range writes store (x, ring); a point query takes the newest write along its ancestor path.
pub(super) fn assign(
    ctx: &mut GeomContext,
    rings: &[Ring],
    ys: usize,
    holes: &mut [Vec<usize>],
) -> GeomResult<()> {
    let mut events = Vec::new();
    let mut owners = buffer::with_capacity(rings.len())?;
    owners.extend(0..rings.len());
    for (i, r) in rings.iter().enumerate() {
        let mut probe = None;
        for (a, b) in r.edges() {
            if a.0 != b.0 {
                continue;
            }
            if a.1 > b.1 {
                buffer::push(&mut events, Event { x: a.0, lo: b.1, hi: a.1, ring: i })?;
            } else if !r.outer && a.0 == r.lower.0 {
                probe = Some(a);
            }
        }
        if !r.outer {
            let p = probe.expect("clockwise ring has an upward edge on its left extreme");
            buffer::push(&mut events, Event { x: p.0, lo: p.1, hi: p.1, ring: i })?;
        }
    }
    ctx.sort_work(events.len(), 1)?;
    events.sort_unstable_by_key(|e| (e.x, !e.query()));
    let base = (ys - 1).checked_next_power_of_two().ok_or_else(GeomContext::capacity_error)?;
    let slots = base.checked_mul(2).ok_or_else(GeomContext::capacity_error)?;
    ctx.scratch_items(slots, 24)?;
    let mut walls = buffer::filled(slots, None)?;
    for event in events {
        let mut lo = base + event.lo;
        if event.query() {
            let mut latest = None;
            while lo != 0 {
                ctx.work(1)?;
                latest = latest.max(walls[lo]);
                lo /= 2;
            }
            // The previous wall belongs to this same interior component. If it is a hole,
            // its own leftmost x was strictly smaller, so its owner is already known.
            let (_, previous) = latest.expect("hole is enclosed");
            let owner: usize = owners[previous];
            owners[event.ring] = owner;
            buffer::push(&mut holes[owner], event.ring)?;
        } else {
            let mut hi = base + event.hi;
            while lo < hi {
                ctx.work(1)?;
                if lo % 2 == 1 {
                    walls[lo] = Some((event.x, event.ring));
                    lo += 1;
                }
                if hi % 2 == 1 {
                    hi -= 1;
                    walls[hi] = Some((event.x, event.ring));
                }
                lo /= 2;
                hi /= 2;
            }
        }
    }
    Ok(())
}
