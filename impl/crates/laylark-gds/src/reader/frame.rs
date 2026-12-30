use super::{Input, ReadLimits};
use crate::{
    ByteRange, GdsError, LimitKind, Result,
    error::{invalid, limit},
    record::{Record, framed_length},
};

pub(super) const DEFAULT_WINDOW: usize = 65_536;

pub(super) struct Frames<'a> {
    input: Input<'a>,
    limits: ReadLimits,
    start: u64,
    end: Option<u64>,
    pub(super) offset: u64,
    count: u64,
    window: Vec<u8>,
    window_size: usize,
    head: usize,
    tail: usize,
    eof: bool,
}

impl<'a> Frames<'a> {
    pub(super) fn new(input: Input<'a>, range: Option<ByteRange>, limits: ReadLimits) -> Self {
        Self::with_window(input, range, limits, Vec::new(), DEFAULT_WINDOW)
    }

    pub(super) fn with_window(
        input: Input<'a>,
        range: Option<ByteRange>,
        limits: ReadLimits,
        window: Vec<u8>,
        window_size: usize,
    ) -> Self {
        let start = range.map_or(0, |range| range.start);
        Self {
            input,
            limits,
            start,
            end: range.map(|range| range.end),
            offset: start,
            count: 0,
            window,
            window_size: window_size.max(DEFAULT_WINDOW),
            head: 0,
            tail: 0,
            eof: false,
        }
    }

    pub(super) fn into_window(self) -> Vec<u8> {
        self.window
    }

    pub(super) fn next(&mut self) -> Result<Option<Record<'_>>> {
        let offset = self.offset;
        self.fill(4)?;
        let header = self.available();
        if header.is_empty() && self.end.is_none_or(|end| offset == end) {
            return Ok(None);
        }
        self.check_bytes(header.len().min(4))?;
        let Some((header, _)) = header.split_first_chunk::<4>() else {
            return Err(invalid(offset, "truncated record header"));
        };
        let length = framed_length(header, offset)?;
        let len = usize::from(length);
        if length > self.limits.max_record_bytes {
            return Err(limit(
                LimitKind::RecordBytes,
                u64::from(self.limits.max_record_bytes),
                offset,
            ));
        }
        if self.count == self.limits.max_records {
            return Err(limit(LimitKind::Records, self.limits.max_records, offset));
        }
        self.check_bytes(len)?;
        self.fill(len)?;
        if self.available().len() < len {
            return Err(invalid(offset, "record runs past the end of the stream or range"));
        }
        self.count += 1;
        let bytes = self.take(len)?;
        Ok(Some(Record { offset, bytes }))
    }

    /// Read zero block padding in bounded chunks, including it in the byte budget.
    pub(super) fn padding(&mut self) -> Result<Option<(u64, &[u8])>> {
        self.fill(1)?;
        let offset = self.offset;
        let len = self.available().len().min(DEFAULT_WINDOW);
        if len == 0 {
            return Ok(None);
        }
        let len = len.min(mem_index(self.credit()));
        self.check_bytes(1)?;
        let bytes = self.take(len)?;
        if let Some(i) = bytes.iter().position(|&byte| byte != 0) {
            let at = offset
                + u64::try_from(i).map_err(|_| invalid(offset, "padding offset overflow"))?;
            return Err(invalid(at, "nonzero data after ENDLIB"));
        }
        Ok(Some((offset, bytes)))
    }

    /// Ensure at least `want` bytes are resident in the active buffer window when available,
    /// without advancing the reader offset. Used by Pass-1 `skim` to process canonical
    /// element bursts directly out of the sequential window.
    pub(super) fn ensure_buffered(&mut self, want: usize) -> Result<()> {
        self.fill(want)
    }

    pub(super) fn window_size(&self) -> usize {
        self.window_size
    }

    pub(super) fn remaining_slice(&self) -> &[u8] {
        self.available()
    }

    pub(super) fn remaining_limits(&self) -> (u64, u64, usize) {
        (
            self.credit(),
            self.limits.max_records - self.count,
            usize::from(self.limits.max_record_bytes),
        )
    }

    pub(super) fn advance_skimmed(&mut self, bytes: usize, records: u64) -> Result<()> {
        let _ = self.take(bytes)?;
        self.count += records;
        Ok(())
    }

    fn credit(&self) -> u64 {
        self.limits.max_bytes - (self.offset - self.start)
    }

    fn check_bytes(&self, len: usize) -> Result<()> {
        if u64::try_from(len).map_or(true, |len| len > self.credit()) {
            return Err(limit(LimitKind::Bytes, self.limits.max_bytes, self.offset));
        }
        Ok(())
    }

    fn fill(&mut self, want: usize) -> Result<()> {
        if self.end.is_some_and(|end| self.offset > end) {
            return Err(invalid(self.offset, "invalid byte range"));
        }
        let Input::Source(source) = self.input else { return Ok(()) };
        if self.tail - self.head >= want || self.eof {
            return Ok(());
        }
        if self.tail > self.head {
            self.window.copy_within(self.head..self.tail, 0);
        }
        self.tail -= self.head;
        self.head = 0;
        // Read at most one byte beyond the budget to distinguish EOF at the limit.
        let end = self.end.unwrap_or(u64::MAX);
        let capacity = self
            .window_size
            .min(mem_index(end - self.offset))
            .min(mem_index(self.credit().saturating_add(1)));
        let needed = capacity.max(self.tail);
        if self.window.len() < needed {
            self.window.resize(needed, 0);
        }
        while self.tail < want && self.tail < capacity {
            let offset = self.offset
                + u64::try_from(self.tail)
                    .map_err(|_| invalid(self.offset, "input offset overflow"))?;
            let out = &mut self.window[self.tail..capacity];
            let n =
                source.read_at(offset, out).map_err(|source| GdsError::Io { offset, source })?;
            if n > out.len() {
                return Err(GdsError::Io {
                    offset,
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "input source returned an oversized read",
                    ),
                });
            }
            if n == 0 {
                self.eof = true;
                break;
            }
            self.tail += n;
        }
        Ok(())
    }

    fn available(&self) -> &[u8] {
        match self.input {
            Input::Slice(bytes) => {
                let from = mem_index(self.offset).min(bytes.len());
                let to = self.end.map_or(bytes.len(), |end| mem_index(end).min(bytes.len()));
                &bytes[from..to]
            }
            Input::Source(_) => &self.window[self.head..self.tail],
        }
    }

    fn take(&mut self, len: usize) -> Result<&[u8]> {
        let offset = self.offset;
        self.offset = u64::try_from(len)
            .ok()
            .and_then(|n| offset.checked_add(n))
            .ok_or_else(|| invalid(offset, "input offset overflow"))?;
        match self.input {
            Input::Slice(bytes) => Ok(&bytes[mem_index(offset)..mem_index(self.offset)]),
            Input::Source(_) => {
                let head = self.head;
                self.head += len;
                Ok(&self.window[head..self.head])
            }
        }
    }
}

fn mem_index(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}
