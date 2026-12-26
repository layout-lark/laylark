//! Pure, snapshot-based GDS import. See I-12 for the transactional output contract.
#![forbid(unsafe_code)]

mod element;
mod memory;
mod names;
mod verify;
pub use memory::{Environment, Files, RootSnapshot};
pub use names::{LayerDraft, TechClass, draft_layer_names};
pub use verify::{Verification, import_verified, verify_package};
mod emit;
mod manifest;
mod plan;
mod readable;
use laylark_evidence::{EvidenceError, Md5State};
use laylark_gds::{
    ByteRange, GdsError,
    reader::{Event, Input, ReadLimits, Reader, Scope},
    record::{Record, RecordKind as K},
};
use laylark_num::Num;
use laylark_syntax::{BuildError, BuildLimits, ModuleBuilder, PrintOptions};
use std::collections::{BTreeMap, BTreeSet};

pub type Layer = (u16, u16);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    L0,
    L1,
    L2,
}

/// Local or mounted module exporting both classes. The caller verifies
/// the implementation's DBU, layer values and identity map before import.
#[derive(Clone, Copy, Debug)]
pub struct Technology<'a> {
    /// A workspace load path or `@slot/path.lyk`.
    pub module: &'a str,
    pub interface: &'a str,
    pub implementation: &'a str,
}
#[derive(Debug)]
pub struct Options<'a> {
    pub level: Level,
    pub technology: Option<Technology<'a>>,
    pub forbid_raw_layers: bool,
    pub source_path: &'a str,
    pub reference_threshold: u64,
    /// Preserve AREFs whose exact pitch is off GRID by referencing their enclosing structure.
    pub reference_fractional_arrays: bool,
    pub layer_names: BTreeMap<Layer, String>,
    pub read: ReadLimits,
    pub build: BuildLimits,
    pub print: PrintOptions,
}
impl Options<'_> {
    fn bound(&self, ld: Layer) -> bool {
        self.technology.is_some() && self.layer_names.contains_key(&ld)
    }
}
impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            level: Level::L1,
            technology: None,
            forbid_raw_layers: false,
            source_path: "source.gds",
            reference_threshold: 20_000,
            reference_fractional_arrays: false,
            layer_names: BTreeMap::new(),
            read: ReadLimits {
                max_bytes: 1 << 34,
                max_records: 100_000_000,
                max_structures: 1_000_000,
                max_record_bytes: 65534,
                max_reference_depth: 100_000,
            },
            build: BuildLimits::default(),
            print: PrintOptions::default(),
        }
    }
}
#[derive(Debug)]
pub enum Error {
    Gds(GdsError),
    Build(BuildError),
    Evidence(EvidenceError),
    NoRoot,
    MissingTarget,
    Cycle,
    InvalidOption,
    Snapshot,
    Evaluation(laylark_eval::EvalError),
    InvalidInterface,
    RawLayers(Vec<Layer>),
    Syntax,
    Geometry(laylark_geom::GeomError),
    UnaddressableRoot,
    Limit,
    Sink,
    InvalidRecord,
    UnsupportedHeader(K),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gds(e) => write!(f, "{e}"),
            Self::Build(e) => write!(f, "{e}"),
            Self::Evidence(e) => write!(f, "{e}"),
            Self::NoRoot => f.write_str("E5-5: library has no top structure"),
            Self::MissingTarget => f.write_str("missing reference target"),
            Self::Cycle => f.write_str("cyclic structure references"),
            Self::RawLayers(pairs) => write!(f, "unbound or exposed layers: {pairs:?}"),
            Self::Syntax => f.write_str("generated module failed syntax validation"),
            Self::Geometry(e) => write!(f, "rectangle validation: {e:?}"),
            Self::Snapshot => f.write_str("invalid or conflicting snapshot path"),
            Self::Evaluation(e) => f.write_str(&memory::eval_message(e)),
            Self::InvalidInterface => {
                f.write_str("technology interface and implementation must each select one class")
            }
            Self::InvalidOption => f.write_str("invalid import path or layer mapping"),
            Self::UnaddressableRoot => f.write_str("cannot select a binary root by UTF-8 name"),
            Self::Limit => f.write_str("import resource limit"),
            Self::Sink => f.write_str("output staging failed"),
            Self::UnsupportedHeader(kind) => write!(f, "E5-4: embedded NUL in {kind:?} slot"),
            Self::InvalidRecord => f.write_str("inconsistent validated GDS record"),
        }
    }
}
impl std::error::Error for Error {}
impl From<GdsError> for Error {
    fn from(e: GdsError) -> Self {
        Self::Gds(e)
    }
}
impl From<BuildError> for Error {
    fn from(e: BuildError) -> Self {
        match e {
            BuildError::Limit(_) => Self::Limit,
            _ => Self::Build(e),
        }
    }
}
impl From<EvidenceError> for Error {
    fn from(e: EvidenceError) -> Self {
        Self::Evidence(e)
    }
}
impl From<std::fmt::Error> for Error {
    fn from(_: std::fmt::Error) -> Self {
        Self::Limit
    }
}
pub type Result<T = ()> = std::result::Result<T, Error>;

#[derive(Debug, Default)]
pub struct Summary {
    pub elements: u64,
    pub peak_cell_elements: u64,
    pub referenced: u64,
    pub legacy_headers: u64,
    pub raw_layers: u64,
    pub raw_files: Vec<String>,
    pub unmapped: Vec<Layer>,
    pub warnings: Vec<&'static str>,
}

fn push<T>(v: &mut Vec<T>, item: T) -> Result {
    v.try_reserve(1).map_err(|_| Error::Limit)?;
    v.push(item);
    Ok(())
}
fn inc(n: &mut u64) -> Result {
    *n = n.checked_add(1).ok_or(Error::Limit)?;
    Ok(())
}
fn short(b: &[u8]) -> Result<u16> {
    Ok(u16::from_be_bytes(b.try_into().map_err(|_| Error::InvalidRecord)?))
}
fn logical(b: &[u8]) -> &[u8] {
    b.strip_suffix(&[0]).unwrap_or(b)
}
fn payload<'a>(input: &'a [u8], r: Record<'_>) -> Result<&'a [u8]> {
    let start = usize::try_from(r.offset())
        .map_err(|_| Error::Limit)?
        .checked_add(4)
        .ok_or(Error::Limit)?;
    input.get(start..).and_then(|v| v.get(..r.payload().len())).ok_or(Error::InvalidRecord)
}

struct Cell<'a> {
    name: &'a [u8],
    range: ByteRange,
    children: BTreeSet<&'a [u8]>,
    count: u64,
    reason: Option<&'static str>,
    root: bool,
    fractional: bool,
}
struct Plan<'a> {
    technology_path: Option<String>,
    cells: Vec<Cell<'a>>,
    ids: BTreeMap<&'a [u8], usize>,
    layers: BTreeMap<Layer, String>,
    headers: Vec<(K, &'a [u8])>,
    lib: &'a [u8],
    units: [u8; 16],
    dbu: Num,
    md5: String,
    summary: Summary,
}

// Parse the actual bounded printer output, including all loop indentation.
fn render(m: ModuleBuilder, o: &Options<'_>) -> Result<(String, bool)> {
    let mut raw = false;
    let limits = laylark_syntax::Limits::DEFAULT;
    let mut print = o.print;
    print.max_bytes = print.max_bytes.min(limits.source_bytes);
    let mut text = String::new();
    laylark_syntax::write_module(&m.finish(), &print, |chunk| {
        text.try_reserve(chunk.len()).map_err(|_| ())?;
        text.push_str(chunk);
        Ok::<_, ()>(())
    })
    .map_err(|_| Error::Limit)?;
    let path = laylark_diag::VPath::new(laylark_diag::RootId(0), "generated.lyk")
        .map_err(|_| Error::InvalidOption)?;
    let src = laylark_syntax::Source::new(path, std::sync::Arc::from(text.as_bytes()));
    let parsed = laylark_syntax::parse_v2(src, &Default::default());
    if let Some(d) = parsed.diagnostic {
        return Err(if d.kind == laylark_diag::Kind::ResourceAbort {
            Error::Limit
        } else {
            Error::Syntax
        });
    }
    let cst = parsed.cst.ok_or(Error::Syntax)?;
    let mut exposed = BTreeSet::new();
    let mut constructor = false;
    for token in cst.tokens().iter().filter(|t| !t.kind.is_trivia()) {
        if constructor && token.kind == laylark_syntax::TokenKind::LParen {
            raw = true;
        }
        constructor = false;
        if token.kind != laylark_syntax::TokenKind::Name {
            continue;
        }
        let s = std::str::from_utf8(cst.source().slice(token.span).ok_or(Error::Syntax)?)
            .map_err(|_| Error::Syntax)?;
        constructor = matches!(s, "layer" | "gds" | "layer_map");
        if let Some(ld) = raw_name(s) {
            raw = true;
            exposed.insert(ld);
        }
    }
    if raw && o.forbid_raw_layers {
        return Err(Error::RawLayers(exposed.into_iter().collect()));
    }
    Ok((text, raw))
}

fn raw_name(name: &str) -> Option<Layer> {
    let (l, d) = name.strip_prefix('L')?.split_once('_')?;
    Some((l.parse().ok()?, d.parse().ok()?))
}

/// Stage each file in the caller's sink. Publish only after the entire call succeeds.
pub fn import_gds(
    input: &[u8],
    options: &Options<'_>,
    sink: impl FnMut(&str, &str) -> Result,
) -> Result<Summary> {
    import_with_builder(input, options, ModuleBuilder::new_v2, sink)
}

/// Use a caller-selected I-09 builder factory for all Laylark 0.2 modules.
/// The factory must return a fresh empty module using the supplied limits.
pub fn import_with_builder(
    input: &[u8],
    options: &Options<'_>,
    builder: fn(BuildLimits) -> ModuleBuilder,
    sink: impl FnMut(&str, &str) -> Result,
) -> Result<Summary> {
    translate(input, options, builder, false, sink)
}

fn translate(
    input: &[u8],
    options: &Options<'_>,
    builder: fn(BuildLimits) -> ModuleBuilder,
    verify: bool,
    mut sink: impl FnMut(&str, &str) -> Result,
) -> Result<Summary> {
    let mut plan = plan::scan(input, options, builder)?;
    let mut raw_files = Vec::new();
    let mut emit = |path: &str, m: ModuleBuilder| -> Result {
        let (text, raw) = render(m, options)?;
        if raw {
            push(&mut raw_files, path.to_owned())?;
        }
        sink(path, &text)
    };
    if options.technology.is_none() {
        emit("tech.lyk", emit::tech(builder(options.build), &plan)?)?;
    }
    if plan.summary.raw_layers > 0 {
        emit("layers.lyk", emit::layers(builder(options.build), &plan, options)?)?;
    }
    for (i, c) in plan.cells.iter().enumerate() {
        if c.reason.is_none() {
            emit(
                &format!("cell_{i}.lyk"),
                emit::cell(builder(options.build), &plan, c, i, input, options)?,
            )?;
        }
    }
    emit("main.lyk", emit::entry(builder(options.build), &plan, options)?)?;
    plan.summary.raw_files = raw_files;
    sink("import-manifest.json", &manifest::json(&plan, options, verify)?)?;
    Ok(plan.summary)
}
#[cfg(test)]
mod tests;
