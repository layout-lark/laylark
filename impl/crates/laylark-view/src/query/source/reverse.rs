use super::*;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

pub struct Statement {
    pub number: u32,
    pub position: PositionId,
}
pub enum Span {
    Lines(Range<u32>),
    Bytes(Range<u64>),
}
pub struct Search<'a> {
    pub file: &'a str,
    pub span: Span,
    pub offset: u64,
    pub limit: u32,
    pub resident_only: bool,
    pub work: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Hit,
    EmptyEmitted,
    Unexecuted,
    Unavailable,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SearchResult {
    pub status: Status,
    pub next: Option<u64>,
    pub need: Option<Need>,
}

#[derive(Debug)]
pub enum Match<'a> {
    Executed(NodeId),
    Definition(NodeId),
    Elements(NodeId, Range<u64>),
    Placement(NodeId, &'a Placement),
    Root(u32, NodeId),
}

impl Span {
    fn valid(&self) -> bool {
        match self {
            Self::Lines(r) => r.start > 0 && !r.is_empty(),
            Self::Bytes(r) => !r.is_empty(),
        }
    }
    fn contains(&self, p: SourcePosition) -> Option<bool> {
        match self {
            Self::Lines(r) => Some(r.contains(&p.line)),
            Self::Bytes(r) => p.byte.map(|b| r.contains(&b)),
        }
    }
}

// Index the requested file once via W25's direct position IDs. Keep entries
// with unknown byte offsets: the byte-only search index would omit them.
type StatementIndex = [(u32, Option<bool>)];

fn executed_in(
    statements: &StatementIndex,
    ranges: &[laylark_record::prov::StatementRange],
    file: FileId,
    work: &mut u64,
    unknown: &Cell<bool>,
) -> Result<bool> {
    let mut hit = false;
    let start = ranges.partition_point(|r| r.file < file);
    for r in ranges[start..].iter().take_while(|r| r.file == file) {
        consume(work, 1)?;
        let first = statements.partition_point(|(n, _)| *n < r.first);
        let mut found = 0u64;
        let mut previous = None;
        for &(number, matched) in statements[first..].iter().take_while(|(n, _)| *n <= r.last) {
            consume(work, 1)?;
            if previous != Some(number) {
                found += 1;
                previous = Some(number);
            }
            match matched {
                None => unknown.set(true),
                Some(value) => hit |= value,
            }
        }
        if found != u64::from(r.last) - u64::from(r.first) + 1 {
            unknown.set(true);
        }
    }
    Ok(hit)
}
impl<'a> Query<'a> {
    /// Resident results can be shown before requesting the second (default) tier.
    pub fn search(
        &self,
        s: &Sources<'_>,
        request: Search<'_>,
        emit: impl FnMut(Match<'a>) -> Result<()>,
    ) -> Result<SearchResult> {
        let sites = s.statements.iter().map(|st| (st.number, s.tables.position(st.position)));
        self.search_with_positions(s, request, sites, emit)
    }

    /// W15 statement numbers are byte offsets. A verified host can join
    /// them directly to frozen text without renumbering the position table
    /// used by placements and stacks. Missing coordinates stay unknown.
    pub fn search_with_positions(
        &self,
        s: &Sources<'_>,
        mut request: Search<'_>,
        sites: impl ExactSizeIterator<Item = (u32, Option<SourcePosition>)>,
        mut emit: impl FnMut(Match<'a>) -> Result<()>,
    ) -> Result<SearchResult> {
        self.check_sources(s)?;
        if request.limit == 0 || !request.span.valid() {
            return Err(Error::Protocol("invalid search page"));
        }
        let mut file = None;
        for (i, &path) in s.files.iter().enumerate() {
            consume(&mut request.work, 1)?;
            if path == request.file && file.replace(id(i)?).is_some() {
                return Err(Error::Unavailable("ambiguous logical path"));
            }
        }
        let file = file.ok_or(Error::Unavailable("unknown logical path"))?;
        let incomplete = Cell::new(false);
        let n = size(sites.len())?;
        consume(&mut request.work, n)?;
        let _lease = self.budget.reserve(Class::Scratch, n.checked_mul(8).ok_or(Error::Reduce)?)?;
        let mut statements = crate::buffer(sites.len())?;
        for (number, pos) in sites {
            match pos {
                Some(p) if p.file == file => statements.push((number, request.span.contains(p))),
                None => incomplete.set(true),
                _ => {}
            }
        }
        statements.sort_unstable();
        let matches = |pos: Option<PositionId>| {
            let Some(id) = pos else {
                return false;
            };
            match s.tables.position(id) {
                Some(p) if p.file != file => false,
                Some(p) => request.span.contains(p).unwrap_or_else(|| {
                    incomplete.set(true);
                    false
                }),
                None => {
                    incomplete.set(true);
                    false
                }
            }
        };
        let mut count = 0u64;
        let end = request.offset.checked_add(u64::from(request.limit)).ok_or(Error::Capacity)?;
        let mut output = |m| {
            if (request.offset..end).contains(&count) {
                emit(m)?;
            }
            count = count.checked_add(1).ok_or(Error::Capacity)?;
            Ok::<_, Error>(())
        };
        let graph = self.record.graph;
        let mut executed = false;
        let mut hit = false;
        let mut need = None;
        let mut unavailable = false;
        let mut cache: BTreeMap<NodeId, Vec<Range<u64>>> = BTreeMap::new();
        let mut visiting: BTreeSet<NodeId> = BTreeSet::new();
        let mut owner_colds: BTreeMap<NodeId, Vec<u64>> = BTreeMap::new();
        if !request.resident_only
            && let Some(routes) = s.routes
        {
            for key in routes.events.keys() {
                if let Some(owner) = graph.cold_owner(key.owner_cold) {
                    let list = owner_colds.entry(owner).or_default();
                    if list.last() != Some(&key.owner_cold) {
                        list.push(key.owner_cold);
                    }
                }
            }
            for vr in &routes.virtual_flattens {
                if let Some(owner) = graph.cold_owner(vr.owner_cold) {
                    let list = owner_colds.entry(owner).or_default();
                    if !list.contains(&vr.owner_cold) {
                        list.push(vr.owner_cold);
                    }
                }
            }
            for list in owner_colds.values_mut() {
                list.sort_unstable();
                list.dedup();
            }
        }
        let defined = |node: NodeId| {
            graph
                .node(node)
                .and_then(|n| n.cell)
                .and_then(|id| graph.cell(id))
                .is_some_and(|c| matches(c.definition))
        };
        for node in 0..id(graph.node_count())? {
            consume(&mut request.work, 1)?;
            let info = self.node(node)?;
            if let Some(set) = info.statements {
                let ranges =
                    s.resident.ranges(set).ok_or(Error::Unavailable("missing statement set"))?;
                if executed_in(&statements, ranges, file, &mut request.work, &incomplete)? {
                    executed = true;
                    output(Match::Executed(node))?;
                }
            } else if info.external.is_none() {
                unavailable = true;
            }
            if defined(node) {
                executed = true;
                output(Match::Definition(node))?;
            }
            if request.resident_only || node == ENTRY {
                continue;
            }
            let mut placement = |p: &'a Placement| {
                if matches(p.position) || defined(p.child) {
                    hit = true;
                    output(Match::Placement(node, p))?;
                }
                Ok::<_, Error>(())
            };
            for edge in graph.placements(node).ok_or(Error::Stale)? {
                consume(&mut request.work, 1)?;
                placement(edge)?;
            }
            for summary in graph.reference_pages(node).ok_or(Error::Stale)? {
                consume(&mut request.work, 1)?;
                match self.metered_companion(node, summary.page, summary.count, |n| {
                    consume(&mut request.work, n)
                }) {
                    Ok(rows) => {
                        for edge in rows {
                            placement(edge)?;
                        }
                    }
                    Err(Error::Need(n)) => {
                        need.get_or_insert(n);
                    }
                    Err(e) => return Err(e),
                }
            }
            let total = info
                .counts
                .iter()
                .try_fold(0u64, |a, &n| a.checked_add(n))
                .ok_or(Error::Capacity)?;
            if total == 0 {
                continue;
            }
            if self.record.store.origins(node).is_none() {
                need.get_or_insert(Need::Default(node));
                continue;
            }
            let ranges = self.node_element_matches(
                s,
                node,
                total,
                &matches,
                &mut request.work,
                &mut need,
                &mut unavailable,
                &mut cache,
                &mut visiting,
                &owner_colds,
            )?;
            for range in ranges {
                hit = true;
                output(Match::Elements(node, range))?;
            }
        }
        if !request.resident_only {
            for (i, &root) in graph.roots().iter().enumerate() {
                consume(&mut request.work, 1)?;
                if defined(root) {
                    hit = true;
                    output(Match::Root(id(i)?, root))?;
                }
            }
        }
        let status = if incomplete.get() || unavailable || need.is_some() {
            Status::Unavailable
        } else if hit || (executed && request.resident_only) {
            Status::Hit
        } else if executed {
            Status::EmptyEmitted
        } else {
            Status::Unexecuted
        };
        Ok(SearchResult { status, next: (count > end).then_some(end), need })
    }

    #[expect(clippy::too_many_arguments, reason = "memoized reverse interval search")]
    fn node_element_matches(
        &self,
        s: &Sources<'_>,
        node: NodeId,
        total: u64,
        matches: &impl Fn(Option<PositionId>) -> bool,
        work: &mut u64,
        need: &mut Option<Need>,
        unavailable: &mut bool,
        cache: &mut BTreeMap<NodeId, Vec<Range<u64>>>,
        visiting: &mut BTreeSet<NodeId>,
        owner_colds: &BTreeMap<NodeId, Vec<u64>>,
    ) -> Result<Vec<Range<u64>>> {
        if let Some(cached) = cache.get(&node) {
            return Ok(cached.clone());
        }
        if !visiting.insert(node) {
            return Err(Error::Protocol("flatten cycle"));
        }
        let Some((defaults, _)) = self.record.store.origins(node) else {
            visiting.remove(&node);
            need.get_or_insert(Need::Default(node));
            return Ok(Vec::new());
        };
        let mut matched: Vec<Range<u64>> = Vec::new();
        for cut in defaults.negatives() {
            consume(work, 1)?;
            if matches(cut.source.position) {
                let start = cut.elements.start.min(total);
                let end = cut.elements.end.min(total);
                if start < end {
                    matched.push(start..end);
                }
            }
        }
        let mut covered = 0u64;
        for o in defaults.origins_in(0..total) {
            consume(work, 1)?;
            if o.elements.start > covered {
                *unavailable = true;
            }
            covered = covered.max(o.elements.end);
            if matches!(o.kind, OriginKind::Unknown) {
                *unavailable = true;
            }
            let direct = matches(o.origin.position)
                || matches!(o.kind, OriginKind::RenderPin { placement } if matches(*placement));
            if direct {
                matched.push(o.elements.clone());
                continue;
            }
            let OriginKind::Flatten { child, .. } = o.kind else {
                continue;
            };
            let current = *child;
            let Some(routes) = s.routes else {
                need.get_or_insert(Need::Routes);
                continue;
            };
            let Some(seq) = o.origin.place_seq else {
                *unavailable = true;
                continue;
            };
            let colds = owner_colds.get(&node).map_or(&[][..], Vec::as_slice);
            // Check whether this flatten interval is backed by a virtual flatten route.
            let mut virtual_agreement: Option<&laylark_record::sidecar::VirtualFlattenRoute> = None;
            let mut saw_virtual = false;
            for &owner_cold in colds {
                consume(work, 1)?;
                if let Some(vr) = routes.virtual_route(owner_cold, o.elements.start)
                    && vr.place_seq == seq
                {
                    saw_virtual = true;
                    if vr.producer.0 != current
                        || vr.first > o.elements.start
                        || vr.first.saturating_add(vr.count) < o.elements.end
                    {
                        visiting.remove(&node);
                        return Err(Error::Unavailable("ambiguous flatten source"));
                    }
                    if let Some(prev) = virtual_agreement {
                        if prev.first != vr.first
                            || prev.count != vr.count
                            || prev.skipped_donor != vr.skipped_donor
                        {
                            visiting.remove(&node);
                            return Err(Error::Unavailable("ambiguous flatten source"));
                        }
                    } else {
                        virtual_agreement = Some(vr);
                    }
                }
            }
            if saw_virtual {
                let vr = virtual_agreement.ok_or(Error::Unavailable("ambiguous flatten source"))?;
                let child_info = self.node(current)?;
                let child_total = child_info
                    .counts
                    .iter()
                    .try_fold(0u64, |a, &n| a.checked_add(n))
                    .ok_or(Error::Capacity)?;
                let donor_matches = self.node_element_matches(
                    s,
                    current,
                    child_total,
                    matches,
                    work,
                    need,
                    unavailable,
                    cache,
                    visiting,
                    owner_colds,
                )?;
                for dr in donor_matches {
                    consume(work, 1)?;
                    if let Some(pr) = vr.donor_range_to_parent_range(dr) {
                        let start = pr.start.max(o.elements.start);
                        let end = pr.end.min(o.elements.end);
                        if start < end {
                            matched.push(start..end);
                        }
                    }
                }
                continue;
            }
            // Physical flatten: resolve copies via O(log M + K) ranged lookup on routes.events.
            let mut by_range: BTreeMap<(u64, u64), u64> = BTreeMap::new();
            let mut saw_copy = false;
            for &owner_cold in colds {
                let first_key =
                    EventKey { owner_cold, place_seq: seq, flatten_copy: Some(0) };
                let last_key = EventKey { flatten_copy: Some(u64::MAX), ..first_key };
                for (_, route) in routes.events.range(first_key..=last_key) {
                    consume(work, 1)?;
                    let donor = route
                        .donor_element
                        .ok_or(Error::Unavailable("no donor element"))?;
                    for r in &route.ranges {
                        let start = r.start.max(o.elements.start);
                        let end = r.end.min(o.elements.end);
                        if start >= end {
                            continue;
                        }
                        saw_copy = true;
                        if route.producer.map(|p| p.0) != Some(current) {
                            visiting.remove(&node);
                            return Err(Error::Unavailable("ambiguous flatten source"));
                        }
                        if let Some(&prev) = by_range.get(&(start, end)) {
                            if prev != donor {
                                visiting.remove(&node);
                                return Err(Error::Unavailable("ambiguous flatten source"));
                            }
                        } else {
                            by_range.insert((start, end), donor);
                        }
                    }
                }
            }
            if !saw_copy {
                *unavailable = true;
                continue;
            }
            let child_info = self.node(current)?;
            let child_total = child_info
                .counts
                .iter()
                .try_fold(0u64, |a, &n| a.checked_add(n))
                .ok_or(Error::Capacity)?;
            let donor_matches = self.node_element_matches(
                s,
                current,
                child_total,
                matches,
                work,
                need,
                unavailable,
                cache,
                visiting,
                owner_colds,
            )?;
            // Check for overlapping ranges with conflicting donors or uncovered gaps.
            let mut prev_end = o.elements.start;
            let mut prev_donor = None;
            for ((start, end), donor) in by_range {
                if start < prev_end && prev_donor.is_some_and(|d| d != donor) {
                    visiting.remove(&node);
                    return Err(Error::Unavailable("ambiguous flatten source"));
                }
                if start > prev_end {
                    *unavailable = true;
                }
                prev_end = prev_end.max(end);
                prev_donor = Some(donor);
                if range_set_contains(&donor_matches, donor) {
                    matched.push(start..end);
                }
            }
            if prev_end < o.elements.end {
                *unavailable = true;
            }
        }
        if covered < total {
            *unavailable = true;
        }
        visiting.remove(&node);
        let merged = merge_ranges(matched);
        cache.insert(node, merged.clone());
        Ok(merged)
    }
}

fn range_set_contains(ranges: &[Range<u64>], value: u64) -> bool {
    let idx = ranges.partition_point(|r| r.end <= value);
    ranges.get(idx).is_some_and(|r| r.contains(&value))
}

fn merge_ranges(mut ranges: Vec<Range<u64>>) -> Vec<Range<u64>> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<u64>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r.is_empty() {
            continue;
        }
        if let Some(last) = out.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
        } else {
            out.push(r);
        }
    }
    out
}
