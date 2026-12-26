//! I-01 snapshots, expansion evidence and dialect agreement (14.1-3, 14.6).
use super::*;
use laylark_diag::{Kind, Loc, VPath};
use laylark_evidence::{Md5Digest, Md5State};
use laylark_host::{Blob, Entry, Host, HostError, HostErrorKind};

/// Keep infrastructure failures out of language-level dialect selection.
#[derive(Debug)]
pub enum OpenError {
    Host(HostError),
    Diagnostic(Box<Diagnostic>),
}

impl From<Box<Diagnostic>> for OpenError {
    fn from(value: Box<Diagnostic>) -> Self {
        Self::Diagnostic(value)
    }
}

type OpenResult<T> = std::result::Result<T, OpenError>;

fn host_error(at: &Loc, e: HostError) -> OpenError {
    use HostErrorKind::*;
    match e.kind {
        NotAFile | NotADirectory | Escapes | LinkLoop | Git => {
            input_error(at, e.to_string()).into()
        }
        _ => OpenError::Host(e),
    }
}

fn check_root(host: &dyn Host, root: &VPath, at: &Loc) -> OpenResult<()> {
    if !matches!(host.stat(root).map_err(|e| host_error(at, e))?, Some(Entry::Dir))
        || host.canonical(root).map_err(|e| host_error(at, e))?.as_ref() != Some(root)
    {
        return Err(input_error(at, "expected a canonical netlist search directory").into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub depth: u64,
    pub files: u64,
    pub bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self { depth: 64, files: 4096, bytes: 64 * 1024 * 1024 }
    }
}

/// Search directories are canonical I-01 directories supplied by the caller.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub roots: &'a [VPath],
    pub path: &'a str,
    pub dialect: Option<Dialect>,
    pub section: Option<&'a str>,
    pub md5: Option<&'a str>,
    pub limits: Limits,
    /// Optional positive grid for rounding irrational square roots down.
    pub rounding: Option<&'a Num>,
}
impl<'a> Input<'a> {
    pub fn new(roots: &'a [VPath], path: &'a str) -> Self {
        Self {
            roots,
            path,
            dialect: None,
            section: None,
            md5: None,
            limits: Limits::default(),
            rounding: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Expansion {
    pub path: VPath,
    pub root_index: usize,
    pub rel_path: String,
    pub section: Option<String>,
    pub bytes: Blob,
    pub md5: Md5Digest,
}

#[derive(Debug)]
struct Reader {
    nl: Netlist,
    files: Vec<Expansion>,
}

/// Every file read and edge followed while deciding which readers survive.
/// Replaying a failed attempt needs its inputs even when it fails during lexing.
#[derive(Debug, Default)]
struct Inventory {
    files: BTreeMap<FileId, Expansion>,
    include_map: IncludeMap,
}

impl Inventory {
    fn record(&mut self, id: &FileId, expansion: &Expansion, at: &Loc) -> Result<()> {
        if let Some(old) = self.files.get(id) {
            if !std::sync::Arc::ptr_eq(&old.bytes, &expansion.bytes) && old.bytes != expansion.bytes
            {
                return Err(input_error(at, "conflicting canonical netlist files"));
            }
        } else {
            self.files.insert(id.clone(), expansion.clone());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Opened {
    readers: Vec<Reader>,
    merged: Option<Vec<Expansion>>,
    files: BTreeMap<FileId, Expansion>,
    pub excluded: Vec<(Dialect, Box<Diagnostic>)>,
    pub h_nl: Md5Digest,
    pub root_file_root_index: usize,
    pub dialect: Option<Dialect>,
    pub section: Option<String>,
    pub include_map: IncludeMap,
}

#[derive(Clone)]
struct Resolved {
    // Never look up a canonical name afresh: an overlay may shadow it.
    lookup: VPath,
    path: VPath,
    len: u64,
    id: FileId,
}

enum Source<'a> {
    Live(&'a dyn Host),
    Offline(&'a NetlistSnapshot),
}

/// Share one cache for all logical netlists in a single evaluation.
pub struct Snapshots<'a> {
    source: Source<'a>,
    files: BTreeMap<VPath, (Blob, Md5Digest)>,
}

fn input_error(at: &Loc, msg: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(codes::E14_1, msg).at(at.clone()))
}
fn resource(at: &Loc, code: &'static str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::resource_abort(
            OtherCode::new(code).expect("static limit"),
            "netlist expansion limit exceeded",
        )
        .at(at.clone()),
    )
}

pub(super) fn hash(
    at: &Loc,
    feed: impl FnOnce(&mut Md5State) -> laylark_evidence::Result<()>,
) -> Result<Md5Digest> {
    let failure = |e: laylark_evidence::EvidenceError| input_error(at, e.to_string());
    let mut state = Md5State::new().map_err(failure)?;
    feed(&mut state).map_err(failure)?;
    state.finish().map_err(failure)
}

fn fingerprint(at: &Loc, input: Input<'_>, files: &[Expansion]) -> Result<Md5Digest> {
    hash(at, |h| {
        for s in [input.dialect.map_or("", Dialect::as_str), input.section.unwrap_or("")] {
            h.update(s.as_bytes())?;
            h.update(&[0])?;
        }
        for f in files {
            for s in [
                &f.root_index.to_string(),
                f.rel_path.as_str(),
                f.section.as_deref().unwrap_or(""),
                &f.bytes.len().to_string(),
            ] {
                h.update(s.as_bytes())?;
                h.update(&[0])?;
            }
            h.update(&f.bytes)?;
        }
        Ok(())
    })
}

impl<'a> Snapshots<'a> {
    pub fn new(host: &'a dyn Host) -> Self {
        Self { source: Source::Live(host), files: BTreeMap::new() }
    }

    /// Distinct physical reads, including files used by unsuccessful dialect attempts.
    pub fn reads(&self) -> impl Iterator<Item = (&VPath, Md5Digest)> {
        self.files.iter().map(|(path, (_, md5))| (path, *md5))
    }

    /// Includes prefer the canonical parent directory. Otherwise require one distinct hit.
    fn resolve(
        &self,
        roots: &[VPath],
        path: &str,
        parent: Option<&Resolved>,
        at: &Loc,
    ) -> OpenResult<Resolved> {
        let fail = |reason: &str| OpenError::from(input_error(at, reason));
        if path.split('/').any(|s| s == ".git" || (s == ".." && parent.is_none())) {
            return Err(fail("forbidden netlist path"));
        }
        let host = match self.source {
            Source::Live(host) => host,
            Source::Offline(bundle) => {
                let id = if let Some(from) = parent {
                    let dir = from.path.parent().ok_or_else(|| fail("invalid include site"))?;
                    dir.resolve(path).map_err(|_| fail("invalid include path"))?;
                    bundle
                        .include_map
                        .get(&(from.id.clone(), path.into()))
                        .ok_or_else(|| fail("missing include mapping"))?
                } else {
                    &bundle.root_file
                };
                let root = laylark_diag::RootId(
                    u32::try_from(id.0).map_err(|_| fail("invalid root index"))?,
                );
                let path = VPath::new(root, &id.1).map_err(|_| fail("invalid snapshot path"))?;
                if path.is_root() || path.touches_git() {
                    return Err(fail("invalid snapshot file"));
                }
                return Ok(Resolved { lookup: path.clone(), path, len: 0, id: id.clone() });
            }
        };
        let candidate = |index: usize, dir: &VPath| -> OpenResult<Option<Resolved>> {
            let root = &roots[index];
            // Resolve in a virtual directory rooted at this particular grant.
            // A broader grant must never rescue a traversal out of this one.
            let relative = dir.rel()[root.rel().len()..].trim_start_matches('/');
            let bad = |_| fail("invalid relative netlist path");
            let local =
                VPath::new(root.root(), relative).map_err(bad)?.resolve(path).map_err(bad)?;
            let written = root.join(local.rel()).map_err(bad)?;
            let error = |e| host_error(at, e);
            let Some((real, entry)) = host.resolve_entry(&written).map_err(error)? else {
                if matches!(host.stat(&written).map_err(error)?, Some(Entry::Link)) {
                    return Err(fail("dangling link"));
                }
                return Ok(None);
            };
            if real.touches_git() || !real.starts_with(root) {
                return Err(fail("link escapes search root"));
            }
            let Entry::File { len } = entry else {
                return Err(fail("expected a regular netlist file"));
            };
            let rel = real.rel()[root.rel().len()..].trim_start_matches('/').to_owned();
            Ok(Some(Resolved { lookup: written, path: real, len, id: (index, rel) }))
        };
        if let Some(from) = parent
            && let Some(dir) = from.path.parent()
            && let Some(found) = candidate(from.id.0, &dir)?
        {
            return Ok(found);
        }
        let mut hit: Option<Resolved> = None;
        for (index, root) in roots.iter().enumerate() {
            if let Some(found) = candidate(index, root)? {
                if let Some(first) = &hit {
                    if !host
                        .same_file(&first.lookup, &found.lookup)
                        .map_err(|e| host_error(at, e))?
                    {
                        return Err(fail("ambiguous search roots"));
                    }
                } else {
                    hit = Some(found);
                }
            }
        }
        hit.ok_or_else(|| fail("netlist file not found"))
    }

    fn snapshot(&mut self, file: &Resolved, at: &Loc, max: u64) -> OpenResult<(Blob, Md5Digest)> {
        let path = &file.lookup;
        let size = || OpenError::from(resource(at, "limit:netlist-bytes"));
        if let Some((bytes, md5)) = self.files.get(path) {
            if bytes.len() as u64 > max {
                return Err(size());
            }
            return Ok((bytes.clone(), *md5));
        }
        let fail = |e| host_error(at, e);
        let bytes = match self.source {
            Source::Live(host) => {
                // Aliases may also appear in a later logical netlist, under
                // a different search list. Reuse the first bytes in that case.
                for (old, (bytes, md5)) in &self.files {
                    if host.same_file(old, path).map_err(fail)? {
                        if bytes.len() as u64 > max {
                            return Err(size());
                        }
                        return Ok((bytes.clone(), *md5));
                    }
                }
                if file.len > max {
                    return Err(size());
                }
                host.read(path)
                    .map_err(fail)?
                    .ok_or_else(|| input_error(at, "cannot read netlist file"))?
            }
            Source::Offline(bundle) => {
                let bytes = bundle
                    .files
                    .get(&file.id)
                    .ok_or_else(|| input_error(at, "missing snapshot file"))?;
                if bytes.len() as u64 > max {
                    return Err(size());
                }
                Blob::from(bytes.as_slice())
            }
        };
        if bytes.len() as u64 > max {
            return Err(size());
        }
        let md5 = hash(at, |h| h.update(&bytes))?;
        self.files.insert(path.clone(), (bytes.clone(), md5));
        Ok((bytes, md5))
    }

    /// Preflight every external grant (step 6), then open only declared
    /// logical names (step 7). Overrides replace complete entries.
    pub fn open_declared(
        &mut self,
        declared: &BTreeMap<String, Input<'_>>,
        overrides: &BTreeMap<String, Input<'_>>,
    ) -> OpenResult<BTreeMap<String, Opened>> {
        use laylark_diag::{Context, PreflightStage};
        let Source::Live(host) = self.source else {
            unreachable!("only live snapshots are public")
        };
        for (name, input) in overrides {
            let key = name.replace('~', "~0").replace('/', "~1");
            let invalid = |suffix: &str| {
                OpenError::Diagnostic(Box::new(
                    Diagnostic::error(codes::E14_1, "invalid external netlist configuration")
                        .with_context(Context::ConfigPreflight {
                            stage: PreflightStage::NetlistMap,
                            json_pointer: format!("/netlist_map/{key}{suffix}"),
                        }),
                ))
            };
            if name.is_empty() {
                return Err(invalid(""));
            }
            if input.roots.is_empty() {
                return Err(invalid("/roots"));
            }
            if input.path.split('/').any(|p| matches!(p, ".." | ".git"))
                || VPath::root_dir(input.roots[0].root()).resolve(input.path).is_err()
            {
                return Err(invalid("/path"));
            }
            if input.md5.is_some_and(|s| Md5Digest::from_config_hex(s).is_err()) {
                return Err(invalid("/md5"));
            }
            for (i, root) in input.roots.iter().enumerate() {
                if let Err(error) = check_root(host, root, &Loc::config("netlist_map")) {
                    return Err(match error {
                        OpenError::Diagnostic(_) => invalid(&format!("/roots/{i}")),
                        other => other,
                    });
                }
            }
        }
        declared
            .iter()
            .map(|(name, source)| {
                let opened = self.open(*overrides.get(name).unwrap_or(source))?;
                Ok((name.clone(), opened))
            })
            .collect()
    }

    pub fn open(&mut self, input: Input<'_>) -> OpenResult<Opened> {
        let at = Loc::config("netlists");
        if input.rounding.is_some_and(|g| !g.is_positive() || g.bit_size() > expr::BITS) {
            return Err(input_error(&at, "invalid netlist rounding grid").into());
        }
        if input.limits.depth == 0 {
            return Err(resource(&at, "limit:netlist-depth").into());
        }
        if input.limits.files == 0 {
            return Err(resource(&at, "limit:netlist-files").into());
        }
        if let Source::Live(host) = self.source {
            for root in input.roots {
                check_root(host, root, &at)?;
            }
        }
        let main = self.resolve(input.roots, input.path, None, &at)?;
        let (_, md5) = self.snapshot(&main, &at, input.limits.bytes)?;
        if let Some(expected) = input.md5
            && Md5Digest::from_config_hex(expected).ok() != Some(md5)
        {
            return Err(input_error(&at, "invalid or mismatched main netlist MD5").into());
        }
        let mut readers = Vec::new();
        let mut inventory = Inventory::default();
        let mut excluded = Vec::new();
        for d in [Dialect::Spice, Dialect::Cdl, Dialect::Spectre] {
            if input.dialect.is_some_and(|declared| declared != d) {
                continue;
            }
            match self.expand(input, &main, d, &mut inventory) {
                Ok(reader) => readers.push(reader),
                Err(OpenError::Diagnostic(e))
                    if input.dialect.is_none() && e.kind == Kind::Adapter =>
                {
                    excluded.push((d, e))
                }
                Err(e) => return Err(e),
            }
        }
        let Some(first) = readers.first() else {
            let mut err =
                Diagnostic::error(codes::E14_7, "no standard dialect can read the netlist")
                    .at(at.clone());
            for (d, e) in excluded {
                err = err.with_related(
                    e.loc.unwrap_or_else(|| at.clone()),
                    format!("{}: {} {}", d.as_str(), e.code.as_str(), e.message),
                );
            }
            return Err(Box::new(err).into());
        };
        let merged = merge_expansions(&readers)?;
        let h_nl = match &merged {
            Some(files) => fingerprint(&at, input, files)?,
            None => first.nl.h_nl,
        };
        for reader in &mut readers {
            reader.nl.h_nl = h_nl;
        }
        let Inventory { files, include_map } = inventory;
        Ok(Opened {
            readers,
            merged,
            files,
            excluded,
            h_nl,
            root_file_root_index: main.id.0,
            dialect: input.dialect,
            section: input.section.map(str::to_owned),
            include_map,
        })
    }

    fn expand(
        &mut self,
        input: Input<'_>,
        main: &Resolved,
        initial: Dialect,
        inventory: &mut Inventory,
    ) -> OpenResult<Reader> {
        // The stack holds the unconsumed statements of each active file. No host recursion.
        struct Frame {
            scope: u64,
            file: Resolved,
            section: Option<String>,
            lines: std::vec::IntoIter<lex::Line>,
        }
        let mut stack: Vec<Frame> = vec![];
        let mut files = Vec::new();
        let mut output = Vec::new();
        let mut remaining = input.limits.bytes;
        let mut next =
            Some((main.clone(), initial, input.section.map(|s| initial.name(s)), None::<TextLoc>));
        let mut root = None;
        loop {
            if let Some((file, d, section, site)) = next.take() {
                let path = &file.path;
                let at = site.clone().map(Loc::from).unwrap_or_else(|| Loc::config(input.path));
                if stack.iter().any(|frame| &frame.file.path == path && frame.section == section) {
                    return Err(d
                        .error(
                            site.as_ref().expect("cycle has an include site"),
                            "include-cycle",
                            format!("cycle through {}", path.rel()),
                        )
                        .into());
                }
                let (bytes, md5) = self.snapshot(&file, &at, remaining)?;
                remaining -= bytes.len() as u64;
                let expansion = Expansion {
                    path: path.clone(),
                    root_index: file.id.0,
                    rel_path: file.id.1.clone(),
                    section: section.clone(),
                    bytes,
                    md5,
                };
                inventory.record(&file.id, &expansion, &at)?;
                let (loc, lines) = source::selected(
                    path.clone(),
                    &expansion.bytes,
                    d,
                    section.as_deref(),
                    site.as_ref(),
                )?;
                root.get_or_insert(loc);
                // Each expansion has its own scope, even for sections of the same file.
                let scope = files.len() as u64;
                files.try_reserve(1).map_err(|_| resource(&at, "limit:netlist-memory"))?;
                stack.try_reserve(1).map_err(|_| resource(&at, "limit:netlist-memory"))?;
                files.push(expansion);
                stack.push(Frame { scope, file, section, lines: lines.into_iter() });
            }
            let depth = stack.len() as u64;
            let Some(frame) = stack.last_mut() else { break };
            output
                .try_reserve(1)
                .map_err(|_| resource(&Loc::config(input.path), "limit:netlist-memory"))?;
            let Some(line) = frame.lines.next() else {
                output.push(parse::Step::End(frame.scope));
                stack.pop();
                continue;
            };
            if let Some(inc) = source::include(&line)? {
                if depth >= input.limits.depth {
                    return Err(limit(&line.loc, "limit:netlist-depth").into());
                }
                if files.len() as u64 >= input.limits.files {
                    return Err(limit(&line.loc, "limit:netlist-files").into());
                }
                let path = self.resolve(
                    input.roots,
                    inc.path,
                    Some(&frame.file),
                    &Loc::from(line.loc.clone()),
                )?;
                inventory
                    .include_map
                    .insert((frame.file.id.clone(), inc.path.into()), path.id.clone());
                next = Some((path, line.dialect, inc.section, Some(line.loc)));
            } else {
                output.push(parse::Step::Line(frame.scope, line))
            }
        }
        let h_nl = fingerprint(&Loc::config(input.path), input, &files)?;
        let mut nl = parse::build(root.expect("main file was selected"), initial, h_nl, output)?;
        nl.rounding = input.rounding.cloned();
        Ok(Reader { nl, files })
    }
}

/// Fold only matching occurrences across readers. Repeated includes within
/// a reader and distinct sections each contribute their own expansion.
fn merge_expansions(readers: &[Reader]) -> Result<Option<Vec<Expansion>>> {
    let mut seen = BTreeSet::new();
    let mut merged = None;
    for (index, reader) in readers.iter().enumerate() {
        let mut counts = BTreeMap::new();
        for f in &reader.files {
            let id = (f.root_index, &f.rel_path);
            let key = (id, &f.section);
            let occurrence = counts.entry(key).or_insert(0usize);
            *occurrence += 1;
            if seen.insert((key, *occurrence)) && index != 0 {
                let files = merged.get_or_insert_with(|| readers[0].files.clone());
                reserve(files, 1, &reader.nl.loc)?;
                files.push(f.clone());
            }
        }
    }
    Ok(merged)
}

impl Opened {
    /// Unique E.3 files read by all attempted readers, in identity order.
    pub fn files(&self) -> BTreeMap<FileId, &Expansion> {
        self.files.iter().map(|(id, file)| (id.clone(), file)).collect()
    }

    pub fn snapshot(&self, name: impl Into<String>) -> NetlistSnapshot {
        NetlistSnapshot {
            logical_name: name.into(),
            dialect: self.dialect.map(|d| d.as_str().into()),
            participating_dialects: self.dialects().map(|d| d.as_str().into()).collect(),
            section: self.section.clone(),
            root_file: (self.root_file_root_index, self.manifest()[0].rel_path.clone()),
            h_nl_md5: self.h_nl,
            files: self.files.iter().map(|(id, f)| (id.clone(), f.bytes.to_vec())).collect(),
            include_map: self.include_map.clone(),
        }
    }

    /// Rebuild the structure from the recorded resolutions alone. Parameter
    /// evaluation and dialect comparison remain deferred until a view read.
    pub fn replay(
        bundle: &NetlistSnapshot,
        rounding: Option<&Num>,
        limits: Limits,
    ) -> OpenResult<Self> {
        let at = Loc::config("netlist_snapshots");
        let mut input = Input::new(&[], &bundle.root_file.1);
        input.dialect = match bundle.dialect.as_deref() {
            None => None,
            Some("cdl") => Some(Dialect::Cdl),
            Some("spice") => Some(Dialect::Spice),
            Some("spectre") => Some(Dialect::Spectre),
            _ => return Err(input_error(&at, "invalid snapshot dialect").into()),
        };
        input.limits = limits;
        input.section = bundle.section.as_deref();
        input.rounding = rounding;
        let mut cache = Snapshots { source: Source::Offline(bundle), files: BTreeMap::new() };
        let opened = cache.open(input)?;
        // The reported participants are a claim to verify, never a filter.
        // Probe all standard dialects for an omitted format, just as in a live open.
        if opened.readers.len() != bundle.participating_dialects.len()
            || !opened
                .dialects()
                .all(|d| bundle.participating_dialects.iter().any(|name| name == d.as_str()))
            || opened.h_nl != bundle.h_nl_md5
            || opened.include_map != bundle.include_map
            || opened.files.len() != bundle.files.len()
        {
            return Err(input_error(&at, "snapshot expansion mismatch").into());
        }
        Ok(opened)
    }

    /// Borrow directly only when there is a single surviving interpretation.
    pub fn single(&self) -> Option<&Netlist> {
        match self.readers.as_slice() {
            [r] => Some(&r.nl),
            _ => None,
        }
    }

    pub fn dialects(&self) -> impl Iterator<Item = Dialect> + '_ {
        self.readers.iter().map(|r| r.nl.dialect)
    }
    pub fn manifest(&self) -> &[Expansion] {
        self.merged.as_deref().unwrap_or(&self.readers[0].files)
    }
    pub fn manifests(&self) -> impl Iterator<Item = (Dialect, &[Expansion])> + '_ {
        self.readers.iter().map(|r| (r.nl.dialect, r.files.as_slice()))
    }

    /// Retain all surviving interpretations without comparing speculative values.
    /// The caller has already resolved the argument through ordinary reads.
    pub fn cache_keys(
        &self,
        select: impl Fn(&Netlist) -> Result<CacheKey>,
    ) -> Result<Vec<(Dialect, CacheKey)>> {
        self.readers.iter().map(|r| Ok((r.nl.dialect, select(&r.nl)?))).collect()
    }

    /// Publish each actual rounding once, including those before a read failure.
    /// Pass the supplied buffer to the view's event-recording methods.
    pub fn read_with_events<T: PartialEq>(
        &self,
        what: &str,
        events: &mut Vec<RoundingEvent>,
        query: impl Fn(&Netlist, &mut Vec<RoundingEvent>) -> Result<(TextLoc, T)>,
    ) -> Result<T> {
        let mut logs = Vec::new();
        let value = self.read(what, |nl| {
            let mut local = Vec::new();
            let result = query(nl, &mut local);
            logs.push(local);
            result
        });
        // Two readers may agree on a value via different computations. Keep
        // each provenance and occurrence, without counting shared work twice.
        let mut seen = BTreeSet::new();
        for log in &logs {
            let mut counts = BTreeMap::new();
            for event in log {
                let occurrence = counts.entry(event).or_insert(0usize);
                *occurrence += 1;
                if seen.insert((event, *occurrence)) {
                    reserve(events, 1, &self.readers[0].nl.loc)?;
                    events.push(event.clone());
                }
            }
        }
        value
    }

    /// Compare one observable operation. The query supplies its source and an owned value.
    pub fn read<T: PartialEq>(
        &self,
        what: &str,
        mut query: impl FnMut(&Netlist) -> Result<(TextLoc, T)>,
    ) -> Result<T> {
        let mut values = Vec::new();
        let mut errors = Vec::new();
        for r in &self.readers {
            match query(&r.nl) {
                Ok((loc, v)) => values.push((r.nl.dialect, loc, v)),
                Err(e) if e.kind == Kind::ResourceAbort => return Err(e),
                Err(e) => errors.push((r.nl.dialect, e)),
            }
        }
        let fallback = Loc::from(self.readers[0].nl.loc.clone());
        if values.is_empty() {
            let (_, first) = errors.remove(0);
            let mut err = *first;
            for (d, e) in errors {
                err = err.with_related(
                    e.loc.unwrap_or_else(|| fallback.clone()),
                    format!("{}: {} {}", d.as_str(), e.code.as_str(), e.message),
                );
            }
            return Err(Box::new(err));
        }
        let (d, loc, v) = values.remove(0);
        if errors.is_empty() && values.iter().all(|(_, _, other)| *other == v) {
            return Ok(v);
        }
        let mut err = Diagnostic::error(
            codes::E14_7,
            format!("dialects disagree on {what} (reference: {})", d.as_str()),
        )
        .at(loc);
        for (other, site, value) in values {
            let status = if value == v { "same value" } else { "different value" };
            err = err.with_related(site, format!("{}: {status}", other.as_str()));
        }
        for (other, e) in errors {
            err = err.with_related(
                e.loc.unwrap_or_else(|| fallback.clone()),
                format!("{}: {} {}", other.as_str(), e.code.as_str(), e.message),
            );
        }
        Err(Box::new(err))
    }
}
