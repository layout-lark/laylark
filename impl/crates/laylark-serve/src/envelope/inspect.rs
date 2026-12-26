use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntrySummary {
    pub mode: String,
    pub root: Option<String>,
    pub file: Option<String>,
    pub entry_name: Option<String>,
    pub cell: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineFile {
    pub virtual_path: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Debug, Clone)]
pub struct EnvelopeInspection {
    pub entry_summary: Option<EntrySummary>,
    pub local_directories: Vec<LocalDirectory>,
    pub remote_files: Vec<RemoteFile>,
    pub inline_files: Vec<InlineFile>,
    pub remote_origins: Vec<String>,
    pub inline_file_count: usize,
    pub inline_bytes: u64,
    pub total_files: usize,
    pub total_bytes: u64,
    pub has_local: bool,
    pub has_remote: bool,
    pub envelope_sha256: String,
}
#[derive(Debug, Clone)]
pub struct LocalDirectory {
    pub key: String,
    pub path: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: Vec<LocalFile>,
}
#[derive(Debug, Clone)]
pub struct LocalFile {
    pub rel_path: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Debug, Clone)]
pub struct RemoteFile {
    pub virtual_path: String,
    pub url: String,
    pub origin: String,
    pub size: u64,
    pub sha256: String,
}
fn opt_str(m: &Map, k: &str) -> Option<String> {
    match m.get(k) {
        Some(Json::String(s)) => Some(s.clone()),
        _ => None,
    }
}
fn extract_entry_summary(config: &str) -> Option<EntrySummary> {
    let Json::Object(m) = crate::config::fields(config.as_bytes())? else {
        return None;
    };
    if let Some(Json::Object(sc)) = m.get("single_cell") {
        return Some(EntrySummary {
            mode: "single_cell".into(),
            root: opt_str(sc, "root"),
            file: opt_str(sc, "file"),
            entry_name: None,
            cell: opt_str(sc, "cell"),
        });
    }
    let root = opt_str(&m, "entry_root");
    let file = opt_str(&m, "entry_file");
    let entry_name = opt_str(&m, "entry_name");
    if root.is_some() || file.is_some() || entry_name.is_some() {
        return Some(EntrySummary { mode: "entry".into(), root, file, entry_name, cell: None });
    }
    None
}
impl WorkspaceEnvelope {
    pub fn inspect(&self) -> EnvelopeInspection {
        let mut origins = BTreeSet::new();
        let mut local_directories = Vec::new();
        let mut remote_files = Vec::new();
        let mut inline_files = Vec::new();
        let (mut inline_file_count, mut inline_bytes, mut total_files, mut total_bytes) =
            (0, 0, 0, 0);
        for (key, dir) in &self.directories {
            let mut files = Vec::new();
            for (name, f) in &dir.files {
                total_files += 1;
                total_bytes += f.size;
                match &f.source {
                    Source::Text(_) => {
                        inline_file_count += 1;
                        inline_bytes += f.size;
                        inline_files.push(InlineFile {
                            virtual_path: format!("{key}/{name}"),
                            size: f.size,
                            sha256: f.sha256.clone(),
                        });
                    }
                    Source::Local => files.push(LocalFile {
                        rel_path: name.clone(),
                        size: f.size,
                        sha256: f.sha256.clone(),
                    }),
                    Source::Remote { url, origin } => {
                        origins.insert(origin.clone());
                        remote_files.push(RemoteFile {
                            virtual_path: format!("{key}/{name}"),
                            url: url.clone(),
                            origin: origin.clone(),
                            size: f.size,
                            sha256: f.sha256.clone(),
                        });
                    }
                }
            }
            if let Some(p) = &dir.path {
                local_directories.push(LocalDirectory {
                    key: key.clone(),
                    path: p.to_string_lossy().into_owned(),
                    file_count: files.len(),
                    total_bytes: files.iter().map(|f| f.size).sum(),
                    files,
                });
            }
        }
        EnvelopeInspection {
            entry_summary: extract_entry_summary(&self.config),
            has_local: !local_directories.is_empty(),
            has_remote: !remote_files.is_empty(),
            local_directories,
            remote_files,
            inline_files,
            remote_origins: origins.into_iter().collect(),
            inline_file_count,
            inline_bytes,
            total_files,
            total_bytes,
            envelope_sha256: self.digest.clone(),
        }
    }
}

impl EnvelopeInspection {
    /// JSON for native confirmation dialogs. Contains private host paths.
    pub fn to_json(&self) -> String {
        fn obj<const N: usize>(rows: [(&str, Json); N]) -> Json {
            Json::Object(rows.into_iter().map(|(k, v)| (k.into(), v)).collect())
        }
        fn num(n: impl ToString) -> Json {
            Json::Number(n.to_string())
        }
        let local = self
            .local_directories
            .iter()
            .map(|d| {
                let files = d
                    .files
                    .iter()
                    .map(|f| {
                        obj([
                            ("rel_path", Json::String(f.rel_path.clone())),
                            ("sha256", Json::String(f.sha256.clone())),
                            ("size", num(f.size)),
                        ])
                    })
                    .collect();
                obj([
                    ("key", Json::String(d.key.clone())),
                    ("path", Json::String(d.path.clone())),
                    ("file_count", num(d.file_count)),
                    ("total_bytes", num(d.total_bytes)),
                    ("files", Json::Array(files)),
                ])
            })
            .collect();
        let remote = self
            .remote_files
            .iter()
            .map(|f| {
                obj([
                    ("virtual_path", Json::String(f.virtual_path.clone())),
                    ("origin", Json::String(f.origin.clone())),
                    ("url", Json::String(f.url.clone())),
                    ("sha256", Json::String(f.sha256.clone())),
                    ("size", num(f.size)),
                ])
            })
            .collect();
        let inline = self
            .inline_files
            .iter()
            .map(|f| {
                obj([
                    ("virtual_path", Json::String(f.virtual_path.clone())),
                    ("sha256", Json::String(f.sha256.clone())),
                    ("size", num(f.size)),
                ])
            })
            .collect();
        let entry_summary = match &self.entry_summary {
            None => Json::Null,
            Some(e) => {
                let opt =
                    |v: &Option<String>| v.as_ref().map_or(Json::Null, |s| Json::String(s.clone()));
                obj([
                    ("mode", Json::String(e.mode.clone())),
                    ("root", opt(&e.root)),
                    ("file", opt(&e.file)),
                    ("entry_name", opt(&e.entry_name)),
                    ("cell", opt(&e.cell)),
                ])
            }
        };
        obj([
            ("entry_summary", entry_summary),
            ("local_directories", Json::Array(local)),
            ("remote_files", Json::Array(remote)),
            ("inline_files", Json::Array(inline)),
            (
                "remote_origins",
                Json::Array(self.remote_origins.iter().cloned().map(Json::String).collect()),
            ),
            ("inline_file_count", num(self.inline_file_count)),
            ("inline_bytes", num(self.inline_bytes)),
            ("total_files", num(self.total_files)),
            ("total_bytes", num(self.total_bytes)),
            ("has_local", Json::Bool(self.has_local)),
            ("has_remote", Json::Bool(self.has_remote)),
            ("envelope_sha256", Json::String(self.envelope_sha256.clone())),
        ])
        .encode()
        .expect("fixed-depth inspection with integer fields")
    }
}
