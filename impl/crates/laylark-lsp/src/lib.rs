//! Laylark 0.2 language server. Only the native stdio adapter acquires OS handles.

#![forbid(unsafe_code)]

mod browse;
mod complete;
mod document;
mod frame;
mod json;
mod navigation;
mod protocol;
mod reports;
mod server;
mod wire;
mod workspace;
pub use workspace::Workspace;

pub use document::{Position, byte_offset, position};
pub use frame::{MAX_HEADER_BYTES, MAX_MESSAGE_BYTES};
pub use server::Server;

#[cfg(not(target_arch = "wasm32"))]
mod stdio;
#[cfg(not(target_arch = "wasm32"))]
pub use stdio::{run_stdio, serve};

/// Protocol errors become JSON-RPC replies. Failure to allocate or buffer
/// those replies is returned directly to the transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub code: i32,
    pub message: &'static str,
}

impl Error {
    const fn new(code: i32, message: &'static str) -> Self {
        Self { code, message }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::collections::TryReserveError> for Error {
    fn from(_: std::collections::TryReserveError) -> Self {
        LIMIT
    }
}

impl From<std::fmt::Error> for Error {
    fn from(_: std::fmt::Error) -> Self {
        LIMIT
    }
}

type Result<T> = std::result::Result<T, Error>;
const PARSE: Error = Error::new(-32700, "Parse error");
const INVALID: Error = Error::new(-32600, "Invalid Request");
const METHOD: Error = Error::new(-32601, "Method not found");
const PARAMS: Error = Error::new(-32602, "Invalid params");
const LIMIT: Error = Error::new(-32803, "Language server resource limit");
const CLOSED: Error = Error::new(-32803, "Document is not open");
const CANCELLED: Error = Error::new(-32800, "Request cancelled");
const NOT_READY: Error = Error::new(-32002, "Server not initialized");
