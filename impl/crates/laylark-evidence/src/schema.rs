use std::{error, fmt, sync::OnceLock};

use crate::{EvidenceError, ExactLimits, Md5Digest, Object, Value, json, validate};

pub const SCHEMA_VERSION: &str = "0.2";
/// Shared Draft 2020-12 definitions referenced by each schema entry point.
pub const DEFINITIONS: &str = include_str!("../schemas/appendix-e.json");
pub type SchemaResult<T> = Result<T, SchemaError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaError {
    DuplicateKey(String),
    Invalid(&'static str),
    /// A schema or semantic error at a field or array element.
    At {
        pointer: String,
        reason: &'static str,
    },
    Limit,
    Sink,
}

impl SchemaError {
    /// RFC 6901 location for preflight diagnostics. The empty pointer denotes
    /// the whole document (including document-level limits and encoding errors).
    pub fn json_pointer(&self) -> &str {
        match self {
            Self::DuplicateKey(pointer) | Self::At { pointer, .. } => pointer,
            _ => "",
        }
    }

    pub(crate) fn at(self, key: impl fmt::Display) -> Self {
        let pointer = || {
            let token = key.to_string().replace('~', "~0").replace('/', "~1");
            format!("/{token}{}", self.json_pointer())
        };
        match self {
            Self::DuplicateKey(_) => Self::DuplicateKey(pointer()),
            Self::Invalid(reason) | Self::At { reason, .. } => {
                Self::At { pointer: pointer(), reason }
            }
            other => other,
        }
    }

    pub(crate) fn scalar(error: EvidenceError) -> Self {
        match error {
            EvidenceError::Limit { .. } => Self::Limit,
            EvidenceError::Sink(_) => Self::Sink,
            _ => Self::Invalid("invalid E.1 scalar"),
        }
    }
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateKey(pointer) => write!(f, "duplicate object key at {pointer}"),
            Self::Invalid(message) => f.write_str(message),
            Self::At { pointer, reason } => write!(f, "{reason} at {pointer}"),
            Self::Limit => f.write_str("appendix E delivery limit exceeded"),
            Self::Sink => f.write_str("appendix E output error"),
        }
    }
}
impl error::Error for SchemaError {}
impl From<fmt::Error> for SchemaError {
    fn from(_: fmt::Error) -> Self {
        Self::Sink
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_nodes: usize,
    pub max_logical_bytes: u64,
    pub exact: ExactLimits,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_nodes: 2_000_000,
            max_logical_bytes: 32 * 1024 * 1024,
            exact: ExactLimits { max_bits: 65_536, max_field_bytes: 131_072 },
        }
    }
}

#[derive(Debug)]
enum DocInner {
    Parsed(Value),
    Canonical {
        bytes: Vec<u8>,
        md5: Md5Digest,
        max_nodes: usize,
        max_depth: usize,
        parsed: OnceLock<Value>,
    },
}

impl DocInner {
    fn value(&self) -> &Value {
        match self {
            Self::Parsed(v) => v,
            Self::Canonical { bytes, max_nodes, max_depth, parsed, .. } => parsed.get_or_init(|| {
                let text = std::str::from_utf8(bytes).expect("validated canonical UTF-8");
                json::parse_bounded(text, *max_nodes, *max_depth).expect("validated canonical JSON")
            }),
        }
    }

    fn into_value(self) -> Value {
        match self {
            Self::Parsed(v) => v,
            Self::Canonical { bytes, max_nodes, max_depth, parsed, .. } => {
                parsed.into_inner().unwrap_or_else(|| {
                    let text = std::str::from_utf8(&bytes).expect("validated canonical UTF-8");
                    json::parse_bounded(text, max_nodes, max_depth)
                        .expect("validated canonical JSON")
                })
            }
        }
    }
}

impl Clone for DocInner {
    fn clone(&self) -> Self {
        match self {
            Self::Parsed(v) => Self::Parsed(v.clone()),
            Self::Canonical { bytes, md5, max_nodes, max_depth, parsed } => {
                let copy = OnceLock::new();
                if let Some(v) = parsed.get() {
                    let _ = copy.set(v.clone());
                }
                Self::Canonical {
                    bytes: bytes.clone(),
                    md5: *md5,
                    max_nodes: *max_nodes,
                    max_depth: *max_depth,
                    parsed: copy,
                }
            }
        }
    }
}

impl PartialEq for DocInner {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Canonical { bytes: a, .. }, Self::Canonical { bytes: b, .. }) => a == b,
            _ => self.value() == other.value(),
        }
    }
}

impl Eq for DocInner {}

macro_rules! documents {
    ($($name:ident => $id:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Schema { $($name),+ }

        impl Schema {
            pub fn name(self) -> &'static str {
                match self { $(Self::$name => concat!("laylark.",$id)),+ }
            }
            pub fn json_schema(self) -> &'static str {
                match self { $(Self::$name => include_str!(concat!("../schemas/", $id, ".json"))),+ }
            }
            pub(crate) fn max_depth(self) -> usize {
                if self == Self::StructureManifest { json::MANIFEST_DEPTH } else { json::MAX_DEPTH }
            }
            pub(crate) fn definition(self) -> &'static str {
                match self { $(Self::$name => $id),+ }
            }
        }

        $(
            #[derive(Clone, Debug, Eq, PartialEq)]
            pub struct $name(DocInner);

            impl $name {
                pub const SCHEMA: Schema = Schema::$name;

                /// Parse and validate a complete, versioned document.
                pub fn decode(input: &[u8], limits: Limits) -> SchemaResult<Self> {
                    if input.len() > limits.max_bytes {
                        return Err(SchemaError::Limit);
                    }
                    let text = std::str::from_utf8(input)
                        .map_err(|_| SchemaError::Invalid("expected UTF-8"))?;
                    let value =
                        json::parse_bounded(text, limits.max_nodes, Self::SCHEMA.max_depth())?;
                    validate::document(Self::SCHEMA, &value, limits)?;
                    Ok(Self(DocInner::Parsed(value)))
                }

                /// Supply payload fields without the schema and version keys.
                pub fn from_fields(mut fields: Object, limits: Limits) -> SchemaResult<Self> {
                    for key in ["schema", "schema_version"] {
                        if fields.contains_key(key) {
                            return Err(SchemaError::Invalid("reserved envelope field").at(key));
                        }
                    }
                    fields.insert("schema".into(), Value::from(Self::SCHEMA.name()));
                    fields.insert("schema_version".into(), Value::from(SCHEMA_VERSION));
                    let value = Value::Object(fields);
                    validate::document(Self::SCHEMA, &value, limits)?;
                    Ok(Self(DocInner::Parsed(value)))
                }

                /// Wrap canonical sorted-key UTF-8 JSON (with trailing LF), enforcing the
                /// Appendix E structural/resource limits (`max_bytes`, `max_nodes`, `max_depth`,
                /// `max_logical_bytes`, `exact`) and computing its authoritative MD5 digest in
                /// O(depth) extra memory without building a full DOM until `fields()` is called.
                pub fn from_canonical_json(bytes: Vec<u8>, limits: Limits) -> SchemaResult<Self> {
                    if bytes.len() > limits.max_bytes {
                        return Err(SchemaError::Limit);
                    }
                    let text = std::str::from_utf8(&bytes)
                        .map_err(|_| SchemaError::Invalid("expected UTF-8"))?;
                    json::validate_canonical_object(text, Self::SCHEMA, limits)?;
                    let mut state = crate::Md5State::new().map_err(SchemaError::scalar)?;
                    state.update(&bytes).map_err(SchemaError::scalar)?;
                    let md5 = state.finish().map_err(SchemaError::scalar)?;
                    Ok(Self(DocInner::Canonical {
                        bytes,
                        md5,
                        max_nodes: limits.max_nodes,
                        max_depth: Self::SCHEMA.max_depth(),
                        parsed: OnceLock::new(),
                    }))
                }

                pub fn fields(&self) -> &Object {
                    self.0.value().as_object().expect("validated object")
                }

                pub fn into_fields(self) -> Object {
                    let mut value = self.0.into_value();
                    let Value::Object(map) = &mut value else {
                        unreachable!("validated object")
                    };
                    let mut fields = std::mem::take(map);
                    fields.remove("schema");
                    fields.remove("schema_version");
                    fields
                }

                pub fn write_json(&self, out: &mut impl fmt::Write) -> SchemaResult<()> {
                    match &self.0 {
                        DocInner::Parsed(v) => {
                            v.write(out)?;
                            out.write_char('\n')?;
                        }
                        DocInner::Canonical { bytes, .. } => {
                            let text = std::str::from_utf8(bytes).expect("validated canonical UTF-8");
                            out.write_str(text)?;
                        }
                    }
                    Ok(())
                }

                pub fn encode(&self) -> Vec<u8> {
                    match &self.0 {
                        DocInner::Parsed(_) => {
                            let mut text = String::new();
                            self.write_json(&mut text).expect("string sink");
                            text.into_bytes()
                        }
                        DocInner::Canonical { bytes, .. } => bytes.clone(),
                    }
                }

                pub fn md5(&self) -> SchemaResult<Md5Digest> {
                    match &self.0 {
                        DocInner::Parsed(v) => v.digest(),
                        DocInner::Canonical { md5, .. } => Ok(*md5),
                    }
                }
            }
        )+
    };
}

documents! {
    StructureManifest => "structure_manifest",
    CheckEvidence => "check_evidence",
    EvalReport => "eval_report",
    CheckReport => "check_report",
    EvalConfig => "eval_config",
}

impl CheckEvidence {
    /// Check a caller-computed digest of the exact physical GDS input.
    pub fn verify_gds(&self, digest: Md5Digest) -> SchemaResult<()> {
        if validate::digest(&self.fields()["gds_md5"])? == digest {
            Ok(())
        } else {
            Err(SchemaError::Invalid("evidence GDS digest mismatch"))
        }
    }
}

/// Step 1 validates assembly, including duplicate keys throughout the JSON.
/// Keep the raw external netlist table for step 6, after technology checks.
#[derive(Debug)]
pub struct PendingConfig {
    assembly: EvalConfig,
    netlist_map: Option<Value>,
    limits: Limits,
}

impl PendingConfig {
    pub fn decode(input: &[u8], limits: Limits) -> SchemaResult<Self> {
        if input.len() > limits.max_bytes {
            return Err(SchemaError::Limit);
        }
        let text =
            std::str::from_utf8(input).map_err(|_| SchemaError::Invalid("expected UTF-8"))?;
        let mut value = json::parse(text, limits.max_nodes)?;
        let Value::Object(fields) = &mut value else {
            return Err(SchemaError::Invalid("expected configuration object"));
        };
        let netlist_map = fields.remove("netlist_map");
        validate::document(Schema::EvalConfig, &value, limits)?;
        Ok(Self { assembly: EvalConfig(DocInner::Parsed(value)), netlist_map, limits })
    }

    pub fn assembly(&self) -> &EvalConfig {
        &self.assembly
    }

    /// Validate every entry, including unused names. Host authorization
    /// and physical directory checks follow before opening any netlist.
    pub fn finish(self) -> SchemaResult<EvalConfig> {
        let Some(map) = self.netlist_map else { return Ok(self.assembly) };
        let mut fields = self.assembly.into_fields();
        fields.insert("netlist_map".into(), map);
        EvalConfig::from_fields(fields, self.limits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_canonical_json_rejects_malformed_non_object_and_enforces_limits() {
        let defaults = Limits::default();
        for bad in [
            &b"[]\n"[..],
            b"123\n",
            b"null\n",
            b"{}\n",
            b"{\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}",
            b"{\"schema\":\"laylark.structure_manifest\",\"schema_version\":\"0.2\"}\n",
            b"{\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.1\"}\n",
            b"{\"b\":1,\"a\":2,\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}\n",
            b"{\"a\":1,\"a\":2,\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}\n",
            b"{\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\",}\n",
            b"{\"a\":1.5,\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}\n",
            b"{\"a\":{\"utf8\":\"a\\u0000b\"},\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}\n",
        ] {
            let err = CheckEvidence::from_canonical_json(bad.to_vec(), defaults);
            assert!(err.is_err(), "expected error for {:?}", String::from_utf8_lossy(bad));
        }

        // Valid minimal canonical object computes authoritative MD5 and allows safe `.fields()`.
        let valid = b"{\"a\":[1,2,3],\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}\n";
        let doc = CheckEvidence::from_canonical_json(valid.to_vec(), defaults).unwrap();
        let expected_md5 = doc.fields().get("a").unwrap().as_array().unwrap().len();
        assert_eq!(expected_md5, 3);
        let parsed = Value::Object(doc.fields().clone());
        assert_eq!(doc.md5().unwrap(), parsed.digest().unwrap());

        // Exact node-count limit parity with `decode()`.
        // Nodes: root object (1) + array (1) + 3 ints (3) + schema str (1) + version str (1) = 7.
        let tight = Limits { max_nodes: 6, ..defaults };
        assert_eq!(
            CheckEvidence::from_canonical_json(valid.to_vec(), tight).unwrap_err(),
            SchemaError::Limit
        );
        let exact = Limits { max_nodes: 7, ..defaults };
        assert!(CheckEvidence::from_canonical_json(valid.to_vec(), exact).is_ok());

        // Logical bytes and exact field limits match `Limits`.
        let logical = b"{\"name\":{\"utf8\":\"abcdef\"},\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}\n";
        assert_eq!(
            CheckEvidence::from_canonical_json(
                logical.to_vec(),
                Limits { max_logical_bytes: 5, ..defaults }
            )
            .unwrap_err(),
            SchemaError::Limit
        );
        assert!(
            CheckEvidence::from_canonical_json(
                logical.to_vec(),
                Limits { max_logical_bytes: 6, ..defaults }
            )
            .is_ok()
        );

        let exact_num = b"{\"x\":{\"den\":\"1\",\"num\":\"100000\",\"text\":\"100000\"},\"schema\":\"laylark.check_evidence\",\"schema_version\":\"0.2\"}\n";
        assert_eq!(
            CheckEvidence::from_canonical_json(
                exact_num.to_vec(),
                Limits {
                    exact: ExactLimits { max_bits: 10, max_field_bytes: 64 },
                    ..defaults
                }
            )
            .unwrap_err(),
            SchemaError::Limit
        );
    }
}
