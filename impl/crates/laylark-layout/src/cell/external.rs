//! Chapter 12. All passes share the same immutable input. No source path is
//! resolved here and no edited library is buffered between the passes.
use super::{
    Bounds, CellInfo, Event, EventKind, EventLog, FinishedBounds, FrozenCell, Interface, Usage,
};
use crate::{
    Grid, Instance, Layer, LayerKind, LayoutError, Result, reserve,
    wire::{Geometry, word},
};
use laylark_diag::{Diagnostic, Loc, VPath, codes};
use laylark_gds::{
    ByteRange, GdsError,
    reader::{Input, RawReader, ReadLimits, StructureInfo, index_library, validate_references},
    record::RecordKind as K,
    units::convert_dbu,
};
use laylark_geom::{GeomContext, Properties, RecordFields, RecordString};
use laylark_num::Num;
use laylark_record::{Hash, RecordError, SegmentBuilder, blob::BlobStore};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type Pair = (u16, u16);

struct MappedLayer {
    target: Layer,
    source: Pair,
}

#[derive(Clone, Debug, Default)]
pub struct MountOptions {
    pub root: Option<Vec<u8>>,
    pub rename: BTreeMap<Vec<u8>, Vec<u8>>,
    pub prefix: Vec<u8>,
    /// Missing keys are errors. None explicitly discards an element.
    pub layers: BTreeMap<Pair, Option<Layer>>,
    pub declared_dbu: Option<Num>,
}

pub struct ExternalSource<'a> {
    pub path: VPath,
    pub input: Input<'a>,
    pub limits: ReadLimits,
}

#[derive(Clone, Debug)]
pub struct ExternalIdentity {
    pub source: VPath,
    pub range: ByteRange,
    pub original_name: Arc<[u8]>,
    pub final_name: Arc<[u8]>,
}

pub struct Mounted {
    pub root: Arc<FrozenCell>,
    pub source_dbu: Num,
    /// Counts by source pair in reachable definitions, independent of instantiation.
    pub used: BTreeMap<Pair, u64>,
    pub dropped: BTreeMap<Pair, u64>,
}

fn changed() -> LayoutError {
    RecordError::Format("inconsistent external snapshot").into()
}

impl ExternalSource<'_> {
    fn at(&self, err: GdsError, fallback: u64) -> LayoutError {
        match err {
            GdsError::Invalid { code, offset, related_offset, message } => {
                let mut d = Diagnostic::error(code, message)
                    .at(Loc::binary(self.path.clone(), offset.unwrap_or(fallback)));
                if let Some(at) = related_offset {
                    d = d.with_related(
                        Loc::binary(self.path.clone(), at),
                        "related external record",
                    );
                }
                d.into()
            }
            GdsError::Limit { limit, .. } => LayoutError::limit("external GDS", limit),
            other => other.into(),
        }
    }
}

fn postorder<'a>(defs: &'a [StructureInfo], root: &[u8]) -> Result<Vec<&'a StructureInfo>> {
    // I-03 has already checked this root for missing targets and cycles.
    let by_name: BTreeMap<_, _> = defs.iter().map(|s| (s.name.as_ref(), s)).collect();
    let mut stack = vec![(by_name[root], false)];
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    while let Some((s, exit)) = stack.pop() {
        if exit {
            reserve(&mut order, 1)?;
            order.push(s);
        } else if seen.insert(s.name.as_ref()) {
            reserve(&mut stack, 1 + s.references.len())?;
            stack.push((s, true));
            for r in s.references.iter().rev() {
                stack.push((by_name[r.name.as_ref()], false));
            }
        }
    }
    Ok(order)
}

#[derive(Default)]
struct Scan {
    used: BTreeMap<Pair, u64>,
    dropped: BTreeMap<Pair, u64>,
    overflow: Option<LayoutError>,
    fractional: Option<LayoutError>,
}

fn opener(k: K) -> bool {
    matches!(k, K::SRef | K::ARef | K::Boundary | K::Box | K::Node | K::Path | K::Text)
}
fn dimension(k: K) -> bool {
    matches!(k, K::Xy | K::Width | K::BeginExtension | K::EndExtension)
}

impl MountOptions {
    /// Call before host lookup. Mount also checks these typed invariants.
    pub fn validate(&self) -> Result<()> {
        if self.declared_dbu.as_ref().is_some_and(|n| !n.is_positive()) {
            return Err(LayoutError::invalid(codes::E12_9, "source dbu must be positive"));
        }
        if self.layers.values().flatten().any(|l| l.kind() == LayerKind::Negative) {
            return Err(LayoutError::invalid(codes::E12_5, "negative import layer"));
        }
        Ok(())
    }

    fn final_name(&self, s: &StructureInfo) -> Result<Arc<[u8]>> {
        let rename = self.rename.get(s.name.as_ref());
        if rename.is_none() && self.prefix.is_empty() {
            return Ok(s.name.clone());
        }
        let base = rename.map_or(s.name.as_ref(), Vec::as_slice);
        let len = self.prefix.len().saturating_add(base.len());
        if !(1..=32).contains(&len)
            || !self.prefix.iter().chain(base).all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return Err(LayoutError::invalid(
                codes::E11_3,
                format!("invalid rewritten name for {}", s.name.escape_ascii()),
            ));
        }
        let mut name = Vec::new();
        reserve(&mut name, len)?;
        name.extend_from_slice(&self.prefix);
        name.extend_from_slice(base);
        Ok(name.into())
    }

    fn scan(
        &self,
        ctx: &mut GeomContext,
        src: &ExternalSource<'_>,
        s: &StructureInfo,
        ratio: &Num,
        scan: &mut Scan,
    ) -> Result<Vec<Option<MappedLayer>>> {
        let mut reader = RawReader::new(src.input, s.range, src.limits);
        let mut plans = Vec::new();
        let mut layer = 0;
        let mut element = K::Boundary;
        let mut keep = false;
        while let Some(r) = reader.next_record()? {
            ctx.work(1)?;
            let k = r.kind().ok_or_else(changed)?;
            match k {
                k if opener(k) => {
                    element = k;
                    keep = matches!(k, K::SRef | K::ARef);
                    reserve(&mut plans, 1)?;
                    if keep {
                        plans.push(None);
                    }
                }
                K::Layer => layer = word(r.payload())?,
                K::DataType | K::TextType | K::BoxType | K::NodeType => {
                    let pair = (layer, word(r.payload())?);
                    let dest = self.layers.get(&pair).ok_or_else(|| {
                        Diagnostic::error(
                            codes::E12_4,
                            format!(
                                "{} {element:?} has unmapped source layer {pair:?}",
                                s.name.escape_ascii()
                            ),
                        )
                        .at(Loc::binary(src.path.clone(), r.offset()))
                    })?;
                    keep = dest.is_some();
                    let counts = if keep { &mut scan.used } else { &mut scan.dropped };
                    *counts.entry(pair).or_default() += 1;
                    plans.push(dest.clone().map(|target| MappedLayer { target, source: pair }));
                }
                k if keep && dimension(k) && *ratio != Num::ONE => {
                    ctx.work((r.payload().len() / 4) as u64)?;
                    for b in r.payload().as_chunks::<4>().0 {
                        if let Err(err) = convert_dbu(i32::from_be_bytes(*b), ratio) {
                            let err = src.at(err, r.offset());
                            if err.is(codes::E10_1) {
                                scan.overflow.get_or_insert(err);
                            } else if err.is(codes::E10_7) {
                                scan.fractional.get_or_insert(err);
                            } else {
                                return Err(err);
                            }
                            if scan.fractional.is_some() {
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(plans)
    }

    pub fn mount(
        &self,
        ctx: &mut GeomContext,
        grid: &Grid,
        src: ExternalSource<'_>,
        blobs: &dyn BlobStore,
        mut save: impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
    ) -> Result<Mounted> {
        self.validate()?;
        let index = index_library(src.input, src.limits).map_err(|e| src.at(e, 0))?;
        let source_dbu = index
            .units
            .identify_source_dbu_um(self.declared_dbu.as_ref(), grid.dbu())
            .map_err(|e| src.at(e, 0))?;
        let ratio = source_dbu.div(grid.dbu()).map_err(|_| changed())?;
        let defs = &index.structures;
        let root = if let Some(root) = &self.root {
            root.as_slice()
        } else {
            let targets: BTreeSet<_> =
                defs.iter().flat_map(|s| s.references.iter().map(|r| r.name.as_ref())).collect();
            let mut tops = defs.iter().filter(|s| !targets.contains(s.name.as_ref()));
            let (Some(top), None) = (tops.next(), tops.next()) else {
                return Err(Diagnostic::error(
                    codes::E12_3,
                    "expected one unreferenced external top",
                )
                .at(Loc::binary(src.path.clone(), 0))
                .into());
            };
            &top.name
        };
        validate_references(&index, root, src.limits).map_err(|e| src.at(e, 0))?;
        let order = postorder(defs, root)?;
        let mut scan = Scan::default();
        let mut plans = Vec::new();
        reserve(&mut plans, order.len())?;
        for s in &order {
            plans.push(self.scan(ctx, &src, s, &ratio, &mut scan)?);
        }
        if let Some(e) = scan.fractional.or(scan.overflow) {
            return Err(e);
        }
        let reachable: BTreeSet<_> = order.iter().map(|s| s.name.as_ref()).collect();
        if let Some(key) = self.rename.keys().find(|k| !reachable.contains(k.as_slice())) {
            return Err(LayoutError::invalid(
                codes::E12_9,
                format!("unused rename key {}", key.escape_ascii()),
            ));
        }
        let mut names = Vec::new();
        reserve(&mut names, order.len())?;
        for s in &order {
            names.push(self.final_name(s)?);
        }
        let mut build = Build { src: &src, grid, ratio, blobs, built: BTreeMap::new() };
        for ((s, layers), name) in order.into_iter().zip(plans).zip(names) {
            let cell = build.seal(ctx, s, layers, name, &mut save)?;
            build.built.insert(s.name.clone(), Arc::new(cell));
        }
        Ok(Mounted {
            root: build.built.remove(root).ok_or_else(changed)?,
            source_dbu,
            used: scan.used,
            dropped: scan.dropped,
        })
    }
}

struct Build<'a> {
    src: &'a ExternalSource<'a>,
    grid: &'a Grid,
    ratio: Num,
    blobs: &'a dyn BlobStore,
    built: BTreeMap<Arc<[u8]>, Arc<FrozenCell>>,
}

impl Build<'_> {
    fn seal(
        &self,
        ctx: &mut GeomContext,
        s: &StructureInfo,
        layers: Vec<Option<MappedLayer>>,
        final_name: Arc<[u8]>,
        save: &mut impl FnMut(Hash, &[u8]) -> laylark_record::Result<()>,
    ) -> Result<FrozenCell> {
        let mut builder = SegmentBuilder::new(save);
        let mut bounds = Bounds::default();
        let mut usage = Usage::default();
        let mut events = Vec::new();
        let mut reader = RawReader::new(self.src.input, s.range, self.src.limits);
        let mut strclass = None;
        let mut plans = layers.into_iter().enumerate();
        while let Some(r) = reader.next_record()? {
            let kind = r.kind().ok_or_else(changed)?;
            if kind == K::StructureClass {
                strclass = Some(word(r.payload())?);
            }
            if !opener(kind) {
                continue;
            }
            let (seq, layer) = plans.next().ok_or_else(changed)?;
            let reference = matches!(kind, K::SRef | K::ARef);
            if !reference && layer.is_none() {
                while reader.next_record()?.ok_or_else(changed)?.kind() != Some(K::EndElement) {}
                continue;
            }
            let mut e = Event::new(
                seq as u64,
                if reference { EventKind::Reference } else { EventKind::Record },
                None,
            );
            e.source_offset = Some(r.offset());
            if let Some(mapped) = layer {
                if mapped.target.kind() == LayerKind::Special {
                    e.source_layer = Some(mapped.source);
                }
                e.layer = Some(mapped.target);
            }
            let physical = e.layer.as_ref().and_then(Layer::physical);
            let mut appender = if reference || physical.is_some() {
                let mut row = builder.begin_gds_element(self.blobs)?;
                row.push_chunk(r.bytes())?;
                Some(row)
            } else {
                None
            };
            let mut geo = Geometry::new(kind);
            let mut properties = Vec::new();
            let (mut flags, mut plex, mut attr, mut target) = (None, None, 0, None);
            let mut edited = Vec::new();
            loop {
                let record = reader.next_record()?.ok_or_else(changed)?;
                let k = record.kind().ok_or_else(changed)?;
                let raw = record.bytes();
                let payload = record.payload();
                let logical = || record.logical_bytes().ok_or_else(changed);
                edited.clear();
                match k {
                    K::ReferenceName => {
                        let original = logical()?;
                        let child = self.built.get(original).ok_or_else(changed)?;
                        let name = child.name_bytes();
                        if name != original {
                            let len = 4 + name.len() + name.len() % 2;
                            reserve(&mut edited, len)?;
                            edited.extend_from_slice(
                                &u16::try_from(len).map_err(|_| changed())?.to_be_bytes(),
                            );
                            edited.extend_from_slice(&raw[2..4]);
                            edited.extend_from_slice(name);
                            edited.resize(len, 0);
                        }
                        target = Some(child.clone());
                    }
                    K::Layer | K::DataType | K::BoxType | K::NodeType | K::TextType => {
                        if let Some((l, d)) = physical {
                            reserve(&mut edited, 6)?;
                            edited.extend_from_slice(&raw[..4]);
                            edited.extend_from_slice(
                                &if k == K::Layer { l } else { d }.to_be_bytes(),
                            );
                        }
                    }
                    k if dimension(k) && self.ratio != Num::ONE => {
                        reserve(&mut edited, raw.len())?;
                        edited.extend_from_slice(&raw[..4]);
                        for b in payload.as_chunks::<4>().0 {
                            edited.extend_from_slice(
                                &convert_dbu(i32::from_be_bytes(*b), &self.ratio)?.to_be_bytes(),
                            );
                        }
                    }
                    K::PropertyAttribute => attr = word(payload)?,
                    K::PropertyValue => {
                        reserve(&mut properties, 1)?;
                        properties.push((attr, RecordString::bytes(ctx, logical()?)?));
                    }
                    K::ElementFlags => flags = Some(word(payload)?),
                    K::Plex => {
                        plex = Some(i32::from_be_bytes(payload.try_into().map_err(|_| changed())?))
                    }
                    _ => {}
                }
                let bytes = if edited.is_empty() { raw } else { &edited };
                geo.accept(ctx, self.grid, k, &bytes[4..])?;
                if let Some(row) = &mut appender {
                    row.push_chunk(bytes)?;
                }
                if k == K::EndElement {
                    break;
                }
            }
            let props =
                if properties.is_empty() { None } else { Some(Properties::new(ctx, &properties)?) };
            e.fields = RecordFields::new(flags, plex, props)?;
            let start = usage.elements;
            if let Some(row) = appender {
                row.finish()?;
                usage.elements += 1;
                usage.points += geo.points.len() as u64;
            }
            e.physical = start..usage.elements;
            if let Some(target) = target {
                let instance = Instance {
                    token: Arc::new(()),
                    id: e.id(),
                    target,
                    spec: geo.reference(e.fields.clone())?,
                };
                bounds.reference(ctx, self.grid, &instance)?;
                e.instance = Some(Box::new(instance));
            } else {
                let layer = e.layer.as_ref().ok_or_else(changed)?;
                let shape = geo.shape(ctx, e.fields.clone())?;
                let area = shape.area(ctx)?;
                bounds.include(ctx, self.grid, layer, &shape, area.as_ref(), None)?;
                if physical.is_none() {
                    e.special = Some(Box::new(shape));
                }
            }
            reserve(&mut events, 1)?;
            events.push(e);
        }
        let FinishedBounds {
            text_layers,
            envelope,
            dbu_envelope,
            implicit,
            unavailable,
            ..
        } = bounds.finish(ctx, self.grid)?;
        let bbox = implicit.as_ref().map(|b| self.grid.outward(ctx, b)).transpose()?;
        let dbu_bbox = bbox.as_ref().and_then(|b| self.grid.box2_to_dbu(b));
        let name = std::str::from_utf8(&final_name)
            .map_or_else(|_| final_name.escape_ascii().to_string(), str::to_owned);
        usage.placements = events.len() as u64;
        Ok(FrozenCell {
            grid: self.grid.clone(),
            info: CellInfo { name, cell_source: None, check_flatten: false },
            interface: Interface {
                strclass,
                site: Some(Loc::binary(self.src.path.clone(), s.range.start)),
                external: Some(ExternalIdentity {
                    source: self.src.path.clone(),
                    range: s.range,
                    original_name: s.name.clone(),
                    final_name,
                }),
                ..Default::default()
            },
            pins: Default::default(),
            declarations: Vec::new(),
            events: EventLog::from_events(events)?,
            bbox,
            dbu_bbox,
            unavailable,
            text_layers,
            envelope,
            dbu_envelope,
            usage,
            segment: builder.finish()?,
            virtual_flattens: Vec::new(),
            meta: crate::virtual_flatten::DonorMeta::default(),
        })
    }
}
