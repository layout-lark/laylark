//! Optional sparse join for provenance that is lost when only physical rows survive.
use std::{collections::BTreeMap, ops::Range};

use super::{BlockKind, StoredGraph};
use crate::{
    Hash, RecordError, Result,
    graph::{
        ENTRY, Graph, NodeId, Placement, PlacementElements, PlacementOrigin, count_skipped_before,
    },
    wire::{Reader, put_var, size},
};

const INVALID: RecordError = RecordError::Format("invalid logical event route");

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct EventKey {
    pub owner_cold: u64,
    pub place_seq: u64,
    pub flatten_copy: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventRoute {
    /// Ordinal of a structure-valued leaf in the bound W15 snapshot.
    pub slot: Option<u32>,
    /// Resolved producer or immediate donor. A direct import has no cold call.
    pub producer: Option<(NodeId, Option<u64>)>,
    pub donor_element: Option<u64>,
    /// Ordered ranges in the parent segment. An empty placement has one empty range.
    pub ranges: Vec<Range<u64>>,
}

/// Compact interval route representing an entire virtually flattened donor span in O(1) space.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VirtualFlattenRoute {
    pub owner_cold: u64,
    pub place_seq: u64,
    pub first: u64,
    pub count: u64,
    pub slot: Option<u32>,
    pub producer: (NodeId, Option<u64>),
    /// Sorted donor GDS ordinals skipped during flatten (pin-rendered labels).
    pub skipped_donor: Vec<u64>,
    /// Sorted `flatten_copy` indices within this span that produced no physical GDS element.
    pub special_copy_positions: Vec<u64>,
}

impl VirtualFlattenRoute {
    /// Resolve a parent GDS ordinal inside `[first, first + count)` to `(flatten_copy, donor_element)`.
    pub fn resolve_parent_ordinal(&self, ordinal: u64) -> Option<(u64, u64)> {
        let offset = ordinal.checked_sub(self.first)?;
        if offset >= self.count {
            return None;
        }
        let flatten_copy = if self.special_copy_positions.is_empty() {
            offset
        } else {
            offset.checked_add(count_skipped_before(&self.special_copy_positions, offset))?
        };
        let donor_element = if self.skipped_donor.is_empty() {
            offset
        } else {
            offset.checked_add(count_skipped_before(&self.skipped_donor, offset))?
        };
        Some((flatten_copy, donor_element))
    }

    /// Map a donor GDS ordinal to the parent GDS ordinal within this span, or `None` if skipped.
    pub fn donor_to_parent_ordinal(&self, donor_element: u64) -> Option<u64> {
        let offset = if self.skipped_donor.is_empty() {
            (donor_element < self.count).then_some(donor_element)?
        } else {
            if self.skipped_donor.binary_search(&donor_element).is_ok() {
                return None;
            }
            let skipped = self.skipped_donor.partition_point(|&s| s < donor_element) as u64;
            let off = donor_element.checked_sub(skipped)?;
            (off < self.count).then_some(off)?
        };
        self.first.checked_add(offset)
    }

    /// Map a contiguous donor GDS ordinal range to the corresponding parent GDS ordinal range(s).
    /// When `skipped_donor` is empty, this is a single O(1) translated range.
    pub fn donor_range_to_parent_range(&self, donor_range: Range<u64>) -> Option<Range<u64>> {
        if donor_range.is_empty() {
            return None;
        }
        if self.skipped_donor.is_empty() {
            let start = donor_range.start.min(self.count);
            let end = donor_range.end.min(self.count);
            if start >= end {
                return None;
            }
            return Some((self.first + start)..(self.first + end));
        }
        let skip_before_start = self.skipped_donor.partition_point(|&s| s < donor_range.start) as u64;
        let skip_before_end = self.skipped_donor.partition_point(|&s| s < donor_range.end) as u64;
        let start = donor_range.start.checked_sub(skip_before_start)?.min(self.count);
        let end = donor_range.end.checked_sub(skip_before_end)?.min(self.count);
        if start >= end {
            return None;
        }
        Some((self.first + start)..(self.first + end))
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct RouteTable {
    pub skeleton: Hash,
    pub events: BTreeMap<EventKey, EventRoute>,
    pub virtual_flattens: Vec<VirtualFlattenRoute>,
}

fn optional(input: &mut Reader<'_>) -> Result<Option<u64>> {
    input.flag()?.then(|| input.var()).transpose()
}

fn write_optional(value: Option<u64>, out: &mut Vec<u8>) {
    out.push(u8::from(value.is_some()));
    if let Some(n) = value {
        put_var(n, out);
    }
}

impl RouteTable {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let version = if self.virtual_flattens.is_empty() { 1u32 } else { 2u32 };
        let mut out = version.to_le_bytes().to_vec();
        out.extend(self.skeleton.0);
        put_var(size(self.events.len())?, &mut out);
        for (key, route) in &self.events {
            put_var(key.owner_cold, &mut out);
            put_var(key.place_seq, &mut out);
            write_optional(key.flatten_copy, &mut out);
            put_var(route.slot.map_or(0, |id| u64::from(id) + 1), &mut out);
            out.push(u8::from(route.producer.is_some()));
            if let Some((node, cold)) = route.producer {
                put_var(u64::from(node), &mut out);
                write_optional(cold, &mut out);
            }
            write_optional(route.donor_element, &mut out);
            put_var(size(route.ranges.len())?, &mut out);
            for range in &route.ranges {
                put_var(range.start, &mut out);
                put_var(range.end.checked_sub(range.start).ok_or(INVALID)?, &mut out);
            }
        }
        if version == 2 {
            put_var(size(self.virtual_flattens.len())?, &mut out);
            for route in &self.virtual_flattens {
                put_var(route.owner_cold, &mut out);
                put_var(route.place_seq, &mut out);
                put_var(route.first, &mut out);
                put_var(route.count, &mut out);
                put_var(route.slot.map_or(0, |id| u64::from(id) + 1), &mut out);
                put_var(u64::from(route.producer.0), &mut out);
                write_optional(route.producer.1, &mut out);
                put_var(size(route.skipped_donor.len())?, &mut out);
                for &ordinal in &route.skipped_donor {
                    put_var(ordinal, &mut out);
                }
                put_var(size(route.special_copy_positions.len())?, &mut out);
                for &pos in &route.special_copy_positions {
                    put_var(pos, &mut out);
                }
            }
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut input = Reader::new(bytes);
        let version = input.u32()?;
        if !matches!(version, 1 | 2) {
            return Err(INVALID);
        }
        let skeleton = Hash(input.array()?);
        let mut events = BTreeMap::new();
        for _ in 0..input.count(9)? {
            let key = EventKey {
                owner_cold: input.var()?,
                place_seq: input.var()?,
                flatten_copy: optional(&mut input)?,
            };
            if events.last_key_value().is_some_and(|(last, _)| *last >= key) {
                return Err(INVALID);
            }
            let slot = input.optional_id()?;
            let producer =
                if input.flag()? { Some((input.id()?, optional(&mut input)?)) } else { None };
            let donor_element = optional(&mut input)?;
            let count = input.count(2)?;
            let mut ranges = crate::wire::vector(count)?;
            for _ in 0..count {
                let first = input.var()?;
                ranges.push(first..first.checked_add(input.var()?).ok_or(INVALID)?);
            }
            events.insert(key, EventRoute { slot, producer, donor_element, ranges });
        }
        let mut virtual_flattens: Vec<VirtualFlattenRoute> = Vec::new();
        if version == 2 {
            let vf_count = input.count(9)?;
            virtual_flattens = crate::wire::vector(vf_count)?;
            for _ in 0..vf_count {
                let owner_cold = input.var()?;
                let place_seq = input.var()?;
                let first = input.var()?;
                let count = input.var()?;
                if count == 0 || first.checked_add(count).is_none() {
                    return Err(INVALID);
                }
                let slot = input.optional_id()?;
                let producer = (input.id()?, optional(&mut input)?);
                let skipped_len = input.count(1)?;
                let mut skipped_donor = crate::wire::vector(skipped_len)?;
                for _ in 0..skipped_len {
                    let val = input.var()?;
                    if skipped_donor.last().is_some_and(|&prev| prev >= val) {
                        return Err(INVALID);
                    }
                    skipped_donor.push(val);
                }
                let special_len = input.count(1)?;
                let mut special_copy_positions = crate::wire::vector(special_len)?;
                for _ in 0..special_len {
                    let val = input.var()?;
                    if special_copy_positions.last().is_some_and(|&prev| prev >= val) {
                        return Err(INVALID);
                    }
                    special_copy_positions.push(val);
                }
                if let Some(prev) = virtual_flattens.last() {
                    if prev.owner_cold > owner_cold
                        || (prev.owner_cold == owner_cold
                            && prev.first.checked_add(prev.count).is_none_or(|end| end > first))
                    {
                        return Err(INVALID);
                    }
                }
                virtual_flattens.push(VirtualFlattenRoute {
                    owner_cold,
                    place_seq,
                    first,
                    count,
                    slot,
                    producer,
                    skipped_donor,
                    special_copy_positions,
                });
            }
        }
        input.finish()?;
        Ok(Self { skeleton, events, virtual_flattens })
    }

    /// Look up the virtual flatten route covering `(owner_cold, ordinal)` in O(log K).
    pub fn virtual_route(&self, owner_cold: u64, ordinal: u64) -> Option<&VirtualFlattenRoute> {
        let idx = self.virtual_flattens.partition_point(|r| {
            r.owner_cold < owner_cold
                || (r.owner_cold == owner_cold && r.first.saturating_add(r.count) <= ordinal)
        });
        let route = self.virtual_flattens.get(idx)?;
        (route.owner_cold == owner_cold
            && ordinal >= route.first
            && ordinal < route.first.saturating_add(route.count))
            .then_some(route)
    }

    /// All virtual flatten routes belonging to `owner_cold`, sorted by `first`.
    pub fn virtual_routes_for_owner(&self, owner_cold: u64) -> &[VirtualFlattenRoute] {
        let lo = self.virtual_flattens.partition_point(|r| r.owner_cold < owner_cold);
        let hi = self.virtual_flattens.partition_point(|r| r.owner_cold <= owner_cold);
        &self.virtual_flattens[lo..hi]
    }

    /// Check identities and ranges without expanding a placement tree.
    pub fn validate(&self, graph: &Graph) -> Result<()> {
        let mut bindings = BTreeMap::new();
        for (key, route) in &self.events {
            let owner = graph.cold_owner(key.owner_cold).ok_or(INVALID)?;
            if owner == ENTRY {
                return Err(INVALID);
            }
            let count = element_count(graph, owner)?;
            if route.ranges.is_empty()
                || route.ranges.iter().any(|r| {
                    r.end > count || r.start > r.end || (r.is_empty() && route.ranges.len() != 1)
                })
                || route.ranges.windows(2).any(|pair| pair[0].end > pair[1].start)
                || key.flatten_copy.is_some() != route.donor_element.is_some()
            {
                return Err(INVALID);
            }
            let Some((child, cold)) = route.producer else {
                if route.slot.is_some() || route.donor_element.is_some() {
                    return Err(INVALID);
                }
                continue;
            };
            let target = graph.node(child).ok_or(INVALID)?;
            match cold {
                None if target.external.is_some() => {}
                Some(n) if n != 0 && n != key.owner_cold && graph.cold_owner(n) == Some(child) => {}
                _ => return Err(INVALID),
            }
            if let Some(ordinal) = route.donor_element
                && ordinal >= element_count(graph, child)?
            {
                return Err(INVALID);
            }
            if let Some(slot) = route.slot {
                if cold.is_some_and(|n| {
                    n.checked_add(target.logical_generations).is_none_or(|end| end > key.owner_cold)
                }) {
                    return Err(INVALID);
                }
                if let Some(old) = bindings.insert((key.owner_cold, slot), (child, cold))
                    && old != (child, cold)
                {
                    return Err(INVALID);
                }
            }
        }
        let mut prev_owner: Option<(u64, u64)> = None;
        for route in &self.virtual_flattens {
            let owner = graph.cold_owner(route.owner_cold).ok_or(INVALID)?;
            if owner == ENTRY || route.count == 0 {
                return Err(INVALID);
            }
            let end = route.first.checked_add(route.count).ok_or(INVALID)?;
            if end > element_count(graph, owner)? {
                return Err(INVALID);
            }
            if let Some((last_owner, last_end)) = prev_owner {
                if last_owner > route.owner_cold
                    || (last_owner == route.owner_cold && last_end > route.first)
                {
                    return Err(INVALID);
                }
            }
            prev_owner = Some((route.owner_cold, end));
            let (child, cold) = route.producer;
            let target = graph.node(child).ok_or(INVALID)?;
            match cold {
                None if target.external.is_some() => {}
                Some(n) if n != 0 && n != route.owner_cold && graph.cold_owner(n) == Some(child) => {
                }
                _ => return Err(INVALID),
            }
            let donor_count = element_count(graph, child)?;
            if route.skipped_donor.windows(2).any(|w| w[0] >= w[1])
                || route.special_copy_positions.windows(2).any(|w| w[0] >= w[1])
                || route.skipped_donor.last().is_some_and(|&s| s >= donor_count)
            {
                return Err(INVALID);
            }
            let (_, last_donor) =
                route.resolve_parent_ordinal(end - 1).ok_or(INVALID)?;
            if last_donor >= donor_count {
                return Err(INVALID);
            }
            if let Some(slot) = route.slot {
                if cold.is_some_and(|n| {
                    n.checked_add(target.logical_generations)
                        .is_none_or(|end| end > route.owner_cold)
                }) {
                    return Err(INVALID);
                }
                if let Some(old) = bindings.insert((route.owner_cold, slot), (child, cold))
                    && old != (child, cold)
                {
                    return Err(INVALID);
                }
            }
        }
        Ok(())
    }

    /// Resolve an argument placement only when owner, event and child agree.
    pub fn argument(
        &self,
        graph: &Graph,
        owner: (NodeId, u64),
        key: EventKey,
        placement: &Placement,
    ) -> Option<(u32, NodeId, Option<u64>)> {
        let route = self.events.get(&key)?;
        let (child, cold) = route.producer?;
        if owner.0 == ENTRY
            || owner.1 != key.owner_cold
            || graph.cold_owner(owner.1)? != owner.0
            || placement.origin != PlacementOrigin::Argument
            || placement.child != child
            || placement.place_seq != Some(key.place_seq)
        {
            return None;
        }
        match placement.elements {
            PlacementElements::Reference { element, .. } => {
                let [range] = route.ranges.as_slice() else { return None };
                if key.flatten_copy.is_some()
                    || range.start != element
                    || range.end != element.checked_add(1)?
                {
                    return None;
                }
            }
            PlacementElements::Flatten { first, count } => {
                let end = first.checked_add(count)?;
                key.flatten_copy?;
                if route.ranges.is_empty()
                    || route.ranges.iter().any(|r| r.start < first || r.end > end)
                {
                    return None;
                }
            }
        }
        Some((route.slot?, child, cold))
    }
}

fn element_count(graph: &Graph, id: NodeId) -> Result<u64> {
    graph
        .node(id)
        .ok_or(INVALID)?
        .counts
        .iter()
        .try_fold(0u64, |total, &n| total.checked_add(n).ok_or(RecordError::Limit))
}

impl StoredGraph<'_, '_> {
    pub fn event_routes(&self, limit: u64) -> Result<Option<RouteTable>> {
        let Some(i) = self.source.blocks().iter().position(|b| b.is(BlockKind::EventRoutes)) else {
            return Ok(None);
        };
        let routes = RouteTable::decode(&self.source.block_bytes(i, limit)?)?;
        if routes.skeleton != self.skeleton {
            return Err(INVALID);
        }
        routes.validate(self.graph())?;
        Ok(Some(routes))
    }
}
