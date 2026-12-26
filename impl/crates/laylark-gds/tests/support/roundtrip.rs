use laylark_gds::{
    Result,
    reader::{Event, Input, ReadLimits, Reader, Scope},
    writer::Writer,
};

pub(crate) const LIMITS: ReadLimits = ReadLimits {
    max_bytes: u64::MAX,
    max_records: u64::MAX,
    max_structures: u64::MAX,
    max_record_bytes: 65_534,
    max_reference_depth: u64::MAX,
};

pub(crate) fn copy(input: &[u8]) -> Result<Vec<u8>> {
    let mut reader = Reader::new(Input::Slice(input), Scope::Library, LIMITS);
    let mut writer = Writer::new(Vec::new());
    while let Some(event) = reader.next_event()? {
        match event {
            Event::Record { record, .. } => {
                writer.copy_record(record)?;
            }
            Event::Padding { bytes, .. } => writer.write_padding(bytes)?,
            _ => {}
        }
    }
    writer.finish()
}
