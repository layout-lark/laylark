//! Secrets are injected by the native launcher. They never occur in request targets.
use std::{hint::black_box, io};

pub(crate) struct Auth<G> {
    pub launch: Option<([u8; 32], G)>,
    pub session: Option<[u8; 32]>,
}

fn hex(key: &[u8; 32]) -> [u8; 64] {
    let digits = b"0123456789abcdef";
    let mut text = [0; 64];
    for (pair, byte) in text.chunks_exact_mut(2).zip(key) {
        pair[0] = digits[usize::from(byte >> 4)];
        pair[1] = digits[usize::from(byte & 15)];
    }
    text
}

pub(crate) fn zero(key: &[u8; 32]) -> bool {
    black_box(key.iter().fold(0u8, |bits, b| bits | black_box(*b))) == 0
}

fn matches(key: &[u8; 32], candidate: &str) -> bool {
    let Ok(input): Result<&[u8; 64], _> = candidate.as_bytes().try_into() else { return false };
    let mut diff = 0u8;
    for (a, b) in hex(key).iter().zip(input) {
        diff |= black_box(*a ^ *b);
    }
    black_box(diff) == 0
}

impl<G: FnOnce() -> io::Result<[u8; 32]>> Auth<G> {
    pub(crate) fn exchange(&mut self, candidate: &str) -> Result<String, u16> {
        let (token, _) = self.launch.as_ref().ok_or(403u16)?;
        if !matches(token, candidate) {
            return Err(403);
        }
        let (old, generate) = self.launch.take().ok_or(403u16)?;
        let key = generate().map_err(|_| 503u16)?;
        let text = hex(&key);
        let value = std::str::from_utf8(&text).map_err(|_| 503u16)?;
        if matches(&old, value) | zero(&key) {
            return Err(503);
        }
        self.session = Some(key);
        Ok(format!(r#"{{"key":"{value}"}}"#))
    }
    pub(crate) fn authorized(&self, candidate: &str) -> bool {
        self.session.as_ref().is_some_and(|key| matches(key, candidate))
    }
}
