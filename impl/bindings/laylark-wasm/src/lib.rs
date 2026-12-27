//! Single-instance, host-polled ABI for the shared W16/W26 engine.
#![deny(unsafe_code)]

mod buffers;
mod driver;
mod evaluation;
#[allow(unsafe_code)]
mod ffi;
mod input;
mod port;
// Both bindings use the same host adapter without a native transport
// dependency or a second implementation of the I-07 wire format.
#[path = "../../../crates/laylark-serve/src/queries/mod.rs"]
#[allow(unreachable_pub, reason = "Input is public only in the native Scene API")]
mod queries;
mod request;
pub use ffi::*;

use laylark_raster::Error;
use laylark_record::sidecar::Json;

const MIB: u32 = 1 << 20;
const DEFAULT_LIMIT: u32 = 256 * MIB;
const MAX_LIMIT: u32 = 512 * MIB;
const FRAME: u32 = 65_536;
const MAX_CONTROL: u32 = MIB;
type Result<T> = std::result::Result<T, Failure>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Failure {
    Session = 1,
    Buffer,
    Invalid,
    Busy,
    Stale,
    Reduce,
    Abort,
    Credit,
    Unsupported,
    Record,
}

impl Failure {
    fn text(self) -> &'static str {
        match self {
            Self::Session => "invalid session",
            Self::Buffer => "invalid buffer",
            Self::Invalid => "invalid control",
            Self::Busy => "unexpected operation",
            Self::Stale => "stale key or ticket",
            Self::Reduce => "reduce",
            Self::Abort => "resource_abort",
            Self::Credit => "backpressure",
            Self::Unsupported => "unsupported request",
            Self::Record => "invalid record or hash",
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Stale => Self::Stale,
            Error::Reduce | Error::Capacity => Self::Reduce,
            Error::SerialLimit => Self::Abort,
            Error::Backpressure => Self::Credit,
            Error::Protocol(_) => Self::Invalid,
            Error::Record(_) => Self::Record,
            _ => Self::Unsupported,
        }
    }
}

#[cfg(test)]
mod tests;
