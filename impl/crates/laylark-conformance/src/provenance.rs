//! Single-structure placement fixtures. Use the recorded physical element
//! origins to distinguish equal shapes placed by different loop iterations.
use super::{Json, audit::*};
use laylark_eval::{Config, Delivery, GenerateOptions};
use laylark_gds::{
    reader::{Event, Input, Reader, Scope},
    record::RecordKind,
};
use laylark_host::Host;
use laylark_record::{
    prov::{DefaultProvenance, SourceTables},
    sidecar::{BlockKind, Sidecar},
};
use std::collections::BTreeMap;

pub(super) fn verify(
    host: &dyn Host,
    cfg: &Config,
    opts: &GenerateOptions,
    d: &Delivery,
    want: &Json,
) -> Audit {
    let recording = laylark_eval::record(host, cfg, opts).map_err(debug)?;
    let g = &recording.generated;
    if d.outcome.as_ref().map_err(debug)?.gds != g.gds
        || !matches!(&g.structures[..], [s] if s == want.name("structure")?.as_bytes())
    {
        return Err("provenance structure mismatch".into());
    }
    let bytes = recording.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let file = Sidecar::open(&bytes, limit).map_err(debug)?;
    let index = file.content_index(limit).map_err(debug)?.ok_or("missing index")?;
    let node = index.structures.keys().next().ok_or("missing structure")?;
    let block = file
        .blocks()
        .iter()
        .position(|b| b.is(BlockKind::SourceTables))
        .ok_or("missing source table")?;
    let tables =
        SourceTables::decode(&file.block_bytes(block, limit).map_err(debug)?).map_err(debug)?;
    let id = *index.provenance.get(node).ok_or("missing provenance")?;
    let mut shapes = Vec::new();
    let mut reader =
        Reader::new(Input::Slice(&g.gds), Scope::Library, super::stages::limits().read);
    let mut start = None;
    while let Some(event) = reader.next_event().map_err(debug)? {
        if let Event::Record { record, .. } = event {
            match record.kind() {
                Some(RecordKind::Boundary) => {
                    start = Some(usize::try_from(record.offset()).map_err(debug)?)
                }
                Some(RecordKind::EndElement) => {
                    let from = start.take().ok_or("expected a boundary")?;
                    shapes.push(&g.gds[from..usize::try_from(record.offset()).map_err(debug)?]);
                }
                _ => {}
            }
        }
    }
    let prov = DefaultProvenance::decode(
        &file.block_bytes(id as usize, limit).map_err(debug)?,
        shapes.len() as u64,
    )
    .map_err(debug)?;
    let mut by_line = BTreeMap::<u64, Vec<u64>>::new();
    let mut first = None;
    for (i, shape) in shapes.iter().enumerate() {
        let origin = prov.origins(i as u64).ok_or("missing element")?.origin;
        let line =
            origin.position.and_then(|p| tables.position(p)).ok_or("missing position")?.line.into();
        by_line.entry(line).or_default().push(origin.place_seq.ok_or("missing place sequence")?);
        if want.flag("same_geometry")
            && line == want.at("line")?.num()?
            && first.get_or_insert(shape) != &shape
        {
            return Err("loop geometry differs".into());
        }
    }
    for (line, seq) in [("line", "place_seq"), ("later_line", "later")] {
        if seq == "later" && want.opt(seq).is_none() {
            continue;
        }
        let mut actual = by_line.remove(&want.at(line)?.num()?).ok_or("missing placement line")?;
        actual.sort_unstable();
        want.is(seq, &Json::Array(actual.into_iter().map(count).collect()))?;
    }
    if !by_line.is_empty() {
        return Err("unexpected placement line".into());
    }
    Ok(())
}
