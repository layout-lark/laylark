//! Host capabilities are separate from logical module identities (§4).
use crate::{EvalError, Limits, Result, SingleCell, error};
use laylark_diag::{Context, ErrorCode, PreflightStage, RootId, VPath, codes};
use laylark_host::{Entry, Host};
use laylark_syntax::{FragmentBuilder, LoadPath};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub roots: BTreeMap<String, MountedRoot>,
    pub entry_root: String,
    pub entry_file: String,
    pub entry_name: Option<String>,
    pub load_overrides: Vec<LoadOverride>,
    pub netlist_map: BTreeMap<String, NetlistOverride>,
    pub limits: Limits,
    pub extra_builtins: bool,
    pub production: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum MountKind {
    #[default]
    Module,
    Data,
}
impl MountKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "module" => Some(Self::Module),
            "data" => Some(Self::Data),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Data => "data",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum MountMaturity {
    #[default]
    Release,
    Placeholder,
}
impl MountMaturity {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "release" => Some(Self::Release),
            "placeholder" => Some(Self::Placeholder),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Placeholder => "placeholder",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum MountVisibility {
    #[default]
    Public,
    Private,
}
impl MountVisibility {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "public" => Some(Self::Public),
            "private" => Some(Self::Private),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum AllowOverrides {
    #[default]
    All,
    Slots,
    None,
}
impl AllowOverrides {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "all" => Some(Self::All),
            "slots" => Some(Self::Slots),
            "none" => Some(Self::None),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Slots => "slots",
            Self::None => "none",
        }
    }
}

impl Config {
    /// A single file implicitly mounts its parent as "workspace".
    pub fn new(path: VPath) -> Self {
        let root = path.parent().unwrap_or_else(|| path.clone());
        Self {
            roots: [("workspace".into(), MountedRoot::new(root))].into(),
            entry_root: "workspace".into(),
            entry_file: path.file_name().unwrap_or_default().into(),
            ..Self::default()
        }
    }

    pub fn entry_path(&self) -> Option<VPath> {
        self.roots.get(&self.entry_root)?.host_root.join(&module(&self.entry_file, false)?).ok()
    }
}

#[derive(Clone, Debug)]
pub struct MountedRoot {
    pub host_root: VPath,
    pub label: Option<String>,
    pub kind: MountKind,
    pub maturity: MountMaturity,
    pub visibility: MountVisibility,
    pub allow_overrides: AllowOverrides,
    pub mounts: BTreeMap<String, String>,
    pub gds_names: Vec<GdsName>,
}
impl MountedRoot {
    pub fn new(host_root: VPath) -> Self {
        Self {
            host_root,
            label: None,
            kind: MountKind::Module,
            maturity: MountMaturity::Release,
            visibility: MountVisibility::Public,
            allow_overrides: AllowOverrides::All,
            mounts: BTreeMap::new(),
            gds_names: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct GdsName {
    pub pattern: String,
    pub template: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct LoadOverride {
    pub caller_root: String,
    pub caller_file: Option<String>,
    pub from_path: String,
    pub from_symbol: String,
    pub to_root: String,
    pub to_path: String,
    pub to_symbol: String,
}

#[derive(Clone, Debug, Default)]
pub struct NetlistOverride {
    pub path: String,
    pub format: Option<String>,
    pub section: Option<String>,
    pub roots: Option<Vec<VPath>>,
    pub md5: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Tech {
    pub root: String,
    pub file: String,
    pub class: String,
}

#[derive(Clone, Debug, Default)]
pub struct NetlistBinding {
    pub netlist: String,
    pub subckt: String,
    pub netmap: Option<BTreeMap<String, String>>,
    pub devmap: Option<BTreeMap<String, String>>,
}

pub(crate) type ModuleId = (String, String);
pub(crate) type Target = (ModuleId, String);
type Key = (String, Option<String>, String, String);
pub(crate) type Overrides = BTreeMap<Key, Target>;

/// A conservative superset of each closure, shared by all keys in a run.
/// No cache survives the run. Include the complete static routing tables as
/// well as observed edges since waiver paths need not be imported at all.
#[derive(Clone, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Dependencies {
    pub version: &'static str,
    pub files: BTreeMap<ModuleId, laylark_host::Blob>,
    pub edges: Overrides,
    pub overrides: Overrides,
    pub mounts: BTreeMap<String, BTreeMap<String, String>>,
    pub names: BTreeMap<String, Vec<GdsName>>,
    pub netlists: BTreeMap<String, [u8; 16]>,
}

pub(crate) fn pointer(s: &str) -> String {
    // Source declaration errors also use these tokens outside precheck.
    display_name(s).replace('~', "~0").replace('/', "~1")
}

// Configuration metadata can come from a different OS, including on WASM.
pub(crate) fn host_absolute(value: &str) -> bool {
    let value = value.trim_start();
    value.starts_with(['/', '\\'])
        || matches!(value.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

pub(crate) fn display_name(value: &str) -> &str {
    if host_absolute(value) { "[redacted]" } else { value }
}

pub(crate) fn precheck(
    code: ErrorCode,
    path: impl AsRef<str>,
    reason: impl Into<String>,
) -> EvalError {
    let stage =
        if code == codes::E14_1 { PreflightStage::NetlistMap } else { PreflightStage::Assembly };
    // Only a token can be a host path. Decode slashes for the prefix check
    // and keep the original RFC 6901 spelling of every other token.
    let path = path.as_ref();
    let json_pointer = path
        .split('/')
        .map(|token| if host_absolute(&token.replace("~1", "/")) { "[redacted]" } else { token })
        .collect::<Vec<_>>()
        .join("/");
    let mut d = laylark_diag::Diagnostic::error(code, reason);
    if json_pointer != path {
        // SchemaError's Display includes the same pointer in the message.
        d.message = d.message.replace(path, &json_pointer);
    }
    d.context = Some(Context::ConfigPreflight { stage, json_pointer });
    EvalError::Diagnostic(Box::new(d))
}

pub(crate) fn id(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub(crate) fn symbol(s: &str, public: bool) -> bool {
    (!public || !s.starts_with('_')) && FragmentBuilder::default().name(s).is_ok()
}
pub(crate) fn relative(s: &str) -> bool {
    !s.contains(['\\', '\0'])
        && s.split('/').all(|p| {
            !matches!(p, "" | ".." | ".git")
                && !matches!(p.as_bytes(),[letter,b':',..] if letter.is_ascii_alphabetic())
        })
}
pub(crate) fn module(s: &str, public: bool) -> Option<String> {
    if !s.ends_with(".lyk") || !relative(s) || (public && s.split('/').any(|p| p.starts_with('_')))
    {
        return None;
    }
    Some(s.split('/').filter(|p| *p != ".").collect::<Vec<_>>().join("/"))
}
pub(crate) fn canonical(path: &str, caller: &str) -> Option<String> {
    let parsed = LoadPath::parse(path)?;
    if parsed
        .relative
        .split('/')
        .any(|p| matches!(p.as_bytes(),[letter,b':',..] if letter.is_ascii_alphabetic()))
    {
        return None;
    }
    parsed.canonical_from_path(&VPath::new(RootId(0), caller).ok()?)
}

pub(crate) fn directory(host: &dyn Host, path: &VPath) -> Option<VPath> {
    match host.resolve_entry(path).ok()?? {
        (p, Entry::Dir) if !p.touches_git() && !path.touches_git() => Some(p),
        _ => None,
    }
}
/// Preserve the original spelling for reads. Each prefix lookup starts
/// from that spelling so the host selects a single overlay layer.
pub(crate) fn physical(host: &dyn Host, root: &VPath, file: &str) -> Option<(VPath, u64)> {
    let base = directory(host, root)?;
    let mut lookup = root.clone();
    let mut parts = file.split('/').peekable();
    while let Some(p) = parts.next() {
        lookup = lookup.join(p).ok()?;
        let (next, kind) = host.resolve_entry(&lookup).ok()??;
        if next.touches_git() || !next.starts_with(&base) {
            return None;
        }
        match (parts.peek(), kind) {
            (None, Entry::File { len }) if next != base => return Some((lookup, len)),
            (Some(_), Entry::Dir) => (),
            _ => return None,
        }
    }
    None
}

// Configuration storage is charged separately from its retained E.4 copy.
// Logical descriptors are fixed-width on both native and WASM targets.
fn charge_fields<'a>(
    budget: &mut crate::Budget<'_>,
    fields: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    let bytes =
        fields.into_iter().try_fold(64u64, |n, s| n.checked_add(32)?.checked_add(s.len() as u64));
    budget.reserve(bytes.ok_or_else(|| crate::limit("memory"))?)
}
pub(crate) fn charge_netlists(
    budget: &mut crate::Budget<'_>,
    map: &BTreeMap<String, NetlistOverride>,
) -> Result<()> {
    for (name, s) in map {
        charge_fields(
            budget,
            [
                name.as_str(),
                &s.path,
                s.format.as_deref().unwrap_or_default(),
                s.section.as_deref().unwrap_or_default(),
                s.md5.as_deref().unwrap_or_default(),
            ]
            .into_iter()
            .chain(s.roots.iter().flatten().map(VPath::rel)),
        )?;
    }
    Ok(())
}

impl Config {
    pub(crate) fn charge_overrides(&self, budget: &mut crate::Budget<'_>) -> Result<()> {
        for r in &self.load_overrides {
            charge_fields(
                budget,
                [
                    r.caller_root.as_str(),
                    r.caller_file.as_deref().unwrap_or_default(),
                    &r.from_path,
                    &r.from_symbol,
                    &r.to_root,
                    &r.to_path,
                    &r.to_symbol,
                ],
            )?;
        }
        Ok(())
    }

    pub(crate) fn preflight(
        &self,
        host: &dyn Host,
        single: Option<&SingleCell>,
    ) -> Result<(Dependencies, ModuleId, Option<ModuleId>)> {
        let bad = |p: String, reason| precheck(codes::E4_10, p, reason);
        if self.roots.is_empty() {
            return Err(bad("/roots".into(), "expected at least one mounted root"));
        }
        let mut deps = Dependencies { version: "0.2", ..Default::default() };
        for (name, root) in &self.roots {
            let at = format!("/roots/{}", pointer(name));
            if !id(name) {
                return Err(bad(at, "invalid root identifier"));
            }
            if directory(host, &root.host_root).is_none() {
                return Err(bad(format!("{at}/path"), "expected an accessible mounted directory"));
            }
            for (slot, target) in &root.mounts {
                if !id(slot) || !self.roots.contains_key(target) {
                    return Err(bad(
                        format!("{at}/mounts/{}", pointer(slot)),
                        "invalid slot or unknown target root",
                    ));
                }
            }
            let mut patterns = BTreeSet::new();
            for (i, g) in root.gds_names.iter().enumerate() {
                if g.pattern.is_empty() || !patterns.insert(&g.pattern) {
                    return Err(bad(
                        format!("{at}/gds_names/{i}/pattern"),
                        "expected a unique, nonempty pattern",
                    ));
                }
            }
            deps.names.insert(name.clone(), root.gds_names.clone());
            deps.mounts.insert(name.clone(), root.mounts.clone());
        }
        for (name, root) in &self.roots {
            for (i, g) in root.gds_names.iter().enumerate() {
                crate::engine::domain::fill(&g.template, "").map_err(|_| {
                    precheck(
                        codes::E11_5,
                        format!("/roots/{name}/gds_names/{i}/template"),
                        "invalid GDS name template or unmatched brace",
                    )
                })?;
            }
        }
        for (i, r) in self.load_overrides.iter().enumerate() {
            let err = |field: &str, reason| bad(format!("/load_overrides/{i}/{field}"), reason);
            if !self.roots.contains_key(&r.caller_root) {
                return Err(err("caller_root", "unknown caller root"));
            }
            if !self.roots.contains_key(&r.to_root) {
                return Err(err("to_root", "unknown target root"));
            }
            let file = r
                .caller_file
                .as_ref()
                .map(|s| {
                    module(s, false).ok_or_else(|| err("caller_file", "invalid caller module path"))
                })
                .transpose()?;
            let from = canonical(&r.from_path, "_.lyk")
                .ok_or_else(|| err("from_path", "invalid load path"))?;
            let to = module(&r.to_path, true)
                .ok_or_else(|| err("to_path", "invalid or private target module path"))?;
            if !symbol(&r.from_symbol, true) {
                return Err(err("from_symbol", "expected a public identifier"));
            }
            if !symbol(&r.to_symbol, true) {
                return Err(err("to_symbol", "expected a public identifier"));
            }
            let caller_cfg = &self.roots[&r.caller_root];
            let to_cfg = &self.roots[&r.to_root];
            match caller_cfg.allow_overrides {
                AllowOverrides::None => {
                    return Err(bad(
                        format!("/load_overrides/{i}/caller_root"),
                        &format!(
                            "unauthorized load_override: root '{}' forbids load_overrides (allow_overrides = \"none\")",
                            r.caller_root
                        ),
                    ));
                }
                AllowOverrides::Slots => {
                    let slot = from
                        .strip_prefix('@')
                        .and_then(|s| s.split_once('/'))
                        .map(|(slot, _)| slot);
                    if !slot.is_some_and(|s| caller_cfg.mounts.contains_key(s)) {
                        return Err(bad(
                            format!("/load_overrides/{i}/from_path"),
                            &format!(
                                "unauthorized load_override: root '{}' only allows overrides on declared @slot mounts (allow_overrides = \"slots\")",
                                r.caller_root
                            ),
                        ));
                    }
                }
                AllowOverrides::All => {}
            }
            let origin_root = if from.starts_with("./") {
                Some(r.caller_root.as_str())
            } else {
                from.strip_prefix('@')
                    .and_then(|s| s.split_once('/'))
                    .and_then(|(slot, _)| caller_cfg.mounts.get(slot))
                    .map(String::as_str)
            };
            if (caller_cfg.kind == MountKind::Data
                || origin_root.is_some_and(|orig| self.roots[orig].kind == MountKind::Data))
                && to_cfg.kind != MountKind::Data
            {
                return Err(bad(
                    format!("/load_overrides/{i}/to_root"),
                    &format!(
                        "load_override cannot redirect a pure-data import into executable module root '{}'",
                        r.to_root
                    ),
                ));
            }
            let key = (r.caller_root.clone(), file, from, r.from_symbol.clone());
            let target = ((r.to_root.clone(), to), r.to_symbol.clone());
            if deps.overrides.insert(key, target).is_some() {
                return Err(bad(
                    format!("/load_overrides/{i}"),
                    "duplicate normalized load override",
                ));
            }
        }
        let locate = |root: &str, file: &str, prefix: &str, public: bool| -> Result<ModuleId> {
            let mounted = self
                .roots
                .get(root)
                .ok_or_else(|| bad(format!("{prefix}root"), "unknown mounted root"))?;
            let rel = module(file, public)
                .ok_or_else(|| bad(format!("{prefix}file"), "invalid or private .lyk path"))?;
            physical(host, &mounted.host_root, &rel).ok_or_else(|| {
                bad(
                    format!("{prefix}file"),
                    "module missing, not a regular file or outside its mounted root",
                )
            })?;
            Ok((root.into(), rel))
        };
        if let Some(s) = single {
            for (field, set) in [
                ("entry_root", !self.entry_root.is_empty()),
                ("entry_file", !self.entry_file.is_empty()),
                ("entry_name", self.entry_name.is_some()),
            ] {
                if set {
                    return Err(bad(
                        format!("/{field}"),
                        "ordinary and single-cell entries are mutually exclusive",
                    ));
                }
            }
            let cell = locate(&s.root, &s.file, "/single_cell/", false)?;
            if self.roots[&s.root].kind == MountKind::Data {
                return Err(bad(
                    "/single_cell/root".into(),
                    &format!("data root '{}' cannot be selected as single_cell root", s.root),
                ));
            }
            if !symbol(&s.cell, false) {
                return Err(bad("/single_cell/cell".into(), "invalid cell identifier"));
            }
            let cross = s.root != s.tech.root;
            let tech = locate(&s.tech.root, &s.tech.file, "/single_cell/tech/", cross)?;
            if self.roots[&s.tech.root].kind == MountKind::Data {
                return Err(bad(
                    "/single_cell/tech/root".into(),
                    &format!("data root '{}' cannot be selected as technology root", s.tech.root),
                ));
            }
            if !symbol(&s.tech.class, cross) {
                return Err(bad(
                    "/single_cell/tech/class".into(),
                    "invalid or private technology class identifier",
                ));
            }
            if let Some(b) = &s.netlist_binding {
                for (field, v) in [("netlist", &b.netlist), ("subckt", &b.subckt)] {
                    if v.is_empty() {
                        return Err(bad(
                            format!("/single_cell/netlist_binding/{field}"),
                            "expected a nonempty string",
                        ));
                    }
                }
            }
            if s.dbu <= laylark_num::Num::ZERO {
                return Err(precheck(
                    codes::E5_4,
                    "/single_cell/dbu",
                    "expected a positive database unit",
                ));
            }
            if !s.grid.is_positive() || !s.grid.div(&s.dbu).is_ok_and(|n| n.is_integer()) {
                return Err(precheck(
                    codes::E5_4,
                    "/single_cell/grid",
                    "grid must be a positive integer multiple of dbu",
                ));
            }
            Ok((deps, cell, Some(tech)))
        } else {
            let entry = locate(&self.entry_root, &self.entry_file, "/entry_", false)?;
            if self.roots[&self.entry_root].kind == MountKind::Data {
                return Err(bad(
                    "/entry_root".into(),
                    &format!("data root '{}' cannot be selected as entry_root", self.entry_root),
                ));
            }
            if self.entry_name.as_ref().is_some_and(|s| !symbol(s, false)) {
                return Err(bad("/entry_name".into(), "invalid entry identifier"));
            }
            Ok((deps, entry, None))
        }
    }
}
impl Dependencies {
    pub(crate) fn active_overrides(&self) -> BTreeSet<LoadOverride> {
        let mut out = BTreeSet::new();
        for ((ov_root, ov_file, ov_path, ov_sym), ((to_root, to_path), to_sym)) in &self.overrides {
            let fired = self.edges.iter().any(|((e_root, e_file, e_path, e_sym), e_target)| {
                if e_root != ov_root
                    || e_path != ov_path
                    || e_sym != ov_sym
                    || e_target.0.0 != *to_root
                    || e_target.0.1 != *to_path
                    || e_target.1 != *to_sym
                {
                    return false;
                }
                match ov_file {
                    Some(f) => e_file.as_deref() == Some(f.as_str()),
                    None => !e_file.as_ref().is_some_and(|ef| {
                        self.overrides.contains_key(&(
                            e_root.clone(),
                            Some(ef.clone()),
                            e_path.clone(),
                            e_sym.clone(),
                        ))
                    }),
                }
            });
            if fired {
                out.insert(LoadOverride {
                    caller_root: ov_root.clone(),
                    caller_file: ov_file.clone(),
                    from_path: ov_path.clone(),
                    from_symbol: ov_sym.clone(),
                    to_root: to_root.clone(),
                    to_path: to_path.clone(),
                    to_symbol: to_sym.clone(),
                });
            }
        }
        out
    }

    pub(crate) fn resolve(&self, root: &str, file: &str, path: &str, name: &str) -> Result<Target> {
        let mut key = (root.to_owned(), None, path.into(), name.into());
        for caller in [Some(file.to_owned()), None] {
            key.1 = caller;
            if let Some(t) = self.overrides.get(&key) {
                return Ok(t.clone());
            }
        }
        if let Some(rel) = path.strip_prefix("./") {
            return Ok(((root.into(), rel.into()), name.into()));
        }
        let parsed =
            LoadPath::parse(path).ok_or_else(|| error(codes::E4_1, "invalid load path"))?;
        let slot = parsed.slot.ok_or_else(|| error(codes::E4_1, "missing slot"))?;
        let target = self.mounts[root]
            .get(slot)
            .ok_or_else(|| error(codes::E4_9, format!("unmounted slot {slot}")))?;
        if parsed.crosses_private_path() {
            return Err(error(codes::E4_2, "private module"));
        }
        Ok(((target.clone(), parsed.relative.into()), name.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_host::{MemHost, RootKind};

    #[test]
    fn precheck_redacts_each_path_token_before_reporting_a_duplicate_key() {
        let e = laylark_evidence::SchemaError::DuplicateKey(
            "/roots/~1private~1fab/mounts/~01~0~1/D:~1secret".into(),
        );
        let EvalError::Diagnostic(d) = precheck(codes::E4_10, e.json_pointer(), e.to_string())
        else {
            panic!("expected a preflight diagnostic")
        };
        let Some(Context::ConfigPreflight { json_pointer, .. }) = d.context else {
            panic!("missing preflight context")
        };
        assert_eq!(json_pointer, "/roots/[redacted]/mounts/~01~0~1/[redacted]");
        assert_eq!(d.message, format!("duplicate object key at {json_pointer}"));
        assert!(d.extra.is_empty());
    }

    #[test]
    fn dependencies_are_label_free_and_include_ordered_names() {
        let mut h = MemHost::new();
        let file = VPath::new(h.add_root(RootKind::Workspace, ""), "m.lyk").unwrap();
        h.insert_file(&file, crate::PRELUDE).unwrap();
        let mut config = Config::new(file);
        let deps = |cfg: &Config| cfg.preflight(&h, None).unwrap().0;
        let original = deps(&config);
        config.roots.get_mut("workspace").unwrap().label = Some("new label".into());
        assert!(original == deps(&config));
        config.roots.get_mut("workspace").unwrap().gds_names = vec![
            GdsName { pattern: "*".into(), template: "a".into() },
            GdsName { pattern: "x*".into(), template: "b".into() },
        ];
        let ordered = deps(&config);
        assert!(original != ordered);
        config.roots.get_mut("workspace").unwrap().gds_names.reverse();
        assert!(ordered != deps(&config));
    }
}
