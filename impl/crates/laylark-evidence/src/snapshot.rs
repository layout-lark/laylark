//! E.3 stores raw file bytes, including non-UTF-8 inputs, independently of GDS strings.
use crate::SchemaError::{Invalid, Limit};
use crate::{
    CheckEvidence, Limits, Md5Digest, Md5State, Object, SchemaError, SchemaResult as Result, Value,
};
use std::collections::BTreeMap;

pub type FileId = (usize, String);
pub type IncludeMap = BTreeMap<(FileId, String), FileId>;

#[derive(Debug, Clone)]
pub struct NetlistSnapshot {
    pub logical_name: String,
    pub dialect: Option<String>,
    /// From source_inputs. Replay must independently derive and verify this set.
    pub participating_dialects: Vec<String>,
    pub section: Option<String>,
    pub root_file: FileId,
    pub files: BTreeMap<FileId, Vec<u8>>,
    pub include_map: IncludeMap,
    pub h_nl_md5: Md5Digest,
}

impl CheckEvidence {
    /// The I-11 optional grid for irrational square roots. Unknown policies
    /// cannot be replayed faithfully and must not silently become conservative.
    pub fn netlist_rounding(&self, limits: Limits) -> Result<Option<laylark_num::Num>> {
        let value = &self.fields()["lenient_netlist_rounding"];
        if matches!(value, Value::Null) {
            return Ok(None);
        }
        let settings = object(value)?;
        if settings.is_empty() {
            return Ok(None);
        }
        let grid = settings
            .get("sqrt_floor_to")
            .ok_or(Invalid("unsupported netlist rounding"))?
            .exact(limits.exact)?;
        if settings.len() != 1 || !grid.is_positive() {
            return Err(Invalid("invalid netlist rounding"));
        }
        Ok(Some(grid))
    }

    /// Decode a validated bundle for replay without reopening external files.
    pub fn netlist_snapshots(&self, limits: Limits) -> Result<Vec<NetlistSnapshot>> {
        let doc = self.fields();
        let nets = doc["source_inputs"]
            .get("netlists")
            .and_then(Value::as_array)
            .ok_or(Invalid("netlists"))?;
        let mut index = BTreeMap::new();
        for net in nets {
            let net = object(net)?;
            index.insert(text(&net["logical_name"])?, net);
        }
        doc["netlist_snapshots"]
            .as_array()
            .ok_or(Invalid("snapshots"))?
            .iter()
            .map(|row| {
                let row = object(row)?;
                decode(row, index[text(&row["logical_name"])?], limits)
            })
            .collect()
    }
}
fn object(v: &Value) -> Result<&Object> {
    v.as_object().ok_or(Invalid("object"))
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or(Invalid("string"))
}
fn identity(row: &Object, index: &str, path: &str) -> Result<FileId> {
    let file = text(&row[path])?;
    crate::validate::assembly::relative(file, true)?;
    Ok((usize::try_from(row[index].as_u64().ok_or(Limit)?).map_err(|_| Limit)?, file.into()))
}

pub(crate) fn decode(row: &Object, net: &Object, limits: Limits) -> Result<NetlistSnapshot> {
    let mut expected = BTreeMap::new();
    for f in net["files"].as_array().ok_or(Invalid("netlist files"))? {
        let f = object(f)?;
        if expected.insert(identity(f, "root_index", "rel_path")?, &f["md5"]).is_some() {
            return Err(Invalid("duplicate input file"));
        }
    }
    let mut files = BTreeMap::new();
    for f in row["files"].as_array().ok_or(Invalid("snapshot files"))? {
        let f = object(f)?;
        let key = identity(f, "root_index", "rel_path")?;
        let content = text(&f["content"])?;
        let bytes = if text(&f["encoding"])? == "utf8" {
            content.as_bytes().to_vec()
        } else {
            base64(content)?
        };
        if bytes.len() as u64 > limits.max_logical_bytes {
            return Err(Limit);
        }
        let mut hash = Md5State::new().map_err(SchemaError::scalar)?;
        hash.update(&bytes).map_err(SchemaError::scalar)?;
        if expected.remove(&key) != Some(&f["md5"])
            || hash.finish().map_err(SchemaError::scalar)? != crate::validate::digest(&f["md5"])?
        {
            return Err(Invalid("netlist snapshot digest or identity"));
        }
        files.insert(key, bytes);
    }
    let root_file = identity(row, "root_file_root_index", "root_file")?;
    if !expected.is_empty() || !files.contains_key(&root_file) {
        return Err(Invalid("incomplete netlist snapshot"));
    }
    let mut include_map = BTreeMap::new();
    for edge in row["include_map"].as_array().ok_or(Invalid("include map"))? {
        let edge = object(edge)?;
        let from = identity(edge, "from_root_index", "from_file")?;
        let to = identity(edge, "resolved_root_index", "resolved_rel_path")?;
        let raw = text(&edge["raw_path"])?;
        if !files.contains_key(&from)
            || !files.contains_key(&to)
            || include_map.insert((from, raw.into()), to).is_some()
        {
            return Err(Invalid("invalid include mapping"));
        }
    }
    Ok(NetlistSnapshot {
        logical_name: text(&row["logical_name"])?.into(),
        dialect: row["dialect"].as_str().map(String::from),
        participating_dialects: net["participating_dialects"]
            .as_array()
            .ok_or(Invalid("participating dialects"))?
            .iter()
            .map(|value| text(value).map(String::from))
            .collect::<Result<_>>()?,
        section: row["section"].as_str().map(String::from),
        root_file,
        files,
        include_map,
        h_nl_md5: crate::validate::digest(&row["h_nl_md5"])?,
    })
}

fn base64(s: &str) -> Result<Vec<u8>> {
    let invalid = Invalid("invalid base64 snapshot");
    let mut bytes = Vec::new();
    let mut bits = 0;
    let mut acc = 0u16;
    let body = s.trim_end_matches('=');
    if !s.len().is_multiple_of(4) || s.len() - body.len() > 2 {
        return Err(invalid);
    }
    for b in body.bytes() {
        let digit = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(invalid),
        };
        acc = (acc << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from(acc >> bits).map_err(|_| Limit)?);
            acc &= (1 << bits) - 1;
        }
    }
    if acc != 0 {
        return Err(invalid);
    }
    Ok(bytes)
}

impl NetlistSnapshot {
    /// Encode one E.3 row, hashing the raw bytes before text or base64 encoding.
    pub fn to_value(&self) -> Result<Value> {
        let index = |n: usize| Value::Integer(n.to_string());
        let nullable = |s: &Option<String>| s.clone().map_or(Value::Null, Value::String);
        let digest = |d: Md5Digest| -> Result<Value> {
            let mut hex = String::new();
            d.write_hex(&mut hex).map_err(SchemaError::scalar)?;
            Ok(Value::String(hex))
        };
        let mut files = Vec::new();
        for ((root, path), bytes) in &self.files {
            let mut h = Md5State::new().map_err(SchemaError::scalar)?;
            h.update(bytes).map_err(SchemaError::scalar)?;
            let (encoding, content) = match std::str::from_utf8(bytes) {
                Ok(s) => ("utf8", s.to_owned()),
                Err(_) => ("base64", encode_base64(bytes)),
            };
            files.push(Value::Object(
                [
                    ("root_index".into(), index(*root)),
                    ("rel_path".into(), Value::String(path.clone())),
                    ("md5".into(), digest(h.finish().map_err(SchemaError::scalar)?)?),
                    ("encoding".into(), Value::from(encoding)),
                    ("content".into(), Value::String(content)),
                ]
                .into(),
            ));
        }
        let edges = self
            .include_map
            .iter()
            .map(|(((from, file), raw), (to, path))| {
                Value::Object(
                    [
                        ("from_root_index".into(), index(*from)),
                        ("from_file".into(), Value::String(file.clone())),
                        ("raw_path".into(), Value::String(raw.clone())),
                        ("resolved_root_index".into(), index(*to)),
                        ("resolved_rel_path".into(), Value::String(path.clone())),
                    ]
                    .into(),
                )
            })
            .collect();
        Ok(Value::Object(
            [
                ("logical_name".into(), Value::String(self.logical_name.clone())),
                ("dialect".into(), nullable(&self.dialect)),
                ("section".into(), nullable(&self.section)),
                ("root_file_root_index".into(), index(self.root_file.0)),
                ("root_file".into(), Value::String(self.root_file.1.clone())),
                ("h_nl_md5".into(), digest(self.h_nl_md5)?),
                ("files".into(), Value::Array(files)),
                ("include_map".into(), Value::Array(edges)),
            ]
            .into(),
        ))
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for chunk in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let n = u32::from_be_bytes(word);
        for i in 0..4 {
            s.push(if i > chunk.len() {
                '='
            } else {
                char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize])
            });
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_is_canonical() {
        for (bytes, encoded) in
            [(&[255][..], "/w=="), (&[0, 255], "AP8="), (&[251, 255, 255], "+///")]
        {
            assert_eq!(encode_base64(bytes), encoded);
            assert_eq!(base64(encoded).unwrap(), bytes);
        }
        for bad in ["AA", "AB==", "AA==AAAA", "A===", "???="] {
            assert!(base64(bad).is_err());
        }
    }
}
