use super::{Options, Result, random};
use laylark_host::{Host, RootKind, VPath};
use laylark_serve::{ArgumentJson as Json, envelope::WorkspaceEnvelope, resolve_grant, sha256_hex};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 8 << 20;
const FRAME: usize = 65536;
const CONFIG: &str = "eval-config.json";
const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let n = u32::from_be_bytes(word);
        for i in 0..4 {
            out.push(if i > chunk.len() {
                '='
            } else {
                B64[((n >> (18 - i * 6)) & 63) as usize] as char
            });
        }
    }
    out
}

fn decode(text: &str) -> Result<Vec<u8>> {
    if text.len() > 32 << 20 || !text.len().is_multiple_of(4) {
        return Err("invalid PNG size".into());
    }
    let mut table = [255u8; 256];
    for (i, &c) in B64.iter().enumerate() {
        table[c as usize] = i as u8;
    }
    let mut data = Vec::with_capacity(text.len() / 4 * 3);
    for group in text.as_bytes().chunks_exact(4) {
        let mut n = 0u32;
        for &c in group {
            let d = if c == b'=' { 0 } else { table[c as usize] };
            if d > 63 {
                return Err("invalid base64".into());
            }
            n = n << 6 | d as u32;
        }
        data.extend_from_slice(&n.to_be_bytes()[1..]);
    }
    if text.ends_with('=') {
        data.pop();
    }
    if text.ends_with("==") {
        data.pop();
    }
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") || encode(&data) != text {
        return Err("invalid PNG data".into());
    }
    Ok(data)
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut buf)?;
    if buf.len() > limit {
        return Err("file exceeds size limit".into());
    }
    Ok(buf)
}

#[derive(Default)]
struct Snapshot {
    files: BTreeMap<String, Value>,
    sizes: Vec<Value>,
    total: usize,
    styles: Vec<String>,
}

fn check_path(name: &str) -> Result<()> {
    if name.len() > 1024
        || name.split('/').count() > 64
        || name.contains(['\\', ':'])
        || name
            .split('/')
            .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git"))
    {
        return Err("invalid or oversized virtual path".into());
    }
    Ok(())
}

impl Snapshot {
    fn add(&mut self, name: &str, data: &[u8]) -> Result<()> {
        check_path(name)?;
        self.total += data.len();
        if self.files.len() >= 512
            || self.total > MAX_BYTES
            || (name == CONFIG && data.len() > FRAME)
        {
            return Err("workspace exceeds Wasm limits".into());
        }
        let file = if let Ok(s) = std::str::from_utf8(data) {
            json!({"encoding":"utf-8","data":s})
        } else {
            json!({"encoding":"base64","data":encode(data)})
        };
        if self.files.insert(name.into(), file).is_some() {
            return Err("duplicate virtual path".into());
        }
        if name.ends_with(".styles.json") {
            self.styles.push(name.to_owned())
        }
        self.sizes.push(json!({"path":name,"length":data.len()}));
        Ok(())
    }

    fn walk(&mut self, dir: &Path, prefix: &str, kind: Kind) -> Result<()> {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| "non-UTF8 filename")?;
            if name.starts_with('.')
                || matches!(name.as_str(), "target" | "node_modules" | "__pycache__")
            {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let path = item.path();
            let ty = item.file_type()?;
            if ty.is_dir() && !matches!(kind, Kind::Sibling) {
                check_path(&rel)?;
                self.walk(&resolve_grant(&path)?, &rel, kind)?;
            } else if ty.is_file() && kind.accepts(&name) && !self.files.contains_key(&rel) {
                if !path.canonicalize()?.starts_with(dir) {
                    return Err("file outside grant".into());
                }
                self.add(&rel, &read(&path, MAX_BYTES - self.total)?)?;
            }
        }
        Ok(())
    }

    // Keep neighboring sources for switching entry points, but do not ship
    // unrelated subprojects just because they share a parent directory.
    fn loose(&mut self, base: &Path, entry: &str) -> Result<()> {
        self.walk(base, "", Kind::Sibling)?;
        self.walk(base, "", Kind::NestedDeps)?;
        let mut host = laylark_host_fs::FsHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, base)?);
        let mut cfg = laylark_eval::Config {
            entry_file: entry.into(),
            entry_root: "workspace".into(),
            ..Default::default()
        };
        cfg.roots
            .insert("workspace".into(), laylark_eval::MountedRoot::new(root));
        // Leave source diagnostics to Wasm so push failure follows the normal rollback path.
        if let Ok(project) = laylark_eval::load(&host, &cfg) {
            for source in project.sources() {
                if !self.files.contains_key(source.file()) {
                    let bytes = host.read(source.path())?.ok_or("missing imported module")?;
                    self.add(source.file(), &bytes)?;
                }
            }
        }
        Ok(())
    }

    fn finish(self, project: Value) -> Result<Value> {
        let mut control =
            json!({"op":"record","revision":u64::MAX.to_string(),"cache":false,"files":self.sizes});
        for (key, field) in [
            ("evalConfig", "eval_config"),
            ("entryFile", "entry_file"),
            ("entryName", "entry_name"),
        ] {
            if !project[key].is_null() {
                control[field] = project[key].clone();
            }
        }
        if serde_json::to_vec(&control)?.len() > FRAME {
            return Err("Wasm control exceeds 65536 bytes".into());
        }
        Ok(json!({"project":project,"files":self.files,"styles":self.styles}))
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Sibling,
    NestedDeps,
    Source,
    Netlist,
    Gds,
}
impl Kind {
    fn accepts(self, name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        match self {
            Self::Source | Self::Sibling => {
                n.ends_with(".lyk") || n.ends_with(".styles.json") || is_netlist(&n) || is_gds(&n)
            }
            Self::NestedDeps => is_netlist(&n) || is_gds(&n),
            Self::Gds => is_gds(&n),
            Self::Netlist => is_netlist(&n),
        }
    }
}
fn is_netlist(n: &str) -> bool {
    [
        ".sp", ".spi", ".spice", ".cir", ".cdl", ".scs", ".net", ".ckt", ".inc", ".lib",
    ]
    .iter()
    .any(|e| n.ends_with(e))
}
fn is_gds(n: &str) -> bool {
    [".gds", ".gds2", ".gdsii"].iter().any(|e| n.ends_with(e))
}

fn object(v: &mut Json) -> Result<&mut BTreeMap<String, Json>> {
    if let Json::Object(map) = v {
        Ok(map)
    } else {
        Err("expected config object".into())
    }
}

// Only directory grants are translated. In particular, single_cell numbers
// and override arguments never pass through a floating point JSON codec.
fn config(text: &str, base: &Path, o: &Options, snap: &mut Snapshot) -> Result<()> {
    if text.len() > FRAME {
        return Err("config exceeds 65536 bytes".into());
    }
    let mut doc = Json::parse(text)?;
    let fields = object(&mut doc)?;
    let mut grants = BTreeMap::<PathBuf, String>::new();
    let mut mount = |v: &mut Json, kind: Kind| -> Result<()> {
        let Json::String(name) = v else {
            return Err("expected directory".into());
        };
        let dir = resolve_grant(&base.join(&*name))?;
        let prefix = if let Ok(relative) = dir.strip_prefix(base) {
            relative.to_string_lossy().replace('\\', "/")
        } else {
            if !o.allow.iter().any(|p| dir.starts_with(p)) {
                return Err("external directory requires --allow DIR".into());
            }
            let alias = format!("_grant{}", grants.len());
            grants.entry(dir.clone()).or_insert(alias).clone()
        };
        if !prefix.is_empty() {
            check_path(&prefix)?;
        }
        if Path::new(name).is_absolute()
            || name.contains(['\\', ':'])
            || name.split('/').any(|s| s == "..")
        {
            *name = if prefix.is_empty() {
                ".".into()
            } else {
                prefix.clone()
            };
        }
        if name.len() > 1024 || name.split('/').count() > 64 {
            return Err("invalid directory length".into());
        }
        snap.walk(&dir, &prefix, kind)
    };
    for row in object(fields.get_mut("roots").ok_or("missing roots")?)?.values_mut() {
        mount(
            object(row)?.get_mut("path").ok_or("missing root path")?,
            Kind::Source,
        )?;
    }
    let mut count = 0;
    let mut search = |list: Option<&mut Json>, kind| -> Result<()> {
        if let Some(Json::Array(items)) = list {
            count += items.len();
            if count > 64 {
                return Err("too many search directories".into());
            }
            for item in items {
                mount(item, kind)?;
            }
        }
        Ok(())
    };
    search(fields.get_mut("gds_search_paths"), Kind::Gds)?;
    if let Some(Json::Object(map)) = fields.get_mut("netlist_map") {
        for row in map.values_mut() {
            search(object(row)?.get_mut("roots"), Kind::Netlist)?;
        }
    }
    if let Some(entry) = &o.entry {
        fields.insert("entry_name".into(), Json::String(entry.clone()));
    }
    snap.add(CONFIG, doc.encode()?.as_bytes())
}

fn envelope(bytes: &[u8], o: &Options, snap: &mut Snapshot) -> Result<()> {
    if o.entry.is_some() {
        return Err("workspace envelopes cannot override --entry".into());
    }
    let env = WorkspaceEnvelope::parse(bytes)?;
    let info = env.inspect();
    let mut config = Json::parse(env.eval_config())?;
    let fields = object(&mut config)?;
    let mut search_count = match fields.get("gds_search_paths") {
        Some(Json::Array(items)) => items.len(),
        _ => 0,
    };
    if let Some(Json::Object(map)) = fields.get_mut("netlist_map") {
        for row in map.values_mut() {
            if let Some(Json::Array(items)) = object(row)?.get("roots") {
                search_count += items.len();
            }
        }
    }
    if search_count > 64 {
        return Err("too many search directories".into());
    }
    if info.has_remote || info.total_files >= 512 || info.total_bytes > MAX_BYTES as u64 {
        return Err("remote or oversized envelope".into());
    }
    let mut paths: Vec<_> = info
        .inline_files
        .into_iter()
        .map(|f| f.virtual_path)
        .collect();
    for dir in info.local_directories {
        let root = resolve_grant(Path::new(&dir.path))?;
        if !o.allow.iter().any(|a| root.starts_with(a)) {
            return Err("local envelope directory requires --allow DIR".into());
        }
        paths.extend(
            dir.files
                .into_iter()
                .map(|f| format!("{}/{}", dir.key, f.rel_path)),
        );
    }
    let workspace = env.materialize(&Default::default())?;
    for path in paths {
        let (key, rel) = path.split_once('/').ok_or("invalid envelope path")?;
        let file = workspace
            .resolve(key)
            .ok_or("missing grant")?
            .join(rel)
            .map_err(|_| "invalid path")?;
        snap.add(&path, &workspace.host().read(&file)?.ok_or("missing file")?)?;
    }
    snap.add(CONFIG, env.eval_config().as_bytes())
}

fn resolve(path: &Path) -> Result<PathBuf> {
    if !path.is_dir() {
        return Ok(path.to_owned());
    }
    for name in [CONFIG, "main.lyk"] {
        if path.join(name).is_file() {
            return Ok(path.join(name));
        }
    }
    let mut paths = fs::read_dir(path)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|s| s.eq_ignore_ascii_case("lyk")));
    let first = paths.next().ok_or("no workspace entry")?;
    if paths.next().is_some() {
        return Err("ambiguous workspace entry".into());
    }
    Ok(first)
}

pub(super) fn collect(input: &Path, o: &Options) -> Result<Value> {
    let path = resolve(input)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid input")?;
    let lower = name.to_ascii_lowercase();
    if is_gds(&lower) {
        return Err("Standalone GDS is unsupported. Use laylark-viewer <file> instead".into());
    }
    let base = resolve_grant(
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?;
    if !path.is_file() || path.canonicalize()?.parent() != Some(&base) {
        return Err("invalid workspace file".into());
    }
    let mut snap = Snapshot::default();
    if lower.ends_with(".lyk") {
        snap.loose(&base, name)?;
        if !snap.files.contains_key(name) {
            return Err("missing entry".into());
        }
        let mut project = json!({"entryFile":name,"readonly":true});
        if let Some(entry) = &o.entry {
            project["entryName"] = json!(entry);
        }
        return snap.finish(project);
    }
    let bytes = read(&path, 64 << 20)?;
    let closed = laylark_serve::envelope::is_envelope_json(&bytes);
    if closed {
        envelope(&bytes, o, &mut snap)?;
    } else if lower == CONFIG {
        config(std::str::from_utf8(&bytes)?, &base, o, &mut snap)?;
    } else {
        return Err("expected .lyk, workspace, eval-config.json or local envelope".into());
    }
    snap.finish(json!({"evalConfig":CONFIG,"readonly":true,"envelope":closed,"cache":false}))
}

fn publish(path: &Path, data: &[u8], comment: Option<&Value>) -> Result<()> {
    let temp = path.with_file_name(format!(".laylark-{}.tmp", random()?));
    let mut file = fs::File::create_new(&temp)?;
    let result = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        if let Some(row) = comment {
            if row["created"] == true {
                fs::hard_link(&temp, path).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        "conflict".to_string()
                    } else {
                        e.to_string()
                    }
                })?;
                return Ok(());
            }
            let old = read(path, 64 << 20).map_err(|_| "conflict")?;
            if row["baseHash"] != sha256_hex(&old) {
                return Err("conflict".into());
            }
        }
        fs::rename(&temp, path)?;
        Ok(())
    })();
    let _ = fs::remove_file(temp);
    result
}

pub(crate) fn decode_png(text: &str) -> Result<Vec<u8>> {
    decode(text)
}

pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    publish(path, data, None)
}

pub(super) fn finish(o: &Options, job: &Value, result: &Value, ack: &mut Value) -> Result<Value> {
    let mut out = json!({"ok":true,"op":job["op"]});
    match job["op"].as_str() {
        Some("pull") => {
            out["pendingCount"] = result["pendingCount"].clone();
            out["summary"] = result["summary"].clone();
            let files = result["files"].as_array().ok_or("expected files")?;
            if let Some(path) = &o.out {
                match files.as_slice() {
                    [] => {}
                    [row] => {
                        let name = row["path"].as_str().ok_or("missing path")?;
                        let bytes = row["text"].as_str().ok_or("missing text")?.as_bytes();
                        publish(path, bytes, (!o.force).then_some(row))?;
                        ack["baseHashes"] = json!({(name):sha256_hex(bytes)});
                        out["path"] = json!(path);
                        out["bytes"] = bytes.len().into();
                    }
                    _ => return Err("--out requires a single file".into()),
                }
            } else {
                out["files"] = result["files"].clone();
            }
        }
        Some("exec") => {
            out["command"] = job["command"].clone();
            if let Some(path) = &o.out {
                let bytes = decode(result["base64"].as_str().ok_or("missing PNG")?)?;
                publish(path, &bytes, None)?;
                out["path"] = json!(path);
                out["bytes"] = bytes.len().into();
            } else {
                out["result"] = result.clone();
            }
        }
        _ => {
            out["port"] = o.port.into();
            out["result"] = result.clone();
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PathBuf {
        let path = std::env::temp_dir().join(random().unwrap());
        fs::create_dir(&path).unwrap();
        path
    }
    #[test]
    fn quotas() {
        let mut snap = Snapshot::default();
        assert!(snap.add(CONFIG, &vec![0; FRAME + 1]).is_err());
        assert!(check_path(&"x".repeat(1025)).is_err());
        assert!(check_path(&"x/".repeat(65)).is_err());
        assert!(
            Snapshot::default()
                .add("big", &vec![0; MAX_BYTES + 1])
                .is_err()
        );
        let mut snap = Snapshot::default();
        for i in 0..512 {
            snap.add(&format!("{}-{i}", "x".repeat(150)), b"").unwrap();
        }
        assert!(snap.add("overflow", b"").is_err());
        assert!(snap.finish(json!({})).is_err());
        let base = folder();
        let search = json!({"roots":{},"gds_search_paths":vec![".";65]});
        assert!(
            config(
                &search.to_string(),
                &base,
                &Options::default(),
                &mut Snapshot::default()
            )
            .is_err()
        );
        fs::remove_dir(base).unwrap();
    }

    #[test]
    fn entry_and_lossless_grants() -> Result<()> {
        let root = folder();
        let d = root.join("app");
        fs::create_dir(&d)?;
        let mut o = Options::default();
        fs::write(d.join("a.lyk"), "a")?;
        fs::write(d.join("a.styles.json"), "{}")?;
        assert_eq!(collect(&d, &o)?["project"]["entryFile"], "a.lyk");
        fs::write(d.join("b.lyk"), "b")?;
        assert!(collect(&d, &o).is_err());
        fs::write(d.join("main.lyk"), "m")?;
        assert_eq!(collect(&d, &o)?["project"]["entryFile"], "main.lyk");
        let chosen = collect(&d.join("b.lyk"), &o)?;
        assert_eq!(chosen["project"]["entryFile"], "b.lyk");
        assert_eq!(chosen["styles"][0], "a.styles.json");
        assert!(collect(&d.join("layout.gds"), &o).is_err());
        fs::create_dir(root.join("lib"))?;
        fs::write(root.join("lib/module.lyk"), "mod")?;
        fs::write(
            d.join(CONFIG),
            r#"{"roots":{"app":{"path":"."},"lib":{"path":"../lib"}},"load_overrides":[],"single_cell":{"n":123456789012345678901234567890}}"#,
        )?;
        assert!(collect(&d, &o).is_err());
        o.allow.push(root.join("lib").canonicalize()?);
        let data = collect(&d, &o)?;
        let text = data["files"][CONFIG]["data"].as_str().unwrap();
        assert!(text.contains("123456789012345678901234567890") && !text.contains("../"));
        assert_eq!(data["files"]["_grant0/module.lyk"]["data"], "mod");
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn implicit_workspace_dependencies() -> Result<()> {
        let dir = folder();
        fs::create_dir_all(dir.join("support"))?;
        fs::write(dir.join("main.lyk"), "main")?;
        fs::write(dir.join("ota.spi"), ".end")?;
        fs::write(dir.join("cell.gds"), [0xff, 0])?;
        fs::write(dir.join("support/nested.spi"), ".subckt x")?;
        fs::write(dir.join("support/ext_leaf.gds"), [0xff, 2])?;
        fs::write(dir.join("support/unrelated.lyk"), "skip")?;
        fs::write(dir.join(CONFIG), r#"{"roots":{"app":{"path":"."}}}"#)?;
        for input in ["main.lyk", CONFIG] {
            let data = collect(&dir.join(input), &Options::default())?;
            assert_eq!(data["files"]["ota.spi"]["data"], ".end");
            assert_eq!(data["files"]["cell.gds"]["data"], "/wA=");
            assert_eq!(data["files"]["support/nested.spi"]["data"], ".subckt x");
            assert_eq!(data["files"]["support/ext_leaf.gds"]["data"], "/wI=");
            if input == "main.lyk" {
                assert!(data["files"].get("support/unrelated.lyk").is_none());
            }
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn closed_snapshot_checks_digest() -> Result<()> {
        let dir = folder();
        let path = dir.join("envelope.json");
        let mut env = json!({"schema":"laylark.workspace_envelope","schema_version":"0.1",
            "eval_config":r#"{"roots":{"app":{"path":"src"}}}"#,
            "directories":{"src":{"files":{"main.lyk":{"size":3,"sha256":sha256_hex(b"abc"),"text":"abc"}}}}});
        fs::write(&path, env.to_string())?;
        let o = Options::default();
        assert_eq!(collect(&path, &o)?["files"]["src/main.lyk"]["data"], "abc");
        let override_entry = Options {
            entry: Some("alt".into()),
            ..Default::default()
        };
        assert_eq!(
            collect(&path, &override_entry).unwrap_err().to_string(),
            "workspace envelopes cannot override --entry"
        );
        env["directories"]["src"]["files"]["main.lyk"]["text"] = json!("bad");
        fs::write(&path, env.to_string())?;
        assert!(collect(&path, &o).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn pull_and_export_only_publish_to_out() -> Result<()> {
        let dir = folder();
        let out = dir.join("target");
        let mut o = Options {
            out: Some(out.clone()),
            keep: true,
            ..Default::default()
        };
        let mut ack = json!({"keep":o.keep});
        let job = json!({"op":"pull"});
        finish(&o, &job, &json!({"files":[]}), &mut ack)?;
        assert!(!out.exists());
        let mut result = json!({"files":[{"path":"remote","text":"one","created":true}]});
        finish(&o, &job, &result, &mut ack)?;
        assert!(ack["keep"] == true && ack["baseHashes"]["remote"] == sha256_hex(b"one"));
        assert!(finish(&o, &job, &result, &mut ack).is_err());
        result["files"][0] = json!({"path":"remote","text":"two","baseHash":sha256_hex(b"one")});
        finish(&o, &job, &result, &mut ack)?;
        assert!(finish(&o, &job, &result, &mut ack).is_err());
        assert_eq!(fs::read(&out)?, b"two");
        o.force = true;
        finish(&o, &job, &result, &mut ack)?;
        let png = b"\x89PNG\r\n\x1a\n123";
        let job = json!({"op":"exec","command":"export-png"});
        finish(&o, &job, &json!({"base64":encode(png)}), &mut ack)?;
        assert!(finish(&o, &job, &json!({"base64":"!"}), &mut ack).is_err());
        assert_eq!(fs::read(&out)?, png);
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
