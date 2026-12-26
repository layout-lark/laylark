//! I-10 module inspection always reads the retained revision.
use super::Snapshot;
use laylark_eval::{FunctionKind, LoadedSource, Signature};
use laylark_record::sidecar::Json;
use std::collections::BTreeSet;

// The evaluator selects declarations in the entry module by their original
// names. Assigning the same callable to another binding creates no new entry.
fn declared_here(module: &LoadedSource, name: &str, sig: &Signature<'_>) -> bool {
    sig.name == name && sig.path == module.path()
}

impl Snapshot {
    pub(crate) fn file(&self, request: Json) -> Result<String, u16> {
        let Json::Object(mut fields) = request else { return Err(400) };
        let (Some(Json::String(root)), Some(Json::String(file))) =
            (fields.get("root"), fields.get("file"))
        else {
            return Err(400);
        };
        if fields.len() != 2 {
            return Err(400);
        }
        // Check the exact logical pair before consulting any path. Two
        // grants can alias the same directory without sharing authority.
        let inputs = self
            .recording
            .evidence
            .fields()
            .get("source_inputs")
            .and_then(|v| v.get("sources"))
            .and_then(|v| v.as_array())
            .ok_or(500u16)?;
        let index = inputs
            .iter()
            .position(|row| {
                row.get("root").and_then(|v| v.as_str()) == Some(root)
                    && row.get("file").and_then(|v| v.as_str()) == Some(file)
            })
            .ok_or(404u16)?;
        let path = self.sources.get(index).ok_or(500u16)?;
        let bytes = self.host().read(path).map_err(|_| 500u16)?.ok_or(404u16)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| 500u16)?;
        let editable = self.editable_entry()
            && self.entry_path.as_ref() == Some(path)
            && root == &self.cfg.entry_root
            && file == &self.cfg.entry_file;
        fields.insert("readonly".into(), Json::Bool(!editable));
        fields.insert("text".into(), Json::String(text.into()));
        Json::Object(fields).encode().map_err(|_| 503)
    }

    pub(crate) fn validate_entry(&self, name: &str) -> Result<(), u16> {
        let project = laylark_eval::load(self.host(), &self.cfg).map_err(|_| 409u16)?;
        let module = project.sources().get(project.entry()).ok_or(409u16)?;
        match project.export(project.entry(), name).and_then(|v| v.signature()) {
            Some(sig) if sig.kind == FunctionKind::Entry && declared_here(module, name, &sig) => {
                Ok(())
            }
            _ => Err(400),
        }
    }

    pub(crate) fn modules(&self) -> Result<String, u16> {
        let mut modules = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cfg = self.cfg.clone();
        let mut load = |cfg: &laylark_eval::Config| {
            let project = laylark_eval::load(self.host(), cfg).map_err(|_| 409u16)?;
            for (i, m) in project.sources().iter().enumerate() {
                if !seen.insert((m.root().to_owned(), m.file().to_owned())) {
                    continue;
                }
                let mut exports = Vec::new();
                for name in m.exports() {
                    let value = project.export(i, name).ok_or(409u16)?;
                    let mut fields = std::collections::BTreeMap::from([
                        ("name".into(), Json::String(name.into())),
                        ("type".into(), Json::String(value.type_name().into())),
                    ]);
                    if let Some(sig) = value.signature() {
                        let kind = match sig.kind {
                            FunctionKind::Cell => "cell",
                            FunctionKind::Entry if declared_here(m, name, &sig) => "entry",
                            FunctionKind::Entry => "alias",
                            FunctionKind::Function => "function",
                        };
                        fields.insert("kind".into(), Json::String(kind.into()));
                        fields.insert(
                            "parameters".into(),
                            Json::Array(
                                sig.parameters().map(|p| Json::String(p.name.into())).collect(),
                            ),
                        );
                    }
                    exports.push(Json::Object(fields));
                }
                modules.push(Json::Object(
                    [
                        ("root".into(), Json::String(m.root().into())),
                        ("file".into(), Json::String(m.file().into())),
                        ("path".into(), Json::String(m.file().into())),
                        ("exports".into(), Json::Array(exports)),
                    ]
                    .into(),
                ));
            }
            Ok::<_, u16>(project.entry())
        };
        let entry = if let Some(single) = &self.opts.single_cell {
            cfg.entry_root.clone_from(&single.root);
            cfg.entry_file.clone_from(&single.file);
            let index = load(&cfg)?;
            cfg.entry_root.clone_from(&single.tech.root);
            cfg.entry_file.clone_from(&single.tech.file);
            load(&cfg)?;
            index
        } else {
            load(&cfg)?
        };
        let active = if self.opts.single_cell.is_some() {
            Json::Null
        } else {
            let target = self
                .recording
                .report
                .fields()
                .get("entry")
                .and_then(|entry| entry.get("target"))
                .and_then(|target| target.as_str())
                .ok_or(500u16)?;
            Json::String(target.into())
        };
        let mut fields = std::collections::BTreeMap::from([
            ("entry_name".into(), active),
            ("entry".into(), Json::Number(entry.to_string())),
            ("modules".into(), Json::Array(modules)),
        ]);
        if self.readonly() {
            fields.insert("readonly_envelope".into(), Json::Bool(true));
            if let Some(Json::Array(modules)) = fields.get_mut("modules") {
                for m in modules {
                    if let Json::Object(row) = m {
                        row.insert("readonly".into(), Json::Bool(true));
                    }
                }
            }
        }
        let bytes = self.recording.generated.gds_length;
        if bytes > 16 << 20 {
            fields.insert("has_inventory".into(), Json::Bool(true));
            fields.insert("gds_bytes".into(), Json::Number(bytes.to_string()));
        }
        Json::Object(fields).encode().map_err(|_| 503u16)
    }
}
