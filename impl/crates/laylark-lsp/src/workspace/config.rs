//! Decode only the assembly portion of E.5. I-10 validates the entire
//! typed mount and override tables before it executes the active document.
use super::{Document, Workspace};
use crate::json::{self, Json};
use laylark_diag::{Context, Diagnostic, PreflightStage, RootId, VPath, codes};
use laylark_eval::{Config, EvalError, GdsName, LoadOverride, MountedRoot, Project};
use laylark_host::{Entry, Host, Root, RootKind};
use laylark_syntax::LoadPath;
use std::collections::BTreeMap;

type Key = (RootId, Option<String>, String, String);

type Result<T> = std::result::Result<T, Box<Diagnostic>>;

#[derive(Default)]
pub(super) struct Assembly {
    // Indexed by the logical RootId used by the syntax and evaluation layers.
    pub roots: Vec<Root>,
    pub dirs: Vec<Directory>,
    pub config: Config,
    overrides: BTreeMap<Key, (VPath, String)>,
    locators: Vec<(VPath, &'static str)>,
}

// Keep the mount's URI prefix for lexical ownership, independently of
// the canonical host directory that bounds all physical lookups.
pub(super) struct Directory {
    prefix: String,
    pub physical: VPath,
}

fn invalid(pointer: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(codes::E4_10, "invalid or inaccessible workspace configuration")
            .with_context(Context::ConfigPreflight {
                stage: PreflightStage::Assembly,
                json_pointer: pointer.into(),
            }),
    )
}

fn fields<'a>(value: &'a Json, allowed: &[&str], at: &str) -> Result<&'a [(String, Json)]> {
    let Json::Object(items) = value else { return Err(invalid(at)) };
    if !allowed.is_empty() && items.iter().any(|(k, _)| !allowed.contains(&k.as_str())) {
        return Err(invalid(at));
    }
    Ok(items)
}

fn string(value: &Json, key: &str, at: &str) -> Result<String> {
    value
        .get(key)
        .and_then(Json::text)
        .map(str::to_owned)
        .ok_or_else(|| invalid(&format!("{at}/{key}")))
}

fn optional(value: &Json, key: &str, at: &str) -> Result<Option<String>> {
    match value.get(key) {
        None | Some(Json::Null) => Ok(None),
        _ => string(value, key, at).map(Some),
    }
}

// §4.2.3(5) checks the declaration shape before module execution.
// The netlist and device names themselves belong to later entry evaluation.
fn validate_netlist_binding(cell: &Json) -> Result<()> {
    let Some(value) = cell.get("netlist_binding").filter(|v| **v != Json::Null) else {
        return Ok(());
    };
    let at = "/single_cell/netlist_binding";
    fields(value, &["netlist", "subckt", "netmap", "devmap"], at)?;
    for key in ["netlist", "subckt"] {
        if value.get(key).and_then(Json::text).is_none_or(str::is_empty) {
            return Err(invalid(&format!("{at}/{key}")));
        }
    }
    for key in ["netmap", "devmap"] {
        if let Some(table) = value.get(key).filter(|v| **v != Json::Null) {
            let path = format!("{at}/{key}");
            if fields(table, &[], &path)?.iter().any(|(_, v)| v.text().is_none()) {
                return Err(invalid(&path));
            }
        }
    }
    Ok(())
}

fn mounted(value: &Json, root: RootId, at: &str) -> Result<MountedRoot> {
    fields(value, &["path", "label", "mounts", "gds_names"], at)?;
    let mut spec = MountedRoot::new(VPath::root_dir(root));
    spec.label = optional(value, "label", at)?;
    if let Some(table) = value.get("mounts").filter(|v| **v != Json::Null) {
        let at = format!("{at}/mounts");
        for (key, target) in fields(table, &[], &at)? {
            spec.mounts.insert(key.clone(), target.text().ok_or_else(|| invalid(&at))?.into());
        }
    }
    if let Some(names) = value.get("gds_names").filter(|v| **v != Json::Null) {
        let at = format!("{at}/gds_names");
        let Json::Array(names) = names else { return Err(invalid(&at)) };
        for (i, row) in names.iter().enumerate() {
            let at = format!("{at}/{i}");
            fields(row, &["pattern", "template"], &at)?;
            spec.gds_names.push(GdsName {
                pattern: string(row, "pattern", &at)?,
                template: string(row, "template", &at)?,
            });
        }
    }
    Ok(spec)
}

fn redirect(row: &Json, at: &str) -> Result<LoadOverride> {
    fields(
        row,
        &[
            "caller_root",
            "caller_file",
            "from_path",
            "from_symbol",
            "to_root",
            "to_path",
            "to_symbol",
        ],
        at,
    )?;
    Ok(LoadOverride {
        caller_root: string(row, "caller_root", at)?,
        caller_file: optional(row, "caller_file", at)?,
        from_path: string(row, "from_path", at)?,
        from_symbol: string(row, "from_symbol", at)?,
        to_root: string(row, "to_root", at)?,
        to_path: string(row, "to_path", at)?,
        to_symbol: string(row, "to_symbol", at)?,
    })
}

impl Workspace {
    // Resolve host directories relative to the configuration, within the
    // original grants. An editor-supplied configuration cannot grant access.
    fn directory(&self, path: &str) -> Option<Directory> {
        if path.is_empty() || path.starts_with("//") {
            return None;
        }
        let base = self.grants.get(&RootId(0))?;
        let windows = self.windows(RootId(0));
        let path = if windows { path.replace('\\', "/") } else { path.to_owned() };
        let mut parts = Vec::new();
        if !path.starts_with('/') && path.as_bytes().get(1) != Some(&b':') {
            parts.extend(base.split('/').filter(|s| !s.is_empty()));
        }
        for part in path.split('/') {
            match part {
                "" | "." => (),
                ".." => {
                    parts.pop()?;
                }
                ".git" => return None,
                s => parts.push(s),
            }
        }
        let mut dir = parts.join("/");
        if !dir.is_empty() {
            dir.push('/');
        }
        let p = self.granted(&dir).or_else(|| self.granted(dir.trim_end_matches('/')))?;
        // Include the last directory in Windows case folding when it
        // exists only as the parent of an unsaved module.
        let physical = self
            .host
            .canonical(&p)
            .ok()?
            .or_else(|| self.missing_path(&p.join("_.lyk").ok()?).ok()?.parent())?;
        Some(Directory { prefix: dir, physical })
    }

    pub(crate) fn is_config(&self, doc: &Document) -> bool {
        doc.paths.iter().any(|path| {
            path.root() == RootId(0)
                && (path.rel() == "eval-config.json"
                    || self.windows(path.root())
                        && path.rel().eq_ignore_ascii_case("eval-config.json"))
        })
    }

    pub(crate) fn refresh(&mut self, docs: &[Document]) {
        self.assembly = self.read_config(docs);
    }

    fn read_config(&self, docs: &[Document]) -> Result<Assembly> {
        let path = VPath::new(RootId(0), "eval-config.json").map_err(|_| invalid(""))?;
        let bytes = if let Some(doc) = docs.iter().find(|d| self.is_config(d)) {
            doc.blob.clone()
        } else {
            match self.host.resolve_entry(&path).map_err(|_| invalid(""))? {
                None if matches!(self.host.stat(&path), Ok(None)) => {
                    return Ok(Assembly::workspace(
                        self.grants.get(&RootId(0)).ok_or_else(|| invalid(""))?.clone(),
                    ));
                }
                Some((_, Entry::File { len })) if len <= crate::MAX_MESSAGE_BYTES => {
                    self.host.read(&path).ok().flatten().ok_or_else(|| invalid(""))?
                }
                _ => return Err(invalid("")),
            }
        };
        let doc = json::parse(&bytes, &mut 0).map_err(|_| invalid(""))?;
        fields(
            &doc,
            &[
                "schema",
                "schema_version",
                "roots",
                "entry_root",
                "entry_file",
                "entry_name",
                "load_overrides",
                "single_cell",
                "netlist_map",
                "gds_search_paths",
                "mode",
                "lenient",
                "resource_limits",
                "check_level",
                "check_tops",
                "extensions",
            ],
            "",
        )?;
        for (key, expected) in [("schema", "laylark.eval_config"), ("schema_version", "0.2")] {
            if doc.get(key).is_some_and(|v| v.text() != Some(expected)) {
                return Err(invalid(&format!("/{key}")));
            }
        }
        let mut a = Assembly::default();
        let roots = doc.get("roots").ok_or_else(|| invalid("/roots"))?;
        for (name, row) in fields(roots, &[], "/roots")? {
            let at = format!("/roots/{name}");
            let id = RootId(u32::try_from(a.roots.len()).map_err(|_| invalid("/roots"))?);
            let spec = mounted(row, id, &at)?;
            let dir = self
                .directory(&string(row, "path", &at)?)
                .ok_or_else(|| invalid(&format!("{at}/path")))?;
            a.dirs.push(dir);
            a.roots.push(Root::new(id, RootKind::Mounted, name));
            a.config.roots.insert(name.clone(), spec);
        }
        if a.roots.is_empty() {
            return Err(invalid("/roots"));
        }
        if let Some(rows) = doc.get("load_overrides") {
            let Json::Array(rows) = rows else { return Err(invalid("/load_overrides")) };
            for (i, row) in rows.iter().enumerate() {
                let rule = redirect(row, &format!("/load_overrides/{i}"))?;
                a.index(&rule);
                a.config.load_overrides.push(rule);
            }
        }
        // A roots-only editor configuration can still supply an entry name.
        a.config.entry_name = optional(&doc, "entry_name", "")?;
        if let Some(name) = &a.config.entry_name
            && laylark_syntax::FragmentBuilder::default().name(name).is_err()
        {
            return Err(invalid("/entry_name"));
        }
        if let Some(cell) = doc.get("single_cell").filter(|v| **v != Json::Null) {
            if doc.get("entry_root").is_some()
                || doc.get("entry_file").is_some()
                || a.config.entry_name.is_some()
            {
                return Err(invalid("/single_cell"));
            }
            validate_netlist_binding(cell)?;
            a.config.entry_root = string(cell, "root", "/single_cell")?;
            a.config.entry_file = string(cell, "file", "/single_cell")?;
            a.locators.push((
                a.config.entry_path().ok_or_else(|| invalid("/single_cell/file"))?,
                "/single_cell/file",
            ));
            let tech = cell.get("tech").ok_or_else(|| invalid("/single_cell/tech"))?;
            let root = string(tech, "root", "/single_cell/tech")?;
            let file = string(tech, "file", "/single_cell/tech")?;
            let class = string(tech, "class", "/single_cell/tech")?;
            for (name, at) in [
                (string(cell, "cell", "/single_cell")?, "/single_cell/cell"),
                (class.clone(), "/single_cell/tech/class"),
            ] {
                if laylark_syntax::FragmentBuilder::default().name(&name).is_err() {
                    return Err(invalid(at));
                }
            }
            if root != a.config.entry_root
                && (class.starts_with('_') || file.split('/').any(|p| p.starts_with('_')))
            {
                return Err(invalid("/single_cell/tech"));
            }
            let mut locator = Config::default();
            locator.roots.insert(
                root.clone(),
                a.config.roots.get(&root).ok_or_else(|| invalid("/single_cell/tech/root"))?.clone(),
            );
            locator.entry_root = root;
            locator.entry_file = file;
            a.locators.push((
                locator.entry_path().ok_or_else(|| invalid("/single_cell/tech/file"))?,
                "/single_cell/tech/file",
            ));
        } else if doc.get("entry_root").is_some() || doc.get("entry_file").is_some() {
            a.config.entry_root = string(&doc, "entry_root", "")?;
            a.config.entry_file = string(&doc, "entry_file", "")?;
            if !a.config.roots.contains_key(&a.config.entry_root) {
                return Err(invalid("/entry_root"));
            }
            a.locators.push((
                a.config.entry_path().ok_or_else(|| invalid("/entry_file"))?,
                "/entry_file",
            ));
        }
        Ok(a)
    }

    // Route each symbol once, before considering the original slot or
    // private path. I-10 preflights the assembly before exposing exports.
    pub(crate) fn target(
        &self,
        caller: &VPath,
        literal: &str,
        name: &str,
    ) -> Option<(VPath, String)> {
        let a = self.assembly.as_ref().ok()?;
        let parsed = LoadPath::parse(literal)?;
        let canonical = parsed.canonical_from_path(caller)?;
        let mut key = (caller.root(), Some(caller.rel().into()), canonical, name.into());
        let redirect = a.overrides.get(&key).or_else(|| {
            key.1 = None;
            a.overrides.get(&key)
        });
        if let Some(target) = redirect {
            return Some(target.clone());
        }
        let base = if let Some(slot) = parsed.slot {
            let root = &a.roots.get(caller.root().0 as usize)?.name;
            let target = a.config.roots.get(root)?.mounts.get(slot)?;
            if parsed.crosses_private_path() {
                return None;
            }
            a.config.roots.get(target)?.host_root.clone()
        } else {
            caller.parent()?
        };
        Some((base.resolve(parsed.relative).ok()?, key.3))
    }

    pub(crate) fn redirected_names<'a>(
        &'a self,
        caller: &'a VPath,
        raw: &str,
    ) -> impl Iterator<Item = &'a str> {
        let path = LoadPath::parse(raw).and_then(|p| p.canonical_from_path(caller));
        self.assembly
            .iter()
            .flat_map(|a| a.overrides.keys())
            .filter(move |(root, file, from, _)| {
                *root == caller.root()
                    && file.as_deref().is_none_or(|f| f == caller.rel())
                    && Some(from) == path.as_ref()
            })
            .map(|(_, _, _, name)| name.as_str())
    }

    pub(crate) fn owns(&self, doc: &Document) -> bool {
        self.assembly.as_ref().is_ok_and(|a| a.owner(doc).is_some())
    }

    pub(crate) fn locate(&self, doc: &mut Document) {
        if let Ok(a) = &self.assembly
            && let Some(logical) = a.owner(doc)
            && let Some(root) = a.roots.get(logical.root().0 as usize)
        {
            doc.root = root.name.clone();
            doc.source = laylark_syntax::Source::new(logical, doc.blob.clone());
        } else if let Some(path) = super::standalone_path(&doc.uri) {
            doc.root = "workspace".into();
            doc.source = laylark_syntax::Source::new(path, doc.blob.clone());
        }
    }
}

impl Assembly {
    // I-10 checks the active file as its entry. Also check any configured
    // locators against the same overlay, without executing those modules.
    fn check_locators(&self, host: &dyn Host) -> Result<()> {
        for (file, at) in &self.locators {
            let mut path = VPath::root_dir(file.root());
            for part in file.segments() {
                path = path.join(part).map_err(|_| invalid(at))?;
                let (real, entry) =
                    host.resolve_entry(&path).ok().flatten().ok_or_else(|| invalid(at))?;
                if real.touches_git() || (path == *file && real.is_root()) {
                    return Err(invalid(at));
                }
                if !matches!(
                    (path == *file, entry),
                    (true, Entry::File { .. }) | (false, Entry::Dir)
                ) {
                    return Err(invalid(at));
                }
            }
        }
        Ok(())
    }

    // Keep the original table intact for I-10 preflight, including any
    // duplicate or malformed rows. Navigation uses this normalized index.
    fn index(&mut self, r: &LoadOverride) -> Option<()> {
        let caller = &self.config.roots.get(&r.caller_root)?.host_root;
        let file = match &r.caller_file {
            Some(s) => Some(caller.resolve(s).ok()?.rel().into()),
            None => None,
        };
        let from =
            LoadPath::parse(&r.from_path)?.canonical_from_path(&caller.join("_.lyk").ok()?)?;
        let dest = self.config.roots.get(&r.to_root)?.host_root.resolve(&r.to_path).ok()?;
        self.overrides.insert(
            (caller.root(), file, from, r.from_symbol.clone()),
            (dest, r.to_symbol.clone()),
        );
        Some(())
    }

    fn workspace(prefix: String) -> Self {
        let id = RootId(0);
        let dir = VPath::root_dir(id);
        let mut config = Config::default();
        config.roots.insert("workspace".into(), MountedRoot::new(dir.clone()));
        Self {
            roots: vec![Root::new(id, RootKind::Workspace, "workspace")],
            dirs: vec![Directory { prefix, physical: dir }],
            config,
            ..Self::default()
        }
    }

    // Nested mounts choose the most specific directory. A configured entry
    // disambiguates a directory mounted under several logical names.
    pub(super) fn owner(&self, doc: &Document) -> Option<VPath> {
        let decoded = super::decode(&doc.uri)?;
        let (root, _, file) = self
            .roots
            .iter()
            .zip(&self.dirs)
            .filter(|(_, d)| doc.paths.iter().any(|p| p.root() == d.physical.root()))
            .filter_map(|(r, d)| {
                let file = super::relative(&d.prefix, &decoded)?;
                (!file.is_empty()).then_some((r, d, file))
            })
            .max_by_key(|(r, d, _)| {
                (d.prefix.len(), r.name == self.config.entry_root, std::cmp::Reverse(r.id))
            })?;
        VPath::new(root.id, file).ok()
    }

    pub(super) fn load_module(
        &self,
        host: &dyn Host,
        path: &VPath,
    ) -> std::result::Result<Project, EvalError> {
        self.check_locators(host).map_err(EvalError::Diagnostic)?;
        let root = self
            .roots
            .get(path.root().0 as usize)
            .ok_or_else(|| EvalError::Diagnostic(invalid("/roots")))?;
        let mut cfg = self.config.clone();
        cfg.entry_root.clone_from(&root.name);
        cfg.entry_file = path.rel().to_owned();
        laylark_eval::load(host, &cfg)
    }
}
