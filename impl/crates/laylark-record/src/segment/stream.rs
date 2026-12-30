use std::io::{Read, Write};

use crate::blob::{BlobInfo, BlobStage, BlobStore};
use crate::gds::{
    ELEMENT_END, GdsElement, copy_geometry_record, is_element_field, is_geometry_field, is_opener,
    record_length,
};
use crate::page::{PAGE_SIZE, PageSummary};
use crate::wire::size;
use crate::{Hash, RecordError, Result};

use super::{Segment, SegmentBuilder};

/// One element in flight. Validation frames one GDS record at a time, the BLAKE3 digest
/// covers the original chunks, and a large blob remains private until `finish`.
pub struct ElementAppender<'a, S> {
    builder: &'a mut SegmentBuilder<S>,
    store: &'a dyn BlobStore,
    stage: Option<Box<dyn BlobStage + 'a>>,
    inline: Vec<u8>,
    hash: blake3::Hasher,
    length: u64,
    framing: Framing,
    failed: bool,
}

impl<S: FnMut(Hash, &[u8]) -> Result<()>> SegmentBuilder<S> {
    /// Start an element. Supply records from the validated I-03 reader or arbitrary chunks
    /// of the same byte stream. Dropping the appender discards the unfinished element.
    pub fn begin_gds_element<'a>(
        &'a mut self,
        store: &'a dyn BlobStore,
    ) -> Result<ElementAppender<'a, S>> {
        self.check_live()?;
        Ok(ElementAppender {
            builder: self,
            store,
            stage: None,
            inline: Vec::new(),
            hash: blake3::Hasher::new(),
            length: 0,
            framing: Framing::default(),
            failed: false,
        })
    }
}

impl<S: FnMut(Hash, &[u8]) -> Result<()>> ElementAppender<'_, S> {
    pub fn push_chunk(&mut self, bytes: &[u8]) -> Result<()> {
        if self.failed {
            return Err(RecordError::Gds("element stream already failed"));
        }
        let result = self.accept(bytes);
        self.failed = result.is_err();
        result
    }

    fn accept(&mut self, bytes: &[u8]) -> Result<()> {
        let length = self.length.checked_add(size(bytes.len())?).ok_or(RecordError::Limit)?;
        self.framing.accept(bytes)?;
        if self.stage.is_none() && length > PAGE_SIZE as u64 {
            let mut stage = self.store.stage()?;
            stage.write_all(&self.inline)?;
            self.inline = Vec::new();
            self.stage = Some(stage);
        }
        if let Some(stage) = &mut self.stage {
            stage.write_all(bytes)?;
        } else {
            let needed = self.inline.len() + bytes.len();
            if needed > self.inline.capacity() {
                let capacity = needed.next_power_of_two();
                self.inline.reserve_exact(capacity - self.inline.len());
            }
            self.inline.extend_from_slice(bytes);
        }
        self.hash.update(bytes);
        self.length = length;
        Ok(())
    }

    /// Seal the element after ENDEL. An external row is added only after storage commits.
    pub fn finish(self) -> Result<()> {
        if self.failed || !self.framing.ended {
            return Err(RecordError::Gds("unfinished or invalid element stream"));
        }
        if let Some(stage) = self.stage {
            let geometry = GdsElement::read(&self.framing.geometry)?;
            let info =
                BlobInfo { hash: Hash(*self.hash.finalize().as_bytes()), length: self.length };
            stage.commit(info)?;
            self.builder.push_external(info, &geometry)
        } else {
            self.builder.push_gds_with_store(&self.inline, Some(self.store))
        }
    }
}

#[derive(Default)]
struct Framing {
    record: Vec<u8>,
    geometry: Vec<u8>,
    fields: u64,
    started: bool,
    ended: bool,
}

impl Framing {
    fn accept(&mut self, mut rest: &[u8]) -> Result<()> {
        while !rest.is_empty() {
            if self.ended {
                return Err(RecordError::Gds("bytes after ENDEL"));
            }
            let needed = 4usize.saturating_sub(self.record.len()).min(rest.len());
            self.record.extend_from_slice(&rest[..needed]);
            rest = &rest[needed..];
            if self.record.len() < 4 {
                break;
            }
            let len = record_length(&self.record)?;
            let needed = (len - self.record.len()).min(rest.len());
            self.record.extend_from_slice(&rest[..needed]);
            rest = &rest[needed..];
            if self.record.len() == len {
                self.accept_record()?;
                self.record.clear();
            }
        }
        Ok(())
    }

    fn accept_record(&mut self) -> Result<()> {
        let code = self.record[2];
        let bare = self.record.len() == 4 && self.record[3] == 0;
        if !self.started {
            if !bare || !is_opener(code) {
                return Err(RecordError::Gds("expected an element opener"));
            }
            self.started = true;
        } else if code == ELEMENT_END {
            if !bare {
                return Err(RecordError::Gds("invalid ENDEL"));
            }
            self.ended = true;
        } else if !is_element_field(code) {
            return Err(RecordError::Gds("invalid element framing"));
        } else if is_geometry_field(code) {
            let bit = 1 << code;
            if self.fields & bit != 0 {
                return Err(RecordError::Gds("duplicate geometry field"));
            }
            self.fields |= bit;
        } else {
            return Ok(());
        }
        copy_geometry_record(&self.record, &mut self.geometry);
        Ok(())
    }
}

impl Segment {
    /// Rebuild exactly one page from its GDS element range using the original table indices.
    /// This excludes BGNSTR, ENDSTR and library records. External rows use the supplied store.
    pub fn rebuild_page(
        &self,
        page: usize,
        gds: impl Read,
        store: &dyn BlobStore,
    ) -> Result<Vec<u8>> {
        self.rebuild_page_with_summary(page, gds, store).map(|(bytes, _)| bytes)
    }

    /// Rebuild and validate one page in a single BLAKE3 + zero-copy structural pass,
    /// returning both the immutable page bytes and its certified per-layer summary.
    pub fn rebuild_page_with_summary(
        &self,
        page: usize,
        mut gds: impl Read,
        store: &dyn BlobStore,
    ) -> Result<(Vec<u8>, PageSummary)> {
        let expected =
            self.directory().get(page).ok_or(RecordError::Format("unknown page index"))?;
        let mut found = Vec::new();
        let mut builder = SegmentBuilder::new(|_, bytes: &[u8]| {
            if !found.is_empty() {
                return Err(RecordError::Format("GDS range spans multiple pages"));
            }
            found.extend_from_slice(bytes);
            Ok(())
        })
        .with_tables(&self.tables)?;
        let mut record = Vec::new();
        for _ in 0..expected.element_count {
            let mut element = builder.begin_gds_element(store)?;
            loop {
                let mut header = [0u8; 4];
                gds.read_exact(&mut header)?;
                let len = record_length(&header)?;
                record.resize(len, 0);
                record[..4].copy_from_slice(&header);
                gds.read_exact(&mut record[4..])?;
                element.push_chunk(&record)?;
                if header[2] == ELEMENT_END {
                    break;
                }
            }
            element.finish()?;
        }
        builder.flush_page()?;
        drop(builder);
        if found.is_empty() || gds.read(&mut [0])? != 0 {
            return Err(RecordError::Format("GDS range does not contain exactly one page"));
        }
        let summary = self.validate_page(page, &found)?;
        Ok((found, summary))
    }
}
