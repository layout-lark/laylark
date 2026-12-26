//! E.5 fields for the typed I-10 / I-10a recording and replay entry points.
//! The evaluator owns semantic checks (including unused mounts and overrides).
use super::*;
use laylark_diag::{Context, PreflightStage, codes};

pub(super) fn invalid(at: &str, why: &'static str) -> Problem {
    let code = match at {
        "/single_cell/name" => codes::E2_2,
        _ if at == "/netlist_map" || at.starts_with("/netlist_map/") => codes::E14_1,
        _ if matches!(
            at.strip_prefix("/single_cell/").and_then(|p| p.split('/').next()),
            Some("dbu" | "grid" | "units" | "libname" | "gds_header" | "netlists")
        ) =>
        {
            codes::E5_4
        }
        _ => codes::E4_10,
    };
    let stage =
        if code == codes::E14_1 { PreflightStage::NetlistMap } else { PreflightStage::Assembly };
    let mut d = Diagnostic::error(code, why);
    d.context = Some(Context::ConfigPreflight { stage, json_pointer: at.into() });
    Problem::Diagnostic(Box::new(d))
}

/// Keep the JSON pointer through shape checks. Never include host path values in errors.
pub(super) struct Field<'a> {
    pub(super) value: &'a Json,
    path: String,
}

impl<'a> Field<'a> {
    pub(super) fn bad(&self) -> Problem {
        invalid(&self.path, "invalid configuration field")
    }
    fn at(&self, key: &str) -> String {
        format!("{}/{}", self.path, key.replace('~', "~0").replace('/', "~1"))
    }
    pub(super) fn object(&self) -> Job<&'a BTreeMap<String, Json>> {
        let Json::Object(m) = self.value else { return Err(self.bad()) };
        Ok(m)
    }
    pub(super) fn only(&self, names: &[&str]) -> Job<()> {
        for k in self.object()?.keys() {
            if !names.contains(&k.as_str()) {
                return Err(invalid(&self.at(k), "unknown configuration field"));
            }
        }
        Ok(())
    }
    pub(super) fn get(&self, key: &str) -> Option<Self> {
        let Json::Object(m) = self.value else { return None };
        Some(Self { value: m.get(key)?, path: self.at(key) })
    }
    pub(super) fn nullable(&self, key: &str) -> Option<Self> {
        self.get(key).filter(|f| f.value != &Json::Null)
    }
    pub(super) fn required(&self, key: &str) -> Job<Self> {
        self.get(key).ok_or_else(|| invalid(&self.at(key), "missing configuration field"))
    }
    pub(super) fn string(&self) -> Job<String> {
        text(self.value).map(str::to_owned).map_err(|_| self.bad())
    }
    pub(super) fn name(&self, key: &str) -> Job<String> {
        self.required(key)?.string()
    }
    pub(super) fn optional(&self, key: &str) -> Job<Option<String>> {
        self.nullable(key).map(|v| v.string()).transpose()
    }
    pub(super) fn map<T>(&self, mut read: impl FnMut(Self) -> Job<T>) -> Job<BTreeMap<String, T>> {
        self.object()?
            .iter()
            .map(|(k, value)| Ok((k.clone(), read(Self { value, path: self.at(k) })?)))
            .collect()
    }
    pub(super) fn strings(&self, key: &str) -> Job<Option<BTreeMap<String, String>>> {
        self.nullable(key).map(|v| v.map(|x| x.string())).transpose()
    }
    pub(super) fn list<T>(&self, mut read: impl FnMut(Self) -> Job<T>) -> Job<Vec<T>> {
        let Json::Array(a) = self.value else { return Err(self.bad()) };
        a.iter()
            .enumerate()
            .map(|(i, value)| read(Self { value, path: format!("{}/{i}", self.path) }))
            .collect()
    }
    fn directory(&self, base: &VPath) -> Job<VPath> {
        directory(base, &self.string()?).ok_or_else(|| self.bad())
    }
    fn directories(&self, base: &VPath) -> Job<Vec<VPath>> {
        if !matches!(self.value, Json::Array(a) if a.len() <= 64) {
            return Err(self.bad());
        }
        self.list(|p| p.directory(base))
    }
    fn mount(&self, base: &VPath) -> Job<eval::MountedRoot> {
        self.only(&[
            "path",
            "mounts",
            "label",
            "gds_names",
            "kind",
            "maturity",
            "visibility",
            "allow_overrides",
        ])?;
        let mut root = eval::MountedRoot::new(self.required("path")?.directory(base)?);
        root.label = self.optional("label")?;
        if let Some(f) = self.get("kind") {
            root.kind = eval::MountKind::parse(&f.string()?).ok_or_else(|| f.bad())?;
        }
        if let Some(f) = self.get("maturity") {
            root.maturity = eval::MountMaturity::parse(&f.string()?).ok_or_else(|| f.bad())?;
        }
        if let Some(f) = self.get("visibility") {
            root.visibility = eval::MountVisibility::parse(&f.string()?).ok_or_else(|| f.bad())?;
        }
        if let Some(f) = self.get("allow_overrides") {
            root.allow_overrides =
                eval::AllowOverrides::parse(&f.string()?).ok_or_else(|| f.bad())?;
        }
        root.mounts = self.strings("mounts")?.unwrap_or_default();
        if let Some(names) = self.nullable("gds_names") {
            root.gds_names = names.list(|r| {
                r.only(&["pattern", "template"])?;
                Ok(eval::GdsName { pattern: r.name("pattern")?, template: r.name("template")? })
            })?;
        }
        Ok(root)
    }
    fn redirect(self) -> Job<eval::LoadOverride> {
        self.only(&[
            "caller_root",
            "caller_file",
            "from_path",
            "from_symbol",
            "to_root",
            "to_path",
            "to_symbol",
        ])?;
        Ok(eval::LoadOverride {
            caller_root: self.name("caller_root")?,
            caller_file: self.optional("caller_file")?,
            from_path: self.name("from_path")?,
            from_symbol: self.name("from_symbol")?,
            to_root: self.name("to_root")?,
            to_path: self.name("to_path")?,
            to_symbol: self.name("to_symbol")?,
        })
    }
    fn netlist(&self, base: &VPath) -> Job<eval::NetlistOverride> {
        self.only(&["path", "format", "section", "md5", "roots"])?;
        Ok(eval::NetlistOverride {
            path: self.name("path")?,
            format: self.optional("format")?,
            section: self.optional("section")?,
            md5: self.optional("md5")?,
            roots: self.nullable("roots").map(|r| r.directories(base)).transpose()?,
        })
    }
}

fn directory(base: &VPath, name: &str) -> Option<VPath> {
    if name.len() > 1024 || name.split('/').count() > 64 || name.split('/').any(|s| s == ".git") {
        return None;
    }
    base.resolve(name).ok().filter(|p| !p.touches_git())
}

// Typed SingleCell and NetlistOverride cannot represent malformed rows.
// Ask the native E.5 decoder to order a rejected row against the rest of the
// assembly. Physical locators precede declarations, and external overrides
// follow module initialization. A successful record still runs exactly once.
fn staged_error(source: &Source<'_>, doc: &Field<'_>, base: &VPath, fallback: Problem) -> Job<()> {
    let mut fields = doc.object()?.clone();
    fields.insert("schema".into(), Json::String("laylark.eval_config".into()));
    fields.insert("schema_version".into(), Json::String("0.2".into()));
    fields.entry("roots".into()).or_insert_with(|| {
        Json::Object(
            [(
                "workspace".into(),
                Json::Object([("path".into(), Json::String(".".into()))].into()),
            )]
            .into(),
        )
    });
    if doc.nullable("single_cell").is_none() {
        fields.insert("entry_root".into(), Json::String(source.config.entry_root.clone()));
    }
    let limits = source.config.limits;
    let limits = [
        ("steps", limits.steps),
        ("memory_bytes", limits.memory_bytes),
        ("depth", limits.depth.into()),
        ("rational_bits", limits.number_bits),
    ];
    fields.insert(
        "resource_limits".into(),
        Json::Object(
            limits.into_iter().map(|(key, n)| (key.into(), Json::Number(n.to_string()))).collect(),
        ),
    );
    let json = Json::Object(fields).encode()?;
    let delivery = eval::deliver_config(&source.host, json.as_bytes(), &|s| directory(base, s))?;
    match delivery.outcome {
        Err(e) => Err(diagnostics::error(e, &source.config, true, source.session_limit)),
        Ok(_) => Err(fallback),
    }
}

pub(super) fn decode(
    source: &mut Source<'_>,
    json: &Json,
    base: &VPath,
    document: bool,
    recording: bool,
) -> Job<()> {
    let doc = Field { value: json, path: String::new() };
    doc.only(&[
        "schema",
        "schema_version",
        "entry_file",
        "entry_root",
        "entry_name",
        "roots",
        "single_cell",
        "load_overrides",
        "netlist_map",
        "gds_search_paths",
        "mode",
        "lenient",
        "resource_limits",
        "check_level",
        "check_tops",
        "extensions",
        "production",
    ])?;
    let document = document || doc.get("schema").is_some() || doc.get("schema_version").is_some();
    if document {
        for (k, expected) in [("schema", "laylark.eval_config"), ("schema_version", "0.2")] {
            let field = doc.required(k)?;
            if field.string()? != expected {
                return Err(field.bad());
            }
        }
        doc.required("roots")?;
    }
    let cfg = &mut source.config;
    let opts = &mut source.options;
    if let Some(p) = doc.get("production") {
        let Json::Bool(b) = p.value else { return Err(p.bad()) };
        cfg.production = *b;
    }
    if let Some(roots) = doc.get("roots") {
        cfg.roots = roots.map(|r| r.mount(base))?;
    } else {
        cfg.roots.insert("workspace".into(), eval::MountedRoot::new(base.clone()));
    }
    if let Some(rules) = doc.get("load_overrides") {
        cfg.load_overrides = rules.list(Field::redirect)?;
    }
    cfg.entry_name = doc.optional("entry_name")?;
    let single = doc.nullable("single_cell");
    if single.is_some() {
        if cfg.entry_name.is_some() {
            return Err(invalid("/entry_name", "conflicting entry selections"));
        }
        for key in ["entry_file", "entry_root"] {
            if let Some(conflict) = doc.get(key) {
                return Err(conflict.bad());
            }
        }
    } else {
        cfg.entry_file = doc.name("entry_file")?;
        cfg.entry_root = if !document && doc.get("entry_root").is_none() {
            "workspace".into()
        } else {
            doc.name("entry_root")?
        };
    }
    if let Some(paths) = doc.get("gds_search_paths") {
        opts.gds_search_paths = paths.directories(base)?;
    }
    if let Some(mode) = doc.get("mode") {
        opts.lenient = match mode.string()?.as_str() {
            "conservative" => false,
            "lenient" => true,
            _ => return Err(mode.bad()),
        };
    }
    if let Some(l) = doc.get("lenient") {
        if !opts.lenient {
            return Err(invalid("/lenient", "relaxations require lenient mode"));
        }
        l.only(&["sqrt_floor_to", "grid", "rounding"])?;
        opts.netlist_rounding = l.get("sqrt_floor_to").map(|v| single::exact(&v)).transpose()?;
        if let Some(g) = l.get("grid") {
            opts.measurement_default = Some((single::exact(&g)?, l.name("rounding")?));
        }
    }
    if let Some(l) = doc.get("resource_limits") {
        let limits = &mut cfg.limits;
        let rows = l.map(|n| small::<u64>(n.value).map_err(|_| n.bad()))?;
        if let Some(&n) = rows.get("memory_bytes").or_else(|| rows.get("memory")) {
            limits.memory_bytes = limits.memory_bytes.min(n);
        }
        source.vertices = rows.get("max_vertices").copied().unwrap_or(u64::MAX);
        source.occurrences = rows.get("max_occurrences").copied().unwrap_or(u64::MAX);
        if let Some(&n) = rows.get("steps") {
            limits.steps = limits.steps.min(n);
        }
        if let Some(&n) = rows.get("depth") {
            limits.depth = n.try_into().unwrap_or(u32::MAX);
        }
        if let Some(&n) = rows.get("rational_bits") {
            limits.number_bits = n;
        }
    }
    if let Some(l) = doc.get("check_level") {
        source.level = match l.value {
            Json::Number(_) => {
                laylark_check::CheckLevel::Depth(small(l.value).map_err(|_| l.bad())?)
            }
            Json::String(s) if s == "auto" => laylark_check::CheckLevel::Auto,
            Json::String(s) if s == "full" => laylark_check::CheckLevel::Full,
            _ => return Err(l.bad()),
        };
    }
    if let Some(t) = doc.get("check_tops") {
        source.tops = t.list(|v| v.string())?;
        if source.tops.is_empty()
            || source.tops.iter().any(String::is_empty)
            || source.tops.iter().collect::<BTreeSet<_>>().len() != source.tops.len()
        {
            return Err(t.bad());
        }
    }
    if let Some(ext) = doc.get("extensions") {
        ext.map(|v| v.object().map(|_| ()))?;
    }
    if let Some(cell) = single {
        opts.single_cell = match single::decode(&cell) {
            Ok(target) => Some(target),
            Err(e) => return staged_error(source, &doc, base, e),
        };
    }
    if let Some(map) = doc.get("netlist_map") {
        cfg.netlist_map = match map.map(|n| n.netlist(base)) {
            Ok(entries) => entries,
            Err(e) if recording => return staged_error(source, &doc, base, e),
            Err(e) => return Err(e),
        };
    }
    Ok(())
}
