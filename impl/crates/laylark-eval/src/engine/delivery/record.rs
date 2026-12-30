//! I-06, with separate logical occurrences and shared nodes. Immutable payloads deduplicate
//! by hash. No session-local arena index escapes into a persisted key.
use super::*;
use laylark_evidence::Md5Digest;
use laylark_record::{
    Hash, RecordError,
    graph::{
        ArrayReference, CellIdentity, Declaration, Dependency, DependencyKind, ENTRY, Extent,
        ExternalStructure, GraphBuilder, LanguageBounds, NodeDraft, NodeId, NodeSemantics,
        Placement, PlacementElements, PlacementOrigin, PlacementTransform, ReadBack, Residency,
        VirtualSpan, d4_transform_bounds,
    },
    prov::{
        DefaultBuilder, NegativeCut, Origin, OriginKind, PlaceEvent, ResidentProvenance,
        SourcePosition, SourceTables,
    },
    sidecar::{
        self, BlockKind, CompanionIndex, CompanionLocation, EventKey, EventRoute, ExportId, Header,
        IdentityMap, LogicalValue, PackedBlob, RouteTable, SourceDigest, VirtualFlattenRoute,
    },
};
use rows::Rows;
mod payload;
mod query;
pub(crate) use query::Query;
mod wire;
use wire::Pack;

fn charge_n(budget: &mut crate::Budget<'_>, count: usize, bytes: u64) -> Result<()> {
    budget.reserve((count as u64).checked_mul(bytes).ok_or_else(|| limit("memory"))?)
}
fn corrupt() -> EvalError {
    EvalError::Internal("inconsistent evaluation record")
}
impl From<RecordError> for EvalError {
    fn from(e: RecordError) -> Self {
        if let Some(info) = laylark_record::spill::spill_disk_limit(&e) {
            return crate::spill_limit(info);
        }
        match e {
            RecordError::Limit | RecordError::Capacity => limit("memory"),
            _ => corrupt(),
        }
    }
}
type Key = (u64, Vec<u8>);
type Nodes = BTreeMap<Key, NodeId>;
fn key(id: u64, c: &l::FrozenCell) -> Key {
    (id, c.name_bytes().to_vec())
}
fn md5(s: &str) -> Result<[u8; 16]> {
    Ok(Md5Digest::from_hex(s).map_err(|_| corrupt())?.bytes())
}

struct Sources {
    files: BTreeMap<VPath, u32>,
    tables: SourceTables,
}
impl Sources {
    fn point(files: &BTreeMap<VPath, u32>, site: &Loc) -> Option<SourcePosition> {
        let Loc::Text(t) = site else { return None };
        Some(SourcePosition {
            file: *files.get(&t.path)?,
            line: t.start.line,
            column: t.start.col,
            byte: Some(t.span.start.into()),
        })
    }
    fn position(&self, site: &Loc) -> Option<u32> {
        self.tables.position_id(Self::point(&self.files, site)?)
    }
    fn origin(&self, marks: &Marks, import: Option<&Loc>, seq: u64) -> Result<Origin> {
        let i = usize::try_from(seq).map_err(|_| corrupt())?;
        let position = import.or_else(|| marks.sites.get(i)).and_then(|site| self.position(site));
        let frames = marks.stacks.get(i).unwrap_or(&[]);
        let mut ids = Vec::new();
        ids.try_reserve_exact(frames.len()).map_err(|_| limit("memory"))?;
        ids.extend(frames.iter().filter_map(|frame| self.position(frame)));
        Ok(Origin {
            position,
            stack: self.tables.stack_id(&ids).ok_or_else(corrupt)?,
            place_seq: Some(seq),
        })
    }
    fn new(run: &Run<'_>, trace: &Trace, header: &mut Header, pack: &mut Pack) -> Result<Self> {
        let mut sources = vec![];
        let mut files = BTreeMap::new();
        let n =
            run.modules.len().checked_add(trace.gds_files.len()).ok_or_else(|| limit("memory"))?;
        sources.try_reserve(n).map_err(|_| limit("memory"))?;
        for module in &run.modules {
            let source = module.program.cst.source();
            let path = module.program.path();
            let file = u32::try_from(sources.len()).map_err(|_| limit("memory"))?;
            let block = pack.push(BlockKind::SourceText, Arc::from(source.bytes()))?;
            pack.index.sources.insert(file, block);
            files.insert(path.clone(), file);
            sources.push(SourceDigest {
                path: path.rel().into(),
                md5: md5(&domain::digest(source.bytes())?)?,
            });
        }
        for (path, row) in &trace.gds_files {
            let file = u32::try_from(sources.len()).map_err(|_| limit("memory"))?;
            files.insert(path.clone(), file);
            sources.push(SourceDigest {
                path: path.rel().into(),
                md5: md5(row.get("md5").and_then(V::as_str).ok_or_else(corrupt)?)?,
            });
        }
        for snapshot in &trace.snapshots {
            let inputs = snapshot.get("files").and_then(V::as_array).ok_or_else(corrupt)?;
            sources.try_reserve(inputs.len()).map_err(|_| limit("memory"))?;
            for file in inputs {
                let field = |k| file.get(k).and_then(V::as_str).ok_or_else(corrupt);
                sources.push(SourceDigest {
                    path: format!(
                        "{}/{}/{}",
                        snapshot.get("logical_name").and_then(V::as_str).ok_or_else(corrupt)?,
                        file.get("root_index").and_then(V::as_u64).ok_or_else(corrupt)?,
                        field("rel_path")?
                    ),
                    md5: md5(field("md5")?)?,
                });
            }
        }
        header.sources = Some(sources);
        let sites = trace.calls.values().flat_map(|g| {
            std::iter::once(&g.site)
                .chain(g.marks.definition.iter())
                .chain(g.marks.sites.unique_iter())
                .chain(g.cell.declarations().iter().map(|(_, loc)| loc))
        });
        let stacks = trace
            .calls
            .values()
            .flat_map(|g| g.marks.stacks.unique_iter())
            .map(|stack| stack.iter().filter_map(|s| Self::point(&files, s)).collect());
        let sites = sites.chain(trace.imports.values().map(|(_, site)| site));
        let tables = SourceTables::new(sites.filter_map(|loc| Self::point(&files, loc)), stacks)?;
        pack.push(BlockKind::SourceTables, tables.encode()?.into())?;
        Ok(Self { files, tables })
    }
}
fn flatten_transform(pose: &g::Transform) -> V {
    obj([
        ("version", int(1)),
        ("origin", point(&pose.offset)),
        ("orient", text(format!("{:?}", pose.orient))),
    ])
}
fn bounds(b: &g::Box2) -> [[Num; 2]; 2] {
    [[b.x0().clone(), b.y0().clone()], [b.x1().clone(), b.y1().clone()]]
}
fn semantics(c: &l::FrozenCell, m: &Marks, s: &Sources) -> Result<NodeSemantics> {
    let language_bounds = match c.bbox() {
        Ok(Some(b)) => LanguageBounds::Known(bounds(b)),
        Ok(None) => LanguageBounds::Empty,
        Err(l::LayoutError::Diagnostic(d)) if d.code == laylark_diag::Code::Error(codes::E8_9) => {
            LanguageBounds::Uncomputable
        }
        Err(e) => return Err(e.into()),
    };
    let declarations = c
        .declarations()
        .iter()
        .map(|(b, loc)| {
            Ok(Declaration { position: s.position(loc).ok_or_else(corrupt)?, bounds: bounds(b) })
        })
        .collect::<Result<_>>()?;
    Ok(NodeSemantics {
        language_bounds,
        declarations,
        check_flatten: c.info().check_flatten,
        own_assertions: m.assertions.len() as u64,
    })
}

// Seals are postorder. A call's interval includes its body but excludes the
// argument expressions evaluated by its caller. Pop only direct descendants.
#[derive(Default)]
struct Calls {
    children: BTreeMap<u64, Vec<u64>>,
    ordinals: BTreeMap<(u64, u64), u64>,
    cold: BTreeMap<u64, u64>,
}
impl Calls {
    fn new(trace: &Trace) -> Result<Self> {
        let mut roots = Vec::<u64>::new();
        roots.try_reserve(trace.calls.len()).map_err(|_| limit("memory"))?;
        let mut out = Self::default();
        for (&id, g) in &trace.calls {
            let first = id.checked_sub(g.marks.descendants).ok_or_else(corrupt)?;
            let start = roots.partition_point(|&n| n < first);
            let mut children = Vec::new();
            children.try_reserve_exact(roots.len() - start).map_err(|_| limit("memory"))?;
            children.extend(roots.drain(start..));
            out.children.insert(id, children);
            roots.push(id);
        }
        out.children.insert(0, roots);
        let mut stack = vec![0];
        stack.try_reserve(trace.calls.len()).map_err(|_| limit("memory"))?;
        while let Some(id) = stack.pop() {
            out.cold.insert(id, out.cold.len() as u64);
            for (ordinal, &child) in
                out.children.get(&id).ok_or_else(corrupt)?.iter().enumerate().rev()
            {
                out.ordinals.insert((id, child), ordinal as u64);
                stack.push(child);
            }
        }
        Ok(out)
    }
}
impl Trace {
    fn recorded_cell(&self, id: u64) -> Result<&l::FrozenCell> {
        self.calls
            .get(&id)
            .map(|g| g.cell.as_ref())
            .or_else(|| self.imports.get(&id).map(|p| p.0.as_ref()))
            .ok_or_else(corrupt)
    }
}
fn collect<'a>(
    job: &domain::Job,
    trace: &'a Trace,
    budget: &mut crate::Budget<'_>,
) -> Result<Vec<(u64, &'a l::FrozenCell)>> {
    charge_n(budget, job.roots.len(), 48)?;
    let mut pending = Vec::new();
    pending.try_reserve(job.roots.len()).map_err(|_| limit("memory"))?;
    for &(id, _, _) in job.roots.iter().rev() {
        pending.push((id, trace.recorded_cell(id)?));
    }
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    let mut trials = trace
        .calls
        .iter()
        .map(|(&id, g)| (id, g.cell.as_ref()))
        .chain(trace.imports.iter().map(|(&id, (c, _))| (id, c.as_ref())));
    while let Some((id, c)) = pending.pop().or_else(|| trials.next()) {
        if !seen.insert((id, c.name_bytes())) {
            continue;
        }
        budget.step()?;
        budget.reserve(2048)?;
        ordered.try_reserve(1).map_err(|_| limit("memory"))?;
        ordered.push((id, c));
        for p in c.instances().rev() {
            budget.reserve(48)?;
            pending.try_reserve(1).map_err(|_| limit("memory"))?;
            pending.push((trace.target(id, p), p.target()));
        }
    }
    Ok(ordered)
}

struct Build<'a> {
    nodes: Nodes,
    calls: Calls,
    trace: &'a Trace,
    sources: Sources,
    builder: GraphBuilder,
    resident: ResidentProvenance,
    routes: BTreeMap<EventKey, EventRoute>,
    virtual_routes: Vec<VirtualFlattenRoute>,
    flat_segments: BTreeMap<(Hash, Hash), Hash>,
    identities: BTreeMap<ExportId, LogicalValue>,
    pack: Pack,
    origins: crate::Origins,
}
impl Build<'_> {
    fn node(&self, id: u64, c: &l::FrozenCell) -> Result<NodeId> {
        self.nodes.get(&key(id, c)).copied().ok_or_else(corrupt)
    }
    fn producer(&self, id: u64, c: &l::FrozenCell) -> Result<(NodeId, Option<u64>)> {
        Ok((self.node(id, c)?, self.calls.cold.get(&id).copied()))
    }
    fn add_calls(&mut self, run: &Run<'_>) -> Result<()> {
        let statements = self.resident.intern(
            self.trace
                .entry_statements
                .iter()
                .filter_map(|(path, n)| Some((*self.sources.files.get(path)?, *n))),
        )?;
        self.builder.set_entry_statements(statements);
        let mut seen = BTreeSet::new();
        for (&parent, children) in &self.calls.children {
            let owner = parent;
            let parent = if parent == 0 {
                ENTRY
            } else {
                self.node(parent, self.trace.recorded_cell(parent)?)?
            };
            if !seen.insert(parent) {
                continue;
            }
            let reads = if owner == 0 {
                &self.trace.entry_reads
            } else {
                &self.trace.calls.get(&owner).ok_or_else(corrupt)?.marks.reads
            };
            for (raw, kind) in reads {
                let id = self.trace.occurrence(owner, *raw);
                let cell = self.trace.recorded_cell(id)?;
                self.builder.read_back(
                    parent,
                    ReadBack { child: self.node(id, cell)?, kind: kind.clone() },
                )?;
            }
            for &child in children {
                let g = self.trace.calls.get(&child).ok_or_else(corrupt)?;
                self.builder.call(
                    parent,
                    self.node(child, &g.cell)?,
                    self.sources.position(&g.site),
                    g.marks.explicit,
                    1,
                )?;
            }
        }
        for (id, c, _) in &run.job.roots {
            if let Some(&ord) = self.calls.ordinals.get(&(0, *id)) {
                self.builder.commit_root_call(ord)?;
            } else {
                self.builder.commit_root(self.node(*id, c)?)?;
            }
        }
        Ok(())
    }

    fn edges(
        &mut self,
        pages: &domain::Pages,
        blobs: &laylark_record::blob::MemoryBlobStore,
        parent: u64,
        cell: &l::FrozenCell,
        m: &Marks,
        physical: &wire::Physical,
        query: Option<&mut Query>,
    ) -> Result<()> {
        let node = self.node(parent, cell)?;
        let cold = self.calls.cold.get(&parent).copied();
        let import = self.trace.imports.get(&parent).map(|(_, site)| site);
        let origin = |seq| self.sources.origin(m, import, seq);
        let first_node = !self.pack.index.provenance.contains_key(&node);
        let slots = m
            .slots
            .iter()
            .map(|(&raw, &slot)| (self.trace.occurrence(parent, raw), slot))
            .collect::<BTreeMap<_, _>>();
        let mut prov = DefaultBuilder::default();
        let mut negatives = vec![];
        for (run_idx, run) in cell.event_runs().iter().enumerate() {
            if let Some((first_seq, first_phys, count)) = run.plain_span() {
                let kind = if let Some(external) = cell.external() {
                    OriginKind::External {
                        file: *self.sources.files.get(&external.source).ok_or_else(corrupt)?,
                        structure: external.original_name.to_vec(),
                    }
                } else {
                    OriginKind::Place
                };
                for k in 0..count {
                    let seq = first_seq + k;
                    let phys = first_phys + k;
                    prov.push(PlaceEvent {
                        origin: origin(seq)?,
                        kind: kind.clone(),
                        elements: 1,
                    })?;
                    if let Some(owner_cold) = cold {
                        self.routes.insert(
                            EventKey { owner_cold, place_seq: seq, flatten_copy: None },
                            EventRoute {
                                slot: None,
                                producer: None,
                                donor_element: None,
                                ranges: std::iter::once(phys..phys + 1).collect(),
                            },
                        );
                    }
                }
                continue;
            }
            match run {
                l::EventRun::PinReg { place_seq, phys, .. } => {
                    let seq = *place_seq;
                    prov.push(PlaceEvent {
                        origin: origin(seq)?,
                        kind: OriginKind::RenderPin { placement: origin(seq)?.position },
                        elements: 0,
                    })?;
                    if let Some(owner_cold) = cold {
                        self.routes.insert(
                            EventKey { owner_cold, place_seq: seq, flatten_copy: None },
                            EventRoute {
                                slot: None,
                                producer: None,
                                donor_element: None,
                                ranges: std::iter::once(*phys..*phys).collect(),
                            },
                        );
                    }
                    continue;
                }
                l::EventRun::PinRender { place_seq, phys, pin_delta, .. } => {
                    let seq = *place_seq;
                    let pin_seq = seq - u64::from(*pin_delta);
                    prov.push(PlaceEvent {
                        origin: origin(seq)?,
                        kind: OriginKind::RenderPin { placement: origin(pin_seq)?.position },
                        elements: 1,
                    })?;
                    if let Some(owner_cold) = cold {
                        self.routes.insert(
                            EventKey { owner_cold, place_seq: seq, flatten_copy: None },
                            EventRoute {
                                slot: None,
                                producer: None,
                                donor_element: None,
                                ranges: std::iter::once(*phys..*phys + 1).collect(),
                            },
                        );
                    }
                    continue;
                }
                l::EventRun::PlainRef { place_seq, phys, .. } => {
                    let seq = u64::from(*place_seq);
                    let range = u64::from(*phys)..u64::from(*phys) + 1;
                    let slot = |id| slots.get(&id).copied();
                    prov.push(PlaceEvent {
                        origin: origin(seq)?,
                        kind: OriginKind::Place,
                        elements: 1,
                    })?;
                    let p = cell.instance_ref_at_run(run_idx).expect("plain ref");
                    let child_id = self.trace.target(parent, p);
                    let target = self.producer(child_id, p.target())?;
                    let source = if let Some(&n) = self.calls.ordinals.get(&(parent, child_id)) {
                        PlacementOrigin::Call(n)
                    } else if target.1.is_none() && slot(child_id).is_none() {
                        PlacementOrigin::External
                    } else {
                        PlacementOrigin::Argument
                    };
                    let index = slot(child_id);
                    let own_ordinal = cell.gds_to_own_ordinal(range.start).ok_or_else(corrupt)?;
                    let (page, transform) = physical.refs.get(&own_ordinal).ok_or_else(corrupt)?;
                    if first_node {
                        self.builder.place(
                            node,
                            Placement {
                                child: target.0,
                                elements: PlacementElements::Reference {
                                    element: range.start,
                                    page: *page,
                                },
                                transform: transform.clone(),
                                origin: source,
                                position: origin(seq)?.position,
                                place_seq: Some(seq),
                                extent: Extent::Unknown,
                            },
                        )?;
                    }
                    if let Some(owner_cold) = cold {
                        self.routes.insert(
                            EventKey { owner_cold, place_seq: seq, flatten_copy: None },
                            EventRoute {
                                slot: index,
                                producer: Some(target),
                                donor_element: None,
                                ranges: std::iter::once(range).collect(),
                            },
                        );
                    }
                    continue;
                }
                _ => {}
            }
            let evt = run.as_full().expect("full event");
            let seq = evt.place_seq;
            let span = evt.physical.clone();
            let donor = m
                .donors
                .get(&seq)
                .map(|(id, pose)| {
                    let id = self.trace.remap.get(&(parent, *id)).copied().unwrap_or(*id);
                    let c = self.trace.recorded_cell(id)?;
                    Ok::<_, EvalError>((id, self.producer(id, c)?, pose))
                })
                .transpose()?;
            let slot = |id| slots.get(&id).copied();
            if let Some(span_idx) = evt.virtual_span {
                let vspan = &cell.virtual_flattens()[span_idx];
                let Some((id, p, _pose)) = donor else {
                    return Err(corrupt());
                };
                let ordinal = self.calls.ordinals.get(&(parent, id));
                let source = if let Some(&n) = ordinal {
                    PlacementOrigin::Call(n)
                } else if p.1.is_none() {
                    PlacementOrigin::External
                } else {
                    PlacementOrigin::Argument
                };
                let flat_segment = if vspan.donor.pin_label_ordinals().is_empty() {
                    None
                } else {
                    let donor_hash = vspan.donor.segment().hash();
                    let mut skip_bytes =
                        Vec::with_capacity(vspan.donor.pin_label_ordinals().len() * 8);
                    for &ord in vspan.donor.pin_label_ordinals() {
                        if let Some(own_ord) = vspan.donor.gds_to_own_ordinal(ord) {
                            skip_bytes.extend_from_slice(&own_ord.to_le_bytes());
                        }
                    }
                    let cache_key = (donor_hash, Hash::of(&skip_bytes));
                    let hash = if let Some(&cached) = self.flat_segments.get(&cache_key) {
                        cached
                    } else {
                        let built =
                            wire::build_flat_segment(pages, blobs, &vspan.donor, &mut self.pack)?;
                        self.flat_segments.insert(cache_key, built);
                        built
                    };
                    Some(hash)
                };
                let vrange = vspan.virtual_ordinal_range.clone();
                if first_node && !vrange.is_empty() {
                    let payload = VirtualSpan::encode_exact_payload(
                        orient_code(vspan.orient),
                        vspan.offset_dbu,
                        vspan.donor.pin_label_ordinals(),
                        vspan.donor.box_ordinals(),
                        flat_segment,
                    )?;
                    self.builder.place(
                        node,
                        Placement {
                            child: p.0,
                            elements: PlacementElements::Flatten {
                                first: vrange.start,
                                count: vrange.end - vrange.start,
                            },
                            transform: PlacementTransform::Exact(payload),
                            origin: source,
                            position: origin(seq)?.position,
                            place_seq: Some(seq),
                            extent: span_extent(vspan),
                        },
                    )?;
                }
                if let Some(owner_cold) = cold {
                    self.routes.insert(
                        EventKey { owner_cold, place_seq: seq, flatten_copy: None },
                        EventRoute {
                            slot: slot(id),
                            producer: Some(p),
                            donor_element: None,
                            ranges: std::iter::once(vrange.clone()).collect(),
                        },
                    );
                    if !vrange.is_empty() {
                        self.virtual_routes.push(VirtualFlattenRoute {
                            owner_cold,
                            place_seq: seq,
                            first: vrange.start,
                            count: vrange.end - vrange.start,
                            slot: slot(id),
                            producer: p,
                            skipped_donor: vspan.donor.pin_label_ordinals().to_vec(),
                            special_copy_positions: vspan.special_copy_positions.clone(),
                        });
                    }
                }
                prov.push(PlaceEvent {
                    origin: origin(seq)?,
                    kind: OriginKind::Flatten { child: p.0, first: 0 },
                    elements: vrange.end - vrange.start,
                })?;
                if first_node {
                    for vinst in &vspan.instances {
                        let child_id =
                            self.trace.target(parent, l::InstanceRef::Borrowed(&vinst.instance));
                        let target = self.producer(child_id, vinst.instance.target())?;
                        let transform = wire::instance_transform(cell.grid(), &vinst.instance)?;
                        self.builder.place(
                            node,
                            Placement {
                                child: target.0,
                                elements: PlacementElements::Reference {
                                    element: vinst.parent_ordinal,
                                    page: u32::MAX,
                                },
                                transform,
                                origin: PlacementOrigin::FlattenCopy(vinst.flatten_copy),
                                position: origin(seq)?.position,
                                place_seq: Some(seq),
                                extent: Extent::Unknown,
                            },
                        )?;
                    }
                }
                continue;
            }
            if let (Some(owner_cold), Some((id, p, pose))) = (cold, donor) {
                let ordinal = self.calls.ordinals.get(&(parent, id));
                let source = if let Some(&n) = ordinal {
                    PlacementOrigin::Call(n)
                } else if p.1.is_none() {
                    PlacementOrigin::External
                } else {
                    PlacementOrigin::Argument
                };
                if first_node && !span.is_empty() {
                    self.builder.place(
                        node,
                        Placement {
                            child: p.0,
                            elements: PlacementElements::Flatten {
                                first: span.start,
                                count: span.end - span.start,
                            },
                            transform: PlacementTransform::Exact(
                                format!("{:?}", flatten_transform(pose)).into_bytes(),
                            ),
                            origin: source,
                            position: origin(seq)?.position,
                            place_seq: Some(seq),
                            extent: Extent::Unknown,
                        },
                    )?;
                }
                self.routes.insert(
                    EventKey { owner_cold, place_seq: seq, flatten_copy: None },
                    EventRoute {
                        slot: slot(id),
                        producer: Some(p),
                        donor_element: None,
                        ranges: std::iter::once(span.clone()).collect(),
                    },
                );
            }
            let items =
                if donor.is_some() { evt.copies.as_slice() } else { std::slice::from_ref(evt) };
            for e in items {
                let range = e.physical.clone();
                let copy = donor.zip(e.donor.and_then(|d| d.physical_ordinal));
                let kind = if let Some(external) = cell.external() {
                    OriginKind::External {
                        file: *self.sources.files.get(&external.source).ok_or_else(corrupt)?,
                        structure: external.original_name.to_vec(),
                    }
                } else if let Some(((_, child, _), first)) = copy {
                    OriginKind::Flatten { child: child.0, first }
                } else if let Some(pin) = e.pin_seq {
                    OriginKind::RenderPin { placement: origin(pin)?.position }
                } else {
                    OriginKind::Place
                };
                prov.push(PlaceEvent {
                    origin: origin(seq)?,
                    kind,
                    elements: range.end - range.start,
                })?;
                if let Some(info) = &e.cut_info
                    && !range.is_empty()
                {
                    for n in &info.negatives {
                        negatives.try_reserve(1).map_err(|_| limit("memory"))?;
                        negatives.push(NegativeCut {
                            elements: range.clone(),
                            source: origin(n.place_seq)?,
                        });
                    }
                }
                let mut producer = None;
                let mut index = None;
                if let Some(p) = e.instance.as_deref() {
                    let child_id = self.trace.target(parent, l::InstanceRef::Borrowed(p));
                    let target = self.producer(child_id, p.target())?;
                    let source = if copy.is_some() {
                        PlacementOrigin::FlattenCopy(e.flatten_copy.ok_or_else(corrupt)?)
                    } else if let Some(&n) = self.calls.ordinals.get(&(parent, child_id)) {
                        PlacementOrigin::Call(n)
                    } else if target.1.is_none() && slot(child_id).is_none() {
                        PlacementOrigin::External
                    } else {
                        PlacementOrigin::Argument
                    };
                    index = slot(child_id);
                    producer = Some(target);
                    let own_ordinal = cell.gds_to_own_ordinal(range.start).ok_or_else(corrupt)?;
                    let (page, transform) = physical.refs.get(&own_ordinal).ok_or_else(corrupt)?;
                    if first_node {
                        self.builder.place(
                            node,
                            Placement {
                                child: target.0,
                                elements: PlacementElements::Reference {
                                    element: range.start,
                                    page: *page,
                                },
                                transform: transform.clone(),
                                origin: source,
                                position: origin(seq)?.position,
                                place_seq: Some(seq),
                                extent: Extent::Unknown,
                            },
                        )?;
                    }
                }
                if let Some(owner_cold) = cold {
                    if let Some(((donor_id, p, _), _)) = copy {
                        producer = Some(p);
                        index = slot(donor_id);
                    }
                    if e.flatten_copy.is_some() && copy.is_none() {
                        continue;
                    }
                    self.routes.insert(
                        EventKey { owner_cold, place_seq: seq, flatten_copy: e.flatten_copy },
                        EventRoute {
                            slot: index,
                            producer,
                            donor_element: copy.map(|(_, first)| first),
                            ranges: std::iter::once(range).collect(),
                        },
                    );
                }
            }
        }
        let provenance = prov.finish(negatives)?;
        if let Some(q) = query
            && m.capture
            && Some(q.request.cold) == cold
        {
            q.finish(node, cell, &provenance)?;
        }
        if !first_node {
            return Ok(());
        }
        let bytes = provenance.encode()?;
        let block = self.pack.push(BlockKind::DefaultProvenance, bytes.into())?;
        self.pack.index.provenance.insert(node, block);
        self.origins.0.insert(node, Arc::new(provenance));
        Ok(())
    }
    fn finish(
        mut self,
        header: &Header,
        pages: &domain::Pages,
        budget: &mut crate::Budget<'_>,
        spill: Option<&crate::SpillConfig>,
    ) -> Result<EncodedSidecar> {
        let (graph, payloads) = self.builder.finish()?;
        let skeleton = graph.encode_skeleton()?;
        let digest = Hash::of(&skeleton);
        let identities = IdentityMap { skeleton: digest, rows: self.identities };
        identities.validate(&graph)?;
        self.pack.push(BlockKind::IdentityMap, identities.encode()?.into())?;
        self.virtual_routes.sort_by_key(|r| (r.owner_cold, r.first));
        let routes = RouteTable {
            skeleton: digest,
            events: self.routes,
            virtual_flattens: self.virtual_routes,
        };
        routes.validate(&graph)?;
        self.pack.push(BlockKind::EventRoutes, routes.encode()?.into())?;
        self.pack.push(BlockKind::ResidentProvenance, self.resident.encode()?.into())?;
        let mut dir = CompanionIndex { skeleton: digest, pages: BTreeMap::new() };
        for (&(node, page), placements) in &payloads.placements {
            // Only GDS reference rows spill. 128 bytes covers their widest
            // varints, transforms, array and extent. Keep Vec and Arc charged.
            budget.reserve(20)?;
            charge_n(budget, placements.len(), 256)?;
            let bytes = payloads.encode_placement_page(node, page)?.ok_or_else(corrupt)?;
            let length = bytes.len() as u64;
            let digest = Hash::of(&bytes);
            let block = self.pack.push(BlockKind::PlacementCompanion, bytes.into())?;
            let segment = graph.node(node).and_then(|n| n.segment).ok_or_else(corrupt)?;
            dir.pages.insert(
                (node, page),
                CompanionLocation {
                    digest,
                    segment,
                    range: PackedBlob { block, offset: 0, length },
                },
            );
        }
        if !dir.pages.is_empty() {
            self.pack.push(BlockKind::CompanionIndex, dir.encode()?.into())?;
        }
        for (hash, bytes) in payloads.arguments {
            self.pack.put(hash, bytes.into())?;
        }
        self.pack.encode(header, skeleton, pages, budget, spill)
    }
}

pub(super) fn export(
    run: &mut Run<'_>,
    trace: &Trace,
    rows: &Rows,
    gds_md5: [u8; 16],
    gds_length: u64,
    args: &BTreeMap<u64, V>,
    tech: &V,
    docs: &mut Documents,
) -> Result<EncodedSidecar> {
    let grid = run.job.grid.as_ref().ok_or_else(corrupt)?;
    if let Some(name) = &trace.libname {
        charge_n(&mut run.budget, name.len(), 4)?;
    }
    let mut header = Header {
        gds_md5,
        gds_length,
        libname: trace.libname.clone(),
        dbu: Some(grid.dbu().clone()),
        dbu_um: Some(grid.dbu().clone()),
        grid: Some(grid.step().clone()),
        entry: trace.entry.as_ref().map(|(name, _)| name.clone()),
        ..Default::default()
    };
    for module in &run.modules {
        let source = module.program.cst.source();
        charge_n(&mut run.budget, source.bytes().len(), 2)?;
        charge_n(&mut run.budget, source.path().rel().len(), 8)?;
    }
    for snapshot in &trace.snapshots {
        let files = snapshot.get("files").and_then(V::as_array).ok_or_else(corrupt)?;
        charge_n(&mut run.budget, files.len(), 256)?;
        for file in files {
            let path = file.get("rel_path").and_then(V::as_str).ok_or_else(corrupt)?;
            charge_n(&mut run.budget, path.len(), 6)?;
        }
    }
    for path in trace.gds_files.keys() {
        charge_n(&mut run.budget, path.rel().len(), 8)?;
    }
    charge_n(&mut run.budget, trace.imports.len(), 256)?;
    charge_n(&mut run.budget, trace.entry_statements.len(), 64)?;
    charge_n(&mut run.budget, trace.entry_reads.len(), 128)?;
    charge_n(&mut run.budget, trace.calls.len(), 2048)?;
    for g in trace.calls.values() {
        charge_n(&mut run.budget, g.marks.statements.len(), 64)?;
        charge_n(&mut run.budget, g.marks.reads.len(), 128)?;
        charge_n(&mut run.budget, g.marks.sites.unique_len(), 512)?;
        charge_n(&mut run.budget, g.marks.sites.runs_len(), 16)?;
        for stack in g.marks.stacks.unique_iter() {
            charge_n(&mut run.budget, stack.len(), 160)?;
        }
        charge_n(&mut run.budget, g.marks.stacks.runs_len(), 16)?;
    }
    let mut pack = Pack::new();
    let sources = Sources::new(run, trace, &mut header, &mut pack)?;
    let measurement =
        run.job.options.measurement_default.as_ref().map_or(V::Null, |(grid, mode)| {
            obj([("grid", V::from(grid)), ("rounding", text(mode))])
        });
    let settings = obj([
        ("prelude_md5", text(crate::PRELUDE_MD5)),
        ("policy_md5", text(hex(&docs.policy.ok_or_else(corrupt)?.bytes())?)),
        ("extra_builtins", V::Bool(docs.extra_builtins)),
        ("measurement_default", measurement),
        ("status", text("success")),
    ]);
    header.evaluation = Some(sidecar::Json::parse(&format!("{settings:?}"))?);
    header.technology = Some(sidecar::Json::parse(&format!("{tech:?}"))?);
    let mut deps: Vec<_> = header
        .sources
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, s)| Dependency {
            logical_path: s.path.clone(),
            kind: if i < run.modules.len() {
                DependencyKind::Source
            } else {
                DependencyKind::External
            },
            md5: s.md5,
        })
        .chain([Dependency {
            logical_path: "<prelude>".into(),
            kind: DependencyKind::Prelude,
            md5: md5(crate::PRELUDE_MD5)?,
        }])
        .collect();
    if let Some(hash) = tech.get("md5").and_then(V::as_str) {
        deps.push(Dependency {
            logical_path: tech.get("module").and_then(V::as_str).unwrap_or("<technology>").into(),
            kind: DependencyKind::Technology,
            md5: md5(hash)?,
        });
    }
    let mut b = Build {
        nodes: BTreeMap::new(),
        trace,
        sources,
        calls: Calls::new(trace)?,
        builder: GraphBuilder::new(0),
        resident: ResidentProvenance::default(),
        routes: BTreeMap::new(),
        virtual_routes: Vec::new(),
        flat_segments: BTreeMap::new(),
        identities: BTreeMap::new(),
        pack,
        origins: Default::default(),
    };
    let mut prepared = prepare(run, &b, &header, args)?;
    let dependencies = b.builder.intern_dependencies(deps)?;
    let empty = Marks::default();
    let seals = trace
        .calls
        .keys()
        .enumerate()
        .map(|(n, &id)| (id, n as u64 + 1))
        .collect::<BTreeMap<_, _>>();
    let mut inspections = Vec::new();
    let order = collect(&run.job, trace, &mut run.budget)?;
    inspections.try_reserve(order.len()).map_err(|_| limit("memory"))?;
    for (i, &(id, c)) in order.iter().enumerate() {
        run.budget.reserve(768)?;
        charge_n(&mut run.budget, c.segment().directory().len(), 256)?;
        charge_n(&mut run.budget, c.segment().layers().len(), 64)?;
        for ev_run in c.event_runs() {
            if let Some((_, _, count)) = ev_run.plain_span() {
                charge_n(
                    &mut run.budget,
                    usize::try_from(count).map_err(|_| limit("memory"))?,
                    48,
                )?;
                continue;
            }
            match ev_run {
                l::EventRun::PinReg { .. } | l::EventRun::PinRender { .. } => {
                    run.budget.reserve(48)?;
                    continue;
                }
                l::EventRun::PlainRef { .. } => {
                    run.budget.reserve(384)?;
                    continue;
                }
                _ => {}
            }
            let evt = ev_run.as_full().expect("full event");
            let items = if evt.kind == l::EventKind::Flatten {
                evt.copies.as_slice()
            } else {
                std::slice::from_ref(evt)
            };
            for e in items {
                let item_bytes = if e.instance.is_some() { 384 } else { 48 };
                run.budget.reserve(item_bytes)?;
                if let Some(cut) = &e.cut_info {
                    charge_n(&mut run.budget, cut.negatives.len(), 128)?;
                }
            }
        }
        charge_n(&mut run.budget, c.declarations().len(), 512)?;
        let m = trace.calls.get(&id).map_or(&empty, |g| g.marks.as_ref());
        let inspected = wire::inspect(&run.job, &mut run.budget, c, &mut b.pack)?;
        let external = if let Some(e) = c.external() {
            let h = trace
                .gds_files
                .get(&e.source)
                .and_then(|f| f.get("md5"))
                .and_then(V::as_str)
                .ok_or_else(corrupt)?;
            Some(ExternalStructure {
                md5: md5(h)?,
                original_name: e.original_name.to_vec(),
                strclass: c.strclass(),
            })
        } else {
            None
        };
        let cell = if let Some(src) = c.info().cell_source.as_deref() {
            let scope = src.root.0.clone();
            Some(b.builder.intern_cell(CellIdentity {
                scope,
                module: src.module.clone(),
                name: src.definition.clone(),
                definition: m.definition.as_ref().and_then(|s| b.sources.position(s)),
                cell_lines: m.lines,
            })?)
        } else {
            None
        };
        let statements = b.resident.intern(
            m.statements.iter().filter_map(|(path, n)| Some((*b.sources.files.get(path)?, *n))),
        )?;
        let hash = payload::annotation(
            run,
            &mut b.pack,
            c,
            m,
            rows.checks.get(i).map(|r| &r.fields),
            &b.sources,
            trace.imports.get(&id).map(|(_, site)| site),
        )?;
        let (arguments, cache_key) = prepared.remove(&id).unwrap_or_default();
        let work = if let Some(children) = b.calls.children.get(&id) {
            children.iter().try_fold(m.work, |n, child| {
                n.checked_sub(trace.calls.get(child).ok_or_else(corrupt)?.marks.work)
                    .ok_or_else(corrupt)
            })?
        } else {
            0
        };
        let mut counts = inspected.counts;
        let mut local_layers: BTreeSet<laylark_record::Layer> =
            c.segment().layers().iter().copied().collect();
        let mut extent = local_extent(c);
        for span in c.virtual_flattens() {
            let fc = span.donor.flat_counts();
            for (dst, src) in counts.iter_mut().zip(fc) {
                *dst = dst.checked_add(src).ok_or_else(|| limit("steps"))?;
            }
            local_layers.extend(span.donor.physical_layers());
            extent = union_extent(extent, span_extent(span));
        }
        let node = b.builder.add_node(NodeDraft {
            cell,
            external,
            name: c.name_bytes().to_vec(),
            arguments,
            cache_key,
            local_extent: extent,
            counts,
            segment: Some(c.segment().hash()),
            local_layers: local_layers.into_iter().collect(),
            semantics: semantics(c, m, &b.sources)?,
            work,
            statements: Some(statements),
            annotations: Some(hash),
            residency: [Residency::Spilled; 4],
            ..Default::default()
        })?;
        b.builder.set_dependencies(node, dependencies)?;
        if i < rows.checks.len()
            && let Some(structure) = trace.output.get(c.name_bytes())
            && structure.segment == c.segment().hash()
        {
            charge_n(&mut run.budget, structure.pages.len(), 32)?;
            b.pack.index.structures.entry(node).or_insert_with(|| structure.clone());
        }
        b.nodes.insert(key(id, c), node);
        let export = if i < rows.checks.len() {
            Some(ExportId::Generation(i as u64))
        } else {
            seals.get(&id).copied().map(ExportId::Trial)
        };
        if let Some(export) = export {
            b.identities.insert(
                export,
                LogicalValue {
                    node,
                    cold: b.calls.cold.get(&id).copied(),
                    legacy_seal: seals.get(&id).copied(),
                },
            );
        }
        inspections.push(inspected);
    }
    b.add_calls(run)?;
    for ((id, c), physical) in order.into_iter().zip(inspections) {
        b.edges(
            &run.job.pages,
            &run.job.blobs,
            id,
            c,
            trace.calls.get(&id).map_or(&empty, |g| g.marks.as_ref()),
            &physical,
            run.job.query.as_deref_mut(),
        )?;
    }
    let effects = payload::effects(run, &mut b, tech, &mut docs.logical_roots)?;
    header.extensions.insert("w15_events_v1".into(), sidecar::Json::String(hex(&effects.0)?));
    docs.origins = std::mem::take(&mut b.origins);
    b.finish(&header, &run.job.pages, &mut run.budget, docs.spill.as_ref())
}

type Prepared = BTreeMap<u64, (Vec<u8>, Option<Hash>)>;

// The runtime cache also has session-local identities. Only intern portable
// closures: a mount, an occurrence-bound input keeps
// the call and its ancestors distinct. Pages are still content-addressed.
fn prepare(
    run: &mut Run<'_>,
    b: &Build<'_>,
    header: &Header,
    args: &BTreeMap<u64, V>,
) -> Result<Prepared> {
    let mut prepared = BTreeMap::new();
    let context = Hash::of(header.encode()?.as_bytes());
    for (&id, g) in &b.trace.calls {
        let bytes = payload::frozen(run, &g.args, Some(&g.marks.slots), args.get(&id))?;
        let mut key = Vec::new();
        let mut push = |v: &[u8]| domain::key_part(&mut run.budget, &mut key, v);
        push(b"W15/v1")?;
        push(&context.0)?;
        push(&g.cell.segment().hash().0)?;
        push(g.cell.name_bytes())?;
        push(&Hash::of(&bytes).0)?;
        push(&[u8::from(g.marks.explicit)])?;
        let pos = g.marks.definition.as_ref().and_then(|s| b.sources.position(s));
        let mut reusable = pos.is_some() && g.marks.slots.is_empty();
        if let Some(n) = pos {
            push(&n.to_le_bytes())?;
        }
        let mut descendants = 0u64;
        for child in b.calls.children.get(&id).ok_or_else(corrupt)? {
            let count = b.trace.calls.get(child).ok_or_else(corrupt)?.marks.descendants;
            descendants = descendants
                .checked_add(count)
                .and_then(|n| n.checked_add(1))
                .ok_or_else(corrupt)?;
            if let Some((_, Some(Hash(hash)))) = prepared.get(child) {
                push(hash)?;
            } else {
                reusable = false;
            }
        }
        let hash = (reusable && descendants == g.marks.descendants).then(|| Hash::of(&key));
        prepared.insert(id, (bytes, hash));
    }
    Ok(prepared)
}

fn local_extent(c: &l::FrozenCell) -> Extent {
    let mut result = Extent::Empty;
    for page in c.segment().directory() {
        if page.uncullable {
            return Extent::Unknown;
        }
        for row in &page.layer_bounds {
            if row.has_absolute_width {
                return Extent::Unknown;
            }
            if let Extent::Known(current) = &mut result {
                for (lo, x) in current.min.iter_mut().zip(row.bounds.min) {
                    *lo = (*lo).min(x);
                }
                for (hi, x) in current.max.iter_mut().zip(row.bounds.max) {
                    *hi = (*hi).max(x);
                }
            } else {
                result = Extent::Known(row.bounds);
            }
        }
    }
    result
}

fn orient_code(orient: g::Orient) -> u8 {
    match orient {
        g::Orient::R0 => 0,
        g::Orient::R90 => 1,
        g::Orient::R180 => 2,
        g::Orient::R270 => 3,
        g::Orient::MX => 4,
        g::Orient::MXR90 => 5,
        g::Orient::MY => 6,
        g::Orient::MYR90 => 7,
    }
}

fn span_extent(span: &l::VirtualFlattenSpan) -> Extent {
    match span.donor.flat_local_extent() {
        Extent::Empty => Extent::Empty,
        Extent::Unknown => Extent::Unknown,
        Extent::Known(b) => d4_transform_bounds(orient_code(span.orient), span.offset_dbu, b)
            .map_or(Extent::Unknown, Extent::Known),
    }
}

fn union_extent(a: Extent, b: Extent) -> Extent {
    match (a, b) {
        (Extent::Unknown, _) | (_, Extent::Unknown) => Extent::Unknown,
        (Extent::Empty, x) | (x, Extent::Empty) => x,
        (Extent::Known(x), Extent::Known(y)) => Extent::Known(x.union(y)),
    }
}
