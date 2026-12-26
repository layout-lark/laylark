use super::Json;

use std::collections::BTreeMap;

use laylark_evidence::{
    ByteField, EvidenceError, ExactFields, ExactLimits, decode_exact, decode_logical_bytes,
    write_exact, write_logical_bytes,
};
use laylark_num::Num;

use crate::chunks::ChunkManifest;
use crate::wire::size;
use crate::{Hash, RecordError, Result};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceDigest {
    pub path: String,
    pub md5: [u8; 16],
}

/// A bound Rust record. Display, source and evaluation metadata are optional capabilities.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Header {
    pub gds_md5: [u8; 16],
    pub gds_length: u64,
    pub entry: Option<String>,
    pub libname: Option<Vec<u8>>,
    pub dbu: Option<Num>,
    pub grid: Option<Num>,
    pub dbu_um: Option<Num>,
    pub evaluation: Option<Json>,
    pub layers: Option<Json>,
    pub technology: Option<Json>,
    pub sources: Option<Vec<SourceDigest>>,
    pub gds_parts: Option<ChunkManifest>,
    pub extensions: BTreeMap<String, Json>,
}

const SCHEMA: &str = "laylark-record/1";
const E1_VERSION: &str = "0.1";
const BAD_FIELD: RecordError = RecordError::Format("invalid sidecar header field");

enum Field<'a> {
    Json(Json),
    Exact(&'a Num),
    LogicalBytes(&'a [u8]),
}

impl Header {
    pub fn check_gds(&self, length: u64, md5: [u8; 16]) -> Result<()> {
        if (length, md5) != (self.gds_length, self.gds_md5) {
            return Err(RecordError::Format("sidecar GDS length or MD5 mismatch"));
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<String> {
        let mut fields = BTreeMap::from([
            ("schema", Field::Json(text(SCHEMA))),
            ("schema_version", Field::Json(text(E1_VERSION))),
            ("gds_md5", Field::Json(text(hex(&self.gds_md5)))),
            ("gds_length", Field::Json(text(self.gds_length.to_string()))),
        ]);
        if let Some(entry) = &self.entry {
            fields.insert("entry", Field::Json(text(entry)));
        }
        if let Some(name) = &self.libname {
            fields.insert("libname", Field::LogicalBytes(name));
        }
        for (key, value) in [("dbu", &self.dbu), ("grid", &self.grid), ("dbu_um", &self.dbu_um)] {
            if let Some(value) = value {
                fields.insert(key, Field::Exact(value));
            }
        }
        for (key, value) in [
            ("evaluation", &self.evaluation),
            ("layers", &self.layers),
            ("technology", &self.technology),
        ] {
            if let Some(value) = value {
                fields.insert(key, Field::Json(value.clone()));
            }
        }
        if let Some(sources) = &self.sources {
            let values = sources
                .iter()
                .map(|source| {
                    Json::Object(BTreeMap::from([
                        ("path".into(), text(&source.path)),
                        ("md5".into(), text(hex(&source.md5))),
                    ]))
                })
                .collect();
            fields.insert("sources", Field::Json(Json::Array(values)));
        }
        if let Some(parts) = &self.gds_parts {
            if parts.length() != self.gds_length {
                return Err(BAD_FIELD);
            }
            fields.insert(
                "gds_parts",
                Field::Json(Json::Object(BTreeMap::from([
                    ("chunk_size".into(), text(parts.chunk_size().to_string())),
                    (
                        "blake3".into(),
                        Json::Array(parts.hashes().iter().map(|hash| text(hex(&hash.0))).collect()),
                    ),
                ]))),
            );
        }
        if !self.extensions.is_empty() {
            fields.insert("extensions", Field::Json(Json::Object(self.extensions.clone())));
        }
        let mut out = String::from("{");
        for (i, (key, value)) in fields.into_iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            laylark_diag::render::string(&mut out, key);
            out.push(':');
            match value {
                Field::Json(value) => value.write(&mut out, 1)?,
                Field::Exact(value) => write_exact(&mut out, value).map_err(field_error)?,
                Field::LogicalBytes(bytes) => {
                    write_logical_bytes(&mut out, bytes).map_err(field_error)?
                }
            }
        }
        out.push('}');
        Ok(out)
    }

    /// Bound scalar decoding by the serialized header size. Four bits per byte cover
    /// every possible decimal term in the header, including arbitrary-precision values.
    pub fn decode(input: &str) -> Result<Self> {
        let max_field_bytes = size(input.len())?;
        Self::decode_with_limits(
            input,
            ExactLimits { max_bits: max_field_bytes.saturating_mul(4), max_field_bytes },
        )
    }

    /// Apply inclusive field-byte and exact-term bit limits. The byte limit also
    /// bounds decoded logical `LIBNAME` bytes.
    pub fn decode_with_limits(input: &str, limits: ExactLimits) -> Result<Self> {
        let mut fields = object(Json::parse(input)?)?;
        if required(&mut fields, "schema", string)? != SCHEMA
            || required(&mut fields, "schema_version", string)? != E1_VERSION
        {
            return Err(RecordError::Format("unsupported sidecar header schema"));
        }
        let gds_md5 = required(&mut fields, "gds_md5", digest)?;
        let gds_length = required(&mut fields, "gds_length", decimal)?;
        let gds_parts = optional(&mut fields, "gds_parts", |v| parts(v, gds_length))?;
        Ok(Self {
            gds_md5,
            gds_length,
            gds_parts,
            entry: optional(&mut fields, "entry", string)?,
            libname: optional(&mut fields, "libname", |value| {
                bytes(value, limits.max_field_bytes)
            })?,
            dbu: optional(&mut fields, "dbu", |value| number(value, limits))?,
            grid: optional(&mut fields, "grid", |value| number(value, limits))?,
            dbu_um: optional(&mut fields, "dbu_um", |value| number(value, limits))?,
            evaluation: fields.remove("evaluation"),
            layers: fields.remove("layers"),
            technology: fields.remove("technology"),
            sources: optional(&mut fields, "sources", source_list)?,
            extensions: optional(&mut fields, "extensions", object)?.unwrap_or_default(),
        })
    }
}

fn text(value: impl Into<String>) -> Json {
    Json::String(value.into())
}

fn string(value: Json) -> Result<String> {
    if let Json::String(text) = value { Ok(text) } else { Err(BAD_FIELD) }
}

fn object(value: Json) -> Result<BTreeMap<String, Json>> {
    if let Json::Object(map) = value { Ok(map) } else { Err(BAD_FIELD) }
}

fn array(value: Json) -> Result<Vec<Json>> {
    if let Json::Array(items) = value { Ok(items) } else { Err(BAD_FIELD) }
}

fn optional<T>(
    fields: &mut BTreeMap<String, Json>,
    key: &str,
    parse: impl FnOnce(Json) -> Result<T>,
) -> Result<Option<T>> {
    fields.remove(key).map(parse).transpose()
}

fn required<T>(
    fields: &mut BTreeMap<String, Json>,
    key: &str,
    parse: impl FnOnce(Json) -> Result<T>,
) -> Result<T> {
    optional(fields, key, parse)?.ok_or(BAD_FIELD)
}

fn decimal(value: Json) -> Result<u64> {
    let value = string(value)?;
    if !canonical_digits(&value) {
        return Err(BAD_FIELD);
    }
    value.parse().map_err(|_| BAD_FIELD)
}

fn canonical_digits(value: &str) -> bool {
    !value.is_empty()
        && (value == "0" || !value.starts_with('0'))
        && value.bytes().all(|b| b.is_ascii_digit())
}

fn number(value: Json, limits: ExactLimits) -> Result<Num> {
    let mut fields = object(value)?;
    if fields.len() != 3 {
        return Err(BAD_FIELD);
    }
    let num = required(&mut fields, "num", string)?;
    let den = required(&mut fields, "den", string)?;
    let text = required(&mut fields, "text", string)?;
    decode_exact(ExactFields { num: &num, den: &den, text: &text }, limits).map_err(field_error)
}

fn bytes(value: Json, max_bytes: u64) -> Result<Vec<u8>> {
    let mut fields = object(value)?;
    if fields.len() != 1 {
        return Err(BAD_FIELD);
    }
    if let Some(value) = fields.remove("bytes_hex") {
        let text = string(value)?;
        let bytes =
            decode_logical_bytes(ByteField::BytesHex(&text), max_bytes).map_err(field_error)?;
        Ok(bytes.into_owned())
    } else {
        let text = required(&mut fields, "utf8", string)?;
        decode_logical_bytes(ByteField::Utf8(&text), max_bytes).map_err(field_error)?;
        Ok(text.into_bytes())
    }
}

fn field_error(error: EvidenceError) -> RecordError {
    match error {
        EvidenceError::Limit { .. } => RecordError::Limit,
        _ => BAD_FIELD,
    }
}

fn source_list(value: Json) -> Result<Vec<SourceDigest>> {
    array(value)?
        .into_iter()
        .map(|value| {
            let mut row = object(value)?;
            Ok(SourceDigest {
                path: required(&mut row, "path", string)?,
                md5: required(&mut row, "md5", digest)?,
            })
        })
        .collect()
}

fn parts(value: Json, length: u64) -> Result<ChunkManifest> {
    let mut fields = object(value)?;
    let chunk_size =
        u32::try_from(required(&mut fields, "chunk_size", decimal)?).map_err(|_| BAD_FIELD)?;
    let hashes = required(&mut fields, "blake3", array)?
        .into_iter()
        .map(|v| digest(v).map(Hash))
        .collect::<Result<_>>()?;
    ChunkManifest::new(length, chunk_size, hashes)
}

fn digest<const N: usize>(value: Json) -> Result<[u8; N]> {
    let value = string(value)?;
    if value.len() != 2 * N {
        return Err(BAD_FIELD);
    }
    unhex(&value)?.try_into().map_err(|_| BAD_FIELD)
}

fn hex(value: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::new();
    for &byte in value {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 15)]));
    }
    out
}

fn unhex(value: &str) -> Result<Vec<u8>> {
    let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(BAD_FIELD);
    }
    pairs.iter().map(|&[hi, lo]| Ok(nibble(hi)? << 4 | nibble(lo)?)).collect()
}

fn nibble(value: u8) -> Result<u8> {
    match value {
        b'0'..=b'9' => Ok(value - b'0'),
        b'a'..=b'f' => Ok(value - b'a' + 10),
        _ => Err(BAD_FIELD),
    }
}
