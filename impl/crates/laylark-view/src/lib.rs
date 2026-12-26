//! Shared, host-independent record traversal, LLDB display decoding and I-07 transactions.
#![forbid(unsafe_code)]

pub mod budget;
pub mod query;
pub mod session;
pub mod traverse;
pub mod vector;

use laylark_record::RecordError;

#[derive(Debug)]
pub enum Error {
    Record(RecordError),
    Geometry(laylark_geom::GeomError),
    Protocol(&'static str),
    Stale,
    Backpressure,
    Capacity,
    Reduce,
    SerialLimit,
    Unsupported { ordinal: u64, reason: &'static str },
    MissingBlob(laylark_record::Hash),
    Need(query::Need),
    Unavailable(&'static str),
}

impl From<RecordError> for Error {
    fn from(error: RecordError) -> Self {
        match error {
            RecordError::Capacity => Self::Capacity,
            other => Self::Record(other),
        }
    }
}

impl From<laylark_geom::GeomError> for Error {
    fn from(error: laylark_geom::GeomError) -> Self {
        if error.diagnostic().is_some_and(|d| d.kind.as_str() == "resource_abort") {
            Self::Reduce
        } else {
            Self::Geometry(error)
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn size(n: usize) -> Result<u64> {
    u64::try_from(n).map_err(|_| Error::Capacity)
}

fn buffer<T>(n: usize) -> Result<Vec<T>> {
    let mut data = Vec::new();
    data.try_reserve_exact(n).map_err(|_| Error::Capacity)?;
    Ok(data)
}
