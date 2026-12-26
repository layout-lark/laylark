use super::*;

// W06 reports the first difference. Do not claim unaffected structures
// passed individually when the whole comparison failed.
pub(super) fn structure_counts(
    source: &[u8],
    generated: &[u8],
    limits: ReadLimits,
    equal: bool,
) -> Result<String> {
    let mut rows = BTreeMap::<Vec<u8>, [Option<u64>; 2]>::new();
    for (side, bytes) in [source, generated].into_iter().enumerate() {
        let mut reader = Reader::new(Input::Slice(bytes), Scope::Library, limits);
        let mut name = None;
        let mut count = 0;
        while let Some(event) = reader.next_event()? {
            let Event::Record { record, .. } = event else { continue };
            match record.kind() {
                Some(K::StructureName) => {
                    name = Some(logical(payload(bytes, record)?));
                    count = 0;
                }
                Some(K::EndElement) => inc(&mut count)?,
                Some(K::EndStructure) => {
                    let name = name.take().ok_or(Error::InvalidRecord)?;
                    rows.entry(name.to_vec()).or_default()[side] = Some(count);
                }
                _ => {}
            }
        }
    }
    let mut out = manifest::Buffer::default();
    let number = |n: Option<u64>| n.map_or_else(|| "null".into(), |v| v.to_string());
    for (i, (name, [a, b])) in rows.into_iter().enumerate() {
        if i != 0 {
            out.write_char(',')?;
        }
        out.write_str("{\"name\":")?;
        laylark_evidence::write_logical_bytes(&mut out, &name)?;
        let state = if equal {
            "equivalent"
        } else if a.is_none() || b.is_none() {
            "different"
        } else {
            "not_individually_verified"
        };
        write!(
            out,
            r#","input_elements":{},"output_elements":{},"status":"{}"}}"#,
            number(a),
            number(b),
            state
        )?;
    }
    Ok(out.0)
}
