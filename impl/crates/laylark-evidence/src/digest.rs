use std::fmt;

use md5::{Digest, Md5};

use crate::{EvidenceError, Result, hex};

/// The 16 MD5 digest bytes in their standard output order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Md5Digest([u8; 16]);

impl Md5Digest {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn bytes(self) -> [u8; 16] {
        self.0
    }

    /// Decode an E.1 digest field with exactly 32 lowercase hexadecimal digits.
    pub fn from_hex(text: &str) -> Result<Self> {
        Self::parse(text, false)
    }

    /// Decode a declared MD5 from GDS configuration (spec 12.3.3), accepting either case.
    pub fn from_config_hex(text: &str) -> Result<Self> {
        Self::parse(text, true)
    }

    /// Write exactly 32 lowercase hexadecimal digits, without JSON quotes.
    pub fn write_hex(self, out: &mut (impl fmt::Write + ?Sized)) -> Result<()> {
        hex::write(out, &self.0)?;
        Ok(())
    }

    fn parse(text: &str, allow_uppercase: bool) -> Result<Self> {
        if text.len() != 32 {
            return Err(EvidenceError::InvalidMd5);
        }
        let mut digest = [0; 16];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (slot, &pair) in digest.iter_mut().zip(pairs) {
            let pair =
                if allow_uppercase { pair.map(|byte| byte.to_ascii_lowercase()) } else { pair };
            *slot = hex::decode_byte(pair).ok_or(EvidenceError::InvalidMd5)?;
        }
        Ok(Self(digest))
    }
}

/// Opaque incremental MD5 state. The caller supplies the original bytes in stream order.
pub struct Md5State(Md5);

impl Md5State {
    pub fn new() -> Result<Self> {
        Ok(Self(Md5::new()))
    }

    pub fn update(&mut self, chunk: &[u8]) -> Result<()> {
        self.0.update(chunk);
        Ok(())
    }

    pub fn finish(self) -> Result<Md5Digest> {
        Ok(Md5Digest(self.0.finalize().into()))
    }
}
