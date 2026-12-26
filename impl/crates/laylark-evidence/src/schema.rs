use std::{error, fmt};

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
            pub struct $name(Value);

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
                    Ok(Self(value))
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
                    Ok(Self(value))
                }

                pub fn fields(&self) -> &Object {
                    self.0.as_object().expect("validated object")
                }

                pub fn into_fields(mut self) -> Object {
                    let Value::Object(map) = &mut self.0 else { unreachable!("validated object") };
                    let mut fields = std::mem::take(map);
                    fields.remove("schema");
                    fields.remove("schema_version");
                    fields
                }

                pub fn write_json(&self, out: &mut impl fmt::Write) -> SchemaResult<()> {
                    self.0.write(out)?;
                    out.write_char('\n')?;
                    Ok(())
                }

                pub fn encode(&self) -> Vec<u8> {
                    let mut text = String::new();
                    self.write_json(&mut text).expect("string sink");
                    text.into_bytes()
                }

                pub fn md5(&self) -> SchemaResult<Md5Digest> {
                    self.0.digest()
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
        Ok(Self { assembly: EvalConfig(value), netlist_map, limits })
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
