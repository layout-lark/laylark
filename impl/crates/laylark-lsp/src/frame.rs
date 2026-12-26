//! Incremental byte framing. A broken header has no reliable resynchronization point.
use crate::{LIMIT, PARSE, Result, wire::BATCH_LIMIT};

pub const MAX_HEADER_BYTES: u64 = 8192;
pub const MAX_MESSAGE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Decoder {
    bytes: Vec<u8>,
    length: Option<usize>,
}

impl Decoder {
    pub(crate) fn incomplete(&self) -> bool {
        !self.bytes.is_empty() || self.length.is_some()
    }

    pub(crate) fn reserved(&self) -> u64 {
        self.length.unwrap_or(0) as u64
    }

    pub(crate) fn next(&mut self, input: &mut &[u8], queued: &mut u64) -> Result<Option<Vec<u8>>> {
        while self.length.is_none() {
            let Some((&b, rest)) = input.split_first() else { return Ok(None) };
            if self.bytes.len() as u64 >= MAX_HEADER_BYTES {
                return Err(PARSE);
            }
            self.bytes.try_reserve(1)?;
            self.bytes.push(b);
            *input = rest;
            if self.bytes.ends_with(b"\n\n") || self.bytes.ends_with(b"\n\r\n") {
                let n = length(&self.bytes)?;
                *queued =
                    queued.checked_add(n as u64).filter(|&v| v <= BATCH_LIMIT).ok_or(LIMIT)?;
                self.length = Some(n);
                self.bytes.clear();
            }
        }
        let size = self.length.ok_or(PARSE)?;
        let n = size.checked_sub(self.bytes.len()).ok_or(PARSE)?.min(input.len());
        let (part, rest) = input.split_at(n);
        self.bytes.try_reserve(n)?;
        self.bytes.extend_from_slice(part);
        *input = rest;
        if self.bytes.len() != size {
            return Ok(None);
        }
        self.length = None;
        Ok(Some(std::mem::take(&mut self.bytes)))
    }
}

fn length(header: &[u8]) -> Result<usize> {
    let mut found = None;
    let mut names: Vec<&str> = Vec::new();
    for line in std::str::from_utf8(header).map_err(|_| PARSE)?.lines() {
        if line.is_empty() {
            break;
        }
        let (key, raw) = line.split_once(':').ok_or(PARSE)?;
        if names.len() >= 64
            || key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !raw.bytes().all(|b| matches!(b, b'\t' | b' '..=b'~'))
            || names.iter().any(|s| s.eq_ignore_ascii_case(key))
        {
            return Err(PARSE);
        }
        names.try_reserve(1)?;
        names.push(key);
        if key.eq_ignore_ascii_case("Content-Type") {
            for param in raw.split(';').skip(1) {
                let (name, value) = param.split_once('=').ok_or(PARSE)?;
                let value = value.trim_ascii();
                let value =
                    value.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(value);
                if name.trim_ascii().eq_ignore_ascii_case("charset")
                    && !value.eq_ignore_ascii_case("utf-8")
                    && !value.eq_ignore_ascii_case("utf8")
                {
                    return Err(PARSE);
                }
            }
        }
        if key.eq_ignore_ascii_case("Content-Length") {
            let value = raw.trim_ascii();
            if !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(PARSE);
            }
            let n = value.parse::<u64>().map_err(|_| PARSE)?;
            if n > MAX_MESSAGE_BYTES {
                return Err(PARSE);
            }
            found = Some(usize::try_from(n).map_err(|_| PARSE)?);
        }
    }
    found.ok_or(PARSE)
}
