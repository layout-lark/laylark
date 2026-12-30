//! I-13. Independent connectivity extraction and viewer queries.
#![forbid(unsafe_code)]
mod effect;
mod evidence;
mod graph;
mod limit;
mod physical;
mod rules;
mod search;
pub use evidence::checks::{
    Action, Assessment, Binding, BindingSource, BindingStep, Decision, Instance, Mark, Readers,
    Selected, Status as AssertionStatus, evaluate_assertions,
};
pub use evidence::{Extraction, extract};
pub use graph::{Attachment, Block, Component, Connectivity, Graph, Join, extract_scene};
use laylark_diag::{Diagnostic, Kind};
use laylark_evidence::{CheckEvidence, CheckReport, Value};
use laylark_geom::{Box2, GeomContext, GeomError, GeomLimits, Point, Region};
use laylark_num::Num;
pub use limit::LimitError;
pub use rules::{Conductor, Rules};
pub use search::{Highlight, Search, Status, visible_connector};

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug)]
pub enum Error {
    InvalidEvidence(&'static str),
    Diagnostic(Box<Diagnostic>),
    Limit(LimitError),
    Geometry(GeomError),
    Netlist(laylark_netlist::OpenError),
}

impl Error {
    pub const fn limit(resource: &'static str) -> Self {
        Self::Limit(LimitError::new(resource))
    }

    pub fn limit_exceeded(resource: &'static str, requested: u128, limit: u64) -> Self {
        Self::Limit(LimitError::exceeded(resource, requested, limit))
    }

    pub fn limit_id(&self) -> Option<&'static str> {
        match self {
            Self::Limit(l) => Some(l.resource()),
            _ => None,
        }
    }

    pub fn limit_error(&self) -> Option<&LimitError> {
        match self {
            Self::Limit(l) => Some(l),
            _ => None,
        }
    }

    pub(crate) fn with_resource(self, resource: &'static str) -> Self {
        match self {
            Self::Limit(l) => Self::Limit(l.with_resource(resource)),
            other => other,
        }
    }

    pub(crate) fn with_stage(self, stage: &'static str) -> Self {
        match self {
            Self::Limit(l) => Self::Limit(l.with_stage(stage)),
            other => other,
        }
    }

    pub(crate) fn with_root(self, root: &str) -> Self {
        match self {
            Self::Limit(l) => Self::Limit(l.with_root(root)),
            other => other,
        }
    }

    pub(crate) fn with_assertion(
        self,
        cls: &str,
        name: Option<&str>,
        loc: Option<&Value>,
        path: impl FnOnce() -> Option<String>,
    ) -> Self {
        match self {
            Self::Limit(l) => Self::Limit(l.with_assertion(cls, name, loc, path)),
            other => other,
        }
    }

    pub(crate) fn with_loc(self, loc: Option<&Value>) -> Self {
        match self {
            Self::Limit(l) => Self::Limit(l.with_loc(loc)),
            other => other,
        }
    }
}

impl From<GeomError> for Error {
    fn from(e: GeomError) -> Self {
        if let Some(d) = e.diagnostic()
            && d.kind == Kind::ResourceAbort
        {
            Self::Limit(LimitError::from_diagnostic(d, "limit:geometry"))
        } else {
            Self::Geometry(e)
        }
    }
}
use Error::InvalidEvidence as Invalid;

fn vec_for<T>(n: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::limit("limit:check-memory"))?;
    Ok(v)
}
fn push<T>(v: &mut Vec<T>, item: T) -> Result<()> {
    v.try_reserve(1).map_err(|_| Error::limit("limit:check-memory"))?;
    v.push(item);
    Ok(())
}
fn text(s: &str) -> Result<String> {
    let mut out = String::new();
    out.try_reserve_exact(s.len()).map_err(|_| Error::limit("limit:check-memory"))?;
    out.push_str(s);
    Ok(out)
}
fn index(n: u64) -> Result<usize> {
    usize::try_from(n).map_err(|_| Invalid("index out of range"))
}
fn field<'a>(v: &'a Value, key: &'static str) -> Result<&'a Value> {
    v.get(key).ok_or(Invalid(key))
}
fn arr(v: &Value) -> Result<&[Value]> {
    v.as_array().ok_or(Invalid("expected array"))
}
fn string(v: &Value) -> Result<&str> {
    v.as_str().ok_or(Invalid("expected string"))
}
fn number(v: &Value) -> Result<Num> {
    v.exact(laylark_evidence::Limits::default().exact).map_err(|_| Invalid("exact number"))
}
fn unsigned(v: &Value) -> Result<u64> {
    v.as_u64().ok_or(Invalid("unsigned integer"))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Layer(pub Num, pub u16);
impl Layer {
    pub fn new(layer: i32, datatype: u16) -> Self {
        Self(layer.into(), datatype)
    }
    fn decode(v: &Value) -> Result<Self> {
        let [l, d] = arr(v)? else { return Err(Invalid("layer pair")) };
        let Value::Integer(n) = l else { return Err(Invalid("layer number")) };
        let id = Num::parse_int(n, 10).map_err(|_| Invalid("layer number"))?;
        if id > 65535.into() {
            return Err(Invalid("layer range"));
        }
        Ok(Self(id, u16::try_from(unsigned(d)?).map_err(|_| Invalid("datatype"))?))
    }
}

#[derive(Clone, Debug)]
pub enum Bounds {
    Empty,
    Known(Box2),
    Unknown,
}

#[derive(Debug)]
pub struct Area {
    pub layer: Layer,
    pub geometry: Region,
    /// None for exact geometry. Otherwise a possible envelope and its source.
    pub source: Option<u64>,
}
#[derive(Debug)]
pub struct Unknown {
    pub layer: Layer,
    pub source: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeclarationKind {
    Net,
    Pin,
}
#[derive(Clone, Debug)]
pub enum Site {
    Area(Region),
    Point(Point),
    /// Closed envelopes of nonorthogonal pins can also be lines or points.
    PossiblePoint(Box2),
    PossibleArea(Region),
    Unbounded,
}
#[derive(Debug)]
pub struct Declaration {
    pub layer: Layer,
    pub name: String,
    pub kind: DeclarationKind,
    pub site: Site,
    pub occurrence: u64,
    pub sequence: u64,
}
#[derive(Debug)]
pub struct Occurrence {
    /// Selected E.3 logical root, present only on occurrence zero.
    pub logical_root_id: Option<String>,
    pub generation: String,
    pub parent: Option<u64>,
    pub placement: u64,
    pub flatten_copy: Option<u64>,
    pub element: Option<(u64, u64)>,
}
#[derive(Debug)]
pub struct Scene {
    pub bounds: Bounds,
    pub areas: Vec<Area>,
    pub unknown: Vec<Unknown>,
    pub declarations: Vec<Declaration>,
    pub occurrences: Vec<Occurrence>,
}
impl Scene {
    pub fn new(bounds: Bounds) -> Self {
        Self {
            bounds,
            areas: Vec::new(),
            unknown: Vec::new(),
            declarations: Vec::new(),
            occurrences: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub geometry: GeomLimits,
    pub occurrences: u64,
    pub gds_records: u64,
    pub gds_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            geometry: GeomLimits {
                work: 500_000_000,
                vertices: 10_000_000,
                scratch_bytes: 256 << 20,
                ..GeomLimits::default()
            },
            occurrences: 1_000_000,
            gds_records: 10_000_000,
            gds_bytes: 512 << 20,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckLevel {
    Full,
    Auto,
    Depth(u64),
}
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub evidence: &'a CheckEvidence,
    pub gds: &'a [u8],
    pub root: &'a str,
    pub limits: Limits,
}
pub use evidence::checks::delivery::{
    CacheKey, CheckFailure, CheckResult, DisplayLimits, OfflineRequest, StateCounts, cache_key,
    check_all, check_all_with_incomplete, check_assertions, check_offline, check_roots, check_with,
    check_with_incomplete, render, report, restore_report, state_totals, store_report,
};

/// Formal-to-parent-net correspondence for an I-11 subcircuit instance.
pub fn port_bindings<'a>(
    view: &laylark_netlist::View<'a>,
) -> Result<impl Iterator<Item = (&'a str, &'a str)>> {
    let child = view.definition().ok_or(Invalid("not a subcircuit"))?;
    let (_, element) = view.binding().ok_or(Invalid("not an instance"))?;
    if child.ports.len() != element.port_nets.len() {
        return Err(Invalid("port count"));
    }
    Ok(child.ports.iter().zip(&element.port_nets).map(|(p, n)| (p.as_str(), n.as_str())))
}

/// Inspects a validated E.3 `CheckEvidence` document and returns deduplicated non-blocking
/// warnings for any `net_declarations` or placed `pins` on layers absent from `connectivity_rules`
/// (neither a conductor positive source nor mapped via `pin_map`).
pub fn unmodeled_connectivity_layer_warnings(
    evidence: &CheckEvidence,
    selected_tops: &[&str],
) -> Vec<Diagnostic> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut ctx = GeomContext::default();
    let Ok(Some(rules)) = Rules::from_evidence(&mut ctx, evidence) else {
        return Vec::new();
    };
    let covered = rules.covered_layers();

    let Some(generations) = evidence.fields().get("generations").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut by_gen: BTreeMap<&str, &Value> = BTreeMap::new();
    for g in generations {
        if let Some(id) = g.get("gen_id").and_then(Value::as_str) {
            by_gen.insert(id, g);
        }
    }

    let mut pending = Vec::new();
    if let Some(roots) = evidence.fields().get("logical_roots").and_then(Value::as_array) {
        for r in roots.iter().rev() {
            let Some(root_id) = r.get("logical_root_id").and_then(Value::as_str) else { continue };
            if !selected_tops.is_empty() && !selected_tops.contains(&root_id) {
                continue;
            }
            if let Some(gen_id) = r.get("gen_id").and_then(Value::as_str) {
                pending.push(gen_id);
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    while let Some(gen_id) = pending.pop() {
        if !seen.insert(gen_id) {
            continue;
        }
        let Some(&g) = by_gen.get(gen_id) else { continue };
        order.push(g);
        if let Some(placements) = g.get("placements").and_then(Value::as_array) {
            for p in placements.iter().rev() {
                if let Some(child) = p.get("target_gen_id").and_then(Value::as_str) {
                    pending.push(child);
                }
            }
        }
    }

    struct Summary {
        first_key: (usize, u64),
        first_cell: String,
        first_loc: Option<laylark_diag::Loc>,
        nets: BTreeSet<String>,
        pins: BTreeSet<String>,
        net_count: u64,
        pin_count: u64,
    }
    let source_roots = evidence
        .fields()
        .get("source_inputs")
        .and_then(|s| s.get("roots"))
        .and_then(Value::as_array);
    let decode_loc = |v: &Value| -> Option<laylark_diag::Loc> {
        use laylark_diag::{LineCol, Loc, RootId, Span, TextLoc, VPath};
        let root_id = v.get("root").and_then(Value::as_str)?;
        let file = v.get("file").and_then(Value::as_str)?;
        let line = u32::try_from(v.get("line").and_then(Value::as_u64)?).ok()?;
        let col = u32::try_from(v.get("col").and_then(Value::as_u64)?).ok()?;
        if line == 0 || col == 0 {
            return None;
        }
        let ordinal = source_roots
            .and_then(|rs| {
                rs.iter().position(|r| r.get("id").and_then(Value::as_str) == Some(root_id))
            })
            .unwrap_or(0);
        let rel = if root_id.is_empty() { file.to_owned() } else { format!("{root_id}/{file}") };
        let path = VPath::new(RootId(u32::try_from(ordinal).ok()?), &rel).ok()?;
        let point = LineCol { line, col };
        Some(Loc::Text(TextLoc::new(path, Span { start: 0, end: 0 }, point, point)))
    };
    let cell_label = |g: &Value| -> String {
        for key in ["logical_name", "final_strname"] {
            if let Some(s) = g.get(key).and_then(|v| v.get("utf8")).and_then(Value::as_str) {
                return s.to_owned();
            }
            if let Some(s) = g.get(key).and_then(Value::as_str) {
                return s.to_owned();
            }
        }
        g.get("gen_id").and_then(Value::as_str).unwrap_or("?").to_owned()
    };

    let mut findings: BTreeMap<Layer, Summary> = BTreeMap::new();
    for (gen_idx, g) in order.into_iter().enumerate() {
        let cell_name = cell_label(g);
        if let Some(nets) = g.get("net_declarations").and_then(Value::as_array) {
            for n in nets {
                let (Some(layer_val), Some(net_name)) =
                    (n.get("layer"), n.get("net").and_then(Value::as_str))
                else {
                    continue;
                };
                let Ok(layer) = Layer::decode(layer_val) else { continue };
                if !covered.contains(&layer) {
                    let seq = n
                        .get("exec_seq")
                        .or_else(|| n.get("place_seq"))
                        .and_then(Value::as_u64)
                        .unwrap_or(u64::MAX);
                    let key = (gen_idx, seq);
                    let loc = n.get("loc").and_then(decode_loc);
                    let info = findings.entry(layer).or_insert_with(|| Summary {
                        first_key: key,
                        first_cell: cell_name.clone(),
                        first_loc: loc.clone(),
                        nets: BTreeSet::new(),
                        pins: BTreeSet::new(),
                        net_count: 0,
                        pin_count: 0,
                    });
                    if key < info.first_key || (key == info.first_key && info.first_loc.is_none()) {
                        info.first_key = key;
                        info.first_cell = cell_name.clone();
                        if loc.is_some() {
                            info.first_loc = loc;
                        }
                    }
                    info.nets.insert(net_name.to_owned());
                    info.net_count += 1;
                }
            }
        }
        if let Some(pins) = g.get("pins").and_then(Value::as_array) {
            for p in pins {
                let (Some(layer_val), Some(pin_name)) =
                    (p.get("layer"), p.get("pin_name").and_then(Value::as_str))
                else {
                    continue;
                };
                let Ok(layer) = Layer::decode(layer_val) else { continue };
                if !covered.contains(&layer) {
                    let seq = p
                        .get("exec_seq")
                        .or_else(|| p.get("place_seq"))
                        .and_then(Value::as_u64)
                        .unwrap_or(u64::MAX);
                    let key = (gen_idx, seq);
                    let loc = p.get("loc").and_then(decode_loc);
                    let info = findings.entry(layer).or_insert_with(|| Summary {
                        first_key: key,
                        first_cell: cell_name.clone(),
                        first_loc: loc.clone(),
                        nets: BTreeSet::new(),
                        pins: BTreeSet::new(),
                        net_count: 0,
                        pin_count: 0,
                    });
                    if key < info.first_key || (key == info.first_key && info.first_loc.is_none()) {
                        info.first_key = key;
                        info.first_cell = cell_name.clone();
                        if loc.is_some() {
                            info.first_loc = loc;
                        }
                    }
                    info.pins.insert(pin_name.to_owned());
                    info.pin_count += 1;
                }
            }
        }
    }

    let format_names = |prefix: &str, names: &BTreeSet<String>| {
        const LIMIT: usize = 3;
        let shown =
            names.iter().take(LIMIT).map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
        if names.len() > LIMIT {
            format!("{prefix} {shown} (+{} more)", names.len() - LIMIT)
        } else {
            format!("{prefix} {shown}")
        }
    };

    let mut warnings = Vec::new();
    for (layer, info) in findings {
        let layer_str = format!("layer({}, {})", layer.0, layer.1);
        let mut details = Vec::new();
        if !info.nets.is_empty() {
            details
                .push(format_names(if info.nets.len() == 1 { "net" } else { "nets" }, &info.nets));
        }
        if !info.pins.is_empty() {
            details
                .push(format_names(if info.pins.len() == 1 { "pin" } else { "pins" }, &info.pins));
        }
        let message = format!(
            "{layer_str} carries electrical declarations ({}) in cell '{}' but is not defined in connectivity rules (neither a conductor layer nor mapped in pin_map)",
            details.join("; "),
            info.first_cell
        );
        let mut diag =
            Diagnostic::warning(laylark_diag::OtherCode::UNMODELED_CONNECTIVITY_LAYER, message)
                .with_extra("layer", layer_str)
                .with_extra("net_count", &Num::from(info.net_count))
                .with_extra("pin_count", &Num::from(info.pin_count));
        if let Some(loc) = info.first_loc {
            diag = diag.at(loc);
        }
        warnings.push(diag);
    }
    warnings
}

#[cfg(test)]
mod default_limits_tests {
    use super::Limits;

    #[test]
    fn default_max_check_work_is_500_million() {
        assert_eq!(Limits::default().geometry.work, 500_000_000);
    }
}
