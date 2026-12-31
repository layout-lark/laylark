//! State shared by all calls of one generation request. Only final bytes
//! and immutable language values cross the publication boundary.
use super::net::{Net, NetInput};
use super::*;
use laylark_diag::{Context, Frame};
use laylark_geom as geom;
use laylark_layout as layout;
use laylark_record::{Hash, RecordError, blob::MemoryBlobStore};
use std::collections::BTreeSet;
mod cells;
mod declarations;
mod definitions;
mod names;
mod snapshot;
pub(crate) use names::fill;
pub(super) use snapshot::{key_part, part};

/// Selects which Appendix E delivery documents are built after generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArtifactMask(u8);

impl ArtifactMask {
    pub const GDS_ONLY: Self = Self(0);
    pub const MANIFEST: Self = Self(1 << 0);
    pub const EVIDENCE: Self = Self(1 << 1);
    pub const REPORT: Self = Self(1 << 2);
    pub const REPORT_ON_ERROR: Self = Self(1 << 3);
    pub const EVIDENCE_ONLY: Self = Self(Self::EVIDENCE.0);
    pub const ALL: Self = Self(Self::MANIFEST.0 | Self::EVIDENCE.0 | Self::REPORT.0);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl Default for ArtifactMask {
    fn default() -> Self {
        Self::ALL
    }
}

/// Trusted host-side execution options for configured and spilled deliveries.
#[derive(Clone, Copy, Debug)]
pub struct DeliveryOptions {
    pub cache: bool,
    pub artifacts: ArtifactMask,
    pub skip_placements: bool,
    pub allow_missing_netlists: bool,
}

impl Default for DeliveryOptions {
    fn default() -> Self {
        Self {
            cache: false,
            artifacts: ArtifactMask::ALL,
            skip_placements: false,
            allow_missing_netlists: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GenerateOptions {
    pub lenient: bool,
    pub netlist_rounding: Option<Num>,
    pub single_cell: Option<SingleCell>,
    pub gds_search_paths: Vec<VPath>,
    pub cache: bool,
    pub measurement_default: Option<(Num, String)>,
    pub allow_missing_netlists: bool,
}

#[derive(Clone, Debug)]
pub struct SingleCell {
    pub cell: String,
    pub root: String,
    pub file: String,
    pub tech: crate::Tech,
    pub netlist_binding: Option<crate::NetlistBinding>,
    pub name: Option<String>,
    pub dbu: Num,
    pub grid: Num,
    pub libname: Option<ArgumentValue>,
    pub units: Option<ArgumentValue>,
    pub gds_header: Option<ArgumentValue>,
    pub netlists: Option<ArgumentValue>,
    pub args: Vec<ArgumentValue>,
    pub kwargs: Vec<(String, ArgumentValue)>,
}
#[derive(Clone, Debug)]
pub enum ArgumentValue {
    None,
    Bool(bool),
    Int(Num),
    Num(Num),
    String(String),
    Bytes(Vec<u8>),
    Tuple(Vec<Self>),
    List(Vec<Self>),
    Dict(Vec<(Self, Self)>),
    Set(Vec<Self>),
    Layer(Num, Num),
    /// The element tag, or the key and value tags of a dictionary.
    Tagged {
        tags: Vec<String>,
        value: Box<Self>,
    },
    /// A declared netlist followed by field, member and array-index steps.
    Netlist {
        name: String,
        path: Vec<ViewStep>,
    },
}

#[derive(Clone, Debug)]
pub enum ViewStep {
    Field(String),
    Key(String),
    Index(Num),
}

// Configuration may be deeper than the language limit even on rejected requests.
impl Drop for ArgumentValue {
    fn drop(&mut self) {
        fn drain(value: &mut ArgumentValue, queue: &mut Vec<ArgumentValue>) {
            match value {
                ArgumentValue::List(xs) | ArgumentValue::Tuple(xs) | ArgumentValue::Set(xs) => {
                    queue.append(xs)
                }
                ArgumentValue::Tagged { value, .. } => {
                    queue.push(std::mem::replace(value.as_mut(), ArgumentValue::None))
                }
                ArgumentValue::Dict(xs) => {
                    for (key, val) in xs.drain(..) {
                        queue.push(key);
                        queue.push(val);
                    }
                }
                _ => {}
            }
        }
        let mut queue = Vec::new();
        drain(self, &mut queue);
        while let Some(mut v) = queue.pop() {
            drain(&mut v, &mut queue);
        }
    }
}

/// Compact sequence of logical placement identities for one structure.
/// Virtual flatten spans are stored as O(1) runs rather than O(N) elements.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlacementList {
    runs: Vec<PlacementRun>,
    len: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PlacementRun {
    Single(layout::PlacementId),
    /// Contiguous run of plain placements (`flatten_copy: None, member: None`), `count >= 2`.
    SingleRange {
        first_seq: u64,
        count: u64,
    },
    FlattenSpan {
        place_seq: u64,
        count: u64,
    },
}

impl PlacementList {
    pub(crate) fn push_single(&mut self, id: layout::PlacementId) -> Result<()> {
        if id.flatten_copy.is_none() && id.member.is_none() {
            match self.runs.last_mut() {
                Some(PlacementRun::Single(prev))
                    if prev.flatten_copy.is_none()
                        && prev.member.is_none()
                        && prev.place_seq.checked_add(1) == Some(id.place_seq) =>
                {
                    let first_seq = prev.place_seq;
                    *self.runs.last_mut().expect("last run") =
                        PlacementRun::SingleRange { first_seq, count: 2 };
                    self.len = self.len.saturating_add(1);
                    return Ok(());
                }
                Some(PlacementRun::SingleRange { first_seq, count })
                    if first_seq.checked_add(*count) == Some(id.place_seq) =>
                {
                    *count += 1;
                    self.len = self.len.saturating_add(1);
                    return Ok(());
                }
                _ => {}
            }
        }
        self.runs.try_reserve(1).map_err(|_| limit("memory"))?;
        self.runs.push(PlacementRun::Single(id));
        self.len = self.len.saturating_add(1);
        Ok(())
    }

    pub(crate) fn push_single_range(&mut self, first_seq: u64, count: u64) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        if count == 1 {
            return self.push_single(layout::PlacementId {
                place_seq: first_seq,
                flatten_copy: None,
                member: None,
            });
        }
        match self.runs.last_mut() {
            Some(PlacementRun::Single(prev))
                if prev.flatten_copy.is_none()
                    && prev.member.is_none()
                    && prev.place_seq.checked_add(1) == Some(first_seq) =>
            {
                let start = prev.place_seq;
                let total = count.checked_add(1).ok_or_else(|| limit("memory"))?;
                *self.runs.last_mut().expect("last run") =
                    PlacementRun::SingleRange { first_seq: start, count: total };
                self.len = self.len.saturating_add(usize::try_from(count).unwrap_or(usize::MAX));
                return Ok(());
            }
            Some(PlacementRun::SingleRange { first_seq: prev_start, count: prev_count })
                if prev_start.checked_add(*prev_count) == Some(first_seq) =>
            {
                *prev_count = prev_count.checked_add(count).ok_or_else(|| limit("memory"))?;
                self.len = self.len.saturating_add(usize::try_from(count).unwrap_or(usize::MAX));
                return Ok(());
            }
            _ => {}
        }
        self.runs.try_reserve(1).map_err(|_| limit("memory"))?;
        self.runs.push(PlacementRun::SingleRange { first_seq, count });
        self.len = self.len.saturating_add(usize::try_from(count).unwrap_or(usize::MAX));
        Ok(())
    }

    pub(crate) fn push_flatten_span(&mut self, place_seq: u64, count: u64) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        self.runs.try_reserve(1).map_err(|_| limit("memory"))?;
        self.runs.push(PlacementRun::FlattenSpan { place_seq, count });
        self.len = self.len.saturating_add(usize::try_from(count).unwrap_or(usize::MAX));
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> PlacementListIter<'_> {
        PlacementListIter { runs: self.runs.iter(), active: None }
    }
}

enum ActiveRun {
    Single { next_seq: u64, end_seq: u64 },
    Flatten { place_seq: u64, next: u64, end: u64 },
}

pub struct PlacementListIter<'a> {
    runs: std::slice::Iter<'a, PlacementRun>,
    active: Option<ActiveRun>,
}

impl Iterator for PlacementListIter<'_> {
    type Item = layout::PlacementId;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match &mut self.active {
                Some(ActiveRun::Single { next_seq, end_seq }) => {
                    if *next_seq < *end_seq {
                        let seq = *next_seq;
                        *next_seq += 1;
                        return Some(layout::PlacementId {
                            place_seq: seq,
                            flatten_copy: None,
                            member: None,
                        });
                    }
                    self.active = None;
                }
                Some(ActiveRun::Flatten { place_seq, next, end }) => {
                    if *next < *end {
                        let copy = *next;
                        *next += 1;
                        return Some(layout::PlacementId {
                            place_seq: *place_seq,
                            flatten_copy: Some(copy),
                            member: None,
                        });
                    }
                    self.active = None;
                }
                None => {}
            }
            match *self.runs.next()? {
                PlacementRun::Single(id) => return Some(id),
                PlacementRun::SingleRange { first_seq, count } => {
                    self.active =
                        Some(ActiveRun::Single { next_seq: first_seq, end_seq: first_seq + count });
                }
                PlacementRun::FlattenSpan { place_seq, count } => {
                    self.active = Some(ActiveRun::Flatten { place_seq, next: 0, end: count });
                }
            }
        }
    }
}

#[derive(Debug)]
pub struct Generated {
    pub evaluation: crate::Evaluation,
    pub gds: Vec<u8>,
    pub gds_md5: [u8; 16],
    pub gds_length: u64,
    /// Ordered logical placement identities, grouped in assembly structure order.
    pub placements: Vec<PlacementList>,
    pub structures: Vec<Vec<u8>>,
    pub roots: Vec<Vec<u8>>,
    pub cache_hits: u64,
}
#[derive(Default)]
pub(crate) struct Output {
    pub(crate) gds: Vec<u8>,
    pub(crate) gds_md5: [u8; 16],
    pub(crate) gds_length: u64,
    pub(crate) placements: Vec<PlacementList>,
    pub(crate) structures: Vec<Vec<u8>>,
    pub(crate) roots: Vec<Vec<u8>>,
    pub(crate) hits: u64,
}

#[derive(Debug, Clone)]
pub(super) enum Role {
    Plain,
    Cell(Arc<Cell>),
    Entry(Arc<Entry>),
}
impl Role {
    pub(super) fn bind_receiver(&self) -> bool {
        match self {
            Self::Plain => true,
            Self::Cell(c) => c.owner.is_some(),
            Self::Entry(_) => false,
        }
    }
    pub(super) fn compatible(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Plain, Self::Plain) | (Self::Cell(_), Self::Cell(_)))
            && self.bind_receiver()
            && other.bind_receiver()
    }
}
#[derive(Debug)]
pub(super) struct Cell {
    stmt: StmtId,
    identity: u64,
    pub(in crate::engine) tech: Arc<[Id]>,
    pub(in crate::engine) owner: Option<Id>,
    flat: bool,
    source: Arc<layout::CellSource>,
    site: Loc,
}
#[derive(Debug)]
pub(super) struct Entry {
    name: String,
    grid: layout::Grid,
    pub(in crate::engine) tech: Id,
    header: Header,
    nets: Vec<(String, NetInput)>,
    site: Loc,
}
#[derive(Debug, Default)]
struct Header {
    name: Vec<u8>,
    version: i16,
    generations: Option<i16>,
    fonts: Option<[Vec<u8>; 4]>,
    libs: Option<[Vec<u8>; 2]>,
    table: Option<Vec<u8>>,
}
impl Header {
    fn view(&self, grid: &layout::Grid) -> laylark_gds::writer::LibraryHeader<'_> {
        laylark_gds::writer::LibraryHeader {
            version: self.version,
            timestamps: [100, 1, 1, 0, 0, 0, 100, 1, 1, 0, 0, 0],
            name: &self.name,
            generations: self.generations,
            fonts: self.fonts.as_ref().map(|a| a.each_ref().map(Vec::as_slice)),
            reference_libraries: self.libs.as_ref().map(|a| a.each_ref().map(Vec::as_slice)),
            attribute_table: self.table.as_deref(),
            units: grid.units(),
        }
    }
}

pub(super) type Mapping = BTreeMap<(u16, u16), Option<layout::Layer>>;
pub(crate) enum Domain {
    Sel,
    Selection(&'static str, laylark_evidence::Value),
    Rule(&'static str, laylark_evidence::Value),
    Derived(u32),
    Shape(layout::Shape),
    Layer(layout::Layer),
    Map(Mapping),
    Tech(Id, Arc<[Id]>),
    Pin(Box<layout::Pin>),
    Structure(Arc<layout::FrozenCell>, u64),
    Placement(Box<layout::Instance>),
    Access(Id, String, bool),
    Net(Box<Net>),
}
impl std::fmt::Debug for Domain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind())
    }
}
impl Domain {
    pub(crate) fn kind(&self) -> &'static str {
        use layout::Shape::*;
        match self {
            Self::Shape(shape) => match shape {
                Box(_) => "box",
                Polygon(_) => "polygon",
                Path(_) => "path",
                Region(_) => "region",
                Text(_) => "text",
                _ => "record_shape",
            },
            Self::Sel => "selection_namespace",
            Self::Selection(..) => "selection",
            Self::Rule(kind, _) => kind,
            Self::Derived(_) => "derived_layer",
            Self::Layer(_) => "layer",
            Self::Map(_) => "layer_map",
            Self::Tech(..) => "tech",
            Self::Pin(_) => "pin",
            Self::Structure(..) => "structure",
            Self::Placement(_) => "placement",
            Self::Access(..) => "interface entry",
            Self::Net(_) => "netlist_view",
        }
    }
}

impl Engine<'_, '_> {
    pub(super) fn truth(&mut self, id: Id) -> Result<bool> {
        let Data::Domain(value) = &self.run.objects[id].data else {
            return Ok(self.data(id).truth());
        };
        Ok(match value.as_ref() {
            Domain::Shape(layout::Shape::Region(r)) => !r.is_empty(&mut self.run.job.geom)?,
            Domain::Map(m) => !m.is_empty(),
            _ => true,
        })
    }
}

pub(super) struct Active {
    pub builder: Option<Box<layout::CellBuilder>>,
    pub tech: Arc<[Id]>,
    pub devices: BTreeSet<String>,
    pub assertion_names: BTreeSet<String>,
    pub sites: delivery::SiteList,
    pub light_sites: Vec<((usize, Span), u64)>,
    pub light_sites_len: u64,
    pub rendering: bool,
    pub retained_net_reference: std::cell::Cell<bool>,
    pub marks: delivery::Marks,
}
pub(super) type Pages = laylark_record::spill::SpillPagePool;
pub(super) type Keys = Vec<(laylark_netlist::Dialect, laylark_netlist::CacheKey)>;
type Submitted = (u64, Arc<layout::FrozenCell>, Option<delivery::Binding>);
pub(super) struct ExternalSnap {
    pub snapshot: Arc<layout::ExternalSnapshot>,
    pub md5_hex: String,
}
pub(super) struct CachedMount {
    pub root: Arc<layout::FrozenCell>,
    pub index: usize,
    pub work: u64,
    pub geometry_work: u64,
}
pub(crate) struct Job {
    pub(super) layers: layers::Nodes,
    pub(super) trace: delivery::Trace,
    pub(crate) sources: Vec<(layout::CellSource, String, Option<String>)>,
    pub(crate) enabled: bool,
    pub(crate) recording: bool,
    pub(crate) light_trace: bool,
    pub(crate) skip_placements: bool,
    pub(crate) query: Option<Box<delivery::Query>>,
    pub(crate) options: GenerateOptions,
    pub(crate) workspace: VPath,
    single: Option<Prepared>,
    pub(super) netlist_map: Option<laylark_evidence::Value>,
    pub(super) grid: Option<Arc<layout::Grid>>,
    pub(super) bound: Option<Id>,
    pub(super) covered_connectivity: Option<BTreeSet<(Num, i32)>>,
    pub(super) empty_marks: Arc<delivery::Marks>,
    pub(super) geom: geom::GeomContext,
    pub(super) active: Vec<Active>,
    pub(super) defaults: u32,
    pub(super) read_only_before: Option<u64>,
    pub(super) naming: Option<(Arc<layout::CellSource>, Vec<(String, Id)>)>,
    pub(super) pages: Pages,
    pub(super) blobs: MemoryBlobStore,
    pub(super) roots: Vec<Submitted>,
    pub(super) missing_binding_roots: BTreeSet<usize>,
    pub(super) nets: BTreeMap<String, Net>,
    pub(crate) missing_netlists: Vec<crate::MissingNetlist>,
    pub(super) snapshots: BTreeMap<VPath, ExternalSnap>,
    pub(super) external: BTreeMap<Vec<u8>, CachedMount>,
    pub(super) entries: Vec<(usize, Id)>,
    pub(super) cells: Vec<Arc<Cell>>,
    pub(super) gates: BTreeMap<Id, Vec<Arc<Closure>>>,
    pub(super) next: u64,
    pub(super) frames: Vec<Frame>,
    pub(super) invalid_trial: Option<Loc>,
    pub(super) routes: Vec<Arc<assertions::WaiverRoute>>,
    cache: BTreeMap<CellKey, Cached>,
    pre_cache: BTreeMap<PreCellKey, CachedPre>,
    pub(super) cache_net_roots: Vec<Id>,
    hits: u64,
}
#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct PreCellKey {
    definition: u64,
    source: Arc<layout::CellSource>,
    check_flatten: bool,
    explicit_name: Option<Arc<str>>,
    dependencies: Arc<crate::assembly::Dependencies>,
    arguments: Arc<[u8]>,
    nets: Option<Arc<[Keys]>>,
}
struct CachedExtras {
    net_views: Vec<Id>,
    warnings: Vec<laylark_diag::Diagnostic>,
    routes: Vec<Arc<assertions::WaiverRoute>>,
    relaxations: Vec<laylark_evidence::Value>,
    warning_owners: Vec<(usize, u64)>,
}
struct CachedPre {
    name: Arc<str>,
    children: std::ops::Range<u64>,
    marks: Arc<delivery::Marks>,
    cell: Arc<layout::FrozenCell>,
    total_work: u64,
    total_geometry_work: u64,
    depth: u32,
    prefix: u32,
    extras: Option<Arc<CachedExtras>>,
}
#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct CellKey {
    definition: u64,
    source: Arc<layout::CellSource>,
    check_flatten: bool,
    explicit: bool,
    name: Arc<str>,
    dependencies: Arc<crate::assembly::Dependencies>,
    arguments: Arc<[u8]>,
    nets: Option<Arc<[Keys]>>,
}
struct Cached {
    children: std::ops::Range<u64>,
    marks: Arc<delivery::Marks>,
    cell: Arc<layout::FrozenCell>,
    work: u64,
    geometry_work: u64,
    depth: u32,
    prefix: u32,
    extras: Option<Arc<CachedExtras>>,
}
impl Job {
    pub(crate) fn new(
        options: Option<&GenerateOptions>,
        cfg: &crate::Config,
        shared: crate::SharedBytes,
        spill: Option<&crate::SpillConfig>,
    ) -> Result<Self> {
        let limits = cfg.limits.effective();
        let workspace = VPath::root_dir(laylark_diag::RootId(0));
        let mut previous = 0u64;
        Ok(Self {
            layers: Default::default(),
            trace: delivery::Trace::default(),
            sources: Vec::new(),
            enabled: options.is_some(),
            recording: false,
            light_trace: false,
            skip_placements: false,
            query: None,
            // Single-cell inputs are borrowed and traversed under the depth guard.
            options: options
                .map(|o| GenerateOptions {
                    lenient: o.lenient,
                    netlist_rounding: o.netlist_rounding.clone(),
                    single_cell: None,
                    cache: o.cache,
                    gds_search_paths: o.gds_search_paths.clone(),
                    measurement_default: o.measurement_default.clone(),
                    allow_missing_netlists: o.allow_missing_netlists,
                })
                .unwrap_or_default(),
            workspace,
            single: None,
            netlist_map: None,
            grid: None,
            bound: None,
            covered_connectivity: None,
            empty_marks: Arc::new(delivery::Marks::default()),
            geom: geom::GeomContext::with_budget_hook(
                geom::GeomLimits {
                    number_bits: limits.number_bits,
                    scratch_bytes: limits.memory_bytes,
                    vertices: limits
                        .steps
                        .saturating_mul(8)
                        .max(limits.memory_bytes / 32)
                        .max(65_536),
                    work: limits.steps.saturating_mul(1000),
                },
                move |usage| {
                    let Some(bytes) = usage.index_build_bytes.checked_add(usage.peak_scratch_bytes)
                    else {
                        return false;
                    };
                    let delta = bytes.saturating_sub(previous);
                    if delta == 0 {
                        return true;
                    }
                    if !shared.charge(delta, limits.memory_bytes) {
                        return false;
                    }
                    previous = bytes;
                    true
                },
            ),
            active: vec![],
            defaults: 0,
            read_only_before: None,
            naming: None,
            pages: Pages::new(spill.cloned().unwrap_or_else(crate::SpillConfig::disabled)),
            blobs: MemoryBlobStore::default(),
            roots: vec![],
            missing_binding_roots: BTreeSet::new(),
            nets: BTreeMap::new(),
            missing_netlists: Vec::new(),
            snapshots: BTreeMap::new(),
            external: BTreeMap::new(),
            entries: vec![],
            cells: vec![],
            gates: BTreeMap::new(),
            next: 0,
            frames: vec![],
            invalid_trial: None,
            routes: Vec::new(),
            cache: BTreeMap::new(),
            pre_cache: BTreeMap::new(),
            cache_net_roots: Vec::new(),
            hits: 0,
        })
    }
    pub(super) fn context(&self) -> Context {
        if self.active.is_empty() {
            Context::EntryCall(self.frames.clone())
        } else {
            Context::Generation(self.frames.clone())
        }
    }
}

impl From<geom::GeomError> for EvalError {
    fn from(e: geom::GeomError) -> Self {
        match e {
            geom::GeomError::Diagnostic(d) => Self::Diagnostic(d),
            geom::GeomError::NotImplemented { operation } => Self::NotImplemented(operation),
            _ => Self::Internal("geometry invariant"),
        }
    }
}
impl From<layout::LayoutError> for EvalError {
    fn from(e: layout::LayoutError) -> Self {
        match e {
            layout::LayoutError::Diagnostic(d) => Self::Diagnostic(d),
            layout::LayoutError::Geometry(g) => g.into(),
            layout::LayoutError::Gds(laylark_gds::GdsError::Invalid { code, message, .. }) => {
                error(code, message)
            }
            layout::LayoutError::Gds(laylark_gds::GdsError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::OutOfMemory =>
            {
                limit("memory")
            }
            layout::LayoutError::Gds(laylark_gds::GdsError::Io { source, .. }) => {
                Self::Host(laylark_host::HostError::new(
                    laylark_host::HostErrorKind::Io,
                    &VPath::root_dir(laylark_diag::RootId(u32::MAX)),
                    format!("GDS output write failed: {source}"),
                ))
            }
            layout::LayoutError::Gds(laylark_gds::GdsError::Limit { .. }) => limit("gds"),
            layout::LayoutError::Record(ref err)
                if laylark_record::spill::spill_disk_limit(err).is_some() =>
            {
                crate::spill_limit(laylark_record::spill::spill_disk_limit(err).unwrap())
            }
            layout::LayoutError::Record(RecordError::Capacity | RecordError::Limit) => {
                limit("memory")
            }
            layout::LayoutError::NotImplemented(op) => Self::NotImplemented(op),
            _ => Self::Internal("layout storage or writer failure"),
        }
    }
}

pub(super) fn bad_entry() -> EvalError {
    error(codes::E5_4, "invalid entry declaration")
}
pub(super) fn phase() -> EvalError {
    error(codes::E3_6, "operation requires an active cell")
}
pub(super) fn load_page(
    pages: &Pages,
    blobs: &MemoryBlobStore,
    h: Hash,
) -> laylark_record::Result<Arc<[u8]>> {
    use laylark_record::blob::BlobStore;
    if let Some(page) = pages.get(h)? {
        return Ok(page);
    }
    // I-08 §5 stages oversized imported elements separately from their pages.
    let source = blobs.get(h)?.ok_or(RecordError::MissingBlob(h))?;
    let len = usize::try_from(source.length()).map_err(|_| RecordError::Capacity)?;
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| RecordError::Capacity)?;
    data.resize(len, 0);
    let mut offset = 0;
    while offset < len {
        let n = source.read_at(offset as u64, &mut data[offset..])?;
        if n == 0 || n > len - offset {
            return Err(RecordError::Format("invalid external blob length"));
        }
        offset += n;
    }
    Ok(data.into())
}
pub(super) fn save_page_budgeted(
    pages: &Pages,
    budget: &mut crate::Budget<'_>,
    h: Hash,
    b: &[u8],
    budget_err: &mut Option<EvalError>,
) -> laylark_record::Result<()> {
    let pre = pages.predicted_ram_charge(h, b.len() as u64);
    if pre > 0
        && let Err(err) = budget.reserve(pre)
    {
        *budget_err = Some(err);
        return Err(RecordError::Limit);
    }
    match pages.insert_delta(h, b) {
        Ok(delta) => {
            let pre_i = i64::try_from(pre).unwrap_or(i64::MAX);
            if delta < pre_i {
                budget.release((pre_i - delta).cast_unsigned());
            } else if delta > pre_i
                && let Err(err) = budget.reserve((delta - pre_i).cast_unsigned())
            {
                *budget_err = Some(err);
                return Err(RecordError::Limit);
            }
            Ok(())
        }
        Err(err) => {
            if pre > 0 {
                budget.release(pre);
            }
            Err(err)
        }
    }
}
pub(crate) fn digest(bytes: &[u8]) -> Result<String> {
    let mut s = String::new();
    laylark_evidence::Md5State::new()
        .and_then(|mut h| {
            h.update(bytes)?;
            h.finish()?.write_hex(&mut s)
        })
        .map_err(|_| EvalError::Internal("digest"))?;
    Ok(s)
}

// A compact signature for domain builtins. A star separates keyword-only
// names. A trailing question mark permits omission, including before a star.
pub(super) fn bind<const N: usize>(
    spec: [&str; N],
    pos: usize,
    args: &[Id],
    kw: &[Kw<'_>],
) -> Result<[Option<Id>; N]> {
    let mut slots = [None; N];
    if args.len() > pos || args.len() > N {
        return Err(signature());
    }
    for (slot, &id) in slots.iter_mut().zip(args) {
        *slot = Some(id)
    }
    for (key, id) in kw {
        let i = spec.iter().position(|n| n.trim_end_matches('?') == key).ok_or_else(signature)?;
        if slots[i].replace(*id).is_some() {
            return Err(signature());
        }
    }
    if slots.iter().zip(spec).any(|(v, k)| v.is_none() && !k.ends_with('?')) {
        return Err(signature());
    }
    Ok(slots)
}

impl Engine<'_, '_> {
    pub(super) fn domain(&mut self, v: Domain) -> Result<Id> {
        self.domain_arc(Arc::new(v))
    }
    pub(super) fn domain_arc(&mut self, v: Arc<Domain>) -> Result<Id> {
        self.alloc(Data::Domain(v))
    }
    pub(super) fn dv(&self, id: Id) -> Result<Arc<Domain>> {
        match self.data(id) {
            Data::Domain(v) => Ok(v.clone()),
            _ => Err(invalid()),
        }
    }
    pub(super) fn opt(&self, v: Option<Id>) -> Option<Id> {
        v.filter(|&x| !matches!(self.data(x), Data::None))
    }
    pub(super) fn flag(&self, v: Option<Id>) -> Result<bool> {
        match v.map(|i| self.data(i)) {
            None => Ok(false),
            Some(Data::Bool(b)) => Ok(*b),
            _ => Err(invalid()),
        }
    }
    pub(super) fn scalar(&self, v: Option<Id>) -> Result<Num> {
        v.map(|id| self.number(id)).transpose().map(|n| n.unwrap_or(Num::ZERO))
    }
    pub(super) fn seq(&self, id: Id) -> Result<&[Id]> {
        self.data(id).seq_slice().ok_or_else(invalid)
    }
    pub(super) fn dict(&self, id: Id) -> Result<&[(Id, Id)]> {
        match self.data(id) {
            Data::Dict(v) => Ok(v),
            _ => Err(invalid()),
        }
    }
    pub(super) fn named(&self, id: Id) -> Result<Vec<(String, Id)>> {
        self.dict(id)?.iter().map(|&(k, v)| Ok((self.string(k)?.into(), v))).collect()
    }
    pub(super) fn unit(&self, name: &str) -> Result<Num> {
        let grid = self.run.job.grid.as_ref().ok_or_else(phase)?;
        Ok(if name == "DBU" { grid.dbu() } else { grid.step() }.clone())
    }
    pub(super) fn satisfies(&self, id: Id, base: Id) -> bool {
        match self.data(id) {
            Data::Class(c) => c.mro.contains(&base),
            Data::Domain(d) => {
                matches!(d.as_ref(),Domain::Tech(impl_id,decls) if (decls.is_empty() && self.class(*impl_id).mro.contains(&base)) || decls.iter().any(|&c|self.class(c).mro.contains(&base)))
            }
            _ => false,
        }
    }
    pub(super) fn structure(&mut self, cell: Arc<layout::FrozenCell>) -> Result<Id> {
        self.run.job.next = self.run.job.next.checked_add(1).ok_or_else(|| limit("steps"))?;
        self.domain(Domain::Structure(cell, self.run.job.next))
    }
    pub(super) fn warn(&mut self, mut d: laylark_diag::Diagnostic) {
        d.context = Some(self.run.job.context());
        let i = self.run.warnings.len();
        self.run.warnings.push(d);
        self.run.emit(crate::Event::Warning(i));
    }
}
pub(crate) use declarations::preflight_single;
pub(crate) use definitions::start;
struct Prepared {
    grid: layout::Grid,
    header: Header,
    default_libname: bool,
    nets: Vec<(String, NetInput)>,
}

#[cfg(test)]
mod wave_c_cache_size_tests {
    use super::*;

    #[test]
    fn wave_c_eval_cache_struct_sizes() {
        let pre_key = std::mem::size_of::<PreCellKey>();
        let cell_key = std::mem::size_of::<CellKey>();
        let cached_pre = std::mem::size_of::<CachedPre>();
        let cached = std::mem::size_of::<Cached>();
        eprintln!(
            "PreCellKey={pre_key} B, CellKey={cell_key} B, CachedPre={cached_pre} B, Cached={cached} B"
        );
        assert!(pre_key <= 80, "PreCellKey regressed: {pre_key} B");
        assert!(cell_key <= 80, "CellKey regressed: {cell_key} B");
        assert!(cached_pre <= 80, "CachedPre regressed: {cached_pre} B");
        assert!(cached <= 64, "Cached regressed: {cached} B");
    }
}
