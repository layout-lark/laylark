use super::*;
use laylark_record::{
    graph::{PlacementElements, PlacementTransform},
    prov::SourcePosition,
};
use std::collections::BTreeSet;

/// W15 records the UTF-8 byte start of each executed statement. Join in
/// byte order so a long line or a loop cannot cause repeated prefix scans.
fn sites(
    s: &Sources<'_>,
    graph: &Graph,
    request: &mut Search<'_>,
    side: &Sidecar<'_>,
    index: &ContentIndex,
) -> Result<Vec<(u32, Option<SourcePosition>)>> {
    const MISSING: Error = Error::Unavailable("no statement coordinates");
    consume(&mut request.work, s.files.len() as u64)?;
    let mut files = s.files.iter().enumerate().filter(|(_, path)| **path == request.file);
    let (id, _) = files.next().ok_or(MISSING)?;
    if files.next().is_some() {
        return Err(MISSING);
    }
    let file = u32::try_from(id).map_err(|_| Error::Capacity)?;
    let block = *index.sources.get(&file).ok_or(MISSING)? as usize;
    let len = side.blocks().get(block).ok_or(Error::Stale)?.length;
    consume(&mut request.work, len.div_ceil(64))?;
    let bytes = side.block_bytes(block, len)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| MISSING)?;
    let mut offsets = BTreeSet::new();
    for node in 0..u32::try_from(graph.node_count()).map_err(|_| Error::Capacity)? {
        consume(&mut request.work, 1)?;
        let Some(set) = graph.node(node).ok_or(Error::Stale)?.statements else { continue };
        for r in s.resident.ranges(set).ok_or(MISSING)? {
            consume(&mut request.work, 1)?;
            if r.file == file {
                consume(&mut request.work, 1 + u64::from(r.last - r.first))?;
                offsets.extend(r.first..=r.last);
            }
        }
    }
    let mut result = Vec::new();
    result.try_reserve_exact(offsets.len()).map_err(|_| Error::Capacity)?;
    let (mut prev, mut line, mut column) = (0, 1u32, 1u32);
    for number in offsets {
        let next = number as usize;
        // Match LineIndex, including a lone CR. Keep the original byte
        // offsets and count the two characters of CRLF as one break.
        for (i, c) in text.get(prev..next).ok_or(MISSING)?.char_indices() {
            if c == '\n' || (c == '\r' && text.as_bytes().get(prev + i + 1) != Some(&b'\n')) {
                line = line.checked_add(1).ok_or(MISSING)?;
                column = 1;
            } else {
                column = column.checked_add(1).ok_or(MISSING)?;
            }
        }
        if next >= text.len() {
            return Err(MISSING);
        }
        prev = next;
        result.push((
            number,
            Some(SourcePosition { file, line, column, byte: Some(u64::from(number)) }),
        ));
    }
    Ok(result)
}

fn hit(out: &mut Reply, row: Match<'_>) -> Result<()> {
    out.comma()?;
    match row {
        Match::Executed(node) => out.push(format_args!(r#"{{"kind":"executed","node":{node}}}"#)),
        Match::Definition(node) => {
            out.push(format_args!(r#"{{"kind":"definition","node":{node}}}"#))
        }
        Match::Root(root, node) => {
            out.push(format_args!(r#"{{"kind":"root","node":{node},"root":{root}}}"#))
        }
        Match::Elements(node, r) => out.push(format_args!(
            r#"{{"kind":"elements","node":{node},"first":"{}","end":"{}"}}"#,
            r.start, r.end
        )),
        Match::Placement(node, p) => {
            out.push(format_args!(
                r#"{{"kind":"placement","node":{node},"child":{},"place_seq":"#,
                p.child
            ))?;
            decimal(out, p.place_seq)?;
            let (first, count) = match p.elements {
                PlacementElements::Flatten { first, count } => (first, count),
                PlacementElements::Reference { element, .. } => (element, 1),
            };
            let end = first.checked_add(count).ok_or(Error::Capacity)?;
            out.push(format_args!(r#","first":"{first}","end":"{end}","array":"#))?;
            if let PlacementTransform::Gds { array: Some(a), .. } = p.transform {
                out.push(format_args!(r#"{{"columns":{},"rows":{}}}"#, a.columns, a.rows))?;
            } else {
                out.push("null")?;
            }
            out.push("}")
        }
    }
}

pub(super) fn decimal(out: &mut Reply, v: Option<u64>) -> Result<()> {
    if let Some(n) = v { out.push(format_args!(r#""{n}""#)) } else { out.push("null") }
}

pub(super) fn write(
    out: &mut Reply,
    q: &Query<'_>,
    s: &Sources<'_>,
    graph: &Graph,
    mut request: Search<'_>,
    side: &Sidecar<'_>,
    index: &ContentIndex,
) -> Result<()> {
    let positions = sites(s, graph, &mut request, side, index)?;
    out.push(r#""hits":["#)?;
    let result = q.search_with_positions(s, request, positions.into_iter(), |row| hit(out, row))?;
    let status = match result.status {
        Status::Hit => "hit",
        Status::Unexecuted => "unexecuted",
        Status::EmptyEmitted => "empty_emitted",
        Status::Unavailable => "unavailable",
    };
    out.push(format_args!(r#"],"status":"{status}","next":"#))?;
    decimal(out, result.next)?;
    out.push(r#","pending":"#)?;
    if let Some(need) = result.need {
        out.push(need)?;
    } else {
        out.push("null")?;
    }
    out.push("}")
}
