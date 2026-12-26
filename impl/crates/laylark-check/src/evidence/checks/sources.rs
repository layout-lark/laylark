//! Source footprints carried by individual ring and device selection operands.
use super::*;
use upper::Upper;

// Each scene index identifies a single layer, occurrence and physical record.
// A leaf's footprint can change at a projection without changing that identity.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Origin {
    Area(usize),
    Unknown(usize),
}

type Footprint = (Origin, Upper);
const MEMORY: Error = Error::limit("limit:check-memory");

// Use at least the 64-bit slot width on both targets. A Region owns its
// bin table (at most one pointer per rank plus the union carry slot).
// The immutable geometry behind those pointers is shared and metered by I-04.
const BINS: u64 = (u64::BITS as u64 + 1) * 8;
fn slots<T>(n: usize, width: u64) -> Result<u64> {
    (n as u64).checked_mul(width.max(size_of::<T>() as u64)).ok_or(MEMORY)
}

pub(super) fn scoped<T>(
    c: &mut GeomContext,
    bytes: u64,
    f: impl FnOnce(&mut GeomContext) -> Result<T>,
) -> Result<T> {
    if bytes == 0 {
        return f(c);
    }
    c.with_scratch(bytes, |c| Ok(f(c)))
        .map_err(|e| Error::from(e).with_resource("limit:check-memory"))?
}

// Include the old allocation until growth succeeds. Reserve an explicit
// capacity so the admission does not depend on Vec's growth policy.
fn with_capacity<T>(
    c: &mut GeomContext,
    v: &mut Vec<T>,
    n: usize,
    width: u64,
    mut live: u64,
    fill: impl FnOnce(&mut GeomContext, &mut Vec<T>) -> Result<()>,
) -> Result<()> {
    let needed = v.len().checked_add(n).ok_or(MEMORY)?;
    if needed > v.capacity() {
        let old = slots::<T>(v.capacity(), width)?;
        let new = needed.max(v.capacity().checked_mul(2).ok_or(MEMORY)?);
        let peak = live.checked_add(slots::<T>(new, width)?).ok_or(MEMORY)?;
        scoped(c, peak, |_| v.try_reserve_exact(new - v.len()).map_err(|_| MEMORY))?;
        let current = slots::<T>(v.capacity(), width)?;
        live = live.checked_sub(old).and_then(|n| n.checked_add(current)).ok_or(MEMORY)?;
    }
    scoped(c, live, |c| fill(c, v))
}

#[derive(Default)]
pub(super) struct Sources(Vec<Footprint>);
impl Sources {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn resident(&self) -> Result<u64> {
        slots::<Footprint>(self.0.capacity(), 56)?
            .checked_add((self.0.len() as u64).checked_mul(BINS).ok_or(MEMORY)?)
            .ok_or(MEMORY)
    }

    pub(super) fn combined(&self, other: &Self) -> Result<u64> {
        self.resident()?.checked_add(other.resident()?).ok_or(MEMORY)
    }

    pub(super) fn add(
        &mut self,
        c: &mut GeomContext,
        id: Origin,
        window: impl FnOnce() -> Upper,
    ) -> Result<()> {
        c.work(1)?;
        let live = self.resident()?.checked_add(BINS).ok_or(MEMORY)?;
        with_capacity(c, &mut self.0, 1, 56, live, |_, items| {
            items.push((id, window()));
            Ok(())
        })
    }

    pub(super) fn merge(mut self, c: &mut GeomContext, mut other: Self) -> Result<Self> {
        if self.0.len() < other.0.len() {
            std::mem::swap(&mut self, &mut other);
        }
        c.work(other.0.len() as u64)?;
        let live = self.combined(&other)?;
        with_capacity(c, &mut self.0, other.0.len(), 56, live, move |_, items| {
            items.append(&mut other.0);
            Ok(())
        })?;
        Ok(self)
    }

    // Regular boolean operations restrict each operand separately. Projection
    // and hole filling can move influence away from the original record, but
    // only records that survived the child expression participate.
    fn restrict(&mut self, c: &mut GeomContext, delta: Upper, project: bool) -> Result<()> {
        if delta.is_empty(c)? {
            self.0.clear();
            return Ok(());
        }
        c.work(self.0.len() as u64)?;
        let mut kept = 0;
        for i in 0..self.0.len() {
            let (_, w) = self.0.get_mut(i).ok_or(Invalid("source index"))?;
            *w = if project {
                delta.clone()
            } else {
                std::mem::take(w).intersection(c, delta.clone())?
            };
            if !w.is_empty(c)? {
                self.0.swap(i, kept);
                kept += 1;
            }
        }
        self.0.truncate(kept);
        Ok(())
    }

    pub(super) fn collect(
        self,
        c: &mut GeomContext,
        out: &mut Vec<Origin>,
        local: Option<(&Scene, &Region)>,
    ) -> Result<()> {
        c.work(self.0.len() as u64)?;
        let live =
            self.resident()?.checked_add(slots::<Origin>(out.capacity(), 16)?).ok_or(MEMORY)?;
        with_capacity(c, out, self.0.len(), 16, live, |c, out| {
            for (id, _) in self.0 {
                if let (Some((scene, window)), Origin::Area(index)) = (local, id) {
                    let a = scene.areas.get(index).ok_or(Invalid("source area"))?;
                    if !measures::closed(c, window, &a.geometry)? {
                        continue;
                    }
                }
                out.push(id);
            }
            Ok(())
        })
    }
}

impl Geo {
    pub(super) fn track(&mut self, c: &mut GeomContext, project: bool) -> Result<()> {
        if !self.sources.0.is_empty() {
            let peak = self.sources.resident()?.checked_add(3 * BINS).ok_or(MEMORY)?;
            scoped(c, peak, |c| {
                let delta = self.hi.clone().difference(c, Upper::Finite(self.lo.clone()))?;
                self.sources.restrict(c, delta, project)
            })?;
        }
        Ok(())
    }
}

fn add_window(
    c: &mut GeomContext,
    windows: &mut [Option<Region>],
    id: usize,
    area: &Region,
) -> Result<()> {
    c.work(1)?;
    let slot = windows.get_mut(id).ok_or(Invalid("rule window"))?;
    *slot = Some(match slot.take() {
        None => area.clone(),
        Some(prior) => prior.union(c, area)?,
    });
    Ok(())
}

impl Context<'_> {
    // Trace only the selected component's conductors and joining vias.
    // A remote bridge can affect the entire net delta, but an unrelated
    // conductor at the same coordinates cannot supply that bridge.
    pub(super) fn network_sources(
        &self,
        c: &mut GeomContext,
        name: &str,
        out: &mut Geo,
    ) -> Result<()> {
        let delta =
            scoped(c, 3 * BINS, |c| out.hi.clone().difference(c, Upper::Finite(out.lo.clone())))?;
        if delta.is_empty(c)? || self.net.uncertain_sources.is_empty() {
            return Ok(());
        }
        let bytes = slots::<Option<Region>>(self.rules.nodes.len(), 32)?
            .checked_add((self.rules.nodes.len() as u64).checked_mul(BINS).ok_or(MEMORY)?)
            .and_then(|n| n.checked_add(3 * BINS)) // delta, active window and replacement
            .ok_or(MEMORY)?;
        scoped(c, bytes, |c| self.network_windows(c, name, out, delta))
    }

    fn network_windows(
        &self,
        c: &mut GeomContext,
        name: &str,
        out: &mut Geo,
        delta: Upper,
    ) -> Result<()> {
        use rules::Node;
        let graph = &self.net.optimistic;
        let nodes = &self.rules.nodes;
        c.work(nodes.len() as u64)?;
        let mut windows = vec_for(nodes.len())?;
        windows.resize(nodes.len(), None);
        let selected = |c: &mut GeomContext, component: usize| -> Result<bool> {
            let k = graph.components.get(component).ok_or(Invalid("network component"))?;
            c.work(1 + u64::from(u64::BITS - (k.labels.len() as u64).leading_zeros()))?;
            Ok(k.labels.binary_search_by(|s| s.as_str().cmp(name)).is_ok())
        };
        for b in &graph.blocks {
            c.work(1)?;
            if selected(c, b.component)? {
                let conductor =
                    *self.rules.conductors.get(b.conductor).ok_or(Invalid("conductor"))?;
                add_window(c, &mut windows, conductor, &b.area)?;
                if let Some(Some(cut)) = self.rules.cuts.get(b.conductor) {
                    add_window(c, &mut windows, *cut, &b.area)?;
                }
            }
        }
        for join in &graph.joins {
            c.work(1)?;
            let block = join
                .blocks
                .first()
                .and_then(|i| graph.blocks.get(*i))
                .ok_or(Invalid("via block"))?;
            if selected(c, block.component)? {
                let via = self.rules.vias.get(join.rule).ok_or(Invalid("via rule"))?;
                for id in [Some(via.via), via.within, via.stop].into_iter().flatten() {
                    add_window(c, &mut windows, id, &join.via)?;
                }
            }
        }
        // Rule operands precede their consumers. Back-propagate once per
        // node, widening the search across sizing operations.
        for (id, node) in nodes.iter().enumerate().rev() {
            let Some(window) = windows.get_mut(id).and_then(Option::take) else { continue };
            // Materialize shared inputs once before forwarding a lazy union.
            let held = out.sources.resident()?;
            let window = scoped(c, held, |c| Ok(window.difference(c, &Region::default())?))?;
            let mut forward = |c: &mut GeomContext, id, area: &Region| {
                scoped(c, held, |c| add_window(c, &mut windows, id, area))
            };
            match node {
                Node::Raw(layer) => {
                    let raw = scoped(c, held, |c| {
                        let mut g = self.raw_layer(c, layer, "final", true)?;
                        g.track(c, false)?;
                        Ok(g.sources)
                    })?;
                    scoped(c, raw.resident()?, |c| {
                        for (record, footprint) in raw.0 {
                            c.work(1)?;
                            if scoped(c, out.sources.resident()?, |c| footprint.closed(c, &window))?
                            {
                                out.sources.add(c, record, || delta.clone())?;
                            }
                        }
                        Ok(())
                    })?;
                }
                Node::Chip => {}
                Node::Named(_, child) => forward(c, *child, &window)?,
                Node::Size { input, x, y, .. } => {
                    let grown = scoped(c, held, |c| Ok(window.grow(c, x, Some(y))?))?;
                    forward(c, *input, &grown)?;
                }
                Node::And(a, b) | Node::Or(a, b) | Node::Not(a, b) => {
                    forward(c, *a, &window)?;
                    forward(c, *b, &window)?;
                }
            }
        }
        Ok(())
    }
}

#[test]
fn failed_admission_does_not_build_a_footprint_or_leak_scratch() {
    let mut c = GeomContext::new(GeomLimits { scratch_bytes: 16_384, ..Default::default() });
    let mut items = Sources::default();
    let mut built = false;
    let err = scoped(&mut c, 16_384, |c| {
        items.add(c, Origin::Area(0), || {
            built = true;
            Upper::all()
        })
    });
    assert_eq!(err.unwrap_err().limit_id(), Some("limit:check-memory"));
    assert!(!built);
    assert_eq!(items.0.capacity(), 0);
    items.add(&mut c, Origin::Area(0), Upper::all).unwrap();
    assert_eq!(c.usage().peak_scratch_bytes, 16_384);
}
