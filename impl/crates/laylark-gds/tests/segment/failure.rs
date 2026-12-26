use laylark_diag::codes;
use laylark_gds::GdsError;
use laylark_record::{
    SegmentBuilder,
    blob::{BlobInfo, BlobStage, BlobStore, ReadAt},
};

use super::*;

#[test]
fn truncated_external_element_never_commits_its_stage() -> TestResult {
    let mut writer = Writer::new(Vec::new());
    let bgnstr = start(&mut writer)?;
    let value = vec![b'v'; 65_530];
    let properties: Vec<_> = (1..=5).map(|attr| (attr, value.as_slice())).collect();
    writer.write_element(node((1, 2), &properties))?;
    let (end, original) = end(writer)?;
    let blobs = MemoryBlobStore::default();
    let missing_endel = end - 8;
    let range = ByteRange { start: bgnstr, end: missing_endel };
    let failure = read_segment(Input::Slice(&original), range, LIMITS, &blobs, |_, _| {
        panic!("truncated structure published a page")
    });
    assert!(matches!(
        failure,
        Err(GdsError::Invalid { code: codes::E10_4, offset: Some(at), .. }) if at == missing_endel
    ));
    assert!(blobs.list()?.is_empty());
    Ok(())
}

struct WrongBlob<'a>(&'a [u8]);

impl BlobStore for WrongBlob<'_> {
    fn get(&self, _: Hash) -> laylark_record::Result<Option<Box<dyn ReadAt + '_>>> {
        Ok(Some(Box::new(self.0)))
    }
    fn stage(&self) -> laylark_record::Result<Box<dyn BlobStage + '_>> {
        Err(io::Error::other("read-only test store").into())
    }
    fn delete(&self, _: Hash) -> laylark_record::Result<()> {
        Err(io::Error::other("read-only test store").into())
    }
    fn list(&self) -> laylark_record::Result<Vec<BlobInfo>> {
        Ok(Vec::new())
    }
}

#[test]
fn corrupt_blob_fails_before_any_of_its_bytes_are_written() -> TestResult {
    let mut writer = Writer::new(Vec::new());
    let bgnstr = start(&mut writer)?;
    writer.write_element(node((3, 4), &[]))?;
    let value = vec![b'v'; 65_530];
    let properties: Vec<_> = (1..=5).map(|attr| (attr, value.as_slice())).collect();
    let external = writer.write_element(node((1, 2), &properties))?;
    let (end, original) = end(writer)?;
    let blobs = MemoryBlobStore::default();
    let (imported, pages) = import(&original, ByteRange { start: bgnstr, end }, &blobs)?;
    let mut corrupt = original[usize::try_from(external)?..usize::try_from(end - 4)?].to_vec();
    corrupt[100] ^= 1;
    let mut staged = Vec::new();
    let mut writer = Writer::new(&mut staged);
    start(&mut writer)?;
    assert!(matches!(
        writer.write_segment(&imported.segment, &WrongBlob(&corrupt), |hash| load(&pages, hash)),
        Err(GdsError::Segment { offset, source: RecordError::HashMismatch { .. } }) if offset == external
    ));
    assert!(matches!(writer.finish(), Err(GdsError::FailedWriter)));
    assert_eq!(staged, original[..usize::try_from(external)?]);
    Ok(())
}

#[test]
fn export_checks_directory_interval_and_latches_writer_failure() -> TestResult {
    let mut writer = Writer::new(Vec::new());
    let bgnstr = start(&mut writer)?;
    writer.write_element(node((1, 2), &[]))?;
    let (end_at, original) = end(writer)?;
    let blobs = MemoryBlobStore::default();
    let (imported, pages) = import(&original, ByteRange { start: bgnstr, end: end_at }, &blobs)?;
    let mut writer = Writer::new(Vec::new());
    start(&mut writer)?;
    writer.write_element(node((3, 4), &[]))?;
    assert!(matches!(
        writer.write_segment(&imported.segment, &blobs, |hash| load(&pages, hash)),
        Err(GdsError::Invalid { message, .. }) if message.contains("segment directory")
    ));
    assert!(matches!(writer.end_structure(), Err(GdsError::FailedWriter)));
    assert!(matches!(writer.finish(), Err(GdsError::FailedWriter)));
    Ok(())
}

#[test]
fn export_revalidates_even_hash_verified_element_records() -> TestResult {
    let mut writer = Writer::new(Vec::new());
    start(&mut writer)?;
    let offset = writer.write_element(Element { flags: Some(0), ..node((1, 2), &[]) })?;
    let (end, original) = end(writer)?;
    let mut invalid = original[usize::try_from(offset)?..usize::try_from(end - 4)?].to_vec();
    invalid[9] = 4; // Set a reserved ELFLAGS bit. The segment codec only checks framing.
    let mut pages = Pages::new();
    let mut builder = SegmentBuilder::new(|hash, bytes: &[u8]| {
        pages.insert(hash, bytes.to_vec());
        Ok(())
    });
    builder.push_gds_element(&invalid)?;
    let segment = builder.finish()?;
    let mut writer = Writer::new(Vec::new());
    start(&mut writer)?;
    assert!(matches!(
        writer.write_segment(&segment, &MemoryBlobStore::default(), |hash| load(&pages, hash)),
        Err(GdsError::Invalid { code: codes::E10_4, offset: Some(at), .. }) if at == offset + 4
    ));
    assert!(matches!(writer.finish(), Err(GdsError::FailedWriter)));
    Ok(())
}
