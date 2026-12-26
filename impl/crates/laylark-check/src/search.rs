//! The window selects seeds only. Return whole electrical islands.
use super::*;
use laylark_geom::{Facing, LayerIndex, closest_points, edges_face, segment_distance_cmp};

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Complete,
    Unresolved,
}
#[derive(Debug)]
pub struct Highlight {
    pub status: Status,
    pub components: Vec<usize>,
}
pub struct Search<'a> {
    graph: &'a Graph,
    indexer: LayerIndex<'a>,
    possible: Option<(&'a Graph, LayerIndex<'a>)>,
    missing_rules: bool,
    upper_affected: &'a [bool],
}
impl<'a> Search<'a> {
    pub fn new(c: &mut GeomContext, net: &'a Connectivity, upper: bool) -> Result<Self> {
        let graph = if upper { &net.optimistic } else { &net.known };
        let mut indexer = LayerIndex::new(&graph.items);
        indexer.prepare(c)?;
        let possible = if upper {
            None
        } else {
            let mut hi = LayerIndex::new(&net.optimistic.items);
            hi.prepare(c)?;
            Some((&net.optimistic, hi))
        };
        Ok(Self {
            graph,
            indexer,
            possible,
            missing_rules: net.missing_rules,
            upper_affected: &net.optimistic.affected,
        })
    }
    pub fn query(
        &mut self,
        c: &mut GeomContext,
        conductor: usize,
        window: &Box2,
        max_hits: u64,
    ) -> Result<Highlight> {
        let mut components = Vec::new();
        let mut incomplete = self.missing_rules
            || self.upper_affected.get(conductor).copied().unwrap_or(true)
            || self.graph.affected.get(conductor).copied().unwrap_or(true);
        let site = Site::PossiblePoint(window.clone());
        // An empty lower hit is inconclusive if the upper endpoint has a
        // possible-only island under the pointer.
        if let Some((g, hi)) = &mut self.possible {
            for n in hi.query(c, Some(window))? {
                c.work(1)?;
                let b = g.blocks.get(index(n)?).ok_or(Invalid("block"))?;
                let island = g.components.get(b.component).ok_or(Invalid("component"))?;
                if b.conductor == conductor
                    && (island.incomplete || island.counterpart.is_none())
                    && graph::meets(c, &b.area, &site, true)?
                {
                    incomplete = true;
                    break;
                }
            }
        }
        for n in self.indexer.query(c, Some(window))? {
            c.work(1)?;
            let b = self.graph.blocks.get(index(n)?).ok_or(Invalid("block"))?;
            if b.conductor != conductor || !graph::meets(c, &b.area, &site, true)? {
                continue;
            }
            if components.len() as u64 >= max_hits {
                return Err(Error::limit_exceeded(
                    "limit:highlight-hits",
                    components.len() as u128 + 1,
                    max_hits,
                ));
            }
            let island = self.graph.components.get(b.component).ok_or(Invalid("component"))?;
            incomplete |= island.incomplete || island.counterpart.is_none();
            push(&mut components, b.component)?;
        }
        let n = components.len() as u64;
        let passes = u64::from(u64::BITS - n.leading_zeros());
        c.work(n.checked_mul(passes).ok_or(Error::limit("limit:highlight-sort"))?)?;
        components.sort_unstable();
        components.dedup();
        Ok(Highlight {
            status: if incomplete { Status::Unresolved } else { Status::Complete },
            components,
        })
    }
}

/// Check one directed connector. Parallel-strip enumeration belongs to the assertion caller.
pub fn visible_connector(
    c: &mut GeomContext,
    solid: &Region,
    a: (&Point, &Point),
    b: (&Point, &Point),
    side: Facing,
    threshold: &Num,
) -> Result<Option<(Point, Point)>> {
    if !edges_face(c, a, b, side)? || !segment_distance_cmp(c, a, b, threshold)?.is_lt() {
        return Ok(None);
    }
    let (p, q) = closest_points(c, a, b)?;
    let coverage = solid.segment_coverage(c, (&p, &q))?;
    let visible = match side {
        Facing::Inner => coverage.contained,
        Facing::Outer => p == q || !coverage.meets_interior,
    };
    Ok(visible.then_some((p, q)))
}
