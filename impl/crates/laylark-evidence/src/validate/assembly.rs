//! Lexical assembly checks. The caller authorizes and resolves physical paths.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

// Unicode 14.0 identifier tables from laylark-syntax/tools/make_identifier_tables.py.
// Each sorted range contains two inclusive, little-endian u32 endpoints.
const LETTERS: &[u8] = include_bytes!("../../../laylark-syntax/src/lex/identifier-letters.bin");
const DIGITS: &[u8] = include_bytes!("../../../laylark-syntax/src/lex/identifier-digits.bin");

fn in_ranges(table: &[u8], c: char) -> bool {
    let ranges = table.as_chunks::<8>().0;
    let point = u32::from(c);
    let read = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().expect("four-byte endpoint"));
    let i = ranges.partition_point(|range| read(&range[4..]) < point);
    ranges.get(i).is_some_and(|range| read(&range[..4]) <= point)
}

fn start(c: char) -> bool {
    if c.is_ascii() { c == '_' || c.is_ascii_alphabetic() } else { in_ranges(LETTERS, c) }
}

fn rest(c: char) -> bool {
    start(c) || c.is_ascii_digit() || (!c.is_ascii() && in_ranges(DIGITS, c))
}

fn reserved(name: &str) -> bool {
    if name.is_ascii() {
        const KEYWORDS: &str = "and as assert async await break class continue def del elif else \
            except finally for from global if import in is lambda load nonlocal not or pass \
            raise return try while with yield None True False";
        return KEYWORDS.split_ascii_whitespace().any(|word| word == name);
    }
    // Only load is also reserved after NFKC. These are all accepted letters
    // whose Unicode 14.0 NFKC is a substring of "load", grouped by that result.
    // No accepted character normalizes to two or more consecutive letters of it.
    const LOAD: [&str; 4] =
        ["lˡₗℓｌ𝐥𝑙𝒍𝓁𝓵𝔩𝕝𝖑𝗅𝗹𝘭𝙡𝚕", "oºᵒₒℴｏ𝐨𝑜𝒐𝓸𝔬𝕠𝖔𝗈𝗼𝘰𝙤𝚘", "aªᵃₐａ𝐚𝑎𝒂𝒶𝓪𝔞𝕒𝖆𝖺𝗮𝘢𝙖𝚊", "dᵈⅆｄ𝐝𝑑𝒅𝒹𝓭𝔡𝕕𝖉𝖽𝗱𝘥𝙙𝚍"];
    let mut chars = name.chars();
    LOAD.iter().all(|forms| chars.next().is_some_and(|c| forms.contains(c)))
        && chars.next().is_none()
}

pub(super) fn id(s: &str) -> Result {
    ensure(
        !s.is_empty()
            && !s.starts_with('-')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid root or slot identifier",
    )
}

fn symbol(s: &str, public: bool) -> Result {
    let mut chars = s.chars();
    ensure(
        (!public || !s.starts_with('_'))
            && chars.next().is_some_and(start)
            && chars.all(rest)
            && !reserved(s),
        "invalid symbol",
    )
}

pub(crate) fn relative(s: &str, canonical: bool) -> Result {
    ensure(
        !s.contains(['\\', '\0'])
            && s.split('/').all(|p| {
                !matches!(p, "" | ".." | ".git")
                    && (!canonical || p != ".")
                    && !(p.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                        && p.as_bytes().get(1) == Some(&b':'))
            }),
        "invalid relative path",
    )
}

fn module(path: &str, public: bool) -> Result<String> {
    relative(path, false)?;
    ensure(
        path.ends_with(".lyk") && !(public && path.split('/').any(|s| s.starts_with('_'))),
        "invalid module path",
    )?;
    Ok(path.split('/').filter(|p| *p != ".").collect::<Vec<_>>().join("/"))
}

fn from_path(path: &str) -> Result<String> {
    if let Some(cross) = path.strip_prefix('@') {
        let (slot, file) = cross.split_once('/').ok_or(Invalid("missing module path"))?;
        id(slot)?;
        return Ok(format!("@{slot}/{}", module(file, false)?));
    }
    ensure(path.ends_with(".lyk"), "invalid module path")?;
    let mut local = Vec::new();
    for segment in path.split('/') {
        match segment {
            "." => {}
            ".." => {
                local.pop().ok_or(Invalid("load escapes caller root"))?;
            }
            _ => {
                // Check even components cancelled by a subsequent parent step.
                relative(segment, true)?;
                local.push(segment);
            }
        }
    }
    Ok(format!("./{}", local.join("/")))
}

fn metadata(root: &Object, roots: &BTreeSet<&str>) -> Result {
    if let Some(mounts) = root.get("mounts").and_then(Value::as_object) {
        for (slot, target) in mounts {
            id(slot).at(slot).at("mounts")?;
            ensure(roots.contains(text(target)?), "unknown mount target").at(slot).at("mounts")?;
        }
    }
    if let Some(names) = root.get("gds_names").and_then(Value::as_array) {
        let mut patterns = BTreeSet::new();
        for (i, rule) in names.iter().enumerate() {
            let rule = object(rule)?;
            ensure(patterns.insert(text(&rule["pattern"])?), "E4-10: duplicate gds_names pattern")
                .at("pattern")
                .at(i)
                .at("gds_names")?;
        }
    }
    Ok(())
}

// Template parsing follows structural and duplicate checks for every root.
fn templates(root: &Object) -> Result {
    if let Some(names) = root.get("gds_names").and_then(Value::as_array) {
        for (i, rule) in names.iter().enumerate() {
            let mut s = text(&object(rule)?["template"])?;
            while let Some(offset) = s.find(['{', '}']) {
                s = ["{{", "}}", "{name}"]
                    .iter()
                    .find_map(|token| s[offset..].strip_prefix(token))
                    .ok_or(Invalid("E11-5: invalid gds_names template"))
                    .at("template")
                    .at(i)
                    .at("gds_names")?;
            }
        }
    }
    Ok(())
}

pub(super) fn inputs(inputs: &Object) -> Result<BTreeSet<&str>> {
    let roots = array(&inputs["roots"])?;
    let mut ids = BTreeSet::new();
    for root in roots {
        let name = text(&object(root)?["id"])?;
        id(name)?;
        ensure(ids.insert(name), "duplicate root")?;
    }
    for root in roots {
        metadata(object(root)?, &ids)?;
    }
    for root in roots {
        templates(object(root)?)?;
    }
    let mut files = BTreeSet::new();
    for source in array(&inputs["sources"])? {
        let source = object(source)?;
        let (root, file) = (text(&source["root"])?, text(&source["file"])?);
        ensure(
            ids.contains(root) && module(file, false)? == file && files.insert((root, file)),
            "invalid source identity",
        )?;
    }
    Ok(ids)
}

fn overrides(doc: &Object, roots: &BTreeSet<&str>, report: bool) -> Result {
    let mut keys = BTreeSet::new();
    if let Some(rows) = doc.get("load_overrides").and_then(Value::as_array) {
        for (i, row) in rows.iter().enumerate() {
            let r = object(row)?;
            let caller = text(&r["caller_root"])?;
            for field in ["caller_root", "to_root"] {
                ensure(roots.contains(text(&r[field])?), "unknown override root")
                    .at(field)
                    .at(i)
                    .at("load_overrides")?;
            }
            let file = r.get("caller_file").and_then(Value::as_str);
            let canonical = file
                .map(|s| module(s, false))
                .transpose()
                .at("caller_file")
                .at(i)
                .at("load_overrides")?;
            let path =
                from_path(text(&r["from_path"])?).at("from_path").at(i).at("load_overrides")?;
            let target =
                module(text(&r["to_path"])?, true).at("to_path").at(i).at("load_overrides")?;
            let name = text(&r["from_symbol"])?;
            symbol(name, true).at("from_symbol").at(i).at("load_overrides")?;
            symbol(text(&r["to_symbol"])?, true).at("to_symbol").at(i).at("load_overrides")?;
            if report {
                ensure(
                    file == canonical.as_deref()
                        && text(&r["from_path"])? == path
                        && target == text(&r["to_path"])?,
                    "unnormalized override",
                )?;
            }
            let key = (caller, canonical, path, name);
            ensure(!report || keys.last().is_none_or(|last| last < &key), "unsorted overrides")?;
            ensure(keys.insert(key), "duplicate load override").at(i).at("load_overrides")?;
        }
    }
    if let Some(map) = doc.get("netlist_map") {
        let map = object(map)?;
        ensure(!report || !map.is_empty(), "omit empty netlist_map")?;
        for (name, row) in map {
            ensure(!name.is_empty(), "empty netlist name").at(name).at("netlist_map")?;
            let row = object(row)?;
            relative(text(&row["path"])?, false).at("path").at(name).at("netlist_map")?;
            if let Some(d) = row.get("format").and_then(Value::as_str) {
                ensure(matches!(d, "cdl" | "spice" | "spectre"), "unsupported netlist dialect")
                    .at("format")
                    .at(name)
                    .at("netlist_map")?;
            }
            if report && let Some(dirs) = row.get("roots").and_then(Value::as_array) {
                for dir in dirs {
                    relative(text(dir)?, false)?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn report(doc: &Object) -> Result {
    let data = object(&doc["inputs"])?;
    let roots = inputs(data)?;
    if let Some(tech) = data.get("bound_tech_impl").and_then(Value::as_object) {
        ensure(roots.contains(text(&tech["root"])?), "unknown bound technology root")?;
        for source in array(&data["sources"])? {
            let source = object(source)?;
            if source["root"] == tech["root"]
                && source["file"] == tech["file"]
                && source["md5"].as_str() != Some("read_failed")
            {
                ensure(
                    source["md5"] == tech["file_md5"],
                    "technology implementation source digest",
                )?;
            }
        }
    }
    // A root index addresses the effective search list of one logical netlist.
    let mut inventory = BTreeMap::new();
    for net in array(&data["netlists"])? {
        let net = object(net)?;
        let name = text(&net["logical_name"])?;
        for file in array(&net["files"])? {
            let file = object(file)?;
            let path = text(&file["rel_path"])?;
            relative(path, true)?;
            let key = (name, number(&file["root_index"])?, path);
            if let Some(previous) = inventory.insert(key, &file["md5"]) {
                ensure(previous == &file["md5"], "conflicting netlist file digests")?;
            }
        }
    }
    ensure(
        doc["status"].as_str() != Some("ok")
            || doc.get("load_overrides").and_then(Value::as_str).is_none(),
        "missing override normalization",
    )?;
    overrides(doc, &roots, true)
}

pub(super) fn config(doc: &Object, limits: Limits) -> Result {
    let roots = object(&doc["roots"])?;
    ensure(!roots.is_empty(), "empty roots").at("roots")?;
    let ids = roots.keys().map(String::as_str).collect();
    for (name, root) in roots {
        id(name).at(name).at("roots")?;
        metadata(object(root)?, &ids).at(name).at("roots")?;
    }
    for (name, root) in roots {
        templates(object(root)?).at(name).at("roots")?;
    }
    let mounted = |root: &Value| ensure(ids.contains(text(root)?), "unknown entry root");
    if let Some(cell) = doc.get("single_cell").and_then(Value::as_object) {
        for key in ["entry_root", "entry_file", "entry_name"] {
            ensure(!doc.get(key).is_some_and(present), "conflicting entry selections").at(key)?;
        }
        mounted(&cell["root"]).at("root").at("single_cell")?;
        module(text(&cell["file"])?, false).at("file").at("single_cell")?;
        symbol(text(&cell["cell"])?, false).at("cell").at("single_cell")?;
        let tech = object(&cell["tech"])?;
        mounted(&tech["root"]).at("root").at("tech").at("single_cell")?;
        let cross = tech["root"] != cell["root"];
        module(text(&tech["file"])?, cross).at("file").at("tech").at("single_cell")?;
        symbol(text(&tech["class"])?, cross).at("class").at("tech").at("single_cell")?;
        units(&cell["dbu"], &cell["grid"], limits).at("single_cell")?;
        if let Some(nets) = cell.get("netlists") {
            ensure(!object(nets)?.contains_key(""), "empty logical name")
                .at("")
                .at("netlists")
                .at("single_cell")?;
        }
    } else {
        mounted(required(doc, "entry_root").at("entry_root")?).at("entry_root")?;
        module(text(required(doc, "entry_file").at("entry_file")?)?, false).at("entry_file")?;
        if let Some(name) = doc.get("entry_name").and_then(Value::as_str) {
            symbol(name, false).at("entry_name")?;
        }
    }
    overrides(doc, &ids, false)
}
