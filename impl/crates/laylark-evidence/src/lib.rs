//! Appendix E delivery documents and standalone E.1 scalar encodings (I-05).

#![forbid(unsafe_code)]

mod digest;
mod error;
mod exact;
mod hex;
mod json;
mod logical_bytes;
mod schema;
mod snapshot;
pub use snapshot::{FileId, IncludeMap, NetlistSnapshot};
mod validate;
mod value;

pub use schema::*;
pub use value::{Object, Value, write_json_string, write_value};

pub use digest::{Md5Digest, Md5State};
pub use error::{EvidenceError, LimitKind, Result};
pub use exact::{ExactFields, ExactLimits, decode_exact, write_exact, write_exact_canonical};
pub use logical_bytes::{ByteField, decode_logical_bytes, write_logical_bytes};
