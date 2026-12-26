use super::{Budget, Cached, Class, Lease};
use crate::{Error, Result, size};

/// A shared encoded buffer. The borrow keeps its L2 pin or host lease alive.
#[derive(Clone, Copy)]
pub struct InputBytes<'a> {
    owner: &'a Budget<'a>,
    bytes: &'a [u8],
}

impl<'a> InputBytes<'a> {
    pub fn pinned(lease: &'a Lease<'a>, bytes: &'a [u8]) -> Result<Self> {
        if lease.class != Class::Pinned || lease.bytes < size(bytes.len())? {
            return Err(Error::Protocol("insufficient input lease"));
        }
        Ok(Self { owner: lease.budget, bytes })
    }

    pub fn cached(pin: &'a Cached<'a>) -> Self {
        Self { owner: pin.owner, bytes: pin.bytes() }
    }

    /// Borrow the pinned bytes only within their original budget.
    pub fn read(self, budget: &Budget<'_>) -> Result<&'a [u8]> {
        if !std::ptr::eq(self.owner, budget) {
            return Err(Error::Protocol("foreign input lease"));
        }
        Ok(self.bytes)
    }
}
