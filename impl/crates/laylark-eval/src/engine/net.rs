//! I-11. Retain a path recipe, never a borrow into an Opened. Each
//! observation compares the selected field across surviving readers.
use super::*;
mod grants;
use crate::assembly::{directory, display_name, host_absolute, pointer, precheck, relative};
use domain::Keys;
use laylark_diag::Diagnostic;
use laylark_netlist as nl;
use nl::{Collection, Dialect, Target};
#[derive(Debug, Default)]
pub(super) struct NetInput {
    pub(super) path: String,
    pub(super) format: Option<String>,
    pub(super) md5: Option<String>,
    pub(super) section: Option<String>,
    pub(super) roots: Option<Vec<String>>,
}
#[derive(Clone)]
pub(super) enum NetSource {
    Opened(Arc<nl::Opened>),
    Missing { declared_path: String, digest: laylark_evidence::Md5Digest },
}

#[derive(Clone)]
pub(crate) struct Net {
    source: NetSource,
    name: String,
    alias: Option<Arc<str>>,
    dialect: Option<Dialect>,
    sub: Option<String>,
    path: Vec<(String, Option<Num>)>,
    group: Option<String>,
    device: bool,
    collection: Option<&'static str>,
    pub(super) binding: bool,
}
fn dialect(format: Option<&str>) -> Result<Option<Dialect>> {
    Ok(match format {
        Some("spice") => Some(Dialect::Spice),
        Some("cdl") => Some(Dialect::Cdl),
        Some("spectre") => Some(Dialect::Spectre),
        Some(_) => return Err(input_error()),
        None => None,
    })
}
fn input_error() -> EvalError {
    error(codes::E14_1, "invalid netlist input")
}
// I-11 may echo a bare name, a quoted expression or a token in a sentence.
fn redact_echo(message: &mut String, grants: Option<&grants::Grants<'_>>) {
    let path_like =
        |word: &str| word.split(['"', '\'', '(', '[', '{', '=', ',', ':', '*']).any(host_absolute);
    // Treat the entire quoted argument as one field, including leading spaces.
    if let Some((prefix, tail)) = message.split_once("missing section ")
        && let Some(section) = grants.and_then(|g| g.section_argument(tail))
        && !prefix.split_whitespace().any(path_like)
    {
        if section.split_whitespace().any(path_like) {
            let start = message.len() - tail.len();
            message.replace_range(start..start + section.len(), "[redacted]");
        }
        return;
    }
    // A host path in an unstructured payload can contain spaces.
    let mut start = 0;
    for word in message.split_inclusive(char::is_whitespace) {
        if path_like(word) {
            message.replace_range(start.., "[redacted]");
            return;
        }
        start += word.len();
    }
}
fn redact_diagnostic(d: &mut Diagnostic, grants: Option<&grants::Grants<'_>>) {
    redact_echo(&mut d.message, grants);
    for site in &mut d.related {
        redact_echo(&mut site.note, grants);
    }
    for (_, value) in &mut d.extra {
        if let laylark_diag::Value::Str(s) = value {
            redact_echo(s, None);
        }
    }
}
fn net_error(mut d: Box<Diagnostic>) -> EvalError {
    redact_diagnostic(&mut d, None);
    EvalError::Diagnostic(d)
}
fn bad_attr() -> EvalError {
    error(codes::E14_5, "unknown netlist attribute")
}
fn absent(v: &nl::View<'_>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(codes::E14_5, "missing member").at(v.loc().clone()))
}
fn member<'a>(v: &nl::View<'a>, name: &str) -> Option<&'a nl::Member> {
    let all = &v.definition()?.members;
    all.iter().find(|m| m.name == name).or_else(|| {
        all.iter().find(|m| m.dialect == Dialect::Spice && m.name == name.to_lowercase())
    })
}
impl Net {
    pub(super) fn is_missing(&self) -> bool {
        matches!(self.source, NetSource::Missing { .. })
    }
    fn missing_error(&self, what: &str) -> EvalError {
        let declared = match &self.source {
            NetSource::Missing { declared_path, .. } => declared_path.as_str(),
            NetSource::Opened(_) => "",
        };
        error(
            codes::E14_1,
            format!(
                "missing netlist '{}' ({}): layout reads netlist data ({}); provide the netlist file",
                self.name, declared, what
            ),
        )
    }
    fn opened_or_missing(&self, what: &str) -> Result<&nl::Opened> {
        match &self.source {
            NetSource::Opened(opened) => Ok(opened.as_ref()),
            NetSource::Missing { .. } => Err(self.missing_error(what)),
        }
    }
    fn digest_bytes(&self) -> [u8; 16] {
        match &self.source {
            NetSource::Opened(opened) => opened.h_nl.bytes(),
            NetSource::Missing { digest, .. } => digest.bytes(),
        }
    }
    fn delivery_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
    pub(super) fn root_owned(&self) -> bool {
        self.sub.is_none()
    }
    pub(super) fn relative(&self) -> Self {
        Self { binding: false, ..self.clone() }
    }
    pub(super) fn kind(&self) -> &'static str {
        if self.collection.is_some() {
            "collection"
        } else if self.group.is_some() {
            "iterated"
        } else if self.root_owned() {
            "netlist"
        } else if self.device {
            "device"
        } else {
            "subckt"
        }
    }
    fn view<'a>(&self, nl: &'a nl::Netlist) -> nl::Result<nl::View<'a>> {
        let mut view = if let Some(s) = &self.sub { nl.subckt(s)? } else { nl.root() };
        for (name, i) in &self.path {
            view = view.member(name, i.as_ref())?
        }
        Ok(view)
    }
    fn read<T: PartialEq>(
        &self,
        field: &str,
        read: impl Fn(&nl::Netlist, &nl::View<'_>) -> nl::Result<T>,
    ) -> Result<T> {
        let mut path = self.delivery_name().to_owned();
        if let Some(s) = &self.sub {
            path.push('/');
            path.push_str(display_name(s))
        }
        for (n, i) in &self.path {
            path.push('/');
            path.push_str(display_name(n));
            if let Some(i) = i {
                path.push_str(&format!("[{i}]"))
            }
        }
        let opened = self.opened_or_missing(field)?;
        opened
            .read(&format!("{path}.{}", display_name(field)), |nl| {
                let v = self.view(nl)?;
                Ok((v.loc().clone(), read(nl, &v)?))
            })
            .map_err(net_error)
    }
    // Compare frozen input recipes without resolving another field. Each
    // logical name has one immutable opening in this job. Keep the original
    // lookup spelling too, since the sidecar records it verbatim.
    pub(super) fn same_provenance(&self, other: &Self) -> bool {
        let same_source = match (&self.source, &other.source) {
            (NetSource::Opened(a), NetSource::Opened(b)) => a.h_nl == b.h_nl,
            (
                NetSource::Missing { declared_path: a, digest: da },
                NetSource::Missing { declared_path: b, digest: db },
            ) => a == b && da == db,
            _ => false,
        };
        self.name == other.name
            && self.alias == other.alias
            && same_source
            && self.dialect == other.dialect
            && self.sub == other.sub
            && self.path == other.path
            && self.group == other.group
            && self.device == other.device
            && self.collection == other.collection
    }
    pub(super) fn keys(&self) -> Result<Keys> {
        let NetSource::Opened(opened) = &self.source else {
            return Ok(Vec::new());
        };
        opened
            .cache_keys(|nl| {
                let view = self.view(nl)?;
                if let Some(group) = &self.group {
                    return view.group_key(group);
                }
                match self.collection {
                    Some("params") => view.collection_key(Collection::Params),
                    Some("devices") => view.collection_key(Collection::Devices),
                    Some("instances") => view.collection_key(Collection::Instances),
                    _ => view.cache_key(),
                }
            })
            .map_err(net_error)
    }
    pub(super) fn field_names(&self) -> Result<Vec<String>> {
        self.read("keys", |nl, v| {
            Ok(match self.collection {
                Some("params") => v.parameters().into_iter().map(|p| p.name.clone()).collect(),
                Some("subckts") => nl.subckts.iter().map(|s| s.name.clone()).collect(),
                Some(k) => v
                    .definition()
                    .ok_or_else(|| absent(v))?
                    .members
                    .iter()
                    .filter(|m| matches!(m.target, Target::Device { .. }) == (k == "devices"))
                    .map(|m| m.name.clone())
                    .collect(),
                None => return Err(absent(v)),
            })
        })
    }
    pub(super) fn indices(&self) -> Result<Vec<Num>> {
        let group = self.group.as_ref().ok_or_else(invalid)?;
        self.read("indices", |_, v| {
            Ok(member(v, group)
                .ok_or_else(|| absent(v))?
                .elements
                .iter()
                .filter_map(|e| e.index.clone())
                .collect())
        })
    }
    pub(super) fn has(&self, k: &str) -> Result<bool> {
        self.read(k, |nl, v| {
            Ok(match self.collection {
                Some("params") => v.parameter(k).is_ok(),
                Some("subckts") => nl.subckt(k).is_ok(),
                Some(c) => member(v, k)
                    .is_some_and(|m| matches!(m.target, Target::Device { .. }) == (c == "devices")),
                None => false,
            })
        })
    }
    pub(super) fn subckt(&self) -> Result<String> {
        if self.is_missing() {
            return self.sub.clone().ok_or_else(invalid);
        }
        self.read("subckt", |_, v| Ok(v.definition().ok_or_else(|| absent(v))?.name.clone()))
    }
    pub(super) fn has_target(&self, name: &str, device: bool) -> Result<bool> {
        self.read(name, |nl, v| {
            if device {
                return Ok(
                    member(v, name).is_some_and(|m| matches!(m.target, Target::Device { .. }))
                );
            }
            let def = v.definition().ok_or_else(|| absent(v))?;
            let key =
                if def.dialect == Dialect::Spice { name.to_lowercase() } else { name.to_owned() };
            Ok(def.ports.contains(&key) || nl.globals.contains(&key))
        })
    }
    // Resolve spelling through I-11 at binding time. Exact matches take
    // precedence and only SPICE declarations allow case-folded lookups.
    fn binding_path(&self) -> Result<Vec<(String, Option<Num>)>> {
        self.read("binding path", |nl, _| {
            let mut path = Vec::new();
            if let Some(name) = &self.sub {
                let mut v = nl.subckt(name)?;
                path.push((v.definition().ok_or_else(|| absent(&v))?.name.clone(), None));
                for (name, index) in &self.path {
                    v = v.member(name, index.as_ref())?;
                    let (member, _) = v.binding().ok_or_else(|| absent(&v))?;
                    path.push((member.name.clone(), index.clone()));
                }
            }
            Ok(path)
        })
    }
    pub(super) fn parent_of(&self, child: &Self) -> Result<bool> {
        Ok(self.name == child.name
            && child.path.len() == self.path.len() + 1
            && child.binding_path()?.starts_with(&self.binding_path()?))
    }
    pub(super) fn agrees(&self, local: &str, parent: &str) -> Result<bool> {
        self.read("binding", |_, v| {
            let Some((m, e)) = v.binding() else { return Ok(true) };
            let fold =
                |n: &str| if m.dialect == Dialect::Spice { n.to_lowercase() } else { n.to_owned() };
            let index = if let Some(s) = v.definition() {
                s.ports.iter().position(|k| fold(k) == fold(local))
            } else if v.terminals().is_some() {
                ["d", "g", "s", "b"].iter().position(|k| fold(k) == fold(local))
            } else {
                None
            };
            Ok(index.and_then(|i| e.port_nets.get(i)).is_none_or(|s| fold(s) == fold(parent)))
        })
    }
    pub(super) fn recipe(&self, budget: &mut crate::Budget<'_>) -> Result<laylark_evidence::Value> {
        use delivery::{arr, hex, obj, text};
        use laylark_evidence::Value as V;
        let mut bytes = 1024u64;
        for name in [Some(self.delivery_name()), self.sub.as_deref(), self.group.as_deref()]
            .into_iter()
            .flatten()
        {
            bytes = bytes.checked_add(name.len() as u64).ok_or_else(|| limit("memory"))?;
        }
        for (name, index) in &self.path {
            bytes = bytes
                .checked_add(256)
                .and_then(|b| b.checked_add(name.len() as u64))
                .and_then(|b| {
                    b.checked_add(index.as_ref().map_or(0, Num::bit_size).checked_mul(4)?)
                })
                .ok_or_else(|| limit("memory"))?;
        }
        budget.reserve(bytes)?;
        let mut path = Vec::new();
        path.try_reserve_exact(self.path.len()).map_err(|_| limit("memory"))?;
        path.extend(
            self.path.iter().map(|(n, i)| arr([text(n), i.as_ref().map_or(V::Null, V::from)])),
        );
        Ok(obj([
            ("input", text(self.delivery_name())),
            ("h_nl", text(hex(&self.digest_bytes())?)),
            ("reader", self.dialect.map_or(V::Null, |d| text(format!("{d:?}")))),
            ("sub", self.sub.as_ref().map_or(V::Null, text)),
            ("path", arr(path)),
            ("group", self.group.as_ref().map_or(V::Null, text)),
            ("collection", self.collection.map_or(V::Null, text)),
            ("kind", text(self.kind())),
        ]))
    }
    pub(super) fn identity(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        match &self.source {
            NetSource::Missing { declared_path, digest } => {
                super::domain::part(&mut bytes, b"missing")?;
                super::domain::part(&mut bytes, &digest.bytes())?;
                super::domain::part(&mut bytes, declared_path.as_bytes())?;
                let sub = self.sub.as_deref().unwrap_or("");
                for name in [self.name.as_str(), sub, self.kind()] {
                    super::domain::part(&mut bytes, name.as_bytes())?;
                }
                if let Some(group) = &self.group {
                    super::domain::part(&mut bytes, group.as_bytes())?;
                }
                if let Some(col) = self.collection {
                    super::domain::part(&mut bytes, col.as_bytes())?;
                }
                for (n, i) in &self.path {
                    super::domain::part(&mut bytes, n.as_bytes())?;
                    super::domain::part(
                        &mut bytes,
                        i.as_ref().map(ToString::to_string).unwrap_or_default().as_bytes(),
                    )?;
                }
                return Ok(bytes);
            }
            NetSource::Opened(opened) => {
                super::domain::part(&mut bytes, &opened.h_nl.bytes())?;
            }
        }
        let path = self.binding_path()?;
        let sub = path.first().map_or("", |(name, _)| name.as_str());
        for name in [self.name.as_str(), sub, self.kind()] {
            super::domain::part(&mut bytes, name.as_bytes())?
        }
        if self.binding {
            for (n, i) in path.iter().skip(1) {
                super::domain::part(&mut bytes, n.as_bytes())?;
                super::domain::part(
                    &mut bytes,
                    i.as_ref().map(ToString::to_string).unwrap_or_default().as_bytes(),
                )?
            }
        }
        Ok(bytes)
    }
}
impl Engine<'_, '_> {
    pub(super) fn open_nets(&mut self, nets: &[(String, NetInput)]) -> Result<()> {
        // Step 6 checks even entries the selected design never references.
        let host = self.run.host;
        let decoded = self.run.pending.take().map(crate::config::Deferred::finish).transpose()?;
        if self.run.job.recording
            && let Some(map) = &decoded
            && !map.is_empty()
        {
            self.run.decoded_netlist_map = Some(map.clone());
        }
        let map = decoded.as_ref().unwrap_or(&self.run.config.netlist_map);
        crate::assembly::charge_netlists(&mut self.run.budget, map)?;
        for (name, spec) in map {
            let bad = |suffix: &str, reason| {
                precheck(codes::E14_1, format!("/netlist_map/{}{suffix}", pointer(name)), reason)
            };
            if name.is_empty() {
                return Err(bad("", "empty logical netlist name"));
            }
            if !relative(&spec.path) {
                return Err(bad("/path", "expected a relative netlist path"));
            }
            dialect(spec.format.as_deref())
                .map_err(|_| bad("/format", "unsupported netlist dialect"))?;
            if spec
                .md5
                .as_ref()
                .is_some_and(|s| laylark_evidence::Md5Digest::from_config_hex(s).is_err())
            {
                return Err(bad("/md5", "expected a 32-digit hexadecimal MD5"));
            }
            if let Some(roots) = &spec.roots {
                if roots.is_empty() {
                    return Err(bad("/roots", "expected a nonempty root list"));
                }
                for (i, p) in roots.iter().enumerate() {
                    if directory(host, p).is_none() {
                        return Err(bad(
                            &format!("/roots/{i}"),
                            "expected an accessible netlist directory",
                        ));
                    }
                }
            }
        }
        // E.3 and E.4 join by logical name, including bindings and offline
        // snapshots. Reserve names from both sides, even unused overrides.
        let aliases = delivery::aliases(
            map.keys().chain(nets.iter().map(|(name, _)| name)).map(String::as_str),
        );
        if !map.is_empty() {
            let value = delivery::netlist_map(map, &aliases);
            delivery::charge(&mut self.run.budget, &value)?;
            self.run.job.netlist_map = Some(value);
        }
        let grants = grants::Grants::new(host, nets)?;
        let mut snapshots = nl::Snapshots::new(&grants);
        let workspace = directory(host, &self.run.job.workspace).ok_or_else(input_error)?;
        let record_missing = |engine: &mut Self,
                              name: &String,
                              alias: Option<Arc<str>>,
                              declared_path: &str|
         -> Result<()> {
            let mut state = laylark_evidence::Md5State::new().map_err(|_| limit("memory"))?;
            state.update(b"missing_netlist\0").map_err(|_| limit("memory"))?;
            state.update(name.as_bytes()).map_err(|_| limit("memory"))?;
            state.update(b"\0").map_err(|_| limit("memory"))?;
            state.update(declared_path.as_bytes()).map_err(|_| limit("memory"))?;
            let digest = state.finish().map_err(|_| limit("memory"))?;
            Arc::make_mut(&mut engine.run.dependencies)
                .netlists
                .insert(name.clone(), digest.bytes());
            engine.run.job.missing_netlists.push(crate::MissingNetlist {
                name: name.clone(),
                declared_path: declared_path.to_owned(),
            });
            engine.run.job.nets.insert(
                name.clone(),
                Net {
                    source: NetSource::Missing { declared_path: declared_path.to_owned(), digest },
                    name: name.clone(),
                    alias,
                    dialect: None,
                    sub: None,
                    path: vec![],
                    group: None,
                    device: false,
                    collection: None,
                    binding: false,
                },
            );
            Ok(())
        };
        for (logical, (name, decl)) in nets.iter().enumerate() {
            let alias = aliases.get(name.as_str()).map(|s| Arc::<str>::from(s.as_str()));
            let delivery_name = alias.as_deref().unwrap_or(name);
            let mut roots = vec![];
            let mut missing_source_root = false;
            let replacement;
            let spec = if let Some(item) = map.get(name) {
                roots = if let Some(dirs) = &item.roots {
                    dirs.iter()
                        .map(|d| directory(host, d).ok_or_else(input_error))
                        .collect::<Result<_>>()?
                } else {
                    vec![workspace.clone()]
                };
                replacement = NetInput {
                    path: item.path.clone(),
                    format: item.format.clone(),
                    section: item.section.clone(),
                    md5: item.md5.clone(),
                    roots: None,
                };
                &replacement
            } else {
                if let Some(dirs) = &decl.roots {
                    for dir in dirs {
                        if dir.split('/').any(|s| s == ".git") {
                            return Err(input_error());
                        }
                        let path = workspace.resolve(dir).map_err(|_| input_error())?;
                        if let Some(real) =
                            directory(host, &path).filter(|p| p.starts_with(&workspace))
                        {
                            roots.push(real);
                        } else if self.run.job.options.allow_missing_netlists
                            && !path.touches_git()
                            && path.starts_with(&workspace)
                            && host.stat(&path).ok().flatten().is_none()
                        {
                            missing_source_root = true;
                        } else {
                            return Err(input_error());
                        }
                    }
                } else {
                    roots.push(workspace.clone());
                }
                decl
            };
            if !relative(&spec.path) {
                return Err(input_error());
            }
            if roots.is_empty() {
                if missing_source_root && self.run.job.options.allow_missing_netlists {
                    let _ = dialect(spec.format.as_deref())?;
                    record_missing(self, name, alias, &spec.path)?;
                    continue;
                }
                return Err(input_error());
            }
            let roots = grants.mount(logical, roots)?;
            let mut input = nl::Input::new(&roots, &spec.path);
            input.dialect = dialect(spec.format.as_deref())?;
            input.md5 = spec.md5.as_deref();
            input.section = spec.section.as_deref();
            input.rounding = self.run.job.options.netlist_rounding.as_ref();
            input.limits.bytes = input.limits.bytes.min(
                self.run
                    .budget
                    .limits
                    .memory_bytes
                    .saturating_sub(self.run.budget.usage.memory_bytes),
            );
            let opened = match snapshots.open(input) {
                Ok(opened) => opened,
                Err(nl::OpenError::Host(e)) => return Err(EvalError::Host(e)),
                Err(nl::OpenError::Diagnostic(mut d)) => {
                    if self.run.job.options.allow_missing_netlists
                        && d.code == laylark_diag::Code::Error(codes::E14_1)
                        && d.message == "netlist file not found"
                        && matches!(d.loc, Some(Loc::Config { .. }))
                    {
                        record_missing(self, name, alias, &spec.path)?;
                        continue;
                    }
                    // Sanitize before inventory and top-level diagnostics diverge.
                    redact_diagnostic(&mut d, Some(&grants));
                    let diagnostic = obj([
                        ("code", text(d.code.as_str())),
                        ("message", text(&d.message)),
                        ("loc", d.loc.as_ref().map_or(V::Null, delivery::loc)),
                    ]);
                    let files = grants.inventory(&snapshots, &diagnostic)?;
                    self.run.job.trace.net_inputs.push(obj([
                        ("logical_name", text(delivery_name)),
                        ("dialect", input.dialect.map_or(V::Null, |d| text(d.as_str()))),
                        ("participating_dialects", arr([])),
                        ("files", files),
                        ("main_path", text(&spec.path)),
                        ("status", text("read_failed")),
                        ("excluded_dialects", V::Object(Object::new())),
                        ("diagnostic", diagnostic),
                    ]));
                    return Err(EvalError::Diagnostic(d));
                }
            };
            for file in opened.manifest() {
                self.run.budget.reserve(file.bytes.len() as u64)?
            }
            Arc::make_mut(&mut self.run.dependencies)
                .netlists
                .insert(name.clone(), opened.h_nl.bytes());
            self.capture_net(delivery_name, spec, &opened)?;
            self.run.job.nets.insert(
                name.clone(),
                Net {
                    dialect: opened.dialect,
                    source: NetSource::Opened(Arc::new(opened)),
                    name: name.clone(),
                    alias,
                    sub: None,
                    path: vec![],
                    group: None,
                    device: false,
                    collection: None,
                    binding: false,
                },
            );
        }
        Ok(())
    }
    fn net_number(&mut self, n: &Net, param: Option<&str>) -> Result<Num> {
        let opened = n.opened_or_missing(param.unwrap_or("count"))?;
        let mut events = Vec::new();
        let result =
            opened.read_with_events(param.unwrap_or("count"), &mut events, |nl, events| {
                let v = n.view(nl)?;
                let num = match param {
                    Some(key) => v.param_with_events(key, events)?,
                    None => v.count_with_events(events)?,
                };
                Ok((v.loc().clone(), num))
            });
        // Commit observations before propagating a later deferred error.
        for event in events {
            let file = opened
                .manifest()
                .iter()
                .find(|f| f.path == event.file)
                .map_or(event.file.rel(), |f| &f.rel_path);
            let row = obj([
                ("kind", text("netlist_rounding")),
                ("loc", delivery::loc(&self.location(self.current))),
                ("file", text(file)),
                ("line", int(event.line)),
                ("instance_path", text(display_name(&event.instance_path))),
                ("param", text(event.param)),
                ("rounded", V::from(&event.rounded)),
            ]);
            self.run.job.trace.relaxations.push(row);
        }
        result.map_err(net_error)
    }
    pub(super) fn net_read(&mut self, n: &Net, key: Id) -> Result<Id> {
        let mut next = n.clone();
        next.collection = None;
        if let Some(group) = &n.group {
            let i = self.integer(key)?;
            n.read(group, |_, v| v.member(group, Some(&i)).map(|_| ()))?;
            next.path.push((group.clone(), Some(i)));
            next.group = None;
        } else {
            let k = self.string(key)?.to_owned();
            match n.collection {
                Some("params") => {
                    let value = self.net_number(n, Some(&k))?;
                    return self.alloc(Data::Num(value));
                }
                Some("subckts") => {
                    if !n.is_missing() {
                        n.read(&k, |nl, _| nl.subckt(&k).map(|_| ()))?;
                    }
                    next.sub = Some(k)
                }
                Some(c) => {
                    let group = n.read(&k, |_, v| {
                        let m = member(v, &k)
                            .filter(|m| {
                                matches!(m.target, Target::Device { .. }) == (c == "devices")
                            })
                            .ok_or_else(|| absent(v))?;
                        Ok(m.elements.first().is_some_and(|e| e.index.is_some()))
                    })?;
                    next.device = c == "devices";
                    next.binding = true;
                    if group { next.group = Some(k) } else { next.path.push((k, None)) }
                }
                _ => return Err(invalid()),
            }
        }
        self.domain(Domain::Net(Box::new(next)))
    }
    pub(super) fn net_items(&mut self, n: &Net) -> Result<Vec<Id>> {
        if n.group.is_some() {
            n.indices()?
                .into_iter()
                .map(|i| {
                    let k = self.alloc(Data::Int(i))?;
                    self.net_read(n, k)
                })
                .collect()
        } else if n.collection.is_some() {
            n.field_names()?.into_iter().map(|k| self.alloc(Data::Str(k))).collect()
        } else {
            Err(invalid())
        }
    }
    pub(super) fn net_method(&mut self, net: &Net, n: &str, args: &[Id]) -> Result<Id> {
        if let ("get", [k]) = (n, args) {
            if net.is_missing() && net.collection == Some("subckts") {
                return self.net_read(net, *k);
            }
            return if net.has(self.string(*k)?)? {
                self.net_read(net, *k)
            } else {
                self.alloc(Data::None)
            };
        }
        if !args.is_empty() {
            return Err(signature());
        }
        let mut out = self.net_items(net)?;
        if n != "keys" {
            for k in &mut out {
                let v = self.net_read(net, *k)?;
                *k = if n == "items" { self.alloc(Data::pair(*k, v))? } else { v }
            }
        }
        self.alloc(Data::List(out))
    }
    fn string_tuple(&mut self, names: Vec<String>) -> Result<Id> {
        let ids =
            names.into_iter().map(|s| self.alloc(Data::Str(s))).collect::<Result<Vec<_>>>()?;
        self.alloc(Data::tuple_from_vec(ids))
    }
    pub(super) fn net_attr(&mut self, id: Id, view: &Net, n: &str) -> Result<Id> {
        let kind = view.kind();
        let data = match (kind, n) {
            (_, "kind") => Data::Str(kind.into()),
            ("collection", "keys" | "items" | "values" | "get") => Data::Method(id, n.into()),
            ("netlist", "name") => Data::Str(view.name.clone()),
            ("netlist", "dialect") => {
                view.dialect.map_or(Data::None, |d| Data::Str(d.as_str().into()))
            }
            ("netlist" | "subckt", "globals") => {
                return self
                    .string_tuple(view.read(n, |nl, _| Ok(nl.globals.iter().cloned().collect()))?);
            }
            ("subckt", "ports") => {
                return self.string_tuple(
                    view.read(n, |_, v| {
                        Ok(v.definition().ok_or_else(|| absent(v))?.ports.clone())
                    })?,
                );
            }
            ("subckt", "subckt") => Data::Str(if view.is_missing() {
                view.sub.clone().ok_or_else(invalid)?
            } else {
                view.read(n, |_, v| Ok(v.definition().ok_or_else(|| absent(v))?.name.clone()))?
            }),
            ("subckt" | "device", "count") => Data::Int(self.net_number(view, None)?),
            ("device", "port_nets") => {
                return self.string_tuple(view.read(n, |_, v| {
                    Ok(v.binding().ok_or_else(|| absent(v))?.1.port_nets.clone())
                })?);
            }
            ("device", "device_kind" | "model") => view
                .read(n, |_, v| {
                    let Target::Device { kind, model } =
                        &v.binding().ok_or_else(|| absent(v))?.0.target
                    else {
                        return Err(absent(v));
                    };
                    Ok(if n == "model" {
                        model.clone()
                    } else {
                        Some(format!("{kind:?}").to_lowercase())
                    })
                })?
                .map_or(Data::None, Data::Str),
            ("device", "terminals") => {
                let Some(values) = view.read(n, |_, v| Ok(v.terminals().cloned()))? else {
                    return self.alloc(Data::None);
                };
                let mut pairs = vec![];
                for (k, v) in ["d", "g", "s", "b"].into_iter().zip(values) {
                    pairs.push((self.alloc(Data::Str(k.into()))?, self.alloc(Data::Str(v))?))
                }
                return self.frozen_dict(pairs);
            }
            ("iterated", "indices") => Data::tuple_from_vec(
                view.indices()?
                    .into_iter()
                    .map(|x| self.alloc(Data::Int(x)))
                    .collect::<Result<Vec<_>>>()?,
            ),
            ("subckt", "devices" | "instances") if view.is_missing() => {
                return Err(view.missing_error(n));
            }
            ("netlist", "subckts")
            | ("netlist" | "device" | "subckt", "params")
            | ("subckt", "devices" | "instances") => {
                let mut next = view.clone();
                next.collection = Some(match n {
                    "subckts" => "subckts",
                    "devices" => "devices",
                    "instances" => "instances",
                    _ => "params",
                });
                return self.domain(Domain::Net(Box::new(next)));
            }
            _ => return Err(bad_attr()),
        };
        self.alloc(data)
    }
}

use delivery::{arr, hex, int, obj, text};
use laylark_evidence::{Object, Value as V};
impl Engine<'_, '_> {
    fn capture_net(&mut self, name: &str, spec: &NetInput, opened: &nl::Opened) -> Result<()> {
        let dialects = arr(opened.dialects().map(|d| text(d.as_str())));
        let excluded = V::Object(
            opened
                .excluded
                .iter()
                .map(|(d, e)| (d.as_str().to_string(), text(e.code.as_str())))
                .collect(),
        );
        let mut files = Vec::new();
        for ((index, path), f) in opened.files() {
            self.run
                .budget
                .reserve((f.bytes.len() as u64).checked_mul(2).ok_or_else(|| limit("memory"))?)?;
            files.push(obj([
                ("root_index", int(index)),
                ("rel_path", text(path)),
                ("md5", text(hex(&f.md5.bytes())?)),
            ]));
        }
        let mut input = delivery::object([
            ("logical_name", text(name)),
            ("dialect", opened.dialect.map_or(V::Null, |d| text(d.as_str()))),
            ("participating_dialects", dialects),
            ("files", arr(files)),
            ("main_path", text(&spec.path)),
            ("root_file_root_index", int(opened.root_file_root_index)),
            ("h_nl_md5", text(hex(&opened.h_nl.bytes())?)),
            ("excluded_dialects", excluded),
        ]);
        // The optional inventory field can be omitted. Replay requires the
        // actual section in the snapshot because it participates in H_nl.
        if !spec.section.as_deref().is_some_and(host_absolute) {
            input.insert("section".into(), spec.section.as_ref().map_or(V::Null, text));
        }
        self.run.job.trace.net_inputs.push(V::Object(input));
        self.run.job.trace.snapshots.push(opened.snapshot(name).to_value()?);
        Ok(())
    }
    pub(super) fn assertion_device(&self, id: Id) -> Result<V> {
        match self.data(id) {
            Data::Str(name) if !name.is_empty() => Ok(text(name)),
            Data::Domain(d) if matches!(d.as_ref(),Domain::Net(n) if n.binding && n.kind()=="device") => {
                self.net_reference(id)
            }
            _ => Err(invalid()),
        }
    }
    pub(super) fn net_reference(&self, id: Id) -> Result<V> {
        if let Data::Str(s) = self.data(id)
            && !s.is_empty()
        {
            return Ok(text(s));
        }
        let d = self.dv(id)?;
        let Domain::Net(n) = d.as_ref() else { return Err(invalid()) };
        if !matches!(n.kind(), "device" | "subckt") {
            return Err(invalid());
        }
        // Device declarations, assertion targets and placement bindings all
        // capture their concrete input and path here, even inside lists.
        if let Some(active) = self.run.job.active.last() {
            active.retained_net_reference.set(true);
        }
        let opened = n.opened_or_missing("netlist reference")?;
        let path = n.binding_path()?;
        let (root, steps) = path.split_first().ok_or_else(invalid)?;
        let mut name = root.0.clone();
        for (s, i) in steps {
            name.push('/');
            name.push_str(s);
            if let Some(i) = i {
                name.push_str(&format!("[{i}]"))
            }
        }
        Ok(obj([
            ("netlist", text(n.delivery_name())),
            ("hnl", text(hex(&opened.h_nl.bytes())?)),
            ("kind", text(n.kind())),
            ("path", text(name)),
            ("subckt", if n.device { V::Null } else { text(n.subckt()?) }),
            ("root_subckt", text(&root.0)),
            ("dialect", text(opened.dialects().next().ok_or_else(invalid)?.as_str())),
            (
                "steps",
                arr(steps.iter().map(|(s, i)| arr([text(s), i.as_ref().map_or(V::Null, int)]))),
            ),
        ]))
    }
    pub(super) fn capture_binding(&self, kw: &[Kw<'_>], root: bool) -> Result<V> {
        let get = |k: &str| self.opt(kw.iter().find(|p| p.0 == k).map(|p| p.1));
        let target = get(if root { "subckt" } else { "inst" });
        let view = target.map(|x| self.net_reference(x)).transpose()?.unwrap_or(V::Null);
        let mut nets = Object::new();
        let mut devs = Object::new();
        let mut indexed = vec![];
        if let Some(i) = get("netmap") {
            for &(k, v) in self.dict(i)? {
                if let Some(pair) = self.data(k).tuple_slice() {
                    let mapping = self
                        .named(v)?
                        .into_iter()
                        .map(|(s, x)| Ok((s, text(self.string(x)?))))
                        .collect::<Result<_>>()?;
                    indexed.push(obj([
                        ("index", arr([int(self.integer(pair[0])?), int(self.integer(pair[1])?)])),
                        ("netmap", V::Object(mapping)),
                    ]));
                } else {
                    nets.insert(self.string(k)?.into(), text(self.string(v)?));
                }
            }
        }
        if let Some(i) = get("devmap") {
            for (k, v) in self.named(i)? {
                devs.insert(k, self.net_reference(v)?);
            }
        }
        let row = if root {
            let field = |s| view.get(s).cloned().unwrap_or(V::Null);
            obj([
                ("subckt", field("subckt")),
                ("h_nl_md5", field("hnl")),
                ("netlist_name", field("netlist")),
                ("params", V::Object(Object::new())),
                ("netmap", V::Object(nets)),
                ("devmap", V::Object(devs)),
            ])
        } else {
            let mut implied = Object::new();
            if let Some(t) = target
                && let Domain::Net(n) = self.dv(t)?.as_ref()
            {
                implied = n.read("implicit connections", |_, v| {
                    let Some((_, el)) = v.binding() else { return Ok(Object::new()) };
                    let ports = v.definition().map(|s| s.ports.clone()).unwrap_or_else(|| {
                        if v.terminals().is_some() {
                            ["d", "g", "s", "b"].map(str::to_owned).into()
                        } else {
                            vec![]
                        }
                    });
                    Ok(ports.into_iter().zip(el.port_nets.iter().map(text)).collect())
                })?;
            }
            obj([
                ("inst", view),
                ("netmap", V::Object(nets)),
                ("devmap", V::Object(devs)),
                ("element_netmaps", arr(indexed)),
                ("implied_netmap", V::Object(implied)),
            ])
        };
        Ok(row)
    }
}
