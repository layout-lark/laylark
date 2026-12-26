use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    pub owner: Occurrence,
    pub element: u64,
    pub flatten_copy: Option<u64>,
    pub slot: Option<u32>,
    pub producer: Occurrence,
    pub export: ExportId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ResolvedCopy {
    pub flatten_copy: Option<u64>,
    pub slot: Option<u32>,
    pub producer: Option<(NodeId, Option<u64>)>,
    pub donor_element: Option<u64>,
}

impl<'a> Query<'a> {
    pub(super) fn copy_route(
        &self,
        s: &Sources<'_>,
        owner: Occurrence,
        ordinal: u64,
        seq: Option<u64>,
    ) -> Result<ResolvedCopy> {
        let routes = s.routes.ok_or(Error::Need(Need::Routes))?;
        let owner_cold = owner.cold.ok_or(Error::Unavailable("no cold occurrence"))?;
        let place_seq = seq.ok_or(Error::Unavailable("no copy sequence"))?;
        if let Some(vr) = routes.virtual_route(owner_cold, ordinal)
            && vr.place_seq == place_seq
        {
            let (flatten_copy, donor_element) = vr
                .resolve_parent_ordinal(ordinal)
                .ok_or(Error::Unavailable("missing copy route"))?;
            return Ok(ResolvedCopy {
                flatten_copy: Some(flatten_copy),
                slot: vr.slot,
                producer: Some(vr.producer),
                donor_element: Some(donor_element),
            });
        }
        let first = EventKey { owner_cold, place_seq, flatten_copy: Some(0) };
        let last = EventKey { flatten_copy: Some(u64::MAX), ..first };
        let mut candidates = routes
            .events
            .range(first..=last)
            .filter(|(_, r)| r.ranges.iter().any(|v| v.contains(&ordinal)));
        let (&key, route) = candidates.next().ok_or(Error::Unavailable("missing copy route"))?;
        if candidates.next().is_some() {
            return Err(Error::Protocol("ambiguous copy route"));
        }
        Ok(ResolvedCopy {
            flatten_copy: key.flatten_copy,
            slot: route.slot,
            producer: route.producer,
            donor_element: route.donor_element,
        })
    }

    fn reference(&self, node: NodeId, ordinal: u64) -> Result<&'a Placement> {
        let graph = self.record.graph;
        let matches = |p: &&Placement| matches!(p.elements,PlacementElements::Reference{element,..} if element==ordinal);
        if let Some(edge) = graph.placements(node).ok_or(Error::Stale)?.iter().find(matches) {
            return Ok(edge);
        }
        let pages = graph.reference_pages(node).ok_or(Error::Stale)?;
        if !pages.is_empty() {
            let page = id(self
                .segment(node)?
                .page_for_element(ordinal)
                .ok_or(Error::Protocol("bad reference ordinal"))?)?;
            if let Some(summary) = pages.iter().find(|r| r.page == page)
                && let Some(edge) = self.companion(node, page, summary.count)?.iter().find(matches)
            {
                return Ok(edge);
            }
        }
        Err(Error::Unavailable("missing reference"))
    }

    /// Follow a physical path, including any number of omitted trial-donor segments.
    pub fn resolve(
        &self,
        s: &Sources<'_>,
        mut owner: Occurrence,
        path: &[Step],
        mut emit: impl FnMut(Binding) -> Result<()>,
    ) -> Result<Occurrence> {
        self.identity(s, owner)?;
        for step in path {
            if owner.node != step.owner {
                return Err(Error::Protocol("wrong path owner"));
            }
            let mut element = step.element;
            let mut followed = 0;
            loop {
                followed += 1;
                if followed > self.record.graph.node_count() {
                    return Err(Error::Protocol("copy cycle"));
                }
                let row = self.reference(owner.node, element)?;
                let copy = match row.origin {
                    PlacementOrigin::FlattenCopy(n) => Some(n),
                    _ => None,
                };
                if row.child != step.child
                    || (followed == 1
                        && (row.place_seq != step.place_seq || copy != step.flatten_copy))
                {
                    return Err(Error::Protocol("stale placement path"));
                }
                if followed == 1 {
                    match (&row.transform, step.array) {
                        (
                            laylark_record::graph::PlacementTransform::Gds { array: None, .. },
                            None,
                        ) => {}
                        (
                            laylark_record::graph::PlacementTransform::Gds {
                                array: Some(a), ..
                            },
                            Some([c, r]),
                        ) if c < a.columns && r < a.rows => {}
                        _ => return Err(Error::Protocol("invalid array step")),
                    }
                }
                let cold = || owner.cold.ok_or(Error::Unavailable("no cold owner"));
                let mut slot = None;
                let mut donor = None;
                let producer = match row.origin {
                    PlacementOrigin::Call(_) => Occurrence {
                        node: row.child,
                        cold: Some(
                            self.record
                                .graph
                                .placement_generation(owner.node, cold()?, row)
                                .ok_or(Error::Unavailable("invalid call"))?,
                        ),
                    },
                    PlacementOrigin::Argument => {
                        let key = EventKey {
                            owner_cold: cold()?,
                            place_seq: row.place_seq.ok_or(Error::Unavailable("no sequence"))?,
                            flatten_copy: None,
                        };
                        let (arg, node, cold) = s
                            .routes
                            .ok_or(Error::Need(Need::Routes))?
                            .argument(self.record.graph, (owner.node, cold()?), key, row)
                            .ok_or(Error::Unavailable("unbound slot"))?;
                        slot = Some(arg);
                        Occurrence { node, cold }
                    }
                    PlacementOrigin::External => Occurrence { node: row.child, cold: None },
                    PlacementOrigin::FlattenCopy(_) => {
                        let resolved = self.copy_route(s, owner, element, row.place_seq)?;
                        if resolved.flatten_copy != copy {
                            return Err(Error::Protocol("copy discriminator mismatch"));
                        }
                        slot = resolved.slot;
                        donor = Some(
                            resolved
                                .donor_element
                                .ok_or(Error::Unavailable("missing donor ordinal"))?,
                        );
                        let (node, cold) =
                            resolved.producer.ok_or(Error::Unavailable("missing donor"))?;
                        Occurrence { node, cold }
                    }
                };
                let export = self.identity(s, producer)?;
                emit(Binding { owner, element, flatten_copy: copy, slot, producer, export })?;
                owner = producer;
                let Some(next) = donor else { break };
                element = next;
            }
        }
        Ok(owner)
    }
}
