//! A single exchange per poll. No host calls or references into input
//! buffers survive the return from an export.
use super::*;
use buffers::Input;
use laylark_raster::rgba::Pixel;
use std::{
    cell::RefCell,
    fmt::{self, Write},
    task::Poll,
};

pub(crate) enum Call {
    Request(Json, Input),
    RejectedConfig(u64, Box<laylark_diag::Diagnostic>),
    Poll,
    Feed(u32, Input),
}

#[repr(align(8))]
struct Out<const N: usize> {
    bytes: [u8; N],
    len: usize,
}
impl<const N: usize> Out<N> {
    const fn new() -> Self {
        Self { bytes: [0; N], len: 0 }
    }
    fn append(&mut self, bytes: &[u8]) -> fmt::Result {
        let end = self.len.checked_add(bytes.len()).ok_or(fmt::Error)?;
        self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?.copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
    fn pair(&self) -> (usize, usize) {
        (if self.len == 0 { 0 } else { self.bytes.as_ptr().addr() }, self.len)
    }
}
impl<const N: usize> Write for Out<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.append(s.as_bytes())
    }
}

struct BinOut {
    small: Out<65536>,
    large: Vec<u8>,
}

impl BinOut {
    const fn new() -> Self {
        Self { small: Out::new(), large: Vec::new() }
    }
    fn clear(&mut self) {
        self.small.len = 0;
        self.large.clear();
    }
    fn release(&mut self) {
        self.small.len = 0;
        self.large = Vec::new();
    }
    fn append(&mut self, bytes: &[u8]) -> fmt::Result {
        self.large.clear();
        self.small.append(bytes)
    }
    fn set_pixels(&mut self, pixels: &[Pixel]) -> Result<()> {
        self.small.len = 0;
        self.large.clear();
        let byte_len = pixels.len().checked_mul(4).ok_or(Failure::Reduce)?;
        if self.large.capacity() < byte_len {
            self.large
                .try_reserve_exact(byte_len - self.large.len())
                .map_err(|_| Failure::Reduce)?;
        }
        for px in pixels {
            self.large.extend_from_slice(px);
        }
        Ok(())
    }
    fn pair(&self) -> (usize, usize) {
        if !self.large.is_empty() {
            (self.large.as_ptr().addr(), self.large.len())
        } else {
            self.small.pair()
        }
    }
    #[cfg(test)]
    fn as_slice(&self) -> &[u8] {
        if !self.large.is_empty() {
            &self.large
        } else {
            &self.small.bytes[..self.small.len]
        }
    }
}

thread_local! {
    static IN: RefCell<Option<Call>> = const { RefCell::new(None) };
    static TEXT: RefCell<Out<{ crate::queries::MAX_REPLY }>> = const { RefCell::new(Out::new()) };
    static DATA: RefCell<BinOut> = const { RefCell::new(BinOut::new()) };
    static ERROR: RefCell<Option<Failure>> = const { RefCell::new(None) };
}

pub(crate) fn clear() {
    TEXT.with_borrow_mut(|out| out.len = 0);
    DATA.with_borrow_mut(BinOut::clear);
    set_error(None);
}
pub(crate) fn release() {
    TEXT.with_borrow_mut(|out| out.len = 0);
    DATA.with_borrow_mut(BinOut::release);
    set_error(None);
}
pub(crate) fn set_error(e: Option<Failure>) {
    ERROR.with_borrow_mut(|s| *s = e);
}
pub(crate) fn error() -> Option<Failure> {
    ERROR.with_borrow(|s| *s)
}
pub(crate) fn code() -> u32 {
    match error() {
        None => 0,
        Some(v) => v as u32,
    }
}
pub(crate) fn output(binary: bool) -> (usize, usize) {
    if binary { DATA.with_borrow(BinOut::pair) } else { TEXT.with_borrow(Out::pair) }
}
pub(crate) fn submit(call: Call) {
    IN.with_borrow_mut(|s| *s = Some(call));
}
pub(crate) async fn next() -> Call {
    std::future::poll_fn(|_| IN.with_borrow_mut(|s| s.take().map_or(Poll::Pending, Poll::Ready)))
        .await
}

pub(crate) fn reply(value: impl fmt::Display) {
    if TEXT.with_borrow_mut(|s| write!(s, "{value}")).is_err() {
        set_error(Some(Failure::Reduce));
    }
}
pub(crate) fn send(message: laylark_raster::engine::Message<'_>) {
    if let Some(bytes) = message.binary()
        && DATA.with_borrow_mut(|s| s.append(bytes)).is_err()
    {
        set_error(Some(Failure::Reduce));
        return;
    }
    reply(message);
}
pub(crate) fn send_rgba_patch(control: impl fmt::Display, pixels: &[Pixel]) -> Result<()> {
    TEXT.with_borrow_mut(|s| write!(s, "{control}")).map_err(|_| Failure::Reduce)?;
    if let Err(e) = DATA.with_borrow_mut(|s| s.set_pixels(pixels)) {
        TEXT.with_borrow_mut(|s| s.len = 0);
        return Err(e);
    }
    Ok(())
}

/// Keep the producer's bytes alive until the last ordered chunk is copied.
pub(crate) async fn product(kind: &str, revision: u64, bytes: &[u8]) -> Result<()> {
    let total = bytes.len();
    let mut offset = 0usize;
    loop {
        let end = offset.saturating_add(FRAME as usize).min(total);
        let chunk = bytes.get(offset..end).ok_or(Failure::Record)?;
        DATA.with_borrow_mut(|s| s.append(chunk)).map_err(|_| Failure::Reduce)?;
        reply(format_args!(
            r#"{{"op":"product","kind":"{kind}","revision":"{revision}","offset":"{offset}","total":"{total}","last":{}}}"#,
            end == total
        ));
        if end == total {
            return Ok(());
        }
        offset = end;
        while !matches!(next().await, Call::Poll) {
            set_error(Some(Failure::Busy));
        }
    }
}

#[cfg(test)]
pub(crate) fn inspect(f: impl FnOnce(&[u8], &[u8])) {
    TEXT.with_borrow(|t| DATA.with_borrow(|b| f(&t.bytes[..t.len], b.as_slice())));
}
